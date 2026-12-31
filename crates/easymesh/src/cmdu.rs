//! IEEE 1905.1 CMDU framing, Ethernet encapsulation, fragmentation, reassembly, and MID dedup.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

pub const ETH_TYPE_1905: u16 = 0x893a;
pub const MULTICAST_1905: [u8; 6] = [0x01, 0x80, 0xc2, 0x00, 0x00, 0x13];
pub const MAX_ETH_MTU: usize = 1500;
const ETH_HDR_LEN: usize = 14;
const CMDU_HDR_LEN: usize = 8;
const EOM_LEN: usize = 3;
const FLAG_LAST_FRAGMENT: u8 = 0x80;
const FLAG_RELAY: u8 = 0x40;

pub const MSG_TOPOLOGY_DISCOVERY: u16 = 0x0000;
pub const MSG_TOPOLOGY_QUERY: u16 = 0x0002;
pub const MSG_TOPOLOGY_RESPONSE: u16 = 0x0003;
pub const MSG_LINK_METRIC_QUERY: u16 = 0x0005;
pub const MSG_LINK_METRIC_RESPONSE: u16 = 0x0006;
pub const MSG_AP_AUTOCONFIG_SEARCH: u16 = 0x0007;
pub const MSG_AP_AUTOCONFIG_RESPONSE: u16 = 0x0008;
pub const MSG_AP_AUTOCONFIG_WSC: u16 = 0x0009;
pub const MSG_AP_AUTOCONFIG_RENEW: u16 = 0x000a;
pub const MSG_MULTI_AP_POLICY_CONFIG_REQUEST: u16 = 0x8003;
pub const MSG_OPERATING_CHANNEL_REPORT: u16 = 0x8008;
pub const MSG_AP_METRICS_QUERY: u16 = 0x800b;
pub const MSG_AP_METRICS_RESPONSE: u16 = 0x800c;
pub const MSG_ASSOC_STA_LINK_METRICS_QUERY: u16 = 0x800d;
pub const MSG_ASSOC_STA_LINK_METRICS_RESPONSE: u16 = 0x800e;
pub const MSG_UNASSOC_STA_LINK_METRICS_QUERY: u16 = 0x800f;
pub const MSG_UNASSOC_STA_LINK_METRICS_RESPONSE: u16 = 0x8010;
pub const MSG_BEACON_METRICS_QUERY: u16 = 0x8011;
pub const MSG_BEACON_METRICS_RESPONSE: u16 = 0x8012;
pub const MSG_CLIENT_STEERING_REQUEST: u16 = 0x8014;
pub const MSG_CLIENT_STEERING_BTM_REPORT: u16 = 0x8015;
pub const MSG_CLIENT_ASSOC_CONTROL_REQUEST: u16 = 0x8016;
pub const MSG_STEERING_COMPLETED: u16 = 0x8017;
pub const MSG_BACKHAUL_STEERING_REQUEST: u16 = 0x8019;
pub const MSG_BACKHAUL_STEERING_RESPONSE: u16 = 0x801a;

/// One raw TLV preserved verbatim (including unknown and vendor-specific TLVs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawTlv {
    pub kind: u8,
    pub value: Vec<u8>,
}

impl RawTlv {
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        out.extend_from_slice(&(self.value.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.value);
    }
}

/// Decoded IEEE 1905.1 Control Message Data Unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmdu {
    pub msg_type: u16,
    pub mid: u16,
    pub relay: bool,
    pub tlvs: Vec<RawTlv>,
}

/// Parsed Ethernet + CMDU header plus raw TLV stream bytes (before reassembly).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragment {
    pub dst: [u8; 6],
    pub src: [u8; 6],
    pub msg_type: u16,
    pub mid: u16,
    pub frag_id: u8,
    pub last: bool,
    pub relay: bool,
    pub body: Vec<u8>,
}

impl Cmdu {
    pub fn new(msg_type: u16, mid: u16, relay: bool, tlvs: Vec<RawTlv>) -> Self {
        Self { msg_type, mid, relay, tlvs }
    }

