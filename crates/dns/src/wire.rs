//! DNS wire format parsing, validation, rewriting, and local response building
//! (RFC 1035, RFC 3597, RFC 5452, RFC 5625, RFC 6891).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const HEADER_LEN: usize = 12;
pub const TYPE_A: u16 = 1;
pub const TYPE_NS: u16 = 2;
pub const TYPE_CNAME: u16 = 5;
pub const TYPE_SOA: u16 = 6;
pub const TYPE_PTR: u16 = 12;
pub const TYPE_MX: u16 = 15;
pub const TYPE_AAAA: u16 = 28;
pub const TYPE_SRV: u16 = 33;
pub const TYPE_DNAME: u16 = 39;
pub const TYPE_OPT: u16 = 41;
pub const CLASS_IN: u16 = 1;

pub const RCODE_NOERROR: u8 = 0;
pub const RCODE_FORMERR: u8 = 1;
pub const RCODE_SERVFAIL: u8 = 2;
pub const RCODE_NXDOMAIN: u8 = 3;

const FLAG_QR: u16 = 0x8000;
const FLAG_AA: u16 = 0x0400;
const FLAG_TC: u16 = 0x0200;
const FLAG_RD: u16 = 0x0100;
const FLAG_RA: u16 = 0x0080;
const FLAG_CD: u16 = 0x0010;
const EDNS_DO: u32 = 0x0000_8000;
const MAX_JUMPS: usize = 16;
const MAX_NAME_LEN: usize = 255;
pub const MIN_UDP_PAYLOAD: usize = 512;
pub const MAX_UDP_PAYLOAD: usize = 4096;
pub const EDNS_ADVERTISED_SIZE: u16 = 1232;
pub const MAX_NEG_TTL: u32 = 300;
pub const LOCAL_TTL: u32 = 60;

/// Minimal 11-byte OPT pseudo-RR (RFC 6891).
const MINIMAL_OPT: [u8; 11] = [
    0x00,
    (TYPE_OPT >> 8) as u8,
    (TYPE_OPT & 0xff) as u8,
    (EDNS_ADVERTISED_SIZE >> 8) as u8,
    (EDNS_ADVERTISED_SIZE & 0xff) as u8,
    0,
    0,
    0,
    0,
    0,
    0,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub id: u16,
    pub flags: u16,
    pub qdcount: u16,
    pub ancount: u16,
    pub nscount: u16,
    pub arcount: u16,
}

