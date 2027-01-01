//! Bounded, header-only redacted `Device.PacketCaptureDiagnostics()`.

use dot1os_tls::Authorities;
use std::collections::BTreeMap;
use std::io;
use std::net::IpAddr;
use std::thread;
use std::time::{Duration, Instant};

const ETH_P_ALL: u16 = 0x0003;
const ETH_P_IP: u16 = 0x0800;
const ETH_P_ARP: u16 = 0x0806;
const ETH_P_IPV6: u16 = 0x86dd;
const ETH_P_8021Q: u16 = 0x8100;
const ETH_P_8021AD: u16 = 0x88a8;

pub const SNAPLEN: usize = 128;
pub const MAX_DURATION_SECS: u32 = 30;
pub const DEFAULT_DURATION_SECS: u32 = 10;
pub const MAX_PACKETS: u32 = 1000;
pub const DEFAULT_PACKETS: u32 = 256;
pub const MIN_BYTES: usize = 1024;
pub const MAX_BYTES: usize = 524_288;
pub const DEFAULT_BYTES: usize = 65_536;
const PCAP_GLOBAL_LEN: usize = 24;
const PCAP_PKT_HDR_LEN: usize = 16;

pub struct CaptureRequest {
    pub interface: Option<String>,
    pub format: String,
    pub duration_secs: u32,
    pub packet_count: u32,
    pub byte_count: u32,
    pub file_target: String,
    pub filter: String,
    pub username: String,
    pub password: String,
    pub authorities: Authorities,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedHeaders {
    ethertype: u16,
    l3_end: usize,
    l4_proto: u8,
    l4_end: usize,
    src_ip: Option<IpAddr>,
    dst_ip: Option<IpAddr>,
    src_port: Option<u16>,
    dst_port: Option<u16>,
}

fn parse_headers(frame: &[u8]) -> Option<ParsedHeaders> {
    if frame.len() < 14 {
        return None;
    }
    let mut off = 12;
    let mut etype = u16::from_be_bytes([frame[off], frame[off + 1]]);
    off += 2;
    // Unwrap up to two 802.1Q / 802.1ad VLAN tags.
    for _ in 0..2 {
        if etype == ETH_P_8021Q || etype == ETH_P_8021AD {
            if frame.len() < off + 4 {
                return Some(ParsedHeaders {
                    ethertype: etype,
                    l3_end: frame.len(),
                    l4_end: frame.len(),
                    ..Default::default()
                });
            }
            etype = u16::from_be_bytes([frame[off + 2], frame[off + 3]]);
            off += 4;
        } else {
            break;
        }
    }
    let mut out = ParsedHeaders { ethertype: etype, l3_end: off, l4_end: off, ..Default::default() };
    match etype {
        ETH_P_ARP => {
            out.l3_end = (off + 28).min(frame.len());
            out.l4_end = out.l3_end;
        }
        ETH_P_IP => {
            if frame.len() < off + 20 {
                out.l3_end = frame.len();
                out.l4_end = frame.len();
                return Some(out);
            }
            let ihl = usize::from(frame[off] & 0x0f) * 4;
            if ihl < 20 || frame.len() < off + ihl {
                out.l3_end = frame.len();
                out.l4_end = frame.len();
                return Some(out);
            }
            out.l4_proto = frame[off + 9];
            out.src_ip = Some(IpAddr::from([frame[off + 12], frame[off + 13], frame[off + 14], frame[off + 15]]));
            out.dst_ip = Some(IpAddr::from([frame[off + 16], frame[off + 17], frame[off + 18], frame[off + 19]]));
            out.l3_end = off + ihl;
            out.l4_end = out.l3_end;
            parse_l4(frame, &mut out);
        }
        ETH_P_IPV6 => {
            if frame.len() < off + 40 {
                out.l3_end = frame.len();
                out.l4_end = frame.len();
                return Some(out);
            }
            let mut src = [0u8; 16];
            let mut dst = [0u8; 16];
            src.copy_from_slice(&frame[off + 8..off + 24]);
            dst.copy_from_slice(&frame[off + 24..off + 40]);
            out.l4_proto = frame[off + 6];
            out.src_ip = Some(IpAddr::from(src));
            out.dst_ip = Some(IpAddr::from(dst));
            out.l3_end = off + 40;
            out.l4_end = out.l3_end;
            parse_l4(frame, &mut out);
        }
        _ => {
            out.l3_end = off;
            out.l4_end = off;
        }
    }
    Some(out)
}

fn parse_l4(frame: &[u8], out: &mut ParsedHeaders) {
    let off = out.l3_end;
    match out.l4_proto {
        6 => {
            if frame.len() >= off + 20 {
                out.src_port = Some(u16::from_be_bytes([frame[off], frame[off + 1]]));
                out.dst_port = Some(u16::from_be_bytes([frame[off + 2], frame[off + 3]]));
                let data_off = usize::from(frame[off + 12] >> 4) * 4;
                let hdr_len = data_off.max(20);
                out.l4_end = (off + hdr_len).min(frame.len());
            } else {
                out.l4_end = frame.len();
            }
        }
        17 => {
            if frame.len() >= off + 8 {
                out.src_port = Some(u16::from_be_bytes([frame[off], frame[off + 1]]));
                out.dst_port = Some(u16::from_be_bytes([frame[off + 2], frame[off + 3]]));
                out.l4_end = off + 8;
            } else {
                out.l4_end = frame.len();
            }
        }
        1 | 58 => {
            out.l4_end = (off + 8).min(frame.len());
        }
        _ => {
            out.l4_end = out.l3_end;
        }
    }
}

/// Strips all L4+ application payload bytes and caps at `SNAPLEN`.
pub fn redact_frame(frame: &[u8]) -> Vec<u8> {
    let keep = parse_headers(frame).map_or(frame.len().min(14), |h| h.l4_end).min(SNAPLEN).min(frame.len());
    frame[..keep].to_vec()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    Tcp,
    Udp,
    Icmp,
    Icmp6,
    Arp,
    Ip4,
    Ip6,
    Port(u16),
    Host(IpAddr),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    terms: Vec<Term>,
}

impl Filter {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut terms = Vec::new();
        let tokens: Vec<&str> = raw.split_whitespace().collect();
        let mut i = 0;
        while i < tokens.len() {
            match tokens[i].to_ascii_lowercase().as_str() {
                "and" => {}
                "tcp" => terms.push(Term::Tcp),
                "udp" => terms.push(Term::Udp),
                "icmp" => terms.push(Term::Icmp),
                "icmp6" | "icmpv6" => terms.push(Term::Icmp6),
                "arp" => terms.push(Term::Arp),
                "ip" | "ip4" => terms.push(Term::Ip4),
                "ip6" | "ipv6" => terms.push(Term::Ip6),
                "port" => {
                    i += 1;
                    let val = tokens.get(i).ok_or("missing port number")?;
                    let port = val.parse::<u16>().map_err(|_| format!("invalid port '{val}'"))?;
                    terms.push(Term::Port(port));
                }
                "host" => {
                    i += 1;
                    let val = tokens.get(i).ok_or("missing host address")?;
                    let ip = val.parse::<IpAddr>().map_err(|_| format!("invalid host IP '{val}'"))?;
                    terms.push(Term::Host(ip));
                }
                other => return Err(format!("unsupported filter token '{other}'")),
            }
            i += 1;
        }
        Ok(Filter { terms })
    }

