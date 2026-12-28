//! DHCP messages (RFC 2131), as far as a client needs them.

use std::net::Ipv4Addr;

const COOKIE: [u8; 4] = [99, 130, 83, 99];
const OPTIONS: usize = 240;

pub const DISCOVER: u8 = 1;
pub const OFFER: u8 = 2;
pub const REQUEST: u8 = 3;
pub const ACK: u8 = 5;
pub const NAK: u8 = 6;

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
    let address = |bytes: &[u8]| <[u8; 4]>::try_from(bytes).ok().map(Ipv4Addr::from);
    let mut reply = Reply {
        kind: 0,
        address: address(bytes.get(16..20)?)?,
        server: Ipv4Addr::UNSPECIFIED,
        mask: Ipv4Addr::UNSPECIFIED,
        router: None,
        dns: Vec::new(),
        seconds: 0,
    };
    let mut rest = bytes.get(OPTIONS..)?;
    while let [code, after @ ..] = rest {
        match code {
            0 => rest = after,
            255 => break,
            _ => {
                let (length, after) = after.split_first()?;
                let value = after.get(..usize::from(*length))?;
                rest = &after[value.len()..];
                match code {
                    53 => reply.kind = *value.first()?,
                    54 => reply.server = address(value)?,
                    1 => reply.mask = address(value)?,
                    3 => reply.router = value.get(..4).and_then(address),
                    6 => reply.dns = value.chunks(4).filter_map(address).take(4).collect(),
                    51 => reply.seconds = u32::from_be_bytes(value.try_into().ok()?),
                    _ => {}
                }
            }
        }
    }
    let mask = u32::from(reply.mask);
    let whole = mask.leading_ones() + mask.trailing_zeros() == 32;
    let usable = |address: Ipv4Addr| {
        !address.is_unspecified() && !address.is_multicast() && !address.is_broadcast() && !address.is_loopback()
    };
    let complete = reply.kind == NAK || (usable(reply.address) && whole && mask != 0 && reply.seconds > 0);
    complete.then_some(reply)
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
        }
    }
}
