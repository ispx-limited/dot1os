//! Minimal RFC 5389 STUN Binding client (`XOR-MAPPED-ADDRESS` and `MAPPED-ADDRESS`).

use openssl::rand::rand_bytes;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const MAGIC_COOKIE: u32 = 0x2112_a442;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Encodes a 20-byte RFC 5389 STUN Binding Request.
pub fn encode_binding_request(tx_id: &[u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(tx_id);
    pkt
}

/// Parses an RFC 5389 STUN Binding Success Response, preferring `XOR-MAPPED-ADDRESS`.
pub fn parse_binding_response(packet: &[u8], expected_tx_id: &[u8; 12]) -> Result<SocketAddr, &'static str> {
    if packet.len() < 20 {
        return Err("truncated STUN header");
    }
    let msg_type = u16::from_be_bytes([packet[0], packet[1]]);
    let msg_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let cookie = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    if msg_type != BINDING_SUCCESS {
        return Err("unexpected STUN message type");
    }
    if cookie != MAGIC_COOKIE {
        return Err("invalid STUN magic cookie");
    }
    if &packet[8..20] != expected_tx_id {
        return Err("STUN transaction ID mismatch");
    }
    let end = 20usize.checked_add(msg_len).ok_or("STUN length overflow")?;
    if end > packet.len() {
        return Err("truncated STUN attributes");
    }

    let mut pos = 20usize;
    let mut mapped_fallback = None;
    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let attr_len = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]) as usize;
        pos += 4;
        let val_end = pos.checked_add(attr_len).ok_or("STUN attr overflow")?;
        if val_end > end {
            return Err("truncated STUN attribute value");
        }
        let val = &packet[pos..val_end];
        if attr_type == ATTR_XOR_MAPPED_ADDRESS
            && let Some(addr) = parse_addr_attr(val, true, expected_tx_id)
        {
            return Ok(addr);
        }
        if attr_type == ATTR_MAPPED_ADDRESS && mapped_fallback.is_none() {
            mapped_fallback = parse_addr_attr(val, false, expected_tx_id);
        }
        // Attributes are padded to 4-byte boundaries.
        let pad = (4 - (attr_len % 4)) % 4;
        pos = val_end.saturating_add(pad);
    }

    mapped_fallback.ok_or("no mapped address in STUN response")
}

fn parse_addr_attr(val: &[u8], xor: bool, tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if val.len() < 4 {
        return None;
    }
    let family = val[1];
    let raw_port = u16::from_be_bytes([val[2], val[3]]);
    let port = if xor { raw_port ^ ((MAGIC_COOKIE >> 16) as u16) } else { raw_port };
    match family {
        0x01 if val.len() >= 8 => {
            let mut ip = [val[4], val[5], val[6], val[7]];
            if xor {
                let c = MAGIC_COOKIE.to_be_bytes();
                for i in 0..4 {
                    ip[i] ^= c[i];
                }
            }
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port))
        }
        0x02 if val.len() >= 20 => {
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&val[4..20]);
            if xor {
                let c = MAGIC_COOKIE.to_be_bytes();
                for i in 0..4 {
                    ip[i] ^= c[i];
                }
                for i in 0..12 {
                    ip[4 + i] ^= tx_id[i];
                }
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port))
        }
        _ => None,
    }
}

/// Discovers the NAT-mapped external address using the client's bound UDP socket.
pub fn discover_mapped_addr(sock: &UdpSocket, stun_server: SocketAddr, timeout: Duration) -> Option<SocketAddr> {
    let mut tx_id = [0u8; 12];
    let _ = rand_bytes(&mut tx_id);
    let req = encode_binding_request(&tx_id);
    let prev_timeout = sock.read_timeout().ok().flatten();
    let _ = sock.set_read_timeout(Some(timeout));
    let res = if sock.send_to(&req, stun_server).is_ok() {
        let mut buf = [0u8; 512];
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => parse_binding_response(&buf[..n], &tx_id).ok(),
            Err(_) => None,
        }
    } else {
        None
    };
    let _ = sock.set_read_timeout(prev_timeout);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn xor_mapped_resp(tx_id: &[u8; 12], addr: SocketAddr) -> Vec<u8> {
        let mut attr = Vec::new();
        match addr {
            SocketAddr::V4(v4) => {
                attr.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
                attr.extend_from_slice(&8u16.to_be_bytes());
                attr.push(0);
                attr.push(0x01);
                attr.extend_from_slice(&(v4.port() ^ ((MAGIC_COOKIE >> 16) as u16)).to_be_bytes());
                let c = MAGIC_COOKIE.to_be_bytes();
                let o = v4.ip().octets();
                for i in 0..4 {
                    attr.push(o[i] ^ c[i]);
                }
            }
            SocketAddr::V6(v6) => {
                attr.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
                attr.extend_from_slice(&20u16.to_be_bytes());
                attr.push(0);
                attr.push(0x02);
                attr.extend_from_slice(&(v6.port() ^ ((MAGIC_COOKIE >> 16) as u16)).to_be_bytes());
                let c = MAGIC_COOKIE.to_be_bytes();
                let o = v6.ip().octets();
                for i in 0..4 {
                    attr.push(o[i] ^ c[i]);
                }
                for i in 0..12 {
                    attr.push(o[4 + i] ^ tx_id[i]);
                }
            }
        }
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
        pkt.extend_from_slice(&(attr.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        pkt.extend_from_slice(tx_id);
        pkt.extend_from_slice(&attr);
        pkt
    }

    #[test]
    fn parses_xor_mapped_v4_and_v6_and_rejects_bad_cookie_or_txid() {
        let tx = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let v4: SocketAddr = "198.51.100.42:54321".parse().unwrap();
        assert_eq!(parse_binding_response(&xor_mapped_resp(&tx, v4), &tx), Ok(v4));

        let v6: SocketAddr = "[2001:db8::42]:50600".parse().unwrap();
        assert_eq!(parse_binding_response(&xor_mapped_resp(&tx, v6), &tx), Ok(v6));

        let mut bad = xor_mapped_resp(&tx, v4);
        bad[4] ^= 0xff;
        assert!(parse_binding_response(&bad, &tx).is_err());

        let wrong_tx = [0u8; 12];
        assert!(parse_binding_response(&xor_mapped_resp(&tx, v4), &wrong_tx).is_err());
    }

    #[test]
    fn discover_mapped_addr_round_trips_over_loopback_udp() {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let srv_addr = srv.local_addr().unwrap();
        let want: SocketAddr = "203.0.113.77:60001".parse().unwrap();
        let t = thread::spawn(move || {
            let mut buf = [0u8; 128];
            let (n, peer) = srv.recv_from(&mut buf).unwrap();
            assert_eq!(n, 20);
            let mut tx = [0u8; 12];
            tx.copy_from_slice(&buf[8..20]);
            srv.send_to(&xor_mapped_resp(&tx, want), peer).unwrap();
        });
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let got = discover_mapped_addr(&client, srv_addr, Duration::from_secs(1));
        t.join().unwrap();
        assert_eq!(got, Some(want));
    }
}
