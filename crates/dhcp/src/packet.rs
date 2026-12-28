//! DHCP messages (RFC 2131), as far as a gateway needs them.

use crate::server::Way;
use std::net::Ipv4Addr;

const COOKIE: [u8; 4] = [99, 130, 83, 99];
const OPTIONS: usize = 240;

pub const DISCOVER: u8 = 1;
pub const OFFER: u8 = 2;
pub const REQUEST: u8 = 3;
pub const DECLINE: u8 = 4;
pub const ACK: u8 = 5;
pub const NAK: u8 = 6;
pub const RELEASE: u8 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub kind: u8,
    pub address: Ipv4Addr,
    pub server: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub router: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub seconds: u32,
}

/// A message to the servers. `holding` is the address in use, when there is
/// one. `asking` is the address wanted and the server that offered it.
pub fn write(
    kind: u8,
    id: u32,
    mac: [u8; 6],
    holding: Option<Ipv4Addr>,
    asking: Option<(Ipv4Addr, Ipv4Addr)>,
) -> Vec<u8> {
    let mut out = vec![0; OPTIONS];
    // A request, by Ethernet, with addresses of six bytes.
    out[..3].copy_from_slice(&[1, 1, 6]);
    out[4..8].copy_from_slice(&id.to_be_bytes());
    match holding {
        Some(address) => out[12..16].copy_from_slice(&address.octets()),
        // Without an address we can only hear a broadcast.
        None => out[10] = 0x80,
    }
    out[28..34].copy_from_slice(&mac);
    out[236..240].copy_from_slice(&COOKIE);
    out.extend([53, 1, kind]);
    if let Some((address, server)) = asking {
        out.extend([50, 4]);
        out.extend(address.octets());
        out.extend([54, 4]);
        out.extend(server.octets());
    }
    // The mask, the router, the DNS servers and how long.
    out.extend([55, 4, 1, 3, 6, 51]);
    out.push(255);
    out.resize(out.len().max(300), 0);
    out
}

/// Reads an answer to message `id`. Anything else is `None`.
pub fn read(bytes: &[u8], id: u32, mac: [u8; 6]) -> Option<Reply> {
    if bytes.first() != Some(&2) || bytes.get(4..8)? != id.to_be_bytes() || bytes.get(28..34)? != mac {
        return None;
    }
    if bytes.get(236..OPTIONS)? != COOKIE {
        return None;
    }
    let mut reply = Reply {
        kind: 0,
        address: address(bytes.get(16..20)?)?,
        server: Ipv4Addr::UNSPECIFIED,
        mask: Ipv4Addr::UNSPECIFIED,
        router: None,
        dns: Vec::new(),
        seconds: 0,
    };
    options(bytes.get(OPTIONS..)?, |code, value| {
        match code {
            53 => reply.kind = *value.first()?,
            54 => reply.server = address(value)?,
            1 => reply.mask = address(value)?,
            3 => reply.router = value.get(..4).and_then(address),
            6 => reply.dns = value.chunks(4).filter_map(address).take(4).collect(),
            51 => reply.seconds = u32::from_be_bytes(value.try_into().ok()?),
            _ => {}
        }
        Some(())
    })?;
    let mask = u32::from(reply.mask);
    let whole = mask.leading_ones() + mask.trailing_zeros() == 32;
    let usable = |address: Ipv4Addr| {
        !address.is_unspecified() && !address.is_multicast() && !address.is_broadcast() && !address.is_loopback()
    };
    let complete = reply.kind == NAK || (usable(reply.address) && whole && mask != 0 && reply.seconds > 0);
    complete.then_some(reply)
}

/// What a client says to a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub kind: u8,
    pub id: u32,
    pub broadcast: bool,
    /// The address it uses now.
    pub holding: Ipv4Addr,
    pub mac: [u8; 6],
    /// Who it is: the name it gave itself, or its MAC address.
    pub client: Vec<u8>,
    /// It gave itself that name, and must be told it again (RFC 6842).
    pub named: bool,
    pub wanted: Option<Ipv4Addr>,
    pub server: Option<Ipv4Addr>,
}

/// What a server says back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub kind: u8,
    pub address: Ipv4Addr,
    pub server: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub seconds: u32,
    /// The way to the rest of the world. `None` while there is none.
    pub online: Option<Way>,
}