    /// Encodes this CMDU into one or more Ethernet frames fitting within `mtu` bytes.
    pub fn encode_frames(&self, src: [u8; 6], dst: [u8; 6], mtu: usize) -> Vec<Vec<u8>> {
        let max_body = mtu.saturating_sub(ETH_HDR_LEN + CMDU_HDR_LEN + EOM_LEN).max(16);
        let mut raw_tlvs = Vec::new();
        for tlv in &self.tlvs {
            if tlv.kind == 0 {
                continue;
            }
            tlv.encode_into(&mut raw_tlvs);
        }
        let mut chunks: Vec<&[u8]> = if raw_tlvs.is_empty() { vec![&[]] } else { raw_tlvs.chunks(max_body).collect() };
        if chunks.len() > 256 {
            chunks.truncate(256);
        }
        let last_idx = chunks.len() - 1;
        chunks
            .into_iter()
            .enumerate()
            .map(|(idx, chunk)| {
                let mut frame = Vec::with_capacity(ETH_HDR_LEN + CMDU_HDR_LEN + chunk.len() + EOM_LEN);
                frame.extend_from_slice(&dst);
                frame.extend_from_slice(&src);
                frame.extend_from_slice(&ETH_TYPE_1905.to_be_bytes());
                // CMDU header: version=0, reserved=0, msg_type, mid, frag_id, flags.
                frame.push(0);
                frame.push(0);
                frame.extend_from_slice(&self.msg_type.to_be_bytes());
                frame.extend_from_slice(&self.mid.to_be_bytes());
                frame.push(idx as u8);
                let mut flags = 0u8;
                if idx == last_idx {
                    flags |= FLAG_LAST_FRAGMENT;
                }
                if self.relay {
                    flags |= FLAG_RELAY;
                }
                frame.push(flags);
                frame.extend_from_slice(chunk);
                // End-of-Message TLV terminates every fragment.
                frame.extend_from_slice(&[0x00, 0x00, 0x00]);
                frame
            })
            .collect()
    }
}

/// Decodes an Ethernet frame carrying IEEE 1905.1 EtherType `0x893a`.
pub fn decode_frame(frame: &[u8]) -> Option<Fragment> {
    if frame.len() < ETH_HDR_LEN + CMDU_HDR_LEN {
        return None;
    }
    let eth_type = u16::from_be_bytes([frame[12], frame[13]]);
    if eth_type != ETH_TYPE_1905 {
        return None;
    }
    let version = frame[ETH_HDR_LEN];
    if version != 0 {
        return None;
    }
    let dst = frame[0..6].try_into().ok()?;
    let src = frame[6..12].try_into().ok()?;
    let msg_type = u16::from_be_bytes([frame[ETH_HDR_LEN + 2], frame[ETH_HDR_LEN + 3]]);
    let mid = u16::from_be_bytes([frame[ETH_HDR_LEN + 4], frame[ETH_HDR_LEN + 5]]);
    let frag_id = frame[ETH_HDR_LEN + 6];
    let flags = frame[ETH_HDR_LEN + 7];
    let last = flags & FLAG_LAST_FRAGMENT != 0;
    let relay = flags & FLAG_RELAY != 0;
    let mut body = frame[ETH_HDR_LEN + CMDU_HDR_LEN..].to_vec();
    // Strip trailing End-of-Message TLV (`0x00, 0x00, 0x00`) if present at the tail.
    if body.len() >= EOM_LEN && body[body.len() - EOM_LEN..] == [0, 0, 0] {
        body.truncate(body.len() - EOM_LEN);
    } else if let Some(eom) = find_fragment_eom(&body) {
        body.truncate(eom);
    }
    Some(Fragment { dst, src, msg_type, mid, frag_id, last, relay, body })
}

fn find_fragment_eom(data: &[u8]) -> Option<usize> {
    let mut off = 0;
    while off + 3 <= data.len() {
        let kind = data[off];
        let len = u16::from_be_bytes([data[off + 1], data[off + 2]]) as usize;
        if kind == 0 && len == 0 {
            return Some(off);
        }
        let next = off + 3 + len;
        if next > data.len() {
            return None;
        }
        off = next;
    }
    None
}

/// Parses a complete reassembled TLV stream into `RawTlv` entries.
pub fn parse_tlvs(data: &[u8]) -> Option<Vec<RawTlv>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + 3 <= data.len() {
        let kind = data[off];
        let len = u16::from_be_bytes([data[off + 1], data[off + 2]]) as usize;
        off += 3;
        if kind == 0 && len == 0 {
            break;
        }
        if off + len > data.len() {
            return None;
        }
        out.push(RawTlv { kind, value: data[off..off + len].to_vec() });
        off += len;
    }
    Some(out)
}

struct Partial {
    msg_type: u16,
    relay: bool,
    started: Instant,
    last_id: Option<u8>,
    parts: BTreeMap<u8, Vec<u8>>,
}

/// Reassembles fragmented IEEE 1905.1 CMDUs keyed by `(src, msg_type, mid)`.
pub struct Reassembler {
    pending: BTreeMap<([u8; 6], u16, u16), Partial>,
    max_age: Duration,
    max_entries: usize,
}

impl Default for Reassembler {
    fn default() -> Self {
        Self::new(Duration::from_secs(2), 64)
    }
}

impl Reassembler {
    pub fn new(max_age: Duration, max_entries: usize) -> Self {
        Self { pending: BTreeMap::new(), max_age, max_entries }
    }

