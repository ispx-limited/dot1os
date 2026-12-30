//! DNS rebinding protection: strips private and home network addresses from
//! upstream responses unless explicitly exempted by policy.

use crate::wire::{
    HEADER_LEN, TYPE_A, TYPE_AAAA, TYPE_CNAME, TYPE_DNAME, TYPE_MX, TYPE_NS, TYPE_OPT, TYPE_PTR, TYPE_SOA, TYPE_SRV,
    parse_header, read_name_wire, skip_questions, walk_rrs,
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebindPolicy {
    pub enable: bool,
    pub ip_exceptions: Vec<(IpAddr, u8)>,
    pub domain_exceptions: Vec<String>,
    pub home_v4: Vec<(Ipv4Addr, u8)>,
    pub home_v6: Vec<(Ipv6Addr, u8)>,
}

impl Default for RebindPolicy {
    fn default() -> Self {
        Self {
            enable: true,
            ip_exceptions: Vec::new(),
            domain_exceptions: Vec::new(),
            home_v4: Vec::new(),
            home_v6: Vec::new(),
        }
    }
}

impl RebindPolicy {
    pub fn is_domain_exempt(&self, qname_lower: &str) -> bool {
        let name = qname_lower.trim_end_matches('.');
        self.domain_exceptions.iter().any(|ex| {
            let ex = ex.trim_end_matches('.');
            !ex.is_empty()
                && (name == ex
                    || (name.len() > ex.len()
                        && name.ends_with(ex)
                        && name.as_bytes()[name.len() - ex.len() - 1] == b'.'))
        })
    }

    pub fn is_blocked_ip(&self, ip: IpAddr) -> bool {
        if self.ip_exceptions.iter().any(|(net, len)| matches_prefix(ip, *net, *len)) {
            return false;
        }
        match ip {
            IpAddr::V4(v4) => self.is_blocked_v4(v4),
            IpAddr::V6(v6) => {
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    return self.is_blocked_ip(IpAddr::V4(mapped));
                }
                self.is_blocked_v6(v6)
            }
        }
    }

    fn is_blocked_v4(&self, ip: Ipv4Addr) -> bool {
        let o = ip.octets();
        let reserved = o[0] == 0
            || o[0] == 10
            || (o[0] == 100 && (64..=127).contains(&o[1]))
            || o[0] == 127
            || (o[0] == 169 && o[1] == 254)
            || (o[0] == 172 && (16..=31).contains(&o[1]))
            || (o[0] == 192 && o[1] == 168);
        reserved || self.home_v4.iter().any(|(net, len)| matches_v4(ip, *net, *len))
    }

    fn is_blocked_v6(&self, ip: Ipv6Addr) -> bool {
        let seg = ip.segments();
        let reserved =
            ip.is_unspecified() || ip.is_loopback() || (seg[0] & 0xfe00) == 0xfc00 || (seg[0] & 0xffc0) == 0xfe80;
        reserved || self.home_v6.iter().any(|(net, len)| matches_v6(ip, *net, *len))
    }
}

fn matches_prefix(ip: IpAddr, net: IpAddr, len: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => matches_v4(a, b, len),
        (IpAddr::V6(a), IpAddr::V6(b)) => matches_v6(a, b, len),
        _ => false,
    }
}

fn matches_v4(ip: Ipv4Addr, net: Ipv4Addr, len: u8) -> bool {
    let mask = u32::MAX.checked_shl(32 - u32::from(len.min(32))).unwrap_or(0);
    (u32::from(ip) & mask) == (u32::from(net) & mask)
}

fn matches_v6(ip: Ipv6Addr, net: Ipv6Addr, len: u8) -> bool {
    let mask = u128::MAX.checked_shl(128 - u32::from(len.min(128))).unwrap_or(0);
    (u128::from(ip) & mask) == (u128::from(net) & mask)
}

/// Removes blocked A and AAAA records from Answer and Additional sections.
/// Returns the original bytes untouched when nothing is blocked (RFC 5625).
pub fn filter_response(resp: &[u8], qname_lower: &str, policy: &RebindPolicy) -> Vec<u8> {
    if !policy.enable || policy.is_domain_exempt(qname_lower) {
        return resp.to_vec();
    }
    let Some(header) = parse_header(resp) else {
        return resp.to_vec();
    };
    let mut has_blocked = false;
    let walked = walk_rrs(resp, &header, |section, rr| {
        if (section == 0 || section == 2) && rr_is_blocked(resp, rr.rtype, rr.rdata_start, rr.rdata_end, policy) {
            has_blocked = true;
        }
    });
    if walked.is_none() || !has_blocked {
        return resp.to_vec();
    }
    rebuild_without_blocked(resp, &header, policy).unwrap_or_else(|| resp.to_vec())
}

