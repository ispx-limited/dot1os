//! Hands the kernel a set of rules (nftables, over netlink). The whole set takes
//! effect at once, or none of it does.

use dot1os_net::{ANSWERED, NESTED, NETFILTER, Talk, attribute, message};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const TABLE: &[u8] = b"dot1os\0";
const FLOWS: &[u8] = b"flows\0";
/// IPv4 and IPv6 in one table.
const INET: u8 = 1;
const NEW_TABLE: u16 = 0;
const DELETE_TABLE: u16 = 2;
const NEW_CHAIN: u16 = 3;
const NEW_RULE: u16 = 6;
const NEW_FLOW_TABLE: u16 = 22;
const FLOWTABLE_FLAGS: u16 = 7;
const HW_OFFLOAD: u32 = 1;
const SUBSYSTEM: u16 = 10;
const BEGIN: u16 = 16;
const END: u16 = 17;
const CREATE: u16 = 0x400;
const APPEND: u16 = 0x800;
const VERDICT: u32 = 0;
const REGISTER: u32 = 1;
const REGISTER_2: u32 = 2;

pub const ESTABLISHED: u32 = 2;
pub const RELATED: u32 = 4;
pub const NEW: u32 = 8;

/// Where in the kernel a chain looks at packets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hook {
    /// Before routing, where incoming NAT (port forwarding) happens.
    Prerouting = 0,
    /// For the gateway itself.
    Input = 1,
    /// From one port to another.
    Forward = 2,
    /// From the gateway itself, before its connections are known.
    Own = 3,
    /// On the way out, where NAT is done.
    Leaving = 4,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Match {
    /// One of these states of its connection.
    State(u32),
    From(String),
    To(String),
    Ipv4,
    Ipv6,
    /// The packet has not come through a router, which everybody on the way takes one from (RFC 4861, 6.1).
    FromTheLink,
    /// A sender whose address begins with as many bits of this one.
    Sender(IpAddr, u8),
    /// A destination whose address begins with as many bits of this one.
    Dest(IpAddr, u8),
    /// Source port range (inclusive).
    SourcePort(u16, u16),
    /// Destination port range (inclusive).
    DestPort(u16, u16),
    /// An IPv6 sender outside of this /64.
    NotFrom(Ipv6Addr),
    /// The number of the protocol above IP.
    Protocol(u8),
    /// The first packet of a TCP connection, in either direction.
    TcpBegins,
    /// These bytes, this far into the header of that protocol.
    Header(u32, Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then {
    Accept,
    Drop,
    /// Say that nobody may send from there (RFC 7084, L-14).
    WrongSender,
    /// Send it on with the address of the port it leaves by.
    Masquerade,
    /// Rewrite the destination address, and optionally the destination port.
    Dnat(Ipv4Addr, Option<u16>),
    /// Say that the sender has no address, and go on to the next rule.
    Unaddressed,
    /// Have TCP send no larger pieces than fit through the port it leaves by, and go on to the next
    /// rule. Not everybody is told when a packet was too large.
    Fit,
    /// Let the rest of the connection take the short way between the ports, and go on
    /// to the next rule.
    Shorten,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule(pub Vec<Match>, pub Then);

/// A chain drops what none of its rules takes, unless it is for what leaves.
#[derive(Debug, Clone, PartialEq)]
pub struct Chain {
    pub hook: Hook,
    pub rules: Vec<Rule>,
}

/// Flowtable mode chosen when applying rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offload {
    None,
    Software,
    Hardware,
}

/// Puts these in the place of whatever this program put there before. `short` names
/// the ports that have a short way between them. They must exist, and connections that
/// took it are looked at by the new rules. Tries hardware flow offload first and falls
/// back to a software flowtable when the kernel or NIC does not support it.
pub fn replace(short: &[String], chains: &[Chain]) -> io::Result<Offload> {
    if !short.is_empty() {
        let (hw_batch, hw_count) = batch(short, chains, true);
        match Talk::open(Some(NETFILTER))?.ask_together(&hw_batch, hw_count) {
            Ok(()) => return Ok(Offload::Hardware),
            Err(error) if is_hw_offload_unsupported(&error) => {}
            Err(error) => return Err(error),
        }
    }
    let (batch, count) = batch(short, chains, false);
    Talk::open(Some(NETFILTER))?.ask_together(&batch, count)?;
    Ok(if short.is_empty() { Offload::None } else { Offload::Software })
}

fn is_hw_offload_unsupported(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported || matches!(error.raw_os_error(), Some(95 | 22))
}

/// The messages, and how many of them are answered.
fn batch(short: &[String], chains: &[Chain], hw_offload: bool) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut count = 0;
    let [high, low] = SUBSYSTEM.to_be_bytes();
    message(&mut out, BEGIN, 0, &[0, 0, high, low]);
    let mut say = |kind: u16, flags: u16, body: &[u8]| {
        message(&mut out, SUBSYSTEM << 8 | kind, ANSWERED | flags, &[&[INET, 0, 0, 0], body].concat());
        count += 1;
    };
    let table = of(1, TABLE);
    // Made first, so that there is always one to delete.
    say(NEW_TABLE, CREATE, &table);
    say(DELETE_TABLE, 0, &table);
    say(NEW_TABLE, CREATE, &table);
    if !short.is_empty() {
        let ports = short.iter().flat_map(|port| of(1, &[port.as_bytes(), b"\0"].concat())).collect::<Vec<_>>();
        let place = [number(1, 0), number(2, 0), of(3 | NESTED, &ports)].concat();
        let mut body = [&table[..], &of(2, FLOWS), &of(3 | NESTED, &place)].concat();
        if hw_offload {
            body.extend(number(FLOWTABLE_FLAGS, HW_OFFLOAD));
        }
        say(NEW_FLOW_TABLE, CREATE, &body);
    }
    for chain in chains {
        let name = [b'0' + chain.hook as u8, 0];
        let nat = matches!(chain.hook, Hook::Prerouting | Hook::Leaving);
        // Before connections are known is -300, DNAT is -100, and SNAT is 100. The kernel has these numbers.
        let (order, open) = match chain.hook {
            Hook::Own => (-300i32, true),
            Hook::Prerouting => (-100, true),
            Hook::Leaving => (100, true),
            Hook::Input | Hook::Forward => (0, false),
        };
        let place = [number(1, chain.hook as u32), number(2, order as u32)].concat();
        let kind: &[u8] = if nat { b"nat\0" } else { b"filter\0" };
        let body = [&table[..], &of(3, &name), &of(4 | NESTED, &place), &number(5, open.into()), &of(7, kind)].concat();
        say(NEW_CHAIN, CREATE, &body);
        for rule in &chain.rules {
            say(NEW_RULE, CREATE | APPEND, &[&table[..], &of(2, &name), &of(4 | NESTED, &steps(rule))].concat());
        }
    }
    message(&mut out, END, 0, &[0, 0, high, low]);
    (out, count)
}

/// A rule as the kernel runs it: load something, compare it, and go on if it is the same.
fn steps(rule: &Rule) -> Vec<u8> {
    let mut out = Vec::new();
    let mut step = |name: &[u8], data: &[Vec<u8>]| {
        attribute(&mut out, 1 | NESTED, &[of(1, name), of(2 | NESTED, &data.concat())].concat());
    };
    let port = |name: &str| {
        let mut bytes = name.as_bytes().to_vec();
        bytes.resize(16, 0);
        bytes
    };
    let value = |kind: u16, bytes: &[u8]| of(kind | NESTED, &of(1, bytes));
    let compare = |how: u32, bytes: &[u8]| [number(1, REGISTER), number(2, how), value(3, bytes)];
    for part in &rule.0 {
        let (key, wanted) = match part {
            Match::State(states) => {
                step(b"ct\0", &[number(1, REGISTER), number(2, 0)]);
                let mask = value(4, &states.to_ne_bytes());
                step(b"bitwise\0", &[number(1, REGISTER), number(2, REGISTER), number(3, 4), mask, value(5, &[0; 4])]);
                step(b"cmp\0", &compare(1, &[0; 4]));
                continue;
            }
            Match::Header(at, bytes) => {
                let length = bytes.len() as u32;
                step(b"payload\0", &[number(1, REGISTER), number(2, 2), number(3, *at), number(4, length)]);
                step(b"cmp\0", &compare(0, bytes));
                continue;
            }
            Match::TcpBegins => {
                // The flag SYN, 13 bytes into the head.
                step(b"payload\0", &[number(1, REGISTER), number(2, 2), number(3, 13), number(4, 1)]);
                let mask = value(4, &[2]);
                step(b"bitwise\0", &[number(1, REGISTER), number(2, REGISTER), number(3, 1), mask, value(5, &[0])]);
                step(b"cmp\0", &compare(1, &[0]));
                continue;
            }
            // One byte at 7 of the head of IPv6, and the first half of 16 at 8.
            Match::FromTheLink => {
                step(b"payload\0", &[number(1, REGISTER), number(2, 1), number(3, 7), number(4, 1)]);
                step(b"cmp\0", &compare(0, &[255]));
                continue;
            }
            Match::Sender(address, length) | Match::Dest(address, length) => {
                let is_dest = matches!(part, Match::Dest(..));
                let (at, bytes) = match address {
                    IpAddr::V4(address) => (if is_dest { 16 } else { 12 }, address.octets().to_vec()),
                    IpAddr::V6(address) => (if is_dest { 24 } else { 8 }, address.octets().to_vec()),
                };
                let full = if address.is_ipv4() { 32 } else { 128 };
                let size = bytes.len() as u32;
                step(b"payload\0", &[number(1, REGISTER), number(2, 1), number(3, at), number(4, size)]);
                if *length >= full {
                    step(b"cmp\0", &compare(0, &bytes));
                } else {
                    let mask = (0..bytes.len())
                        .map(|index| {
                            let bits = usize::from(*length).saturating_sub(8 * index).min(8);
                            !(0xffu16 >> bits) as u8
                        })
                        .collect::<Vec<_>>();
                    let wanted = bytes.iter().zip(&mask).map(|(byte, mask)| byte & mask).collect::<Vec<_>>();
                    let (mask, flip) = (value(4, &mask), value(5, &vec![0; bytes.len()]));
                    step(b"bitwise\0", &[number(1, REGISTER), number(2, REGISTER), number(3, size), mask, flip]);
                    step(b"cmp\0", &compare(0, &wanted));
                }
                continue;
            }
            Match::SourcePort(lo, hi) | Match::DestPort(lo, hi) => {
                let at = if matches!(part, Match::DestPort(..)) { 2 } else { 0 };
                step(b"payload\0", &[number(1, REGISTER), number(2, 2), number(3, at), number(4, 2)]);
                if lo == hi {
                    step(b"cmp\0", &compare(0, &lo.to_be_bytes()));
                } else {
                    // NFT_CMP_GTE = 5, NFT_CMP_LTE = 3.
                    step(b"cmp\0", &compare(5, &lo.to_be_bytes()));
                    step(b"cmp\0", &compare(3, &hi.to_be_bytes()));
                }
                continue;
            }
            Match::NotFrom(network) => {
                step(b"payload\0", &[number(1, REGISTER), number(2, 1), number(3, 8), number(4, 8)]);
                step(b"cmp\0", &compare(1, &network.octets()[..8]));
                continue;
            }
            Match::From(name) => (6, port(name)),
            Match::To(name) => (7, port(name)),
            Match::Ipv4 => (15, vec![2]),
            Match::Ipv6 => (15, vec![10]),
            Match::Protocol(protocol) => (16, vec![*protocol]),
        };
        step(b"meta\0", &[number(1, REGISTER), number(2, key)]);
        step(b"cmp\0", &compare(0, &wanted));
    }
    match rule.1 {
        Then::Accept | Then::Drop => {
            let verdict = of(2 | NESTED, &of(2 | NESTED, &number(1, (rule.1 == Then::Accept).into())));
            step(b"immediate\0", &[number(1, VERDICT), verdict]);
        }
        // Nobody is there, because the sender is against the rules, which is 5 of ICMPv6.
        Then::WrongSender => step(b"reject\0", &[number(1, 0), of(2, &[5])]),
        Then::Masquerade => step(b"masq\0", &[]),
        Then::Dnat(ip, port) => {
            step(b"immediate\0", &[number(1, REGISTER), value(2, &ip.octets())]);
            // NFTA_NAT_TYPE=1 (DNAT=1), NFTA_NAT_FAMILY=2 (AF_INET=2), NFTA_NAT_REG_ADDR_MIN=3.
            let mut nat = vec![number(1, 1), number(2, 2), number(3, REGISTER)];
            if let Some(port) = port {
                step(b"immediate\0", &[number(1, REGISTER_2), value(2, &port.to_be_bytes())]);
                // NFTA_NAT_REG_PROTO_MIN=5.
                nat.push(number(5, REGISTER_2));
            }
            step(b"nat\0", &nat);
        }
        Then::Unaddressed => {
            step(b"immediate\0", &[number(1, REGISTER), value(2, &[0; 4])]);
            // Four bytes at 12 of the IP header. Its sum is at 10, and the one of UDP counts them too.
            let (place, sum) =
                ([number(2, 1), number(3, 12), number(4, 4)], [number(6, 1), number(7, 10), number(8, 1)]);
            step(b"payload\0", &[place.concat(), number(5, REGISTER), sum.concat()]);
        }
        Then::Fit => {
            // What the way there has room for, without the heads. Then option 2 of TCP, whose value is
            // 2 bytes after its beginning and 2 long. The kernel only ever makes it smaller.
            step(b"rt\0", &[number(1, REGISTER), number(2, 3)]);
            step(
                b"byteorder\0",
                &[1, 1, 1, 2, 2].iter().zip(1..).map(|(value, kind)| number(kind, *value)).collect::<Vec<_>>(),
            );
            let option = [of(2, &[2]), number(3, 2), number(4, 2), number(6, 1), number(7, REGISTER)];
            step(b"exthdr\0", &option);
        }
        Then::Shorten => step(b"flow_offload\0", &[of(1, FLOWS)]),
    }
    out
}

fn of(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    attribute(&mut out, kind, value);
    out
}

/// Numbers in these messages have the largest byte first, whatever the processor.
fn number(kind: u16, value: u32) -> Vec<u8> {
    of(kind, &value.to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_net::attributes;

    fn flowtable_flags(bytes: &[u8]) -> Option<u32> {
        let mut at = 0;
        while at + 16 <= bytes.len() {
            let len = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            let kind = u16::from_ne_bytes(bytes[at + 4..at + 6].try_into().unwrap());
            if kind == (SUBSYSTEM << 8 | NEW_FLOW_TABLE) {
                let body = &bytes[at + 20..at + len];
                return attributes(body)
                    .into_iter()
                    .find(|(t, _)| *t == FLOWTABLE_FLAGS)
                    .map(|(_, v)| u32::from_be_bytes(v.try_into().unwrap()));
            }
            at += (len + 3) & !3;
        }
        None
    }

    #[test]
    fn flowtable_hw_offload_flag_encoding() {
        let ports = vec!["eth0".to_string(), "eth1".to_string()];
        let (hw, _) = batch(&ports, &[], true);
        let (sw, _) = batch(&ports, &[], false);
        assert_eq!(flowtable_flags(&hw), Some(HW_OFFLOAD));
        assert_eq!(flowtable_flags(&sw), None);
    }

    #[test]
    fn hw_offload_unsupported_errors() {
        assert!(is_hw_offload_unsupported(&io::Error::from_raw_os_error(95)));
        assert!(is_hw_offload_unsupported(&io::Error::from_raw_os_error(22)));
        assert!(is_hw_offload_unsupported(&io::Error::new(io::ErrorKind::Unsupported, "no")));
        assert!(!is_hw_offload_unsupported(&io::Error::from_raw_os_error(1)));
        assert!(!is_hw_offload_unsupported(&io::Error::from_raw_os_error(2)));
    }
}