/// Reads what a client on this network says. Anything else is `None`, and so is
/// what a relay passes on.
pub fn read_request(bytes: &[u8]) -> Option<Request> {
    if bytes.get(..3)? != [1, 1, 6] || bytes.get(24..28)? != [0; 4] || bytes.get(236..OPTIONS)? != COOKIE {
        return None;
    }
    let mac = bytes.get(28..34)?.try_into().ok()?;
    let mut request = Request {
        kind: 0,
        id: u32::from_be_bytes(bytes.get(4..8)?.try_into().ok()?),
        broadcast: bytes[10] & 0x80 != 0,
        holding: address(bytes.get(12..16)?)?,
        mac,
        client: mac.to_vec(),
        named: false,
        wanted: None,
        server: None,
    };
    options(bytes.get(OPTIONS..)?, |code, value| {
        match code {
            53 => request.kind = *value.first()?,
            50 => request.wanted = Some(address(value)?),
            54 => request.server = Some(address(value)?),
            61 if !value.is_empty() => (request.client, request.named) = (value.to_vec(), true),
            _ => {}
        }
        Some(())
    })?;
    Some(request)
}

pub fn write_answer(request: &Request, answer: &Answer) -> Vec<u8> {
    let mut out = vec![0; OPTIONS];
    out[..3].copy_from_slice(&[2, 1, 6]);
    out[4..8].copy_from_slice(&request.id.to_be_bytes());
    out[10] = if request.broadcast { 0x80 } else { 0 };
    out[16..20].copy_from_slice(&answer.address.octets());
    out[28..34].copy_from_slice(&request.mac);
    out[236..240].copy_from_slice(&COOKIE);
    out.extend([53, 1, answer.kind, 54, 4]);
    out.extend(answer.server.octets());
    if answer.kind != NAK {
        out.extend([51, 4]);
        out.extend(answer.seconds.to_be_bytes());
        out.extend([1, 4]);
        out.extend(answer.mask.octets());
        if let Some(way) = &answer.online {
            for (code, addresses) in [(3, &way.routers), (6, &way.dns)] {
                if !addresses.is_empty() {
                    out.extend([code, 4 * addresses.len() as u8]);
                    out.extend(addresses.iter().flat_map(Ipv4Addr::octets));
                }
            }
        }
    }
    if request.named {
        out.extend([61, request.client.len() as u8]);
        out.extend(&request.client);
    }
    out.push(255);
    out.resize(out.len().max(300), 0);
    out
}

fn address(bytes: &[u8]) -> Option<Ipv4Addr> {
    <[u8; 4]>::try_from(bytes).ok().map(Ipv4Addr::from)
}

/// Hands each option to `each`. `None` if one is cut short, or if `each` says so.
fn options<'a>(mut rest: &'a [u8], mut each: impl FnMut(u8, &'a [u8]) -> Option<()>) -> Option<()> {
    while let [code, after @ ..] = rest {
        match code {
            0 => rest = after,
            255 => break,
            _ => {
                let (length, after) = after.split_first()?;
                let value = after.get(..usize::from(*length))?;
                rest = &after[value.len()..];
                each(*code, value)?;
            }
        }
    }
    Some(())
}