fn rr_is_blocked(msg: &[u8], rtype: u16, start: usize, end: usize, policy: &RebindPolicy) -> bool {
    let rdata = match msg.get(start..end) {
        Some(bytes) => bytes,
        None => return false,
    };
    match (rtype, rdata.len()) {
        (TYPE_A, 4) => {
            let ip = Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]);
            policy.is_blocked_ip(IpAddr::V4(ip))
        }
        (TYPE_AAAA, 16) => {
            let octets: [u8; 16] = rdata.try_into().unwrap();
            policy.is_blocked_ip(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        _ => false,
    }
}

/// Rebuilds a response without blocked A/AAAA RRs, decompressing domain names so
/// compression pointers never break after dropping earlier records.
fn rebuild_without_blocked(resp: &[u8], header: &crate::wire::Header, policy: &RebindPolicy) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(resp.len());
    out.extend_from_slice(&resp[..HEADER_LEN]);
    let mut q_pos = HEADER_LEN;
    for _ in 0..header.qdcount {
        let (name_wire, after) = read_name_wire(resp, q_pos)?;
        if after + 4 > resp.len() {
            return None;
        }
        out.extend_from_slice(&name_wire);
        out.extend_from_slice(&resp[after..after + 4]);
        q_pos = after + 4;
    }
    if skip_questions(resp, header.qdcount)? != q_pos {
        return None;
    }
    let mut counts = [0u16; 3];
    walk_rrs(resp, header, |section, rr| {
        if (section == 0 || section == 2) && rr_is_blocked(resp, rr.rtype, rr.rdata_start, rr.rdata_end, policy) {
            return;
        }
        let Some((owner_wire, _)) = read_name_wire(resp, rr.name_start) else {
            return;
        };
        let Some(rdata) = decompress_rdata(resp, rr.rtype, rr.rdata_start, rr.rdata_end) else {
            return;
        };
        out.extend_from_slice(&owner_wire);
        out.extend_from_slice(&rr.rtype.to_be_bytes());
        out.extend_from_slice(&rr.rclass.to_be_bytes());
        out.extend_from_slice(&rr.ttl.to_be_bytes());
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(&rdata);
        counts[usize::from(section)] = counts[usize::from(section)].saturating_add(1);
    })?;
    out[6..8].copy_from_slice(&counts[0].to_be_bytes());
    out[8..10].copy_from_slice(&counts[1].to_be_bytes());
    out[10..12].copy_from_slice(&counts[2].to_be_bytes());
    Some(out)
}

