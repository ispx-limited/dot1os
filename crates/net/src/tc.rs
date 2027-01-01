//! Configures Linux traffic control (`tc`) qdiscs and reads live queueing statistics
//! over `NETLINK_ROUTE`, with no external `tc` binary.

use crate::netlink::Netlink;
use crate::talk::{ALL, NESTED, attribute, attributes};
use std::io;

const NEW_QDISC: u16 = 36;
const DELETE_QDISC: u16 = 37;
const GET_QDISC: u16 = 38;

const CREATE_OR_REPLACE: u16 = 0x400 | 0x100;

/// Parent handle for a root qdisc attached directly to an interface.
pub const TC_H_ROOT: u32 = 0xFFFF_FFFF;
/// Default root qdisc handle (`1:0`).
pub const ROOT_HANDLE: u32 = 0x0001_0000;
/// Default child parent under root TBF (`1:1`).
pub const TBF_CHILD_PARENT: u32 = 0x0001_0001;
/// Default child `fq_codel` handle (`10:0`).
pub const FQ_CODEL_HANDLE: u32 = 0x0010_0000;

// rtnetlink tc attribute IDs (`TCA_*`).
const TCA_KIND: u16 = 1;
const TCA_OPTIONS: u16 = 2;
const TCA_STATS2: u16 = 7;

// gen_stats attribute IDs (`TCA_STATS_*`).
const TCA_STATS_BASIC: u16 = 1;
const TCA_STATS_QUEUE: u16 = 3;
const TCA_STATS_APP: u16 = 4;
const TCA_STATS_PKT64: u16 = 8;

// CAKE options (`TCA_CAKE_*`).
const TCA_CAKE_BASE_RATE64: u16 = 2;
const TCA_CAKE_DIFFSERV_MODE: u16 = 3;
const TCA_CAKE_NAT: u16 = 11;
const TCA_CAKE_SPLIT_GSO: u16 = 17;
const TCA_CAKE_FWMARK: u16 = 18;

// CAKE stats (`TCA_CAKE_STATS_*` and `TCA_CAKE_TIN_STATS_*`).
const TCA_CAKE_STATS_MEMORY_LIMIT: u16 = 3;
const TCA_CAKE_STATS_MEMORY_USED: u16 = 4;
const TCA_CAKE_STATS_TIN_STATS: u16 = 10;

const TCA_CAKE_TIN_STATS_SENT_PACKETS: u16 = 2;
const TCA_CAKE_TIN_STATS_SENT_BYTES64: u16 = 3;
const TCA_CAKE_TIN_STATS_DROPPED_PACKETS: u16 = 4;
const TCA_CAKE_TIN_STATS_DROPPED_BYTES64: u16 = 5;
const TCA_CAKE_TIN_STATS_BACKLOG_PACKETS: u16 = 10;
const TCA_CAKE_TIN_STATS_BACKLOG_BYTES: u16 = 11;

// TBF options (`TCA_TBF_*`).
const TCA_TBF_PARMS: u16 = 1;
const TCA_TBF_RATE64: u16 = 4;
const TCA_TBF_BURST: u16 = 6;
const TC_LINKLAYER_ETHERNET: u8 = 1;

// fq_codel options (`TCA_FQ_CODEL_*`).
const TCA_FQ_CODEL_LIMIT: u16 = 2;
const TCA_FQ_CODEL_MEMORY_LIMIT: u16 = 9;

/// CAKE Diffserv tin mode (`CAKE_DIFFSERV_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CakeDiffserv {
    Diffserv3 = 0,
    Diffserv4 = 1,
    Diffserv8 = 2,
    BestEffort = 3,
}

/// Queueing discipline configuration installed on a Linux network interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QdiscSpec {
    Cake { rate_bps: Option<u64>, diffserv: CakeDiffserv, nat: bool, fwmark_mask: u32 },
    Tbf { rate_bps: u64, burst_bytes: u32, limit_bytes: u32 },
    FqCodel { limit_pkts: Option<u32>, memory_limit: Option<u32> },
}

/// Per-tin counters reported by CAKE inside `TCA_CAKE_STATS_TIN_STATS`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TinStats {
    pub sent_packets: u64,
    pub sent_bytes: u64,
    pub dropped_packets: u64,
    pub dropped_bytes: u64,
    pub backlog_packets: u32,
    pub backlog_bytes: u32,
}

