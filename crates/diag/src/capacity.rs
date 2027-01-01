//! TR-471 UDP `Device.IP.Diagnostics.IPLayerCapacity()` implementation.

use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 25000;
pub const SETUP_MAGIC: u16 = 0xACE1;
pub const LOAD_MAGIC: u16 = 0xDEAD;
pub const FEEDBACK_MAGIC: u16 = 0xBEEF;
pub const SETUP_LEN: usize = 32;
pub const LOAD_HDR_LEN: usize = 24;
pub const FEEDBACK_LEN: usize = 48;

const MAX_SUB_INTERVALS: u32 = 60;
const DEFAULT_SUB_INTERVALS: u32 = 10;
const MIN_SUB_INTERVAL_MS: u32 = 100;
const MAX_SUB_INTERVAL_MS: u32 = 5000;
const DEFAULT_SUB_INTERVAL_MS: u32 = 1000;
const MIN_PAYLOAD: usize = 64;
const MAX_PAYLOAD: usize = 1472;
const DEFAULT_PAYLOAD: usize = 1200;
const SAFETY_CAP: Duration = Duration::from_secs(30);

/// Discrete sending rate ladder in packets per second.
const RATE_TABLE_PPS: &[u32] = &[10, 25, 50, 100, 200, 400, 750, 1_000, 2_000, 4_000, 8_000, 15_000, 25_000, 50_000];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupPdu {
    pub role: u8,
    pub test_type: u8,
    pub rate_alg: u8,
    pub flags: u8,
    pub sub_interval_ms: u16,
    pub num_sub_intervals: u16,
    pub feedback_interval_ms: u16,
    pub payload_max: u16,
    pub start_rate_idx: u16,
    pub test_port: u16,
    pub lower_thresh: u16,
    pub upper_thresh: u16,
    pub seq_err_thresh: u16,
    pub high_speed_delta: u16,
    pub hspeed_thresh: u16,
}