/// Decompresses domain names in known RFC 1035 RDATA types; copies all other RDATA
/// verbatim per RFC 3597 section 4.
fn decompress_rdata(msg: &[u8], rtype: u16, start: usize, end: usize) -> Option<Vec<u8>> {
    match rtype {
        TYPE_NS | TYPE_CNAME | TYPE_PTR | TYPE_DNAME => {
            let (name, after) = read_name_wire(msg, start)?;
            (after == end).then_some(name)
        }
        TYPE_MX => {
            if start + 2 > end {
                return None;
            }
            let (name, after) = read_name_wire(msg, start + 2)?;
            if after != end {
                return None;
            }
            let mut out = msg[start..start + 2].to_vec();
            out.extend_from_slice(&name);
            Some(out)
        }
        TYPE_SRV => {
            if start + 6 > end {
                return None;
            }
            let (name, after) = read_name_wire(msg, start + 6)?;
            if after != end {
                return None;
            }
            let mut out = msg[start..start + 6].to_vec();
            out.extend_from_slice(&name);
            Some(out)
        }
        TYPE_SOA => {
            let (mname, after_m) = read_name_wire(msg, start)?;
            let (rname, after_r) = read_name_wire(msg, after_m)?;
            if after_r + 20 != end {
                return None;
            }
            let mut out = mname;
            out.extend_from_slice(&rname);
            out.extend_from_slice(&msg[after_r..end]);
            Some(out)
        }
        TYPE_OPT => Some(msg.get(start..end)?.to_vec()),
        _ => Some(msg.get(start..end)?.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::tests::make_query;
    use crate::wire::{RCODE_NOERROR, build_response, walk_rrs};

    #[test]
    fn blocks_private_and_home_ranges_unless_exempt() {
        let mut policy = RebindPolicy::default();
        policy.home_v4.push((Ipv4Addr::new(198, 18, 0, 0), 16));
        policy.home_v6.push(("2001:db8:100:1::".parse().unwrap(), 64));

        for blocked in [
            "0.0.0.1",
            "10.0.0.5",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.5.4",
            "192.168.1.1",
            "198.18.0.5",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.1",
            "2001:db8:100:1::42",
        ] {
            assert!(policy.is_blocked_ip(blocked.parse().unwrap()), "{blocked}");
        }
        for allowed in ["198.51.100.80", "203.0.113.10", "172.32.0.1", "2001:db8:80::80"] {
            assert!(!policy.is_blocked_ip(allowed.parse().unwrap()), "{allowed}");
        }

        policy.ip_exceptions.push(("192.168.1.0".parse().unwrap(), 24));
        assert!(!policy.is_blocked_ip("192.168.1.50".parse().unwrap()));
        assert!(policy.is_blocked_ip("192.168.2.50".parse().unwrap()));

        policy.domain_exceptions.push("plex.direct".into());
        assert!(policy.is_domain_exempt("plex.direct"));
        assert!(policy.is_domain_exempt("1-2-3.abc.plex.direct"));
        assert!(!policy.is_domain_exempt("evilplex.direct"));
    }

    #[test]
    fn strips_blocked_records_and_keeps_public_and_unknown_types() {
        let q = make_query(0x0102, "rebind.test", TYPE_A, true, None, false);
        let resp = build_response(
            &q,
            RCODE_NOERROR,
            false,
            false,
            &[
                ("", TYPE_A, &[192, 168, 1, 1]),
                ("", TYPE_A, &[198, 51, 100, 80]),
                ("", 65534, &[0xde, 0xad, 0xbe, 0xef]),
            ],
        );
        let filtered = filter_response(&resp, "rebind.test", &RebindPolicy::default());
        let h = parse_header(&filtered).unwrap();
        assert_eq!(h.ancount, 2);
        let mut seen = Vec::new();
        walk_rrs(&filtered, &h, |_, rr| seen.push((rr.rtype, filtered[rr.rdata_start..rr.rdata_end].to_vec())))
            .unwrap();
        assert_eq!(seen, vec![(TYPE_A, vec![198, 51, 100, 80]), (65534, vec![0xde, 0xad, 0xbe, 0xef])]);
    }

    #[test]
    fn preserves_clean_response_byte_for_byte() {
        let q = make_query(0x0102, "clean.test", TYPE_A, true, Some(1232), false);
        let resp = build_response(&q, RCODE_NOERROR, false, true, &[("", 65534, &[1, 2, 3, 4])]);
        assert_eq!(filter_response(&resp, "clean.test", &RebindPolicy::default()), resp);
    }

    #[test]
    fn decompresses_cname_when_dropping_blocked_a() {
        let q = make_query(0x0102, "alias.test", TYPE_A, true, None, false);
        let mut cname = Vec::new();
        assert!(crate::wire::write_name(&mut cname, "target.test"));
        let resp = build_response(
            &q,
            RCODE_NOERROR,
            false,
            false,
            &[("", TYPE_CNAME, &cname), ("target.test", TYPE_A, &[10, 0, 0, 1])],
        );
        let filtered = filter_response(&resp, "alias.test", &RebindPolicy::default());
        let h = parse_header(&filtered).unwrap();
        assert_eq!(h.ancount, 1);
        let mut seen = Vec::new();
        walk_rrs(&filtered, &h, |_, rr| {
            let (name, _) = crate::wire::read_name(&filtered, rr.name_start).unwrap();
            let (target, _) = crate::wire::read_name(&filtered, rr.rdata_start).unwrap();
            seen.push((name, rr.rtype, target));
        })
        .unwrap();
        assert_eq!(seen, vec![("alias.test".into(), TYPE_CNAME, "target.test".into())]);
    }
}
