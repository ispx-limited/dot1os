//! Pure Rust RFC 1035 DNS lookup diagnostic (`NSLookupDiagnostics()`).

use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

const TYPE_A: u16 = 1;
const TYPE_CNAME: u16 = 5;
const TYPE_AAAA: u16 = 28;
const CLASS_IN: u16 = 1;

pub struct NsRequest {
    pub host_name: String,
    pub dns_server: String,
    pub interface: Option<String>,
    pub timeout_ms: u32,
    pub repetitions: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DnsAnswer {
    pub rcode: u8,
    pub authoritative: bool,
    pub truncated: bool,
    pub cname: Option<String>,
    pub addrs: Vec<IpAddr>,
}

pub fn encode_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&id.to_be_bytes());
    buf.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    buf.extend_from_slice(&[0; 6]); // AN/NS/AR=0
    for label in name.trim_end_matches('.').split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            continue;
        }
        buf.push(bytes.len() as u8);
        buf.extend_from_slice(bytes);
    }
    buf.push(0);
    buf.extend_from_slice(&qtype.to_be_bytes());
    buf.extend_from_slice(&CLASS_IN.to_be_bytes());
    buf
}

fn read_name(msg: &[u8], mut offset: usize) -> Option<(String, usize)> {
    let mut parts = Vec::new();
    let mut end_offset = None;
    let mut jumps = 0;
    loop {
        let len = *msg.get(offset)?;
        if len == 0 {
            let next = offset + 1;
            return Some((parts.join("."), end_offset.unwrap_or(next)));
        }
        if (len & 0xc0) == 0xc0 {
            jumps += 1;
            if jumps > 16 {
                return None;
            }
            let b2 = *msg.get(offset + 1)?;
            let ptr = (usize::from(len & 0x3f) << 8) | usize::from(b2);
            if end_offset.is_none() {
                end_offset = Some(offset + 2);
            }
            offset = ptr;
            continue;
        }
        if (len & 0xc0) != 0 {
            return None;
        }
        let start = offset + 1;
        let end = start + usize::from(len);
        let label = std::str::from_utf8(msg.get(start..end)?).ok()?;
        parts.push(label.to_string());
        offset = end;
    }
}

pub fn decode_response(msg: &[u8], expected_id: u16) -> Option<DnsAnswer> {
    if msg.len() < 12 {
        return None;
    }
    let id = u16::from_be_bytes([msg[0], msg[1]]);
    if id != expected_id {
        return None;
    }
    let flags = u16::from_be_bytes([msg[2], msg[3]]);
    let rcode = (flags & 0x000f) as u8;
    let authoritative = (flags & 0x0400) != 0;
    let truncated = (flags & 0x0200) != 0;
    let qdcount = u16::from_be_bytes([msg[4], msg[5]]);
    let ancount = u16::from_be_bytes([msg[6], msg[7]]);
    let mut off = 12;
    for _ in 0..qdcount {
        let (_, next) = read_name(msg, off)?;
        off = next.checked_add(4)?;
    }
    let mut ans = DnsAnswer { rcode, authoritative, truncated, cname: None, addrs: Vec::new() };
    for _ in 0..ancount {
        let (_, next) = read_name(msg, off)?;
        if msg.len() < next + 10 {
            break;
        }
        let rtype = u16::from_be_bytes([msg[next], msg[next + 1]]);
        let rdlen = usize::from(u16::from_be_bytes([msg[next + 8], msg[next + 9]]));
        let rdata_start = next + 10;
        let rdata_end = rdata_start.checked_add(rdlen)?;
        let rdata = msg.get(rdata_start..rdata_end)?;
        match rtype {
            TYPE_A if rdata.len() == 4 => {
                ans.addrs.push(IpAddr::V4(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3])));
            }
            TYPE_AAAA if rdata.len() == 16 => {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(rdata);
                ans.addrs.push(IpAddr::V6(Ipv6Addr::from(arr)));
            }
            TYPE_CNAME => {
                if let Some((cname, _)) = read_name(msg, rdata_start) {
                    ans.cname = Some(cname);
                }
            }
            _ => {}
        }
        off = rdata_end;
    }
    Some(ans)
}

fn query_once(
    server: SocketAddr,
    iface: Option<&str>,
    name: &str,
    qtype: u16,
    id: u16,
    timeout: Duration,
) -> io::Result<DnsAnswer> {
    let query = encode_query(id, name, qtype);
    let domain = if server.is_ipv6() { Domain::IPV6 } else { Domain::IPV4 };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if let Some(dev) = iface.filter(|n| !n.is_empty()) {
        let _ = sock.bind_device(Some(dev.as_bytes()));
    }
    let bind: SocketAddr = if server.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }.parse().unwrap();
    sock.bind(&bind.into())?;
    sock.set_read_timeout(Some(timeout))?;
    let udp: UdpSocket = sock.into();
    udp.send_to(&query, server)?;
    let mut buf = [0u8; 2048];
    let n = udp.recv(&mut buf)?;
    let ans = decode_response(&buf[..n], id).ok_or_else(|| io::Error::other("invalid DNS response"))?;
    if !ans.truncated {
        return Ok(ans);
    }
    let mut tcp = TcpStream::connect_timeout(&server, timeout)?;
    tcp.set_read_timeout(Some(timeout))?;
    tcp.set_write_timeout(Some(timeout))?;
    tcp.write_all(&(query.len() as u16).to_be_bytes())?;
    tcp.write_all(&query)?;
    let mut len_buf = [0u8; 2];
    tcp.read_exact(&mut len_buf)?;
    let len = usize::from(u16::from_be_bytes(len_buf));
    if len > 65535 {
        return Err(io::Error::other("DNS TCP response too large"));
    }
    let mut body = vec![0u8; len];
    tcp.read_exact(&mut body)?;
    decode_response(&body, id).ok_or_else(|| io::Error::other("invalid DNS TCP response"))
}