impl SetupPdu {
    pub fn encode(&self) -> [u8; SETUP_LEN] {
        let mut b = [0u8; SETUP_LEN];
        b[0..2].copy_from_slice(&SETUP_MAGIC.to_be_bytes());
        b[2] = self.role;
        b[3] = self.test_type;
        b[4] = self.rate_alg;
        b[5] = self.flags;
        b[6..8].copy_from_slice(&self.sub_interval_ms.to_be_bytes());
        b[8..10].copy_from_slice(&self.num_sub_intervals.to_be_bytes());
        b[10..12].copy_from_slice(&self.feedback_interval_ms.to_be_bytes());
        b[12..14].copy_from_slice(&self.payload_max.to_be_bytes());
        b[14..16].copy_from_slice(&self.start_rate_idx.to_be_bytes());
        b[16..18].copy_from_slice(&self.test_port.to_be_bytes());
        b[18..20].copy_from_slice(&self.lower_thresh.to_be_bytes());
        b[20..22].copy_from_slice(&self.upper_thresh.to_be_bytes());
        b[22..24].copy_from_slice(&self.seq_err_thresh.to_be_bytes());
        b[24..26].copy_from_slice(&self.high_speed_delta.to_be_bytes());
        b[26..28].copy_from_slice(&self.hspeed_thresh.to_be_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < SETUP_LEN || u16::from_be_bytes([b[0], b[1]]) != SETUP_MAGIC {
            return None;
        }
        let u16_at = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
        Some(SetupPdu {
            role: b[2],
            test_type: b[3],
            rate_alg: b[4],
            flags: b[5],
            sub_interval_ms: u16_at(6),
            num_sub_intervals: u16_at(8),
            feedback_interval_ms: u16_at(10),
            payload_max: u16_at(12),
            start_rate_idx: u16_at(14),
            test_port: u16_at(16),
            lower_thresh: u16_at(18),
            upper_thresh: u16_at(20),
            seq_err_thresh: u16_at(22),
            high_speed_delta: u16_at(24),
            hspeed_thresh: u16_at(26),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadPdu {
    pub action: u8,
    pub seq_no: u32,
    pub tx_time_us: u64,
    pub echo_time_us: u64,
}

impl LoadPdu {
    pub fn encode(&self, total_len: usize) -> Vec<u8> {
        let len = total_len.clamp(LOAD_HDR_LEN, MAX_PAYLOAD);
        let mut b = vec![0u8; len];
        b[0..2].copy_from_slice(&LOAD_MAGIC.to_be_bytes());
        b[2] = self.action;
        b[4..8].copy_from_slice(&self.seq_no.to_be_bytes());
        b[8..16].copy_from_slice(&self.tx_time_us.to_be_bytes());
        b[16..24].copy_from_slice(&self.echo_time_us.to_be_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < LOAD_HDR_LEN || u16::from_be_bytes([b[0], b[1]]) != LOAD_MAGIC {
            return None;
        }
        Some(LoadPdu {
            action: b[2],
            seq_no: u32::from_be_bytes(b[4..8].try_into().ok()?),
            tx_time_us: u64::from_be_bytes(b[8..16].try_into().ok()?),
            echo_time_us: u64::from_be_bytes(b[16..24].try_into().ok()?),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedbackPdu {
    pub action: u8,
    pub sub_interval_idx: u16,
    pub send_rate_idx: u16,
    pub delivered_pkts: u32,
    pub delivered_payload_bytes: u64,
    pub lost_pkts: u32,
    pub ooo_pkts: u32,
    pub dup_pkts: u32,
    pub rtt_min_us: u32,
    pub rtt_max_us: u32,
    pub pdv_max_us: u32,
}

impl FeedbackPdu {
    pub fn encode(&self) -> [u8; FEEDBACK_LEN] {
        let mut b = [0u8; FEEDBACK_LEN];
        b[0..2].copy_from_slice(&FEEDBACK_MAGIC.to_be_bytes());
        b[2] = self.action;
        b[4..6].copy_from_slice(&self.sub_interval_idx.to_be_bytes());
        b[6..8].copy_from_slice(&self.send_rate_idx.to_be_bytes());
        b[8..12].copy_from_slice(&self.delivered_pkts.to_be_bytes());
        b[12..20].copy_from_slice(&self.delivered_payload_bytes.to_be_bytes());
        b[20..24].copy_from_slice(&self.lost_pkts.to_be_bytes());
        b[24..28].copy_from_slice(&self.ooo_pkts.to_be_bytes());
        b[28..32].copy_from_slice(&self.dup_pkts.to_be_bytes());
        b[32..36].copy_from_slice(&self.rtt_min_us.to_be_bytes());
        b[36..40].copy_from_slice(&self.rtt_max_us.to_be_bytes());
        b[40..44].copy_from_slice(&self.pdv_max_us.to_be_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < FEEDBACK_LEN || u16::from_be_bytes([b[0], b[1]]) != FEEDBACK_MAGIC {
            return None;
        }
        Some(FeedbackPdu {
            action: b[2],
            sub_interval_idx: u16::from_be_bytes([b[4], b[5]]),
            send_rate_idx: u16::from_be_bytes([b[6], b[7]]),
            delivered_pkts: u32::from_be_bytes(b[8..12].try_into().ok()?),
            delivered_payload_bytes: u64::from_be_bytes(b[12..20].try_into().ok()?),
            lost_pkts: u32::from_be_bytes(b[20..24].try_into().ok()?),
            ooo_pkts: u32::from_be_bytes(b[24..28].try_into().ok()?),
            dup_pkts: u32::from_be_bytes(b[28..32].try_into().ok()?),
            rtt_min_us: u32::from_be_bytes(b[32..36].try_into().ok()?),
            rtt_max_us: u32::from_be_bytes(b[36..40].try_into().ok()?),
            pdv_max_us: u32::from_be_bytes(b[40..44].try_into().ok()?),
        })
    }
}

pub struct CapacityRequest {
    pub host: String,
    pub port: u16,
    pub protocol: String,
    pub interface: Option<String>,
    pub dscp: u32,
    pub role: String,
    pub test_type: String,
    pub rate_alg: String,
    pub sub_interval_ms: u32,
    pub num_sub_intervals: u32,
    pub feedback_interval_ms: u32,
    pub payload_max: u32,
    pub start_rate_idx: u32,
    pub lower_thresh: u32,
    pub upper_thresh: u32,
    pub seq_err_thresh: u32,
    pub high_speed_delta: u32,
    pub hspeed_thresh: u32,
}

#[derive(Debug, Clone, Default)]
pub struct SubIntervalMetrics {
    pub time: String,
    pub ip_mbps: f64,
    pub eth_no_fcs_mbps: f64,
    pub eth_fcs_mbps: f64,
    pub eth_fcs_vlan_mbps: f64,
    pub loss_ratio: f64,
    pub rtt_min_s: f64,
    pub rtt_max_s: f64,
    pub rtt_range_s: f64,
    pub pdv_range_s: f64,
    pub reordered_ratio: f64,
    pub replicated_ratio: f64,
}

pub fn compute_metrics(fb: &FeedbackPdu, duration_s: f64, ipv6: bool, time: String) -> SubIntervalMetrics {
    let dt = duration_s.max(0.001);
    let pkts = u64::from(fb.delivered_pkts);
    let ip_hdr = if ipv6 { 40u64 } else { 20u64 };
    let ip_bytes = fb.delivered_payload_bytes + pkts * (ip_hdr + 8);
    let eth_no_fcs = ip_bytes + pkts * 14;
    let eth_fcs = ip_bytes + pkts * 18;
    let eth_fcs_vlan = ip_bytes + pkts * 22;
    let to_mbps = |bytes: u64| (bytes as f64 * 8.0) / (dt * 1_000_000.0);

    let total = (fb.delivered_pkts.saturating_add(fb.lost_pkts)) as f64;
    let ratio = |n: u32| if total > 0.0 { n as f64 / total } else { 0.0 };
    let rtt_min = fb.rtt_min_us as f64 / 1_000_000.0;
    let rtt_max = fb.rtt_max_us.max(fb.rtt_min_us) as f64 / 1_000_000.0;

    SubIntervalMetrics {
        time,
        ip_mbps: to_mbps(ip_bytes),
        eth_no_fcs_mbps: to_mbps(eth_no_fcs),
        eth_fcs_mbps: to_mbps(eth_fcs),
        eth_fcs_vlan_mbps: to_mbps(eth_fcs_vlan),
        loss_ratio: ratio(fb.lost_pkts),
        rtt_min_s: rtt_min,
        rtt_max_s: rtt_max,
        rtt_range_s: (rtt_max - rtt_min).max(0.0),
        pdv_range_s: fb.pdv_max_us as f64 / 1_000_000.0,
        reordered_ratio: ratio(fb.ooo_pkts),
        replicated_ratio: ratio(fb.dup_pkts),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RatePolicy {
    pub alg_c: bool,
    pub low_rtt_ms: u32,
    pub high_rtt_ms: u32,
    pub seq_err_thresh: u32,
    pub high_speed_delta: usize,
    pub hspeed_thresh_mbps: f64,
}

/// TR-471 Annex B rate adjustment (Type B and Type C).
pub fn adjust_rate(cur_idx: usize, fb: &FeedbackPdu, p: RatePolicy, cur_mbps: f64) -> usize {
    let max_idx = RATE_TABLE_PPS.len() - 1;
    let seq_errs = fb.lost_pkts.saturating_add(fb.ooo_pkts);
    let rtt_range_ms = fb.rtt_max_us.saturating_sub(fb.rtt_min_us) / 1000;
    let congested = seq_errs > p.seq_err_thresh || (p.high_rtt_ms > 0 && rtt_range_ms > p.high_rtt_ms);
    let headroom = seq_errs <= p.seq_err_thresh && (p.low_rtt_ms == 0 || rtt_range_ms <= p.low_rtt_ms);
    let step = if p.alg_c && cur_mbps >= p.hspeed_thresh_mbps { p.high_speed_delta.max(1) } else { 1 };
    if congested {
        cur_idx.saturating_sub(step)
    } else if headroom {
        cur_idx.saturating_add(step).min(max_idx)
    } else {
        cur_idx
    }
}

#[derive(Default)]
struct SeqTracker {
    initialized: bool,
    next_expected: u32,
    delivered: u32,
    payload_bytes: u64,
    lost: u32,
    ooo: u32,
    dup: u32,
    rtt_min_us: u32,
    rtt_max_us: u32,
    pdv_max_us: u32,
    seen_window: u64,
    highest: u32,
}

impl SeqTracker {
    fn record(&mut self, seq: u32, payload_len: usize, rtt_us: Option<u32>) {
        if !self.initialized {
            self.initialized = true;
            self.next_expected = seq.wrapping_add(1);
            self.highest = seq;
            self.seen_window = 1;
            self.delivered += 1;
            self.payload_bytes += payload_len as u64;
        } else if seq == self.next_expected {
            self.seen_window = self.seen_window.wrapping_shl(1) | 1;
            self.highest = seq;
            self.next_expected = seq.wrapping_add(1);
            self.delivered += 1;
            self.payload_bytes += payload_len as u64;
        } else if seq.wrapping_sub(self.highest) < (1u32 << 30) && seq != self.highest {
            let gap = seq.wrapping_sub(self.highest);
            self.lost = self.lost.saturating_add(gap.saturating_sub(1));
            self.seen_window = if gap < 64 { (self.seen_window << gap) | 1 } else { 1 };
            self.highest = seq;
            self.next_expected = seq.wrapping_add(1);
            self.delivered += 1;
            self.payload_bytes += payload_len as u64;
        } else {
            let behind = self.highest.wrapping_sub(seq);
            if behind < 64 && (self.seen_window & (1u64 << behind)) != 0 {
                self.dup += 1;
            } else {
                if behind < 64 {
                    self.seen_window |= 1u64 << behind;
                }
                self.ooo += 1;
                self.lost = self.lost.saturating_sub(1);
                self.delivered += 1;
                self.payload_bytes += payload_len as u64;
            }
        }
        if let Some(rtt) = rtt_us {
            if self.rtt_min_us == 0 || rtt < self.rtt_min_us {
                self.rtt_min_us = rtt;
            }
            if rtt > self.rtt_max_us {
                self.rtt_max_us = rtt;
            }
            self.pdv_max_us = self.rtt_max_us.saturating_sub(self.rtt_min_us);
        }
    }

    fn take_feedback(&mut self, sub_idx: u16, rate_idx: u16) -> FeedbackPdu {
        let fb = FeedbackPdu {
            action: 0,
            sub_interval_idx: sub_idx,
            send_rate_idx: rate_idx,
            delivered_pkts: self.delivered,
            delivered_payload_bytes: self.payload_bytes,
            lost_pkts: self.lost,
            ooo_pkts: self.ooo,
            dup_pkts: self.dup,
            rtt_min_us: self.rtt_min_us,
            rtt_max_us: self.rtt_max_us,
            pdv_max_us: self.pdv_max_us,
        };
        self.delivered = 0;
        self.payload_bytes = 0;
        self.lost = 0;
        self.ooo = 0;
        self.dup = 0;
        self.rtt_min_us = 0;
        self.rtt_max_us = 0;
        self.pdv_max_us = 0;
        fb
    }
}

fn rfc3339_now() -> String {
    let dur = dot1os_clock::read();
    let (y, m, d, h, min, s) = crate::logs::civil_from_unix(dur.as_secs());
    let micros = dur.subsec_micros();
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{micros:06}Z")
}

fn fmt_f64(v: f64) -> String {
    format!("{v:.6}")
}

fn err_status(status: &str, msg: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert("Status".into(), status.into());
    out.insert("StatusCode".into(), "1".into());
    out.insert("StatusMessage".into(), msg.into());
    out
}

fn resolve_target(host: &str, port: u16, protocol: &str) -> Result<SocketAddr, (&'static str, String)> {
    let want_v4 = matches!(protocol, "" | "Any" | "IPv4");
    let want_v6 = matches!(protocol, "" | "Any" | "IPv6");
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(_) if want_v4 => Ok(SocketAddr::new(ip, port)),
            IpAddr::V6(_) if want_v6 => Ok(SocketAddr::new(ip, port)),
            _ => Err(("Error_CannotResolveHostName", "host does not match ProtocolVersion".into())),
        };
    }
    (host, port)
        .to_socket_addrs()
        .map_err(|e| ("Error_CannotResolveHostName", e.to_string()))?
        .find(|sa| match sa {
            SocketAddr::V4(_) => want_v4,
            SocketAddr::V6(_) => want_v6,
        })
        .ok_or(("Error_CannotResolveHostName", "cannot resolve host".into()))
}

fn open_udp(addr: SocketAddr, iface: Option<&str>, dscp: u32, timeout: Duration) -> Result<UdpSocket, String> {
    let domain = if addr.is_ipv6() { Domain::IPV6 } else { Domain::IPV4 };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP)).map_err(|e| e.to_string())?;
    if let Some(dev) = iface.filter(|s| !s.is_empty()) {
        sock.bind_device(Some(dev.as_bytes())).map_err(|e| e.to_string())?;
    }
    if dscp > 0 {
        let tos = (dscp & 0x3f) << 2;
        if addr.is_ipv6() {
            let _ = sock.set_tclass_v6(tos);
        } else {
            let _ = sock.set_tos_v4(tos);
        }
    }
    let bind_addr: SocketAddr = if addr.is_ipv6() { "[::]:0".parse().unwrap() } else { "0.0.0.0:0".parse().unwrap() };
    sock.bind(&bind_addr.into()).map_err(|e| e.to_string())?;
    let udp: UdpSocket = sock.into();
    udp.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    udp.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    Ok(udp)
}

pub fn run_capacity(req: &CapacityRequest) -> BTreeMap<String, String> {
    if req.host.trim().is_empty() {
        return err_status("Error_CannotResolveHostName", "Host is required");
    }
    let port = if req.port == 0 { DEFAULT_PORT } else { req.port };
    let addr = match resolve_target(&req.host, port, &req.protocol) {
        Ok(a) => a,
        Err((s, m)) => return err_status(s, &m),
    };
    let is_sender = req.role.eq_ignore_ascii_case("Sender");
    if !matches!(req.role.as_str(), "" | "Receiver" | "Sender") {
        return err_status("Error_Other", "Role must be Receiver or Sender");
    }
    let test_type_fixed = req.test_type.eq_ignore_ascii_case("Fixed");
    let rate_alg_c = req.rate_alg.eq_ignore_ascii_case("C");
    let num_sub = if req.num_sub_intervals == 0 { DEFAULT_SUB_INTERVALS } else { req.num_sub_intervals }
        .clamp(1, MAX_SUB_INTERVALS);
    let sub_ms = if req.sub_interval_ms == 0 { DEFAULT_SUB_INTERVAL_MS } else { req.sub_interval_ms }
        .clamp(MIN_SUB_INTERVAL_MS, MAX_SUB_INTERVAL_MS);
    let payload_len =
        if req.payload_max == 0 { DEFAULT_PAYLOAD } else { req.payload_max as usize }.clamp(MIN_PAYLOAD, MAX_PAYLOAD);
    let fb_ms = if req.feedback_interval_ms == 0 { 50 } else { req.feedback_interval_ms }.clamp(20, 1000);
    let start_idx = (req.start_rate_idx as usize).min(RATE_TABLE_PPS.len() - 1);
    let low_rtt = if req.lower_thresh == 0 { 30 } else { req.lower_thresh };
    let high_rtt = if req.upper_thresh == 0 { 90 } else { req.upper_thresh };
    let seq_err_thresh = if req.seq_err_thresh == 0 { 5 } else { req.seq_err_thresh };
    let hs_delta = if req.high_speed_delta == 0 { 2 } else { req.high_speed_delta as usize };
    let hs_thresh = if req.hspeed_thresh == 0 { 100.0 } else { req.hspeed_thresh as f64 };

    let udp = match open_udp(addr, req.interface.as_deref(), req.dscp, Duration::from_secs(2)) {
        Ok(s) => s,
        Err(e) => return err_status("Error_InitConnectionFailed", &e),
    };

    let setup = SetupPdu {
        role: u8::from(is_sender),
        test_type: u8::from(test_type_fixed),
        rate_alg: u8::from(rate_alg_c),
        flags: 0,
        sub_interval_ms: sub_ms as u16,
        num_sub_intervals: num_sub as u16,
        feedback_interval_ms: fb_ms as u16,
        payload_max: payload_len as u16,
        start_rate_idx: start_idx as u16,
        test_port: 0,
        lower_thresh: low_rtt as u16,
        upper_thresh: high_rtt as u16,
        seq_err_thresh: seq_err_thresh as u16,
        high_speed_delta: hs_delta as u16,
        hspeed_thresh: hs_thresh as u16,
    };
    if udp.send_to(&setup.encode(), addr).is_err() {
        return err_status("Error_InitConnectionFailed", "failed to send setup");
    }
    let mut rx = [0u8; 2048];
    let (n, _from) = match udp.recv_from(&mut rx) {
        Ok(v) => v,
        Err(_) => return err_status("Error_NoResponse", "no TR-471 setup response"),
    };
    let Some(resp) = SetupPdu::decode(&rx[..n]) else {
        return err_status("Error_RejectedByRemote", "invalid TR-471 setup response");
    };
    let test_addr = SocketAddr::new(addr.ip(), if resp.test_port == 0 { port } else { resp.test_port });

    let bom = rfc3339_now();
    let start = Instant::now();
    let max_end = start + SAFETY_CAP.min(Duration::from_millis(u64::from(num_sub) * u64::from(sub_ms) + 2000));
    let sub_dur = Duration::from_millis(u64::from(sub_ms));
    let mut results = Vec::new();
    let mut rate_idx = start_idx;
    let ipv6 = addr.is_ipv6();

    let policy = RatePolicy {
        alg_c: rate_alg_c,
        low_rtt_ms: low_rtt,
        high_rtt_ms: high_rtt,
        seq_err_thresh,
        high_speed_delta: hs_delta,
        hspeed_thresh_mbps: hs_thresh,
    };

    let _ = udp.set_read_timeout(Some(Duration::from_millis(20)));

    if !is_sender {
        // Receiver (download): server sends Load PDUs; we track metrics and send Feedback PDUs.
        let mut tracker = SeqTracker::default();
        let mut sub_idx = 0u16;
        let mut sub_start = Instant::now();
        let mut last_fb = Instant::now();
        let fb_every = Duration::from_millis(u64::from(fb_ms));
        while sub_idx < num_sub as u16 && Instant::now() < max_end {
            if let Ok((rn, _)) = udp.recv_from(&mut rx)
                && let Some(load) = LoadPdu::decode(&rx[..rn])
            {
                if load.action == 1 {
                    break;
                }
                let now_us = start.elapsed().as_micros() as u64;
                let rtt_us = (load.echo_time_us > 0 && now_us >= load.echo_time_us)
                    .then(|| (now_us - load.echo_time_us).min(u32::MAX as u64) as u32);
                tracker.record(load.seq_no, rn, rtt_us);
                if last_fb.elapsed() >= fb_every {
                    let fb = FeedbackPdu {
                        action: 0,
                        sub_interval_idx: sub_idx,
                        send_rate_idx: rate_idx as u16,
                        delivered_pkts: tracker.delivered,
                        delivered_payload_bytes: tracker.payload_bytes,
                        lost_pkts: tracker.lost,
                        ooo_pkts: tracker.ooo,
                        dup_pkts: tracker.dup,
                        rtt_min_us: tracker.rtt_min_us,
                        rtt_max_us: tracker.rtt_max_us,
                        pdv_max_us: tracker.pdv_max_us,
                    };
                    let _ = udp.send_to(&fb.encode(), test_addr);
                    last_fb = Instant::now();
                }
            }
            if sub_start.elapsed() >= sub_dur {
                let fb = tracker.take_feedback(sub_idx, rate_idx as u16);
                let m = compute_metrics(&fb, sub_dur.as_secs_f64(), ipv6, rfc3339_now());
                if !test_type_fixed {
                    rate_idx = adjust_rate(rate_idx, &fb, policy, m.ip_mbps);
                }
                let mut send_fb = fb;
                send_fb.send_rate_idx = rate_idx as u16;
                let _ = udp.send_to(&send_fb.encode(), test_addr);
                results.push(m);
                sub_idx += 1;
                sub_start = Instant::now();
            }
        }
        let stop = FeedbackPdu { action: 1, ..Default::default() };
        let _ = udp.send_to(&stop.encode(), test_addr);
    } else {
        // Sender (upload): pace Load PDUs without blocking on Feedback PDUs.
        let _ = udp.set_nonblocking(true);
        let mut seq = 0u32;
        let mut sub_idx = 0u16;
        let mut sub_start = Instant::now();
        let mut next_send = sub_start;
        let mut last_fb = FeedbackPdu::default();
        while sub_idx < num_sub as u16 && Instant::now() < max_end {
            let pps = RATE_TABLE_PPS[rate_idx].max(1);
            let pace = Duration::from_nanos(1_000_000_000 / u64::from(pps));
            let mut sent = 0u32;
            while sent < 16 {
                let now = Instant::now();
                if now < next_send {
                    break;
                }
                let pdu =
                    LoadPdu { action: 0, seq_no: seq, tx_time_us: start.elapsed().as_micros() as u64, echo_time_us: 0 };
                let _ = udp.send_to(&pdu.encode(payload_len), test_addr);
                seq = seq.wrapping_add(1);
                sent += 1;
                if now.saturating_duration_since(next_send) > sub_dur {
                    next_send = now;
                } else {
                    next_send += pace;
                }
            }
            while let Ok((rn, _)) = udp.recv_from(&mut rx) {
                if let Some(fb) = FeedbackPdu::decode(&rx[..rn]) {
                    last_fb = fb;
                }
            }
            let now = Instant::now();
            if now.saturating_duration_since(sub_start) >= sub_dur {
                let m = compute_metrics(&last_fb, sub_dur.as_secs_f64(), ipv6, rfc3339_now());
                if !test_type_fixed {
                    rate_idx = adjust_rate(rate_idx, &last_fb, policy, m.ip_mbps);
                }
                results.push(m);
                last_fb = FeedbackPdu::default();
                sub_idx += 1;
                sub_start = Instant::now();
                next_send = sub_start;
                continue;
            }
            let wait = next_send
                .saturating_duration_since(now)
                .min(sub_dur.saturating_sub(now.saturating_duration_since(sub_start)));
            if wait >= Duration::from_millis(1) {
                std::thread::sleep(wait.min(Duration::from_millis(2)));
            } else if !wait.is_zero() {
                std::thread::yield_now();
            }
        }
        let stop = LoadPdu { action: 1, seq_no: seq, tx_time_us: 0, echo_time_us: 0 };
        let _ = udp.send_to(&stop.encode(LOAD_HDR_LEN), test_addr);
    }

    let eom = rfc3339_now();
    if results.is_empty() {
        return err_status("Error_Timeout", "no completed sub-intervals");
    }
    let best = results.iter().max_by(|a, b| a.ip_mbps.total_cmp(&b.ip_mbps)).unwrap();
    let n_res = results.len() as f64;
    let avg = |f: fn(&SubIntervalMetrics) -> f64| results.iter().map(f).sum::<f64>() / n_res;
    let min_rtt = results.iter().map(|m| m.rtt_min_s).fold(f64::INFINITY, f64::min);
    let min_rtt = if min_rtt.is_finite() { min_rtt } else { 0.0 };

    let mut out = BTreeMap::new();
    out.insert("Status".into(), "Complete".into());
    out.insert("StatusCode".into(), "0".into());
    out.insert("StatusMessage".into(), "".into());
    out.insert("BOMTime".into(), bom);
    out.insert("EOMTime".into(), eom);
    out.insert("TmaxUsed".into(), (num_sub * sub_ms / 1000).max(1).to_string());
    out.insert("TestInterval".into(), sub_ms.to_string());
    out.insert("ActiveFlows".into(), "1".into());
    out.insert("MaxIPLayerCapacity".into(), fmt_f64(best.ip_mbps));
    out.insert("TimeOfMax".into(), best.time.clone());
    out.insert("MaxETHCapacityNoFCS".into(), fmt_f64(best.eth_no_fcs_mbps));
    out.insert("MaxETHCapacityWithFCS".into(), fmt_f64(best.eth_fcs_mbps));
    out.insert("MaxETHCapacityWithFCSVLAN".into(), fmt_f64(best.eth_fcs_vlan_mbps));
    out.insert("LossRatioAtMax".into(), fmt_f64(best.loss_ratio));
    out.insert("RTTRangeAtMax".into(), fmt_f64(best.rtt_range_s));
    out.insert("PDVRangeAtMax".into(), fmt_f64(best.pdv_range_s));
    out.insert("ReorderedRatioAtMax".into(), fmt_f64(best.reordered_ratio));
    out.insert("ReplicatedRatioAtMax".into(), fmt_f64(best.replicated_ratio));
    out.insert("RTTMinAtMax".into(), fmt_f64(best.rtt_min_s));
    out.insert("RTTMaxAtMax".into(), fmt_f64(best.rtt_max_s));
    out.insert("IPLayerCapacitySummary".into(), fmt_f64(avg(|m| m.ip_mbps)));
    out.insert("LossRatioSummary".into(), fmt_f64(avg(|m| m.loss_ratio)));
    out.insert("RTTRangeSummary".into(), fmt_f64(avg(|m| m.rtt_range_s)));
    out.insert("PDVRangeSummary".into(), fmt_f64(avg(|m| m.pdv_range_s)));
    out.insert("MinRTTSummary".into(), fmt_f64(min_rtt));
    out.insert("ReorderedRatioSummary".into(), fmt_f64(avg(|m| m.reordered_ratio)));
    out.insert("ReplicatedRatioSummary".into(), fmt_f64(avg(|m| m.replicated_ratio)));

    for (idx, m) in results.iter().enumerate() {
        let p = format!("IncrementalResult.{}.", idx + 1);
        out.insert(format!("{p}IPLayerCapacity"), fmt_f64(m.ip_mbps));
        out.insert(format!("{p}TimeOfSubInterval"), m.time.clone());
        out.insert(format!("{p}LossRatio"), fmt_f64(m.loss_ratio));
        out.insert(format!("{p}RTTRange"), fmt_f64(m.rtt_range_s));
        out.insert(format!("{p}PDVRange"), fmt_f64(m.pdv_range_s));
        out.insert(format!("{p}ReorderedRatio"), fmt_f64(m.reordered_ratio));
        out.insert(format!("{p}ReplicatedRatio"), fmt_f64(m.replicated_ratio));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn pdu_roundtrip_and_corrupt_rejection() {
        let setup = SetupPdu {
            role: 1,
            test_type: 0,
            rate_alg: 1,
            flags: 0,
            sub_interval_ms: 500,
            num_sub_intervals: 4,
            feedback_interval_ms: 50,
            payload_max: 1200,
            start_rate_idx: 3,
            test_port: 25001,
            lower_thresh: 30,
            upper_thresh: 90,
            seq_err_thresh: 5,
            high_speed_delta: 2,
            hspeed_thresh: 100,
        };
        assert_eq!(SetupPdu::decode(&setup.encode()), Some(setup));
        assert_eq!(SetupPdu::decode(&[0u8; 8]), None);

        let load = LoadPdu { action: 0, seq_no: 42, tx_time_us: 12345, echo_time_us: 12000 };
        assert_eq!(LoadPdu::decode(&load.encode(128)), Some(load));
        assert_eq!(LoadPdu::decode(&[0xde, 0xad]), None);

        let fb = FeedbackPdu {
            action: 0,
            sub_interval_idx: 2,
            send_rate_idx: 5,
            delivered_pkts: 100,
            delivered_payload_bytes: 120_000,
            lost_pkts: 2,
            ooo_pkts: 1,
            dup_pkts: 1,
            rtt_min_us: 10_000,
            rtt_max_us: 25_000,
            pdv_max_us: 15_000,
        };
        assert_eq!(FeedbackPdu::decode(&fb.encode()), Some(fb));
        assert_eq!(FeedbackPdu::decode(&[0xbe, 0xef, 0x00]), None);
    }

    #[test]
    fn tracker_metrics_and_rate_adjustment() {
        let mut t = SeqTracker::default();
        t.record(0, 1000, Some(10_000));
        t.record(2, 1000, Some(20_000)); // 1 lost
        t.record(1, 1000, Some(15_000)); // ooo fills gap
        t.record(2, 1000, Some(12_000)); // dup
        let fb = t.take_feedback(0, 3);
        assert_eq!((fb.delivered_pkts, fb.lost_pkts, fb.ooo_pkts, fb.dup_pkts), (3, 0, 1, 1));
        assert_eq!((fb.rtt_min_us, fb.rtt_max_us, fb.pdv_max_us), (10_000, 20_000, 10_000));

        let m = compute_metrics(&fb, 1.0, false, "2027-01-01T00:00:00Z".into());
        assert!(m.ip_mbps > 0.0 && m.eth_fcs_vlan_mbps > m.eth_no_fcs_mbps);
        let p_b = RatePolicy {
            alg_c: false,
            low_rtt_ms: 30,
            high_rtt_ms: 90,
            seq_err_thresh: 5,
            high_speed_delta: 2,
            hspeed_thresh_mbps: 100.0,
        };
        let p_c = RatePolicy { alg_c: true, ..p_b };
        assert_eq!(adjust_rate(3, &fb, p_b, 50.0), 4);
        let bad = FeedbackPdu { lost_pkts: 10, rtt_min_us: 10_000, rtt_max_us: 120_000, ..Default::default() };
        assert_eq!(adjust_rate(4, &bad, p_c, 200.0), 2);
    }

    #[test]
    fn loopback_receiver_and_sender_complete() {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = srv.local_addr().unwrap().port();
        srv.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let handle = thread::spawn(move || {
            let mut buf = [0u8; 2048];
            for _ in 0..2 {
                let (n, peer) = loop {
                    if let Ok(v) = srv.recv_from(&mut buf) {
                        break v;
                    }
                };
                let mut setup = SetupPdu::decode(&buf[..n]).unwrap();
                setup.test_port = port;
                srv.send_to(&setup.encode(), peer).unwrap();
                if setup.role == 0 {
                    for seq in 0..20u32 {
                        let pdu = LoadPdu { action: 0, seq_no: seq, tx_time_us: 0, echo_time_us: 0 };
                        let _ = srv.send_to(&pdu.encode(200), peer);
                    }
                    let deadline = Instant::now() + Duration::from_millis(400);
                    while Instant::now() < deadline {
                        if let Ok((rn, _)) = srv.recv_from(&mut buf)
                            && FeedbackPdu::decode(&buf[..rn]).is_some_and(|f| f.action == 1)
                        {
                            break;
                        }
                    }
                } else {
                    let mut pkts = 0u32;
                    let mut bytes = 0u64;
                    let deadline = Instant::now() + Duration::from_millis(400);
                    while Instant::now() < deadline {
                        if let Ok((rn, p)) = srv.recv_from(&mut buf)
                            && let Some(l) = LoadPdu::decode(&buf[..rn])
                        {
                            if l.action == 1 {
                                break;
                            }
                            pkts += 1;
                            bytes += rn as u64;
                            let fb = FeedbackPdu {
                                action: 0,
                                delivered_pkts: pkts,
                                delivered_payload_bytes: bytes,
                                ..Default::default()
                            };
                            let _ = srv.send_to(&fb.encode(), p);
                        }
                    }
                }
            }
        });

        let mk = |role: &str| CapacityRequest {
            host: "127.0.0.1".into(),
            port,
            protocol: "IPv4".into(),
            interface: None,
            dscp: 0,
            role: role.into(),
            test_type: "Search".into(),
            rate_alg: "B".into(),
            sub_interval_ms: 150,
            num_sub_intervals: 1,
            feedback_interval_ms: 30,
            payload_max: 200,
            start_rate_idx: 3,
            lower_thresh: 30,
            upper_thresh: 90,
            seq_err_thresh: 5,
            high_speed_delta: 2,
            hspeed_thresh: 100,
        };
        let r = run_capacity(&mk("Receiver"));
        assert_eq!(r.get("Status").map(String::as_str), Some("Complete"), "{r:?}");
        assert!(r.get("MaxIPLayerCapacity").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) > 0.0);

        let s = run_capacity(&mk("Sender"));
        assert_eq!(s.get("Status").map(String::as_str), Some("Complete"), "{s:?}");
        assert!(s.get("MaxIPLayerCapacity").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) > 0.0);
        handle.join().unwrap();
    }

    #[test]
    fn sender_paces_with_periodic_feedback() {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = srv.local_addr().unwrap().port();
        srv.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        let handle = thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let (n, peer) = loop {
                if let Ok(v) = srv.recv_from(&mut buf) {
                    break v;
                }
            };
            let mut setup = SetupPdu::decode(&buf[..n]).unwrap();
            setup.test_port = port;
            srv.send_to(&setup.encode(), peer).unwrap();

            let mut total_pkts = 0u32;
            let mut win_pkts = 0u32;
            let mut win_bytes = 0u64;
            let mut last_fb = Instant::now();
            let mut win_start = Instant::now();
            let deadline = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < deadline {
                if let Ok((rn, p)) = srv.recv_from(&mut buf)
                    && let Some(l) = LoadPdu::decode(&buf[..rn])
                {
                    if l.action == 1 {
                        break;
                    }
                    total_pkts += 1;
                    win_pkts += 1;
                    win_bytes += rn as u64;
                    if last_fb.elapsed() >= Duration::from_millis(100) {
                        let fb = FeedbackPdu {
                            action: 0,
                            delivered_pkts: win_pkts,
                            delivered_payload_bytes: win_bytes,
                            ..Default::default()
                        };
                        let _ = srv.send_to(&fb.encode(), p);
                        last_fb = Instant::now();
                    }
                }
                if win_start.elapsed() >= Duration::from_millis(250) {
                    win_pkts = 0;
                    win_bytes = 0;
                    win_start = Instant::now();
                }
            }
            total_pkts
        });

        let req = CapacityRequest {
            host: "127.0.0.1".into(),
            port,
            protocol: "IPv4".into(),
            interface: None,
            dscp: 0,
            role: "Sender".into(),
            test_type: "Fixed".into(),
            rate_alg: "B".into(),
            sub_interval_ms: 250,
            num_sub_intervals: 2,
            feedback_interval_ms: 100,
            payload_max: 200,
            start_rate_idx: 5, // 400 pps -> ~200 packets across 500 ms
            lower_thresh: 30,
            upper_thresh: 90,
            seq_err_thresh: 5,
            high_speed_delta: 2,
            hspeed_thresh: 100,
        };
        let s = run_capacity(&req);
        let received = handle.join().unwrap();
        assert_eq!(s.get("Status").map(String::as_str), Some("Complete"), "{s:?}");
        assert!(received >= 120, "expected >= 120 paced packets in 500 ms, server received {received}");
    }
}
