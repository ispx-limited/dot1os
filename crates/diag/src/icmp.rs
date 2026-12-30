//! ICMPv4 and ICMPv6 `IPPing()` and `TraceRoute()` diagnostics.

use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

const ICMP4_ECHO_REPLY: u8 = 0;
const ICMP4_ECHO_REQUEST: u8 = 8;
const ICMP4_TIME_EXCEEDED: u8 = 11;
const ICMP6_TIME_EXCEEDED: u8 = 3;
const ICMP6_ECHO_REQUEST: u8 = 128;
const ICMP6_ECHO_REPLY: u8 = 129;

pub struct PingRequest {
    pub host: String,
    pub protocol: String,
    pub interface: Option<String>,
    pub count: u32,
    pub timeout_ms: u32,
    pub block_size: u32,
    pub dscp: u32,
}

pub struct TraceRequest {
    pub host: String,
    pub protocol: String,
    pub interface: Option<String>,
    pub tries: u32,
    pub timeout_ms: u32,
    pub block_size: u32,
    pub dscp: u32,
    pub max_hops: u32,
}

pub fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let (chunks, rem) = data.as_chunks::<2>();
    for pair in chunks {
        sum += u32::from(u16::from_be_bytes(*pair));
    }
    if let Some(&last) = rem.first() {
        sum += u32::from(u16::from_be_bytes([last, 0]));
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

pub fn build_echo_request(v6: bool, id: u16, seq: u16, payload_len: usize) -> Vec<u8> {
    let mut pkt = vec![0u8; 8 + payload_len];
    pkt[0] = if v6 { ICMP6_ECHO_REQUEST } else { ICMP4_ECHO_REQUEST };
    pkt[1] = 0;
    pkt[4..6].copy_from_slice(&id.to_be_bytes());
    pkt[6..8].copy_from_slice(&seq.to_be_bytes());
    for (i, b) in pkt[8..].iter_mut().enumerate() {
        *b = (i & 0xff) as u8;
    }
    if !v6 {
        let csum = internet_checksum(&pkt);
        pkt[2..4].copy_from_slice(&csum.to_be_bytes());
    }
    pkt
}

#[derive(Debug, PartialEq, Eq)]
pub enum IcmpReply {
    EchoReply { id: u16, seq: u16 },
    TimeExceeded { inner_id: u16, inner_seq: u16 },
}

pub fn parse_icmp_reply(v6: bool, raw_socket: bool, buf: &[u8]) -> Option<IcmpReply> {
    let icmp = if !v6 && raw_socket {
        let ihl = usize::from(buf.first()? & 0x0f) * 4;
        if ihl < 20 || buf.len() < ihl + 8 {
            return None;
        }
        &buf[ihl..]
    } else {
        if buf.len() < 8 {
            return None;
        }
        buf
    };
    let kind = icmp[0];
    if (!v6 && kind == ICMP4_ECHO_REPLY) || (v6 && kind == ICMP6_ECHO_REPLY) {
        let id = u16::from_be_bytes([icmp[4], icmp[5]]);
        let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
        return Some(IcmpReply::EchoReply { id, seq });
    }
    if (!v6 && kind == ICMP4_TIME_EXCEEDED) || (v6 && kind == ICMP6_TIME_EXCEEDED) {
        let inner = icmp.get(8..)?;
        let inner_icmp = if v6 {
            inner.get(40..)?
        } else {
            let ihl = usize::from(inner.first()? & 0x0f) * 4;
            if ihl < 20 {
                return None;
            }
            inner.get(ihl..)?
        };
        if inner_icmp.len() < 8 {
            return None;
        }
        let expected_req = if v6 { ICMP6_ECHO_REQUEST } else { ICMP4_ECHO_REQUEST };
        if inner_icmp[0] != expected_req {
            return None;
        }
        let inner_id = u16::from_be_bytes([inner_icmp[4], inner_icmp[5]]);
        let inner_seq = u16::from_be_bytes([inner_icmp[6], inner_icmp[7]]);
        return Some(IcmpReply::TimeExceeded { inner_id, inner_seq });
    }
    None
}

pub fn resolve_ip(host: &str, protocol: &str) -> Result<IpAddr, String> {
    let want_v4 = matches!(protocol, "" | "Any" | "IPv4");
    let want_v6 = matches!(protocol, "" | "Any" | "IPv6");
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(_) if want_v4 => Ok(ip),
            IpAddr::V6(_) if want_v6 => Ok(ip),
            _ => Err(format!("address family does not match ProtocolVersion={protocol}")),
        };
    }
    let addrs = (host, 0).to_socket_addrs().map_err(|e| e.to_string())?;
    addrs
        .map(|a| a.ip())
        .find(|ip| match ip {
            IpAddr::V4(_) => want_v4,
            IpAddr::V6(_) => want_v6,
        })
        .ok_or_else(|| "cannot resolve hostname".to_string())
}