    pub fn matches(&self, frame: &[u8]) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        let Some(h) = parse_headers(frame) else { return false };
        self.terms.iter().all(|term| match term {
            Term::Tcp => h.l4_proto == 6,
            Term::Udp => h.l4_proto == 17,
            Term::Icmp => h.ethertype == ETH_P_IP && h.l4_proto == 1,
            Term::Icmp6 => h.ethertype == ETH_P_IPV6 && h.l4_proto == 58,
            Term::Arp => h.ethertype == ETH_P_ARP,
            Term::Ip4 => h.ethertype == ETH_P_IP,
            Term::Ip6 => h.ethertype == ETH_P_IPV6,
            Term::Port(p) => h.src_port == Some(*p) || h.dst_port == Some(*p),
            Term::Host(ip) => h.src_ip == Some(*ip) || h.dst_ip == Some(*ip),
        })
    }
}

fn pcap_global_header() -> [u8; PCAP_GLOBAL_LEN] {
    let mut out = [0u8; PCAP_GLOBAL_LEN];
    out[0..4].copy_from_slice(&0xa1b2c3d4u32.to_le_bytes());
    out[4..6].copy_from_slice(&2u16.to_le_bytes());
    out[6..8].copy_from_slice(&4u16.to_le_bytes());
    out[16..20].copy_from_slice(&(SNAPLEN as u32).to_le_bytes());
    out[20..24].copy_from_slice(&1u32.to_le_bytes()); // DLT_EN10MB
    out
}

