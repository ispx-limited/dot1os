//! Hands the kernel a set of rules (nftables, over netlink). The whole set takes
//! effect at once, or none of it does.

use dot1os_net::attribute;
use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, netlink, recv, sendto, socket};
use std::io;

const TABLE: &[u8] = b"dot1os\0";
const FLOWS: &[u8] = b"flows\0";
/// IPv4 and IPv6 in one table.
const INET: u8 = 1;
const NEW_TABLE: u16 = 0;
const DELETE_TABLE: u16 = 2;
const NEW_CHAIN: u16 = 3;
const NEW_RULE: u16 = 6;
const NEW_FLOW_TABLE: u16 = 22;
const SUBSYSTEM: u16 = 10;
const BEGIN: u16 = 16;
const END: u16 = 17;
const REQUEST: u16 = 1;
const ANSWERED: u16 = 4;
const CREATE: u16 = 0x400;
const APPEND: u16 = 0x800;
const NESTED: u16 = 0x8000;
const VERDICT: u32 = 0;
const REGISTER: u32 = 1;

pub const ESTABLISHED: u32 = 2;
pub const RELATED: u32 = 4;
pub const NEW: u32 = 8;

/// Where in the kernel a chain looks at packets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hook {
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
    /// The number of the protocol above IP.
    Protocol(u8),
    /// These bytes, this far into the header of that protocol.
    Header(u32, Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then {
    Accept,
    Drop,
    /// Send it on with the address of the port it leaves by.
    Masquerade,
    /// Say that the sender has no address, and go on to the next rule.
    Unaddressed,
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

/// Puts these in the place of whatever this program put there before. `short` names
/// the ports that have a short way between them. They must exist, and connections that
/// took it are looked at by the new rules.
pub fn replace(short: &[String], chains: &[Chain]) -> io::Result<()> {
    let socket = socket(AddressFamily::NETLINK, SocketType::RAW, Some(netlink::NETFILTER))?;
    let (batch, count) = batch(short, chains);
    sendto(&socket, &batch, SendFlags::empty(), &netlink::SocketAddrNetlink::new(0, 0))?;
    // The answers are all there by now: one for each message, 0 when it was right.
    let mut good = 0;
    let mut buffer = [0; 8192];
    loop {
        let length = match recv(&socket, &mut buffer, RecvFlags::DONTWAIT) {
            Ok((length, _)) => length,
            Err(Errno::AGAIN) => break,
            Err(error) => return Err(error.into()),
        };
        let mut rest = &buffer[..length];
        while let Some(size) = rest.get(..4).and_then(|size| size.try_into().ok()).map(u32::from_ne_bytes) {
            let Some(message) = rest.get(..size as usize).filter(|message| message.len() >= 20) else { break };
            match i32::from_ne_bytes([message[16], message[17], message[18], message[19]]) {
                0 => good += 1,
                code => return Err(io::Error::from_raw_os_error(-code)),
            }
            rest = rest.get(message.len().next_multiple_of(4)..).unwrap_or_default();
        }
    }
    if good == count { Ok(()) } else { Err(io::Error::other("the kernel did not answer for every rule")) }
}

/// The messages, and how many of them are answered.
fn batch(short: &[String], chains: &[Chain]) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut count = 0;
    let marker = (SUBSYSTEM).to_be_bytes();
    message(&mut out, BEGIN, REQUEST, [0, 0, marker[0], marker[1]], &[]);
    let mut say = |kind: u16, flags: u16, body: &[u8]| {
        message(&mut out, SUBSYSTEM << 8 | kind, REQUEST | ANSWERED | flags, [INET, 0, 0, 0], body);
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
        say(NEW_FLOW_TABLE, CREATE, &[&table[..], &of(2, FLOWS), &of(3 | NESTED, &place)].concat());
    }
    for chain in chains {
        let name = [b'0' + chain.hook as u8, 0];
        let nat = chain.hook == Hook::Leaving;
        // Before connections are known is -300, and NAT is at 100. The kernel has these numbers.
        let (order, open) = match chain.hook {
            Hook::Own => (-300i32, true),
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
    message(&mut out, END, REQUEST, [0, 0, marker[0], marker[1]], &[]);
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
            Match::From(name) => (6, port(name)),
            Match::To(name) => (7, port(name)),
            Match::Ipv4 => (15, vec![2]),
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
        Then::Masquerade => step(b"masq\0", &[]),
        Then::Unaddressed => {
            step(b"immediate\0", &[number(1, REGISTER), value(2, &[0; 4])]);
            // Four bytes at 12 of the IP header. Its sum is at 10, and the one of UDP counts them too.
            let (place, sum) =
                ([number(2, 1), number(3, 12), number(4, 4)], [number(6, 1), number(7, 10), number(8, 1)]);
            step(b"payload\0", &[place.concat(), number(5, REGISTER), sum.concat()]);
        }
        Then::Shorten => step(b"flow_offload\0", &[of(1, FLOWS)]),
    }
    out
}

fn message(out: &mut Vec<u8>, kind: u16, flags: u16, head: [u8; 4], body: &[u8]) {
    out.extend((20 + body.len() as u32).to_ne_bytes());
    out.extend(kind.to_ne_bytes());
    out.extend(flags.to_ne_bytes());
    out.extend([0; 8]);
    out.extend(head);
    out.extend(body);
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
