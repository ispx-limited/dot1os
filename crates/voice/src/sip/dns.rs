//! Minimal RFC 1035 / RFC 2782 DNS SRV query builder, parser, and UDP resolver.

use crate::objects::Transport;
use openssl::rand::rand_bytes;
use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;
const TYPE_SRV: u16 = 33;
const CLASS_IN: u16 = 1;
const MAX_DNS_BYTES: usize = 4096;
const MAX_POINTER_JUMPS: usize = 16;

/// Parsed RFC 2782 DNS SRV record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    pub target: String,
}

/// Formats the RFC 3263 / RFC 2782 SRV query name for `domain` and `transport`.
pub fn srv_qname(domain: &str, transport: Transport) -> String {
    let trimmed = domain.trim().trim_end_matches('.');
    let prefix = match transport {
        Transport::UDP => "_sip._udp",
        Transport::TCP => "_sip._tcp",
        Transport::TLS => "_sips._tcp",
    };
    format!("{prefix}.{trimmed}")
}

/// Encodes a single-question RFC 1035 DNS query packet for `qtype`.
pub fn encode_query(id: u16, qname: &str, qtype: u16) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&id.to_be_bytes());
    // RD = 1 (recursion desired)
    out.extend_from_slice(&0x0100u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    encode_qname(&mut out, qname)?;
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&CLASS_IN.to_be_bytes());
    Ok(out)
}

/// Encodes a single-question RFC 1035 DNS SRV query packet.
pub fn encode_srv_query(id: u16, qname: &str) -> Result<Vec<u8>, &'static str> {
    encode_query(id, qname, TYPE_SRV)
}

/// Parses A and AAAA address answers from an RFC 1035 DNS response packet.
pub fn parse_addr_response(packet: &[u8], expected_id: u16) -> Result<Vec<std::net::IpAddr>, &'static str> {
    if packet.len() < 12 || packet.len() > MAX_DNS_BYTES {
        return Err("DNS packet size out of bounds");
    }
    if u16::from_be_bytes([packet[0], packet[1]]) != expected_id {
        return Err("DNS transaction ID mismatch");
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) == 0 {
        return Err("not a DNS response");
    }
    if (flags & 0x000f) != 0 {
        return Ok(Vec::new());
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let mut pos = 12usize;
    for _ in 0..qdcount {
        let (_, next) = read_name(packet, pos)?;
        pos = next.checked_add(4).ok_or("DNS question overflow")?;
        if pos > packet.len() {
            return Err("truncated DNS question");
        }
    }
    let mut addrs = Vec::new();
    for _ in 0..ancount {
        let (_, next) = read_name(packet, pos)?;
        let hdr_end = next.checked_add(10).ok_or("DNS answer overflow")?;
        if hdr_end > packet.len() {
            return Err("truncated DNS answer header");
        }
        let rtype = u16::from_be_bytes([packet[next], packet[next + 1]]);
        let rclass = u16::from_be_bytes([packet[next + 2], packet[next + 3]]);
        let rdlen = u16::from_be_bytes([packet[next + 8], packet[next + 9]]) as usize;
        let rdata_end = hdr_end.checked_add(rdlen).ok_or("DNS rdata overflow")?;
        if rdata_end > packet.len() {
            return Err("truncated DNS rdata");
        }
        if rclass == CLASS_IN {
            if rtype == TYPE_A && rdlen == 4 {
                let mut o = [0u8; 4];
                o.copy_from_slice(&packet[hdr_end..hdr_end + 4]);
                addrs.push(std::net::IpAddr::V4(o.into()));
            } else if rtype == TYPE_AAAA && rdlen == 16 {
                let mut o = [0u8; 16];
                o.copy_from_slice(&packet[hdr_end..hdr_end + 16]);
                addrs.push(std::net::IpAddr::V6(o.into()));
            }
        }
        pos = rdata_end;
    }
    Ok(addrs)
}

/// Resolves A and AAAA records for `host` directly against `resolvers` over UDP.
pub fn lookup_addrs(host: &str, resolvers: &[SocketAddr], timeout: Duration) -> Vec<std::net::IpAddr> {
    let mut out = Vec::new();
    for qtype in [TYPE_A, TYPE_AAAA] {
        let mut id_bytes = [0u8; 2];
        let _ = rand_bytes(&mut id_bytes);
        let txid = u16::from_be_bytes(id_bytes);
        let Ok(query) = encode_query(txid, host, qtype) else { continue };
        for &resolver in resolvers {
            let bind_addr = if resolver.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
            let Ok(sock) = UdpSocket::bind(bind_addr) else { continue };
            let _ = sock.set_read_timeout(Some(timeout));
            if sock.send_to(&query, resolver).is_err() {
                continue;
            }
            let mut buf = [0u8; 2048];
            let Ok((n, _)) = sock.recv_from(&mut buf) else { continue };
            if let Ok(found) = parse_addr_response(&buf[..n], txid)
                && !found.is_empty()
            {
                for ip in found {
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
                break;
            }
        }
    }
    out
}

fn encode_qname(out: &mut Vec<u8>, name: &str) -> Result<(), &'static str> {
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err("invalid DNS name length");
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("invalid DNS label length");
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Ok(())
}