/// Live qdisc counters parsed from `RTM_GETQDISC`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QdiscStats {
    pub ifindex: u32,
    pub handle: u32,
    pub parent: u32,
    pub kind: String,
    pub bytes: u64,
    pub packets: u64,
    pub drops: u32,
    pub dropped_bytes: u64,
    pub qlen: u32,
    pub backlog: u32,
    pub memory_limit: u32,
    pub memory_used: u32,
    pub tins: Vec<TinStats>,
}

impl Netlink {
    /// Installs or replaces a qdisc on `ifindex`.
    pub fn replace_qdisc(&self, ifindex: u32, parent: u32, handle: u32, spec: &QdiscSpec) -> io::Result<()> {
        let body = qdisc_body(ifindex, parent, handle, spec);
        self.change(NEW_QDISC, CREATE_OR_REPLACE, &body)
    }

    /// Removes the configured root qdisc on `ifindex`, returning `Ok(())` if none is attached.
    pub fn delete_root_qdisc(&self, ifindex: u32) -> io::Result<()> {
        let body = tcmsg(ifindex, 0, TC_H_ROOT);
        match self.change(DELETE_QDISC, 0, &body) {
            Ok(()) => Ok(()),
            // ENOENT / EINVAL: interface already uses the kernel's default root qdisc.
            Err(error) if matches!(error.raw_os_error(), Some(2 | 22)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Dumps qdisc statistics for one interface, or all interfaces when `ifindex` is `None`.
    pub fn qdisc_stats(&self, ifindex: Option<u32>) -> io::Result<Vec<QdiscStats>> {
        let req = tcmsg(ifindex.unwrap_or(0), 0, 0);
        let answers = self.dump(GET_QDISC, ALL, &req)?;
        Ok(answers.iter().filter_map(|body| parse_qdisc_stats(body)).collect())
    }
}

fn tcmsg(ifindex: u32, handle: u32, parent: u32) -> Vec<u8> {
    let mut body = vec![0u8; 20];
    body[4..8].copy_from_slice(&(ifindex as i32).to_ne_bytes());
    body[8..12].copy_from_slice(&handle.to_ne_bytes());
    body[12..16].copy_from_slice(&parent.to_ne_bytes());
    body
}

fn qdisc_body(ifindex: u32, parent: u32, handle: u32, spec: &QdiscSpec) -> Vec<u8> {
    let mut body = tcmsg(ifindex, handle, parent);
    let mut opts = Vec::new();
    match spec {
        QdiscSpec::Cake { rate_bps, diffserv, nat, fwmark_mask } => {
            attribute(&mut body, TCA_KIND, b"cake\0");
            // Always send TCA_CAKE_BASE_RATE64 (0 = unlimited) so replacing a shaped CAKE clears the old rate.
            let bytes_per_sec = rate_bps.map_or(0u64, |bps| (bps / 8).max(1));
            attribute(&mut opts, TCA_CAKE_BASE_RATE64, &bytes_per_sec.to_ne_bytes());
            attribute(&mut opts, TCA_CAKE_DIFFSERV_MODE, &(*diffserv as u32).to_ne_bytes());
            attribute(&mut opts, TCA_CAKE_NAT, &u32::from(*nat).to_ne_bytes());
            attribute(&mut opts, TCA_CAKE_SPLIT_GSO, &1u32.to_ne_bytes());
            if *fwmark_mask != 0 {
                attribute(&mut opts, TCA_CAKE_FWMARK, &fwmark_mask.to_ne_bytes());
            }
        }
        QdiscSpec::Tbf { rate_bps, burst_bytes, limit_bytes } => {
            attribute(&mut body, TCA_KIND, b"tbf\0");
            let rate_bytes = (*rate_bps / 8).max(1);
            let burst = if *burst_bytes > 0 { *burst_bytes } else { ((rate_bytes / 250) as u32).max(1600) };
            let limit = (*limit_bytes).max(burst).max(3000);
            let mut parms = vec![0u8; 36];
            // rate: struct tc_ratespec (12 bytes)
            parms[1] = TC_LINKLAYER_ETHERNET;
            parms[8..12].copy_from_slice(&(rate_bytes.min(u32::MAX as u64) as u32).to_ne_bytes());
            // peakrate: bytes 12..24 remain zero
            parms[24..28].copy_from_slice(&limit.to_ne_bytes());
            // buffer: bytes 28..32 left 0 because TCA_TBF_BURST passes bytes directly
            // mtu: bytes 32..36 left 0
            attribute(&mut opts, TCA_TBF_PARMS, &parms);
            if rate_bytes > u32::MAX as u64 {
                attribute(&mut opts, TCA_TBF_RATE64, &rate_bytes.to_ne_bytes());
            }
            attribute(&mut opts, TCA_TBF_BURST, &burst.to_ne_bytes());
        }
        QdiscSpec::FqCodel { limit_pkts, memory_limit } => {
            attribute(&mut body, TCA_KIND, b"fq_codel\0");
            if let Some(limit) = limit_pkts {
                attribute(&mut opts, TCA_FQ_CODEL_LIMIT, &limit.to_ne_bytes());
            }
            if let Some(mem) = memory_limit {
                attribute(&mut opts, TCA_FQ_CODEL_MEMORY_LIMIT, &mem.to_ne_bytes());
            }
        }
    }
    if !opts.is_empty() {
        attribute(&mut body, TCA_OPTIONS | NESTED, &opts);
    }
    body
}

fn read_u32(bytes: &[u8]) -> Option<u32> {
    bytes.get(..4).and_then(|s| s.try_into().ok()).map(u32::from_ne_bytes)
}

fn read_u64(bytes: &[u8]) -> Option<u64> {
    bytes.get(..8).and_then(|s| s.try_into().ok()).map(u64::from_ne_bytes)
}

fn read_u64_flex(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        8.. => read_u64(bytes),
        4..8 => read_u32(bytes).map(u64::from),
        _ => None,
    }
}

fn parse_tin_stats(bytes: &[u8]) -> TinStats {
    let mut tin = TinStats::default();
    for (kind, value) in attributes(bytes) {
        match kind {
            TCA_CAKE_TIN_STATS_SENT_PACKETS => {
                if let Some(v) = read_u64_flex(value) {
                    tin.sent_packets = v;
                }
            }
            TCA_CAKE_TIN_STATS_SENT_BYTES64 => {
                if let Some(v) = read_u64(value) {
                    tin.sent_bytes = v;
                }
            }
            TCA_CAKE_TIN_STATS_DROPPED_PACKETS => {
                if let Some(v) = read_u64_flex(value) {
                    tin.dropped_packets = v;
                }
            }
            TCA_CAKE_TIN_STATS_DROPPED_BYTES64 => {
                if let Some(v) = read_u64(value) {
                    tin.dropped_bytes = v;
                }
            }
            TCA_CAKE_TIN_STATS_BACKLOG_PACKETS => {
                if let Some(v) = read_u32(value) {
                    tin.backlog_packets = v;
                }
            }
            TCA_CAKE_TIN_STATS_BACKLOG_BYTES => {
                if let Some(v) = read_u32(value) {
                    tin.backlog_bytes = v;
                }
            }
            _ => {}
        }
    }
    tin
}

fn parse_qdisc_stats(body: &[u8]) -> Option<QdiscStats> {
    if body.len() < 20 {
        return None;
    }
    let mut stats = QdiscStats {
        ifindex: u32::from_ne_bytes(body[4..8].try_into().ok()?),
        handle: u32::from_ne_bytes(body[8..12].try_into().ok()?),
        parent: u32::from_ne_bytes(body[12..16].try_into().ok()?),
        ..QdiscStats::default()
    };
    let mut stats2 = None;
    for (kind, value) in attributes(&body[20..]) {
        match kind {
            TCA_KIND => {
                let end = value.iter().position(|b| *b == 0).unwrap_or(value.len());
                stats.kind = String::from_utf8_lossy(&value[..end]).into_owned();
            }
            TCA_STATS2 => stats2 = Some(value),
            _ => {}
        }
    }
    if let Some(raw_stats) = stats2 {
        let mut pkt64 = None;
        for (kind, value) in attributes(raw_stats) {
            match kind {
                TCA_STATS_BASIC => {
                    if let Some(b) = value.get(0..8).and_then(read_u64) {
                        stats.bytes = b;
                    }
                    if let Some(p) = value.get(8..12).and_then(read_u32) {
                        stats.packets = u64::from(p);
                    }
                }
                TCA_STATS_PKT64 => pkt64 = read_u64(value),
                TCA_STATS_QUEUE => {
                    if let Some(q) = value.get(0..4).and_then(read_u32) {
                        stats.qlen = q;
                    }
                    if let Some(b) = value.get(4..8).and_then(read_u32) {
                        stats.backlog = b;
                    }
                    if let Some(d) = value.get(8..12).and_then(read_u32) {
                        stats.drops = d;
                    }
                }
                TCA_STATS_APP if stats.kind == "cake" => {
                    for (ak, av) in attributes(value) {
                        match ak {
                            TCA_CAKE_STATS_MEMORY_LIMIT => {
                                if let Some(v) = read_u32(av) {
                                    stats.memory_limit = v;
                                }
                            }
                            TCA_CAKE_STATS_MEMORY_USED => {
                                if let Some(v) = read_u32(av) {
                                    stats.memory_used = v;
                                }
                            }
                            TCA_CAKE_STATS_TIN_STATS => {
                                for (_, tin_bytes) in attributes(av) {
                                    stats.tins.push(parse_tin_stats(tin_bytes));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(p) = pkt64 {
            stats.packets = p;
        }
        if stats.kind == "cake" && !stats.tins.is_empty() {
            stats.dropped_bytes = stats.tins.iter().map(|t| t.dropped_bytes).sum();
        }
    }
    Some(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_cake_tbf_and_fq_codel_options() {
        let cake = qdisc_body(
            3,
            TC_H_ROOT,
            ROOT_HANDLE,
            &QdiscSpec::Cake {
                rate_bps: Some(20_000_000),
                diffserv: CakeDiffserv::Diffserv4,
                nat: true,
                fwmark_mask: 0x0f,
            },
        );
        assert_eq!(u32::from_ne_bytes(cake[4..8].try_into().unwrap()), 3);
        assert_eq!(u32::from_ne_bytes(cake[8..12].try_into().unwrap()), ROOT_HANDLE);
        assert_eq!(u32::from_ne_bytes(cake[12..16].try_into().unwrap()), TC_H_ROOT);
        let top: Vec<_> = attributes(&cake[20..]).collect();
        assert_eq!(top.iter().find(|(k, _)| *k == TCA_KIND).unwrap().1, b"cake\0");
        let opts: Vec<_> = attributes(top.iter().find(|(k, _)| *k == TCA_OPTIONS).unwrap().1).collect();
        assert_eq!(
            u64::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_CAKE_BASE_RATE64).unwrap().1.try_into().unwrap()),
            2_500_000
        );
        assert_eq!(
            u32::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_CAKE_DIFFSERV_MODE).unwrap().1.try_into().unwrap()),
            1
        );
        assert_eq!(u32::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_CAKE_NAT).unwrap().1.try_into().unwrap()), 1);
        assert_eq!(
            u32::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_CAKE_FWMARK).unwrap().1.try_into().unwrap()),
            0x0f
        );

        let cake_unlimited = qdisc_body(
            3,
            TC_H_ROOT,
            ROOT_HANDLE,
            &QdiscSpec::Cake { rate_bps: None, diffserv: CakeDiffserv::Diffserv4, nat: true, fwmark_mask: 0x0f },
        );
        let top: Vec<_> = attributes(&cake_unlimited[20..]).collect();
        let opts: Vec<_> = attributes(top.iter().find(|(k, _)| *k == TCA_OPTIONS).unwrap().1).collect();
        assert_eq!(
            u64::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_CAKE_BASE_RATE64).unwrap().1.try_into().unwrap()),
            0
        );

        let tbf = qdisc_body(
            4,
            TC_H_ROOT,
            ROOT_HANDLE,
            &QdiscSpec::Tbf { rate_bps: 16_000_000, burst_bytes: 32_768, limit_bytes: 65_536 },
        );
        let top: Vec<_> = attributes(&tbf[20..]).collect();
        assert_eq!(top.iter().find(|(k, _)| *k == TCA_KIND).unwrap().1, b"tbf\0");
        let opts: Vec<_> = attributes(top.iter().find(|(k, _)| *k == TCA_OPTIONS).unwrap().1).collect();
        let parms = opts.iter().find(|(k, _)| *k == TCA_TBF_PARMS).unwrap().1;
        assert_eq!(parms.len(), 36);
        assert_eq!(parms[1], TC_LINKLAYER_ETHERNET);
        assert_eq!(u32::from_ne_bytes(parms[8..12].try_into().unwrap()), 2_000_000);
        assert_eq!(u32::from_ne_bytes(parms[24..28].try_into().unwrap()), 65_536);
        assert_eq!(
            u32::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_TBF_BURST).unwrap().1.try_into().unwrap()),
            32_768
        );

        let fq = qdisc_body(
            4,
            TBF_CHILD_PARENT,
            FQ_CODEL_HANDLE,
            &QdiscSpec::FqCodel { limit_pkts: Some(1024), memory_limit: Some(4 * 1024 * 1024) },
        );
        let top: Vec<_> = attributes(&fq[20..]).collect();
        assert_eq!(top.iter().find(|(k, _)| *k == TCA_KIND).unwrap().1, b"fq_codel\0");
        let opts: Vec<_> = attributes(top.iter().find(|(k, _)| *k == TCA_OPTIONS).unwrap().1).collect();
        assert_eq!(
            u32::from_ne_bytes(opts.iter().find(|(k, _)| *k == TCA_FQ_CODEL_LIMIT).unwrap().1.try_into().unwrap()),
            1024
        );
        assert_eq!(
            u32::from_ne_bytes(
                opts.iter().find(|(k, _)| *k == TCA_FQ_CODEL_MEMORY_LIMIT).unwrap().1.try_into().unwrap()
            ),
            4 * 1024 * 1024
        );
    }

    #[test]
    fn parses_cake_stats2_and_four_tins() {
        let mut msg = tcmsg(7, ROOT_HANDLE, TC_H_ROOT);
        attribute(&mut msg, TCA_KIND, b"cake\0");

        let mut basic = Vec::new();
        basic.extend(98_765u64.to_ne_bytes());
        basic.extend(123u32.to_ne_bytes());

        let mut queue = Vec::new();
        queue.extend(4u32.to_ne_bytes()); // qlen
        queue.extend(4096u32.to_ne_bytes()); // backlog
        queue.extend(15u32.to_ne_bytes()); // drops

        let mut tins = Vec::new();
        for i in 0u64..4 {
            let mut tin = Vec::new();
            attribute(&mut tin, TCA_CAKE_TIN_STATS_SENT_PACKETS, &(100u32 + i as u32).to_ne_bytes());
            attribute(&mut tin, TCA_CAKE_TIN_STATS_SENT_BYTES64, &(10_000 + i * 1_000).to_ne_bytes());
            attribute(&mut tin, TCA_CAKE_TIN_STATS_DROPPED_PACKETS, &(i as u32 * 2).to_ne_bytes());
            attribute(&mut tin, TCA_CAKE_TIN_STATS_DROPPED_BYTES64, &(i * 1500).to_ne_bytes());
            attribute(&mut tin, TCA_CAKE_TIN_STATS_BACKLOG_PACKETS, &(i as u32).to_ne_bytes());
            attribute(&mut tin, TCA_CAKE_TIN_STATS_BACKLOG_BYTES, &(i as u32 * 512).to_ne_bytes());
            attribute(&mut tins, (i + 1) as u16 | NESTED, &tin);
        }

        let mut app = Vec::new();
        attribute(&mut app, TCA_CAKE_STATS_MEMORY_LIMIT, &1_000_000u32.to_ne_bytes());
        attribute(&mut app, TCA_CAKE_STATS_MEMORY_USED, &8_192u32.to_ne_bytes());
        attribute(&mut app, TCA_CAKE_STATS_TIN_STATS | NESTED, &tins);

        let mut stats2 = Vec::new();
        attribute(&mut stats2, TCA_STATS_BASIC, &basic);
        attribute(&mut stats2, TCA_STATS_PKT64, &456u64.to_ne_bytes());
        attribute(&mut stats2, TCA_STATS_QUEUE, &queue);
        attribute(&mut stats2, TCA_STATS_APP | NESTED, &app);
        attribute(&mut msg, TCA_STATS2 | NESTED, &stats2);

        let parsed = parse_qdisc_stats(&msg).unwrap();
        assert_eq!(parsed.ifindex, 7);
        assert_eq!(parsed.handle, ROOT_HANDLE);
        assert_eq!(parsed.parent, TC_H_ROOT);
        assert_eq!(parsed.kind, "cake");
        assert_eq!(parsed.bytes, 98_765);
        assert_eq!(parsed.packets, 456);
        assert_eq!(parsed.qlen, 4);
        assert_eq!(parsed.backlog, 4096);
        assert_eq!(parsed.drops, 15);
        assert_eq!(parsed.dropped_bytes, 1500 + 3000 + 4500);
        assert_eq!(parsed.memory_limit, 1_000_000);
        assert_eq!(parsed.memory_used, 8_192);
        assert_eq!(parsed.tins.len(), 4);
        assert_eq!(parsed.tins[3].sent_packets, 103);
        assert_eq!(parsed.tins[3].sent_bytes, 13_000);
        assert_eq!(parsed.tins[3].dropped_packets, 6);
        assert_eq!(parsed.tins[3].dropped_bytes, 4500);
        assert_eq!(parsed.tins[3].backlog_packets, 3);
        assert_eq!(parsed.tins[3].backlog_bytes, 1536);
    }

    #[test]
    fn the_kernel_lists_its_qdiscs() {
        let qdiscs = Netlink::open().unwrap().qdisc_stats(None).unwrap();
        assert!(!qdiscs.is_empty());
        assert!(qdiscs.iter().any(|q| !q.kind.is_empty()));
    }
}