/// Says what `read_request` reads, for tests of the server.
#[cfg(any(test, fuzzing))]
pub fn write_request(request: &Request) -> Vec<u8> {
    let asking = request.wanted.zip(request.server);
    write(request.kind, request.id, request.mac, None, asking)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const MAC: [u8; 6] = [2, 0xd1, 5, 0, 0, 1];

    /// An answer as a server sends it.
    pub fn answer(kind: u8, id: u32, last: u8, seconds: u32) -> Vec<u8> {
        let mut out = vec![0; OPTIONS];
        out[0] = 2;
        out[4..8].copy_from_slice(&id.to_be_bytes());
        out[16..20].copy_from_slice(&[192, 0, 2, last]);
        out[28..34].copy_from_slice(&MAC);
        out[236..240].copy_from_slice(&COOKIE);
        out.extend([53, 1, kind, 54, 4, 192, 0, 2, 1, 1, 4, 255, 255, 255, 0, 3, 4, 192, 0, 2, 1]);
        out.extend([6, 8, 192, 0, 2, 2, 192, 0, 2, 3, 51, 4]);
        out.extend(seconds.to_be_bytes());
        out.push(255);
        out
    }

    #[test]
    fn an_offer_is_read() {
        let reply = read(&answer(OFFER, 7, 9, 3600), 7, MAC).unwrap();
        assert_eq!((reply.kind, reply.address, reply.seconds), (OFFER, Ipv4Addr::new(192, 0, 2, 9), 3600));
        assert_eq!((reply.mask, reply.router), (Ipv4Addr::new(255, 255, 255, 0), Some(Ipv4Addr::new(192, 0, 2, 1))));
        assert_eq!(reply.dns, [Ipv4Addr::new(192, 0, 2, 2), Ipv4Addr::new(192, 0, 2, 3)]);
    }

    #[test]
    fn what_is_not_for_us_or_makes_no_sense_is_dropped() {
        assert_eq!(read(&answer(OFFER, 7, 9, 3600), 8, MAC), None, "another conversation");
        assert_eq!(read(&answer(OFFER, 7, 9, 3600), 7, [0; 6]), None, "another client");
        assert_eq!(read(&answer(OFFER, 7, 9, 0), 7, MAC), None, "a lease for no time");
        let mut bad = answer(OFFER, 7, 9, 3600);
        bad[16..20].copy_from_slice(&[255; 4]);
        assert_eq!(read(&bad, 7, MAC), None, "an address nobody can have");
    }

    const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);

    #[test]
    fn our_client_and_our_server_understand_each_other() {
        let (nine, one) = (Ipv4Addr::new(192, 0, 2, 9), Ipv4Addr::new(192, 0, 2, 1));
        let request = read_request(&write(REQUEST, 7, MAC, None, Some((nine, one)))).unwrap();
        assert_eq!((request.kind, request.wanted, request.server), (REQUEST, Some(nine), Some(one)));
        assert!(request.broadcast && request.client == MAC);
        let answer = Answer { kind: ACK, address: nine, server: one, mask: MASK, seconds: 60, online: None };
        let reply = read(&write_answer(&request, &answer), 7, MAC).unwrap();
        assert_eq!((reply.kind, reply.address, reply.server, reply.seconds), (ACK, nine, one, 60));
        assert_eq!((reply.mask, reply.router, reply.dns.len()), (MASK, None, 0), "not a router yet");
        let answer = Answer { online: Some(Way { routers: vec![one], dns: vec![nine, one] }), ..answer };
        let reply = read(&write_answer(&request, &answer), 7, MAC).unwrap();
        assert_eq!((reply.router, reply.dns), (Some(one), vec![nine, one]));
    }

    #[test]
    fn a_client_that_names_itself_is_told_its_name() {
        let mut bytes = write(DISCOVER, 7, MAC, None, None);
        bytes.truncate(OPTIONS + 3);
        bytes.extend([61, 3, 9, 8, 7, 255]);
        let request = read_request(&bytes).unwrap();
        assert_eq!(request.client, [9, 8, 7]);
        let answer = Answer { kind: OFFER, address: MASK, server: MASK, mask: MASK, seconds: 1, online: None };
        assert!(write_answer(&request, &answer).windows(5).any(|part| part == [61, 3, 9, 8, 7]));
        bytes[24] = 10;
        assert_eq!(read_request(&bytes), None, "a relay");
    }

    #[test]
    fn any_bytes_are_safe_to_read() {
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as usize
        };
        for _ in 0..100_000 {
            let mut bytes = answer(ACK, 7, 9, 60);
            for _ in 0..3 {
                let at = OPTIONS + next() % (bytes.len() - OPTIONS);
                bytes[at] = next() as u8;
            }
            bytes.truncate(next() % (bytes.len() + 1));
            let _ = read(&bytes, 7, MAC);
            // The same as a client would send it.
            if let Some(kind) = bytes.first_mut() {
                *kind = 1;
            }
            if let Some(ethernet) = bytes.get_mut(1..3) {
                ethernet.copy_from_slice(&[1, 6]);
            }
            if let Some(request) = read_request(&bytes) {
                let answer = Answer {
                    kind: ACK,
                    address: MASK,
                    server: MASK,
                    mask: MASK,
                    seconds: 1,
                    online: Some(Way { routers: vec![MASK; 4], dns: vec![MASK; 4] }),
                };
                assert!(write_answer(&request, &answer).len() <= 548, "the most a client must take");
            }
        }
    }
}