pub fn parse_server(raw: &str) -> Option<SocketAddr> {
    let raw = raw.trim();
    if let Ok(sa) = raw.parse::<SocketAddr>() {
        return Some(sa);
    }
    raw.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 53))
}

pub fn system_dns_server() -> Option<SocketAddr> {
    let text = std::fs::read_to_string("/etc/resolv.conf").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("nameserver ")
            && let Some(sa) = parse_server(rest)
        {
            return Some(sa);
        }
    }
    None
}

pub fn run_nslookup(req: &NsRequest, fallback_servers: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if req.host_name.trim().is_empty() {
        out.insert("Status".into(), "Error_Other".into());
        return out;
    }
    let server = parse_server(&req.dns_server)
        .or_else(|| fallback_servers.iter().find_map(|s| parse_server(s)))
        .or_else(system_dns_server);
    let Some(server) = server else {
        out.insert("Status".into(), "Error_DNSServerNotResolved".into());
        return out;
    };
    let reps = req.repetitions.clamp(1, 16);
    let timeout = Duration::from_millis(u64::from(req.timeout_ms.clamp(200, 10_000)));
    let mut success_count = 0u32;
    let mut any_error = false;
    let base_id = (std::process::id() & 0xffff) as u16;

    for i in 1..=reps {
        let started = Instant::now();
        let a_res = query_once(
            server,
            req.interface.as_deref(),
            &req.host_name,
            TYPE_A,
            base_id.wrapping_add(i as u16 * 2),
            timeout,
        );
        let aaaa_res = query_once(
            server,
            req.interface.as_deref(),
            &req.host_name,
            TYPE_AAAA,
            base_id.wrapping_add(i as u16 * 2 + 1),
            timeout,
        );
        let elapsed = started.elapsed().as_millis() as u32;
        let prefix = format!("Result.{i}.");
        out.insert(format!("{prefix}DNSServerIP"), server.ip().to_string());
        out.insert(format!("{prefix}ResponseTime"), elapsed.to_string());
        let (status, answer_type, returned, addrs) = combine_answers(&req.host_name, a_res, aaaa_res);
        out.insert(format!("{prefix}Status"), status.into());
        out.insert(format!("{prefix}AnswerType"), answer_type.into());
        out.insert(format!("{prefix}HostNameReturned"), returned);
        out.insert(format!("{prefix}IPAddresses"), addrs);
        if status == "Success" {
            success_count += 1;
        } else {
            any_error = true;
        }
    }

    out.insert("Status".into(), if success_count > 0 || !any_error { "Complete" } else { "Error_Other" }.into());
    out.insert("SuccessCount".into(), success_count.to_string());
    out
}

fn combine_answers(
    requested: &str,
    a: io::Result<DnsAnswer>,
    aaaa: io::Result<DnsAnswer>,
) -> (&'static str, &'static str, String, String) {
    let mut addrs = Vec::new();
    let mut cname = None;
    let mut auth = false;
    let mut got_ok = false;
    let mut saw_nxdomain = false;
    for res in [a, aaaa].into_iter().flatten() {
        match res.rcode {
            0 => {
                got_ok = true;
                auth |= res.authoritative;
                if cname.is_none() {
                    cname = res.cname;
                }
                for ip in res.addrs {
                    let s = ip.to_string();
                    if !addrs.contains(&s) {
                        addrs.push(s);
                    }
                }
            }
            3 => saw_nxdomain = true,
            _ => {}
        }
    }
    if got_ok && !addrs.is_empty() {
        let kind = if auth { "Authoritative" } else { "NonAuthoritative" };
        ("Success", kind, cname.unwrap_or_else(|| requested.into()), addrs.join(","))
    } else if saw_nxdomain {
        ("Error_HostNameNotFound", "None", String::new(), String::new())
    } else if got_ok {
        ("Error_HostNameNotFound", "None", cname.unwrap_or_default(), String::new())
    } else {
        ("Error_Timeout", "None", String::new(), String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_and_decode_compressed_a_and_aaaa() {
        let mut msg = encode_query(0x1122, "web.test", TYPE_A);
        msg[2] = 0x85; // QR=1, AA=1, RD=1
        msg[3] = 0x80; // RA=1
        msg[7] = 2; // ANCOUNT=2
        // Answer 1: CNAME using pointer to offset 12.
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xc0, 0x0c]);
        // Answer 2: A 198.51.100.80.
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 198, 51, 100, 80]);
        let ans = decode_response(&msg, 0x1122).unwrap();
        assert_eq!(ans.rcode, 0);
        assert!(ans.authoritative);
        assert_eq!(ans.cname.as_deref(), Some("web.test"));
        assert_eq!(ans.addrs, vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 80))]);
    }

    #[test]
    fn compression_pointer_loop_is_rejected() {
        let mut msg = encode_query(0x0001, "a.b", TYPE_A);
        msg[7] = 1;
        let loop_off = msg.len() as u16;
        let ptr = 0xc000u16 | loop_off;
        msg.extend_from_slice(&ptr.to_be_bytes());
        assert_eq!(decode_response(&msg, 0x0001), None);
    }
}