fn open_icmp_socket(v6: bool, iface: Option<&str>, dscp: u32, timeout: Duration) -> io::Result<(Socket, bool)> {
    let domain = if v6 { Domain::IPV6 } else { Domain::IPV4 };
    let proto = if v6 { Protocol::ICMPV6 } else { Protocol::ICMPV4 };
    let (sock, raw) = match Socket::new(domain, Type::RAW, Some(proto)) {
        Ok(s) => (s, true),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            (Socket::new(domain, Type::DGRAM, Some(proto))?, false)
        }
        Err(e) => return Err(e),
    };
    if let Some(name) = iface.filter(|n| !n.is_empty()) {
        sock.bind_device(Some(name.as_bytes()))?;
    }
    if dscp > 0 {
        let tos = (dscp & 0x3f) << 2;
        if v6 {
            let _ = sock.set_tclass_v6(tos);
        } else {
            let _ = sock.set_tos_v4(tos);
        }
    }
    sock.set_read_timeout(Some(timeout))?;
    Ok((sock, raw))
}

pub fn run_ping(req: &PingRequest) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let target = match resolve_ip(&req.host, &req.protocol) {
        Ok(ip) => ip,
        Err(_) => {
            out.insert("Status".into(), "Error_CannotResolveHostName".into());
            return out;
        }
    };
    let v6 = target.is_ipv6();
    let count = req.count.clamp(1, 20);
    let timeout = Duration::from_millis(u64::from(req.timeout_ms.clamp(100, 10_000)));
    let payload_len = req.block_size.clamp(8, 1400) as usize;
    let (sock, raw) = match open_icmp_socket(v6, req.interface.as_deref(), req.dscp, timeout) {
        Ok(pair) => pair,
        Err(_) => {
            out.insert("Status".into(), "Error_Internal".into());
            return out;
        }
    };
    let udp: UdpSocket = sock.into();
    let dest = SocketAddr::new(target, 0);
    let id = (std::process::id() & 0xffff) as u16;
    let mut rtts_us = Vec::<u32>::new();
    let mut failures = 0u32;
    let mut used_buf = [0u8; 2048];

    for seq in 1..=count as u16 {
        let pkt = build_echo_request(v6, id, seq, payload_len);
        let sent = Instant::now();
        if udp.send_to(&pkt, dest).is_err() {
            failures += 1;
            continue;
        }
        let deadline = sent + timeout;
        let mut got = None;
        while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
            let _ = udp.set_read_timeout(Some(rem));
            match udp.recv_from(&mut used_buf) {
                Ok((n, _)) => {
                    // On DGRAM ICMP sockets the kernel rewrites the id, so match seq only.
                    if let Some(IcmpReply::EchoReply { id: rid, seq: rseq }) = parse_icmp_reply(v6, raw, &used_buf[..n])
                        && (!raw || rid == id)
                        && rseq == seq
                    {
                        got = Some(sent.elapsed().as_micros() as u32);
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        match got {
            Some(us) => rtts_us.push(us),
            None => failures += 1,
        }
    }

    out.insert("Status".into(), "Complete".into());
    out.insert("IPAddressUsed".into(), target.to_string());
    out.insert("SuccessCount".into(), rtts_us.len().to_string());
    out.insert("FailureCount".into(), failures.to_string());
    if !rtts_us.is_empty() {
        let min_us = *rtts_us.iter().min().unwrap_or(&0);
        let max_us = *rtts_us.iter().max().unwrap_or(&0);
        let avg_us = (rtts_us.iter().map(|&v| u64::from(v)).sum::<u64>() / rtts_us.len() as u64) as u32;
        out.insert("MinimumResponseTimeDetailed".into(), min_us.to_string());
        out.insert("MaximumResponseTimeDetailed".into(), max_us.to_string());
        out.insert("AverageResponseTimeDetailed".into(), avg_us.to_string());
        out.insert("MinimumResponseTime".into(), (min_us / 1000).to_string());
        out.insert("MaximumResponseTime".into(), (max_us / 1000).to_string());
        out.insert("AverageResponseTime".into(), (avg_us / 1000).to_string());
    }
    out
}

pub fn run_traceroute(req: &TraceRequest) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let target = match resolve_ip(&req.host, &req.protocol) {
        Ok(ip) => ip,
        Err(_) => {
            out.insert("Status".into(), "Error_CannotResolveHostName".into());
            return out;
        }
    };
    let v6 = target.is_ipv6();
    let max_hops = req.max_hops.clamp(1, 30);
    let tries = req.tries.clamp(1, 3);
    let timeout = Duration::from_millis(u64::from(req.timeout_ms.clamp(100, 5000)));
    let payload_len = req.block_size.clamp(8, 1200) as usize;
    let (sock, raw) = match open_icmp_socket(v6, req.interface.as_deref(), req.dscp, timeout) {
        Ok(pair) => pair,
        Err(_) => {
            out.insert("Status".into(), "Error_Internal".into());
            return out;
        }
    };
    let udp: UdpSocket = sock.into();
    let dest = SocketAddr::new(target, 0);
    let id = ((std::process::id() ^ 0x5a5a) & 0xffff) as u16;
    let started = Instant::now();
    let mut used_buf = [0u8; 2048];
    let mut seq: u16 = 0;
    let mut reached = false;

    for ttl in 1..=max_hops {
        let hop_res = {
            let sock_ref = socket2::SockRef::from(&udp);
            if v6 { sock_ref.set_unicast_hops_v6(ttl) } else { sock_ref.set_ttl_v4(ttl) }
        };
        if hop_res.is_err() {
            break;
        }
        let mut hop_addr: Option<IpAddr> = None;
        let mut times = Vec::<String>::new();
        for _ in 0..tries {
            seq = seq.wrapping_add(1);
            let pkt = build_echo_request(v6, id, seq, payload_len);
            let sent = Instant::now();
            if udp.send_to(&pkt, dest).is_err() {
                times.push("0".into());
                continue;
            }
            let deadline = sent + timeout;
            let mut hit = None;
            while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
                let _ = udp.set_read_timeout(Some(rem));
                match udp.recv_from(&mut used_buf) {
                    Ok((n, addr)) => {
                        let matched = match parse_icmp_reply(v6, raw, &used_buf[..n]) {
                            Some(IcmpReply::EchoReply { id: rid, seq: rseq }) if (!raw || rid == id) && rseq == seq => {
                                reached = true;
                                true
                            }
                            Some(IcmpReply::TimeExceeded { inner_id, inner_seq })
                                if (!raw || inner_id == id) && inner_seq == seq =>
                            {
                                true
                            }
                            _ => false,
                        };
                        if matched {
                            let ms = sent.elapsed().as_millis().max(1) as u32;
                            hit = Some((Some(addr.ip()), ms));
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            match hit {
                Some((addr, ms)) => {
                    if hop_addr.is_none() {
                        hop_addr = addr;
                    }
                    times.push(ms.to_string());
                }
                None => times.push("0".into()),
            }
        }
        let addr_str = hop_addr.map(|ip| ip.to_string()).unwrap_or_default();
        let prefix = format!("RouteHops.{ttl}.");
        out.insert(format!("{prefix}Host"), addr_str.clone());
        out.insert(format!("{prefix}HostAddress"), addr_str);
        out.insert(format!("{prefix}ErrorCode"), if hop_addr.is_some() { "0" } else { "11001" }.into());
        out.insert(format!("{prefix}RTTimes"), times.join(","));
        if reached || hop_addr == Some(target) {
            break;
        }
    }

    out.insert("Status".into(), if reached { "Complete" } else { "Error_MaxHopCountExceeded" }.into());
    out.insert("IPAddressUsed".into(), target.to_string());
    out.insert("ResponseTime".into(), (started.elapsed().as_millis() as u32).to_string());
    out
}

#[allow(dead_code)]
fn _keep_ip_types() -> (Ipv4Addr, Ipv6Addr) {
    (Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_request_checksum_is_valid() {
        let pkt = build_echo_request(false, 0x1234, 7, 32);
        assert_eq!(internet_checksum(&pkt), 0);
        let mut ip_reply = vec![0x45, 0, 0, 60, 0, 0, 0, 0, 64, 1, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2];
        let mut icmp_reply = pkt.clone();
        icmp_reply[0] = ICMP4_ECHO_REPLY;
        ip_reply.extend_from_slice(&icmp_reply);
        assert_eq!(parse_icmp_reply(false, true, &ip_reply), Some(IcmpReply::EchoReply { id: 0x1234, seq: 7 }));
    }

    #[test]
    fn time_exceeded_v4_and_v6_extract_inner_ids() {
        let inner4 = build_echo_request(false, 0x42, 3, 8);
        let mut ip4 = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 10, 0, 0, 1, 198, 51, 100, 80];
        ip4.extend_from_slice(&inner4[..8]);
        let mut te4 = vec![ICMP4_TIME_EXCEEDED, 0, 0, 0, 0, 0, 0, 0];
        te4.extend_from_slice(&ip4);
        let mut outer4 = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 1, 0, 0, 203, 0, 113, 1, 203, 0, 113, 9];
        outer4.extend_from_slice(&te4);
        assert_eq!(
            parse_icmp_reply(false, true, &outer4),
            Some(IcmpReply::TimeExceeded { inner_id: 0x42, inner_seq: 3 })
        );

        let inner6 = build_echo_request(true, 0x99, 5, 8);
        let mut te6 = vec![ICMP6_TIME_EXCEEDED, 0, 0, 0, 0, 0, 0, 0];
        te6.extend_from_slice(&[0u8; 40]);
        te6.extend_from_slice(&inner6[..8]);
        assert_eq!(parse_icmp_reply(true, true, &te6), Some(IcmpReply::TimeExceeded { inner_id: 0x99, inner_seq: 5 }));
    }
}