impl Header {
    pub fn qr(&self) -> bool {
        self.flags & FLAG_QR != 0
    }
    pub fn opcode(&self) -> u8 {
        ((self.flags >> 11) & 0x0f) as u8
    }
    pub fn tc(&self) -> bool {
        self.flags & FLAG_TC != 0
    }
    pub fn rd(&self) -> bool {
        self.flags & FLAG_RD != 0
    }
    pub fn cd(&self) -> bool {
        self.flags & FLAG_CD != 0
    }
    pub fn rcode(&self) -> u8 {
        (self.flags & 0x0f) as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub name_lower: String,
    pub qtype: u16,
    pub qclass: u16,
    pub end_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptInfo {
    pub udp_size: usize,
    pub do_bit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RrSpan {
    pub name_start: usize,
    pub rtype: u16,
    pub rclass: u16,
    pub ttl_offset: usize,
    pub ttl: u32,
    pub rdata_start: usize,
    pub rdata_end: usize,
}

pub fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

pub fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub fn parse_header(bytes: &[u8]) -> Option<Header> {
    if bytes.len() < HEADER_LEN {
        return None;
    }
    Some(Header {
        id: read_u16(bytes, 0)?,
        flags: read_u16(bytes, 2)?,
        qdcount: read_u16(bytes, 4)?,
        ancount: read_u16(bytes, 6)?,
        nscount: read_u16(bytes, 8)?,
        arcount: read_u16(bytes, 10)?,
    })
}

/// Reads a DNS domain name starting at `offset` with compression loop protection.
/// Returns `(lowercase_dotted_name_without_trailing_dot, offset_after_name_in_packet)`.
pub fn read_name(msg: &[u8], offset: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let end = decode_name(msg, offset, |label| labels.push(String::from_utf8_lossy(label).to_ascii_lowercase()))?;
    Some((labels.join("."), end))
}

/// Encodes the expanded uncompressed wire form of a domain name at `offset`.
pub fn read_name_wire(msg: &[u8], offset: usize) -> Option<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let end = decode_name(msg, offset, |label| {
        out.push(label.len() as u8);
        out.extend_from_slice(label);
    })?;
    out.push(0);
    Some((out, end))
}

fn decode_name(msg: &[u8], start: usize, mut on_label: impl FnMut(&[u8])) -> Option<usize> {
    let mut pos = start;
    let mut end = None;
    let mut jumps = 0;
    let mut total = 0usize;
    loop {
        let len = *msg.get(pos)?;
        match len & 0xc0 {
            0xc0 => {
                let lo = *msg.get(pos + 1)?;
                let target = usize::from(len & 0x3f) << 8 | usize::from(lo);
                if target >= msg.len() || jumps >= MAX_JUMPS {
                    return None;
                }
                if end.is_none() {
                    end = Some(pos + 2);
                }
                jumps += 1;
                pos = target;
            }
            0x00 => {
                if len == 0 {
                    return Some(end.unwrap_or(pos + 1));
                }
                let count = usize::from(len);
                total += count + 1;
                if total >= MAX_NAME_LEN {
                    return None;
                }
                let label = msg.get(pos + 1..pos + 1 + count)?;
                on_label(label);
                pos += 1 + count;
            }
            _ => return None,
        }
    }
}

/// Writes an ASCII dotted name in uncompressed DNS wire format.
pub fn write_name(out: &mut Vec<u8>, name: &str) -> bool {
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() {
        out.push(0);
        return true;
    }
    let mut total = 1usize;
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        total += label.len() + 1;
        if total > MAX_NAME_LEN {
            return false;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    true
}

/// Parses the first question in a DNS packet.
pub fn parse_question(msg: &[u8], header: &Header) -> Option<Question> {
    if header.qdcount == 0 {
        return None;
    }
    let (name_lower, after_name) = read_name(msg, HEADER_LEN)?;
    let qtype = read_u16(msg, after_name)?;
    let qclass = read_u16(msg, after_name + 2)?;
    Some(Question { name_lower, qtype, qclass, end_offset: after_name + 4 })
}

/// Skips all `qdcount` questions and returns the offset of the Answer section.
pub fn skip_questions(msg: &[u8], qdcount: u16) -> Option<usize> {
    let mut pos = HEADER_LEN;
    for _ in 0..qdcount {
        let (_, next) = read_name(msg, pos)?;
        if next + 4 > msg.len() {
            return None;
        }
        pos = next + 4;
    }
    Some(pos)
}

/// Reads one RR starting at `offset`.
pub fn parse_rr(msg: &[u8], offset: usize) -> Option<RrSpan> {
    let (_, after_name) = read_name(msg, offset)?;
    let rtype = read_u16(msg, after_name)?;
    let rclass = read_u16(msg, after_name + 2)?;
    let ttl_offset = after_name + 4;
    let ttl = read_u32(msg, ttl_offset)?;
    let rdlen = usize::from(read_u16(msg, after_name + 8)?);
    let rdata_start = after_name + 10;
    let rdata_end = rdata_start.checked_add(rdlen)?;
    if rdata_end > msg.len() {
        return None;
    }
    Some(RrSpan { name_start: offset, rtype, rclass, ttl_offset, ttl, rdata_start, rdata_end })
}

/// Walks all RRs in Answer, Authority, and Additional sections.
/// Calls `on_rr(section_index, span)` where `0 = Answer`, `1 = Authority`, `2 = Additional`.
pub fn walk_rrs(msg: &[u8], header: &Header, mut on_rr: impl FnMut(u8, RrSpan)) -> Option<usize> {
    let mut pos = skip_questions(msg, header.qdcount)?;
    for (section, count) in [(0u8, header.ancount), (1u8, header.nscount), (2u8, header.arcount)] {
        for _ in 0..count {
            let rr = parse_rr(msg, pos)?;
            on_rr(section, rr);
            pos = rr.rdata_end;
        }
    }
    Some(pos)
}

/// Extracts OPT pseudo-RR metadata from the Additional section of a query or response.
pub fn parse_opt(msg: &[u8], header: &Header) -> Option<OptInfo> {
    let mut opt = None;
    let _ = walk_rrs(msg, header, |section, rr| {
        if section == 2 && rr.rtype == TYPE_OPT && opt.is_none() {
            let udp_size = usize::from(rr.rclass).clamp(MIN_UDP_PAYLOAD, MAX_UDP_PAYLOAD);
            let do_bit = rr.ttl & EDNS_DO != 0;
            opt = Some(OptInfo { udp_size, do_bit });
        }
    });
    opt
}

/// Computes the cacheable TTL in seconds for a response, or `0` if it should not be cached.
pub fn extract_ttl(msg: &[u8], header: &Header) -> u32 {
    let rcode = header.rcode();
    if header.tc() || (rcode != RCODE_NOERROR && rcode != RCODE_NXDOMAIN) {
        return 0;
    }
    let mut min_answer: Option<u32> = None;
    let mut min_neg: Option<u32> = None;
    let parsed = walk_rrs(msg, header, |section, rr| {
        if rr.rtype == TYPE_OPT {
            return;
        }
        if section == 0 {
            min_answer = Some(min_answer.map_or(rr.ttl, |cur| cur.min(rr.ttl)));
        } else if section == 1
            && rr.rtype == TYPE_SOA
            && let Some(soa_min) = soa_minimum_ttl(msg, &rr)
        {
            let ttl = rr.ttl.min(soa_min).min(MAX_NEG_TTL);
            min_neg = Some(min_neg.map_or(ttl, |cur| cur.min(ttl)));
        }
    });
    if parsed.is_none() {
        return 0;
    }
    if rcode == RCODE_NXDOMAIN {
        return min_neg.unwrap_or(0);
    }
    min_answer.or(min_neg).unwrap_or(0)
}

fn soa_minimum_ttl(msg: &[u8], rr: &RrSpan) -> Option<u32> {
    let (_, after_mname) = read_name(msg, rr.rdata_start)?;
    let (_, after_rname) = read_name(msg, after_mname)?;
    if after_rname + 20 > rr.rdata_end {
        return None;
    }
    read_u32(msg, after_rname + 16)
}

/// Rewrites TXID, RD bit, and decrements TTLs of non-OPT RRs by `elapsed_secs`.
pub fn rewrite_for_client(resp: &[u8], client_id: u16, client_rd: bool, elapsed_secs: u32) -> Vec<u8> {
    let mut out = resp.to_vec();
    let Some(header) = parse_header(&out) else {
        return out;
    };
    out[0..2].copy_from_slice(&client_id.to_be_bytes());
    let mut flags = header.flags & !FLAG_RD;
    if client_rd {
        flags |= FLAG_RD;
    }
    out[2..4].copy_from_slice(&flags.to_be_bytes());
    if elapsed_secs > 0 {
        let mut updates = Vec::new();
        if walk_rrs(&out, &header, |_, rr| {
            if rr.rtype != TYPE_OPT {
                updates.push((rr.ttl_offset, rr.ttl.saturating_sub(elapsed_secs)));
            }
        })
        .is_some()
        {
            for (offset, ttl) in updates {
                out[offset..offset + 4].copy_from_slice(&ttl.to_be_bytes());
            }
        }
    }
    out
}

/// Copies a query with only the 2-byte transaction ID replaced (RFC 5625).
pub fn replace_txid(query: &[u8], txid: u16) -> Vec<u8> {
    let mut out = query.to_vec();
    if out.len() >= 2 {
        out[0..2].copy_from_slice(&txid.to_be_bytes());
    }
    out
}

/// Truncates a DNS response for UDP if it exceeds `max_udp_size`.
pub fn truncate_for_udp(resp: &[u8], max_udp_size: usize, has_client_opt: bool) -> Vec<u8> {
    if resp.len() <= max_udp_size {
        return resp.to_vec();
    }
    let Some(header) = parse_header(resp) else {
        return resp.to_vec();
    };
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&header.id.to_be_bytes());
    out.extend_from_slice(&(header.flags | FLAG_TC).to_be_bytes());
    let q_end = if header.qdcount == 1 { skip_questions(resp, 1) } else { None };
    let qdcount = if q_end.is_some() { 1u16 } else { 0u16 };
    let arcount = if has_client_opt { 1u16 } else { 0u16 };
    out.extend_from_slice(&qdcount.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&arcount.to_be_bytes());
    if let Some(end) = q_end {
        out.extend_from_slice(&resp[HEADER_LEN..end]);
    }
    if has_client_opt {
        out.extend_from_slice(&MINIMAL_OPT);
    }
    out
}

/// RFC 5452 section 9.1 validation for an upstream response against the query we sent.
pub fn matches_query(query: &[u8], resp: &[u8], expected_txid: u16) -> bool {
    let (Some(qh), Some(rh)) = (parse_header(query), parse_header(resp)) else {
        return false;
    };
    if !rh.qr() || rh.id != expected_txid {
        return false;
    }
    if qh.qdcount == 1 {
        let (Some(qq), Some(rq)) = (parse_question(query, &qh), parse_question(resp, &rh)) else {
            return false;
        };
        if rh.qdcount != 1 {
            return false;
        }
        return qq.name_lower == rq.name_lower && qq.qtype == rq.qtype && qq.qclass == rq.qclass;
    }
    true
}

/// Builds an authoritative or error response echoing the original question section.
pub fn build_response(query: &[u8], rcode: u8, aa: bool, has_opt: bool, answers: &[(&str, u16, &[u8])]) -> Vec<u8> {
    let header = parse_header(query);
    let id = header.as_ref().map_or(0, |h| h.id);
    let rd = header.as_ref().is_some_and(Header::rd);
    let q_end = header.as_ref().filter(|h| h.qdcount == 1).and_then(|_| skip_questions(query, 1));
    let mut flags = FLAG_QR | FLAG_RA | u16::from(rcode & 0x0f);
    if aa {
        flags |= FLAG_AA;
    }
    if rd {
        flags |= FLAG_RD;
    }
    let qdcount = if q_end.is_some() { 1u16 } else { 0u16 };
    let ancount = answers.len() as u16;
    let arcount = if has_opt { 1u16 } else { 0u16 };
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&qdcount.to_be_bytes());
    out.extend_from_slice(&ancount.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&arcount.to_be_bytes());
    if let Some(end) = q_end {
        out.extend_from_slice(&query[HEADER_LEN..end]);
    }
    for (name, rtype, rdata) in answers {
        // Point to the question name when answering the queried name verbatim.
        if q_end.is_some() && name.is_empty() {
            out.extend_from_slice(&[0xc0, 0x0c]);
        } else if !write_name(&mut out, name) {
            return build_response(query, RCODE_SERVFAIL, false, has_opt, &[]);
        }
        out.extend_from_slice(&rtype.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        out.extend_from_slice(&LOCAL_TTL.to_be_bytes());
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(rdata);
    }
    if has_opt {
        out.extend_from_slice(&MINIMAL_OPT);
    }
    out
}

/// Builds an authoritative local A or AAAA response for the queried name.
pub fn build_ip_response(query: &[u8], qtype: u16, ips: &[IpAddr], has_opt: bool) -> Vec<u8> {
    let mut rdatas = Vec::new();
    for ip in ips {
        match (qtype, ip) {
            (TYPE_A, IpAddr::V4(v4)) => rdatas.push((TYPE_A, v4.octets().to_vec())),
            (TYPE_AAAA, IpAddr::V6(v6)) => rdatas.push((TYPE_AAAA, v6.octets().to_vec())),
            _ => {}
        }
    }
    let refs = rdatas.iter().map(|(t, d)| ("", *t, d.as_slice())).collect::<Vec<_>>();
    build_response(query, RCODE_NOERROR, true, has_opt, &refs)
}

/// Builds an authoritative local PTR response.
pub fn build_ptr_response(query: &[u8], fqdn: &str, has_opt: bool) -> Vec<u8> {
    let mut rdata = Vec::new();
    if !write_name(&mut rdata, fqdn) {
        return build_response(query, RCODE_NXDOMAIN, true, has_opt, &[]);
    }
    build_response(query, RCODE_NOERROR, true, has_opt, &[("", TYPE_PTR, &rdata)])
}

/// Parses a `in-addr.arpa` or `ip6.arpa` reverse-lookup domain name into an `IpAddr`.
pub fn parse_reverse_name(name_lower: &str) -> Option<IpAddr> {
    if let Some(prefix) = name_lower.strip_suffix(".in-addr.arpa") {
        let mut parts = prefix.split('.').map(|p| p.parse::<u8>().ok()).collect::<Option<Vec<_>>>()?;
        if parts.len() != 4 {
            return None;
        }
        parts.reverse();
        return Some(IpAddr::V4(Ipv4Addr::new(parts[0], parts[1], parts[2], parts[3])));
    }
    if let Some(prefix) = name_lower.strip_suffix(".ip6.arpa") {
        let nibbles = prefix.split('.').collect::<Vec<_>>();
        if nibbles.len() != 32 || nibbles.iter().any(|n| n.len() != 1) {
            return None;
        }
        let mut bytes = [0u8; 16];
        for (i, pair) in nibbles.chunks(2).enumerate() {
            let lo = u8::from_str_radix(pair[0], 16).ok()?;
            let hi = u8::from_str_radix(pair[1], 16).ok()?;
            bytes[15 - i] = (hi << 4) | lo;
        }
        return Some(IpAddr::V6(Ipv6Addr::from(bytes)));
    }
    None
}

/// Exercises wire parsing, TTL rewriting, truncation, reverse lookup, and rebinding for `make fuzz`.
#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    if let Some(header) = parse_header(bytes) {
        let _ = parse_question(bytes, &header);
        let opt = parse_opt(bytes, &header);
        let _ = extract_ttl(bytes, &header);
        let _ = rewrite_for_client(bytes, 0x1234, true, 5);
        let _ = truncate_for_udp(bytes, 512, opt.is_some());
        let _ = matches_query(bytes, bytes, header.id);
        let qname = parse_question(bytes, &header).map(|q| {
            let _ = parse_reverse_name(&q.name_lower);
            q.name_lower
        });
        let policy = crate::rebind::RebindPolicy::default();
        let _ = crate::rebind::filter_response(bytes, qname.as_deref().unwrap_or(""), &policy);
    }
    let _ = build_response(bytes, RCODE_SERVFAIL, false, true, &[]);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn make_query(id: u16, name: &str, qtype: u16, rd: bool, edns_size: Option<u16>, do_bit: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&id.to_be_bytes());
        let flags = if rd { FLAG_RD } else { 0 };
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&u16::from(edns_size.is_some()).to_be_bytes());
        assert!(write_name(&mut out, name));
        out.extend_from_slice(&qtype.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        if let Some(size) = edns_size {
            out.push(0);
            out.extend_from_slice(&TYPE_OPT.to_be_bytes());
            out.extend_from_slice(&size.to_be_bytes());
            let ttl = if do_bit { EDNS_DO } else { 0 };
            out.extend_from_slice(&ttl.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
        }
        out
    }

    #[test]
    fn parses_question_opt_and_rewrites_ttl_without_touching_opt() {
        let q = make_query(0xabcd, "Example.COM.", TYPE_A, true, Some(1400), true);
        let qh = parse_header(&q).unwrap();
        let qq = parse_question(&q, &qh).unwrap();
        assert_eq!(qq.name_lower, "example.com");
        assert_eq!(qq.qtype, TYPE_A);
        let opt = parse_opt(&q, &qh).unwrap();
        assert_eq!(opt, OptInfo { udp_size: 1400, do_bit: true });

        let mut resp = build_response(&q, RCODE_NOERROR, false, true, &[("", TYPE_A, &[198, 51, 100, 1])]);
        // Set DO bit on OPT RR to make sure rewrite_for_client preserves it.
        let opt_ttl = resp.len() - 6;
        resp[opt_ttl..opt_ttl + 4].copy_from_slice(&EDNS_DO.to_be_bytes());
        let rewritten = rewrite_for_client(&resp, 0x4242, false, 25);
        let rh = parse_header(&rewritten).unwrap();
        assert_eq!(rh.id, 0x4242);
        assert!(!rh.rd());
        let mut ttls = Vec::new();
        walk_rrs(&rewritten, &rh, |_, rr| ttls.push((rr.rtype, rr.ttl))).unwrap();
        assert_eq!(ttls, vec![(TYPE_A, LOCAL_TTL - 25), (TYPE_OPT, EDNS_DO)]);
    }

    #[test]
    fn rejects_compression_pointer_loop() {
        let mut bad = vec![0u8; 16];
        bad[4..6].copy_from_slice(&1u16.to_be_bytes());
        bad[12] = 0xc0;
        bad[13] = 0x0c;
        assert!(read_name(&bad, 12).is_none());
    }

    #[test]
    fn truncates_large_udp_response_and_preserves_question() {
        let q = make_query(0x1111, "big.example", TYPE_A, true, Some(512), false);
        let big = vec![b'x'; 700];
        let resp = build_response(&q, RCODE_NOERROR, false, true, &[("", 16, &big)]);
        assert!(resp.len() > 512);
        let trunc = truncate_for_udp(&resp, 512, true);
        let h = parse_header(&trunc).unwrap();
        assert!(h.tc());
        assert_eq!((h.qdcount, h.ancount, h.nscount, h.arcount), (1, 0, 0, 1));
        assert_eq!(parse_question(&trunc, &h).unwrap().name_lower, "big.example");
    }

    #[test]
    fn validates_response_against_query() {
        let q = make_query(0x1234, "host.example", TYPE_A, true, None, false);
        let ok = build_response(&q, RCODE_NOERROR, false, false, &[("", TYPE_A, &[198, 51, 100, 1])]);
        assert!(matches_query(&q, &ok, 0x1234));
        assert!(!matches_query(&q, &ok, 0x5678));
        let other = make_query(0x1234, "evil.example", TYPE_A, true, None, false);
        let spoof = build_response(&other, RCODE_NOERROR, false, false, &[("", TYPE_A, &[198, 51, 100, 9])]);
        assert!(!matches_query(&q, &spoof, 0x1234));
    }

    #[test]
    fn parses_reverse_lookup_names() {
        assert_eq!(parse_reverse_name("1.1.168.192.in-addr.arpa"), Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
        assert_eq!(
            parse_reverse_name("1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa"),
            Some(IpAddr::V6(Ipv6Addr::LOCALHOST))
        );
        assert_eq!(parse_reverse_name("bad.in-addr.arpa"), None);
    }
}