fn push_pcap_packet(buf: &mut Vec<u8>, byte_cap: usize, ts: Duration, frame: &[u8]) -> bool {
    let redacted = redact_frame(frame);
    let need = PCAP_PKT_HDR_LEN + redacted.len();
    if buf.len().saturating_add(need) > byte_cap {
        return false;
    }
    buf.extend_from_slice(&(ts.as_secs() as u32).to_le_bytes());
    buf.extend_from_slice(&ts.subsec_micros().to_le_bytes());
    buf.extend_from_slice(&(redacted.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(frame.len() as u32).to_le_bytes());
    buf.extend_from_slice(&redacted);
    true
}

fn rfc3339_now() -> String {
    let dur = dot1os_clock::read();
    let (y, m, d, h, min, s) = crate::logs::civil_from_unix(dur.as_secs());
    let micros = dur.subsec_micros();
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{micros:06}Z")
}

fn status_only(status: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert("Status".into(), status.into());
    out
}

pub fn run_capture(req: &CaptureRequest) -> BTreeMap<String, String> {
    if !matches!(req.format.as_str(), "" | "libpcap") {
        return status_only("Error_Other");
    }
    if req.file_target.trim().is_empty() {
        return status_only("Error");
    }
    let filter = match Filter::parse(&req.filter) {
        Ok(f) => f,
        Err(_) => return status_only("Error"),
    };
    let Some(iface) = req.interface.as_deref().filter(|s| !s.is_empty()) else {
        return status_only("Error");
    };
    let Ok(ifindex) = dot1os_net::number(iface) else {
        return status_only("Error");
    };
    let duration = Duration::from_secs(u64::from(
        if req.duration_secs == 0 { DEFAULT_DURATION_SECS } else { req.duration_secs }.clamp(1, MAX_DURATION_SECS),
    ));
    let max_pkts = if req.packet_count == 0 { DEFAULT_PACKETS } else { req.packet_count }.clamp(1, MAX_PACKETS);
    let max_bytes =
        if req.byte_count == 0 { DEFAULT_BYTES } else { req.byte_count as usize }.clamp(MIN_BYTES, MAX_BYTES);

    let wire = match dot1os_pppox::Wire::open(ifindex, ETH_P_ALL) {
        Ok(w) => w,
        Err(_) => return status_only("Error_Internal"),
    };

    let start_time = rfc3339_now();
    let deadline = Instant::now() + duration;
    let mut pcap = Vec::with_capacity(max_bytes.min(8192));
    pcap.extend_from_slice(&pcap_global_header());
    let mut raw = [0u8; 2048];
    let mut count = 0u32;

    while Instant::now() < deadline && count < max_pkts {
        match wire.next(&mut raw) {
            Ok(0) => break,
            Ok(n) => {
                let frame = &raw[..n];
                if !filter.matches(frame) {
                    continue;
                }
                if !push_pcap_packet(&mut pcap, max_bytes, dot1os_clock::read(), frame) {
                    break;
                }
                count += 1;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => break,
        }
    }
    let end_time = rfc3339_now();

    if crate::http::upload_bytes(
        &req.file_target,
        &req.username,
        &req.password,
        "",
        &req.authorities,
        "application/vnd.tcpdump.pcap",
        &pcap,
    )
    .is_err()
    {
        return status_only("Error_Other");
    }

    let mut out = BTreeMap::new();
    out.insert("Status".into(), "Complete".into());
    out.insert("PacketCaptureResult.1.FileLocation".into(), req.file_target.clone());
    out.insert("PacketCaptureResult.1.StartTime".into(), start_time);
    out.insert("PacketCaptureResult.1.EndTime".into(), end_time);
    out.insert("PacketCaptureResult.1.Count".into(), count.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eth_ipv4_tcp(src_port: u16, dst_port: u16, payload: &[u8], vlan: Option<u16>) -> Vec<u8> {
        let mut f = vec![0u8; 12];
        if let Some(vid) = vlan {
            f.extend_from_slice(&ETH_P_8021Q.to_be_bytes());
            f.extend_from_slice(&vid.to_be_bytes());
        }
        f.extend_from_slice(&ETH_P_IP.to_be_bytes());
        // IPv4 header (20 bytes, IHL=5, proto=TCP)
        let total_len = (20 + 20 + payload.len()) as u16;
        let mut ip = [0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&total_len.to_be_bytes());
        ip[9] = 6;
        ip[12..16].copy_from_slice(&[192, 0, 2, 1]);
        ip[16..20].copy_from_slice(&[198, 51, 100, 80]);
        f.extend_from_slice(&ip);
        // TCP header (20 bytes, data offset=5)
        let mut tcp = [0u8; 20];
        tcp[0..2].copy_from_slice(&src_port.to_be_bytes());
        tcp[2..4].copy_from_slice(&dst_port.to_be_bytes());
        tcp[12] = 0x50;
        f.extend_from_slice(&tcp);
        f.extend_from_slice(payload);
        f
    }

    fn eth_ipv6_udp(src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 12];
        f.extend_from_slice(&ETH_P_IPV6.to_be_bytes());
        let mut ip6 = [0u8; 40];
        ip6[0] = 0x60;
        ip6[4..6].copy_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
        ip6[6] = 17;
        ip6[8..24].copy_from_slice(&"2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap().octets());
        ip6[24..40].copy_from_slice(&"2001:db8::2".parse::<std::net::Ipv6Addr>().unwrap().octets());
        f.extend_from_slice(&ip6);
        f.extend_from_slice(&src_port.to_be_bytes());
        f.extend_from_slice(&dst_port.to_be_bytes());
        f.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(payload);
        f
    }

    #[test]
    fn redact_strips_tcp_udp_and_vlan_payloads_and_keeps_orig_len() {
        let secret = b"Authorization: Bearer TOP_SECRET_TOKEN_12345";
        let f_tcp = eth_ipv4_tcp(54321, 80, secret, None);
        let r_tcp = redact_frame(&f_tcp);
        assert_eq!(r_tcp.len(), 14 + 20 + 20);
        assert!(!r_tcp.windows(6).any(|w| w == b"SECRET"));

        let f_vlan = eth_ipv4_tcp(54321, 443, secret, Some(911));
        assert_eq!(redact_frame(&f_vlan).len(), 14 + 4 + 20 + 20);

        let f_udp6 = eth_ipv6_udp(1234, 53, secret);
        let r_udp6 = redact_frame(&f_udp6);
        assert_eq!(r_udp6.len(), 14 + 40 + 8);
        assert!(!r_udp6.windows(6).any(|w| w == b"SECRET"));

        // Truncated frames never panic.
        assert_eq!(redact_frame(&[]).len(), 0);
        assert_eq!(redact_frame(&[0u8; 10]).len(), 10);

        let mut pcap = pcap_global_header().to_vec();
        assert!(push_pcap_packet(&mut pcap, 1024, Duration::from_secs(10), &f_tcp));
        assert_eq!(&pcap[0..4], &0xa1b2c3d4u32.to_le_bytes());
        let incl = u32::from_le_bytes(pcap[32..36].try_into().unwrap());
        let orig = u32::from_le_bytes(pcap[36..40].try_into().unwrap());
        assert_eq!(incl as usize, 54);
        assert_eq!(orig as usize, f_tcp.len());
    }

    #[test]
    fn filter_matches_and_rejects_bad_expressions() {
        let f_tcp = eth_ipv4_tcp(54321, 80, b"hi", None);
        let f_udp6 = eth_ipv6_udp(5000, 53, b"hi");
        assert!(Filter::parse("tcp and port 80 and host 198.51.100.80").unwrap().matches(&f_tcp));
        assert!(!Filter::parse("udp").unwrap().matches(&f_tcp));
        assert!(Filter::parse("ip6 udp port 53").unwrap().matches(&f_udp6));
        assert!(Filter::parse("icmp").is_ok());
        assert!(Filter::parse("icmp6").is_ok());
        assert!(Filter::parse("arp").is_ok());
        assert!(Filter::parse("port nope").is_err());
        assert!(Filter::parse("host").is_err());
        assert!(Filter::parse("exec rm").is_err());
    }
}