/// Parses an RFC 1035 DNS response packet and returns sorted SRV records.
///
/// Records are ordered by ascending priority, then descending weight (RFC 2782).
pub fn parse_srv_response(packet: &[u8], expected_id: u16) -> Result<Vec<SrvRecord>, &'static str> {
    if packet.len() < 12 || packet.len() > MAX_DNS_BYTES {
        return Err("DNS packet size out of bounds");
    }
    let id = u16::from_be_bytes([packet[0], packet[1]]);
    if id != expected_id {
        return Err("DNS transaction ID mismatch");
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) == 0 {
        return Err("not a DNS response");
    }
    let rcode = flags & 0x000f;
    if rcode != 0 {
        return Ok(Vec::new());
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;

    let mut pos = 12usize;
    for _ in 0..qdcount {
        let (_, next) = read_name(packet, pos)?;
        pos = next.checked_add(4).ok_or("DNS question overflow")?;
        if pos > packet.len() {
            return Err("truncated DNS question");
        }
    }

    let mut records = Vec::new();
    for _ in 0..ancount {
        let (_, next) = read_name(packet, pos)?;
        let hdr_end = next.checked_add(10).ok_or("DNS answer overflow")?;
        if hdr_end > packet.len() {
            return Err("truncated DNS answer header");
        }
        let rtype = u16::from_be_bytes([packet[next], packet[next + 1]]);
        let rclass = u16::from_be_bytes([packet[next + 2], packet[next + 3]]);
        let rdlen = u16::from_be_bytes([packet[next + 8], packet[next + 9]]) as usize;
        let rdata_start = hdr_end;
        let rdata_end = rdata_start.checked_add(rdlen).ok_or("DNS rdata overflow")?;
        if rdata_end > packet.len() {
            return Err("truncated DNS rdata");
        }
        if rtype == TYPE_SRV && rclass == CLASS_IN && rdlen >= 7 {
            let priority = u16::from_be_bytes([packet[rdata_start], packet[rdata_start + 1]]);
            let weight = u16::from_be_bytes([packet[rdata_start + 2], packet[rdata_start + 3]]);
            let port = u16::from_be_bytes([packet[rdata_start + 4], packet[rdata_start + 5]]);
            let (target, _) = read_name(packet, rdata_start + 6)?;
            if !target.is_empty() && target != "." && port > 0 {
                records.push(SrvRecord { priority, weight, port, target });
            }
        }
        pos = rdata_end;
    }

    records.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| b.weight.cmp(&a.weight)));
    Ok(records)
}

fn read_name(packet: &[u8], start: usize) -> Result<(String, usize), &'static str> {
    let mut pos = start;
    let mut end_pos = None;
    let mut jumps = 0usize;
    let mut labels = Vec::new();

    loop {
        if pos >= packet.len() {
            return Err("truncated DNS name");
        }
        let len = packet[pos] as usize;
        if len == 0 {
            if end_pos.is_none() {
                end_pos = Some(pos + 1);
            }
            break;
        }
        if (len & 0xc0) == 0xc0 {
            if pos + 1 >= packet.len() {
                return Err("truncated DNS pointer");
            }
            let ptr = ((len & 0x3f) << 8) | (packet[pos + 1] as usize);
            if ptr >= packet.len() {
                return Err("DNS pointer out of bounds");
            }
            if end_pos.is_none() {
                end_pos = Some(pos + 2);
            }
            jumps += 1;
            if jumps > MAX_POINTER_JUMPS {
                return Err("DNS compression pointer loop");
            }
            pos = ptr;
            continue;
        }
        if (len & 0xc0) != 0 {
            return Err("invalid DNS label flags");
        }
        pos += 1;
        let label_end = pos.checked_add(len).ok_or("DNS label overflow")?;
        if label_end > packet.len() {
            return Err("truncated DNS label");
        }
        let s = std::str::from_utf8(&packet[pos..label_end]).map_err(|_| "non-UTF8 DNS label")?;
        labels.push(s);
        pos = label_end;
    }

    Ok((labels.join(".").to_ascii_lowercase(), end_pos.unwrap_or(pos)))
}