    /// Feeds one decoded fragment and returns the completed CMDU when all fragments arrive.
    pub fn push(&mut self, frag: Fragment, now: Instant) -> Option<([u8; 6], [u8; 6], Cmdu)> {
        self.pending.retain(|_, p| now.saturating_duration_since(p.started) <= self.max_age);

        // Fast path for single-fragment CMDUs.
        if frag.frag_id == 0 && frag.last {
            let tlvs = parse_tlvs(&frag.body)?;
            return Some((
                frag.src,
                frag.dst,
                Cmdu { msg_type: frag.msg_type, mid: frag.mid, relay: frag.relay, tlvs },
            ));
        }

        let key = (frag.src, frag.msg_type, frag.mid);
        if !self.pending.contains_key(&key) && self.pending.len() >= self.max_entries {
            let oldest = self.pending.iter().min_by_key(|(_, p)| p.started).map(|(k, _)| *k)?;
            self.pending.remove(&oldest);
        }
        let entry = self.pending.entry(key).or_insert_with(|| Partial {
            msg_type: frag.msg_type,
            relay: frag.relay,
            started: now,
            last_id: None,
            parts: BTreeMap::new(),
        });
        entry.parts.entry(frag.frag_id).or_insert(frag.body);
        if frag.last {
            entry.last_id = Some(frag.frag_id);
        }
        let last_id = entry.last_id?;
        if (0..=last_id).any(|id| !entry.parts.contains_key(&id)) {
            return None;
        }
        let done = self.pending.remove(&key)?;
        let mut combined = Vec::new();
        for id in 0..=last_id {
            if let Some(chunk) = done.parts.get(&id) {
                combined.extend_from_slice(chunk);
            }
        }
        let tlvs = parse_tlvs(&combined)?;
        Some((frag.src, frag.dst, Cmdu { msg_type: done.msg_type, mid: frag.mid, relay: done.relay, tlvs }))
    }
}

/// Bounded deduplication ring for `(src, msg_type, mid)` tuples.
pub struct MidCache {
    seen: VecDeque<([u8; 6], u16, u16, Instant)>,
    capacity: usize,
    ttl: Duration,
}

impl Default for MidCache {
    fn default() -> Self {
        Self::new(256, Duration::from_secs(5))
    }
}

impl MidCache {
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        Self { seen: VecDeque::new(), capacity, ttl }
    }

    /// Returns `true` if this message was not seen recently and records it.
    pub fn accept(&mut self, src: [u8; 6], msg_type: u16, mid: u16, now: Instant) -> bool {
        while let Some((_, _, _, ts)) = self.seen.front() {
            if now.saturating_duration_since(*ts) > self.ttl {
                self.seen.pop_front();
            } else {
                break;
            }
        }
        if self.seen.iter().any(|(s, t, m, _)| *s == src && *t == msg_type && *m == mid) {
            return false;
        }
        if self.seen.len() >= self.capacity {
            self.seen.pop_front();
        }
        self.seen.push_back((src, msg_type, mid, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_single_and_fragmented_cmdus_preserving_unknown_tlvs() {
        let src = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        let unknown = RawTlv { kind: 0x0b, value: vec![0x00, 0x37, 0x2a, 0xde, 0xad, 0xbe, 0xef] };
        let big = RawTlv { kind: 0x11, value: (0..2200).map(|i| (i & 0xff) as u8).collect() };
        let cmdu = Cmdu::new(MSG_AP_AUTOCONFIG_WSC, 42, true, vec![unknown.clone(), big.clone()]);

        let frames = cmdu.encode_frames(src, MULTICAST_1905, MAX_ETH_MTU);
        assert!(frames.len() >= 2);
        for f in &frames {
            assert!(f.len() <= MAX_ETH_MTU);
        }

        let mut reasm = Reassembler::default();
        let now = Instant::now();
        // Deliver out of order to verify fragment sequencing.
        assert!(reasm.push(decode_frame(&frames[1]).unwrap(), now).is_none());
        let (got_src, got_dst, got) = reasm.push(decode_frame(&frames[0]).unwrap(), now).unwrap();
        assert_eq!(got_src, src);
        assert_eq!(got_dst, MULTICAST_1905);
        assert_eq!(got.msg_type, MSG_AP_AUTOCONFIG_WSC);
        assert_eq!(got.mid, 42);
        assert!(got.relay);
        assert_eq!(got.tlvs, vec![unknown, big]);
    }

    #[test]
    fn mid_cache_drops_duplicates_and_expires() {
        let src = [0x02, 0, 0, 0, 0, 1];
        let t0 = Instant::now();
        let mut cache = MidCache::new(4, Duration::from_secs(2));
        assert!(cache.accept(src, MSG_AP_AUTOCONFIG_SEARCH, 7, t0));
        assert!(!cache.accept(src, MSG_AP_AUTOCONFIG_SEARCH, 7, t0 + Duration::from_secs(1)));
        assert!(cache.accept(src, MSG_AP_AUTOCONFIG_SEARCH, 7, t0 + Duration::from_secs(3)));
    }
}