/// Performs an RFC 2782 UDP SRV lookup against `resolvers` in order.
pub fn lookup_srv(service_name: &str, resolvers: &[SocketAddr], timeout: Duration) -> Vec<SrvRecord> {
    let mut id_bytes = [0u8; 2];
    let _ = rand_bytes(&mut id_bytes);
    let txid = u16::from_be_bytes(id_bytes);
    let Ok(query) = encode_srv_query(txid, service_name) else { return Vec::new() };

    for &resolver in resolvers {
        let bind_addr = if resolver.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let Ok(sock) = UdpSocket::bind(bind_addr) else { continue };
        let _ = sock.set_read_timeout(Some(timeout));
        if sock.send_to(&query, resolver).is_err() {
            continue;
        }
        let mut buf = [0u8; 2048];
        let Ok((n, _)) = sock.recv_from(&mut buf) else { continue };
        if let Ok(records) = parse_srv_response(&buf[..n], txid)
            && !records.is_empty()
        {
            return records;
        }
    }
    Vec::new()
}

/// Reads system DNS servers from `/etc/resolv.conf`.
pub fn resolv_conf_servers() -> Vec<SocketAddr> {
    let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") else { return Vec::new() };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some(rest) = line.strip_prefix("nameserver")
            && let Ok(ip) = rest.trim().parse::<std::net::IpAddr>()
        {
            out.push(SocketAddr::new(ip, 53));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn build_srv_resp(id: u16, qname: &str, entries: &[(u16, u16, u16, &str)]) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&id.to_be_bytes());
        pkt.extend_from_slice(&0x8180u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        encode_qname(&mut pkt, qname).unwrap();
        pkt.extend_from_slice(&TYPE_SRV.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
        for &(prio, weight, port, target) in entries {
            pkt.extend_from_slice(&[0xc0, 0x0c]); // pointer to question name
            pkt.extend_from_slice(&TYPE_SRV.to_be_bytes());
            pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
            pkt.extend_from_slice(&60u32.to_be_bytes());
            let mut rdata = Vec::new();
            rdata.extend_from_slice(&prio.to_be_bytes());
            rdata.extend_from_slice(&weight.to_be_bytes());
            rdata.extend_from_slice(&port.to_be_bytes());
            encode_qname(&mut rdata, target).unwrap();
            pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            pkt.extend_from_slice(&rdata);
        }
        pkt
    }

    #[test]
    fn parses_compressed_srv_and_sorts_by_priority_then_weight() {
        let q = srv_qname("voice.example", Transport::UDP);
        assert_eq!(q, "_sip._udp.voice.example");
        assert_eq!(srv_qname("voice.example", Transport::TLS), "_sips._tcp.voice.example");

        let pkt = build_srv_resp(
            0x1234,
            &q,
            &[(20, 10, 5060, "b.voice.example"), (10, 5, 5060, "a1.voice.example"), (10, 50, 5061, "a2.voice.example")],
        );
        let recs = parse_srv_response(&pkt, 0x1234).unwrap();
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[0], SrvRecord { priority: 10, weight: 50, port: 5061, target: "a2.voice.example".into() });
        assert_eq!(recs[1], SrvRecord { priority: 10, weight: 5, port: 5060, target: "a1.voice.example".into() });
        assert_eq!(recs[2], SrvRecord { priority: 20, weight: 10, port: 5060, target: "b.voice.example".into() });
    }

    #[test]
    fn rejects_pointer_loop_and_bad_id() {
        // Self-referencing pointer at offset 12.
        let mut bad = vec![0x00, 0x01, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0];
        bad.extend_from_slice(&[0xc0, 0x0c, 0, 33, 0, 1]);
        assert!(parse_srv_response(&bad, 1).is_err());
        assert!(parse_srv_response(&bad, 2).is_err());
    }

    #[test]
    fn lookup_srv_round_trips_over_loopback_udp() {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let t = thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, peer) = srv.recv_from(&mut buf).unwrap();
            let txid = u16::from_be_bytes([buf[0], buf[1]]);
            let _ = n;
            let resp = build_srv_resp(txid, "_sip._udp.voice.lab", &[(10, 10, 5060, "pbx.voice.lab")]);
            srv.send_to(&resp, peer).unwrap();
        });
        let found = lookup_srv("_sip._udp.voice.lab", &[addr], Duration::from_secs(1));
        t.join().unwrap();
        assert_eq!(found, vec![SrvRecord { priority: 10, weight: 10, port: 5060, target: "pbx.voice.lab".into() }]);
    }
}
