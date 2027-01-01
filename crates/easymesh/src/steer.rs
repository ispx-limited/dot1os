//! Controller-only cross-AP client steering state machine (ADR 0028).
//!
//! Pure, clock-injected logic with no sockets or filesystem access. Combines
//! associated STA signal/traffic readings with candidate AP observations from
//! Unassociated STA metrics and 802.11k beacon reports.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Target RCPI must beat current RCPI by at least 8 dB (16 half-dB units).
pub const STEER_MARGIN_RCPI: u8 = 16;
/// Default RCPI threshold below which a client is considered weak (80 = -70 dBm).
pub const DEFAULT_WEAK_RCPI: u8 = 80;
/// RCPI threshold below which 802.11k beacon reports are polled for opportunistic roaming (110 = -55 dBm).
pub const OPPORTUNISTIC_QUERY_RCPI: u8 = 110;
/// Severely weak RCPI threshold that overrides busy-client protection (60 = -80 dBm).
pub const SEVERE_RCPI: u8 = 60;
/// Traffic rate above which a non-critical client is held off from steering (6 Mbps).
pub const BUSY_BPS: u64 = 6_000_000;
/// Minimum sustained duration across at least two samples before steering.
pub const DWELL_DURATION: Duration = Duration::from_secs(4);
/// Time to wait for a client to follow a BTM Request before Assoc Control fallback.
pub const BTM_WAIT: Duration = Duration::from_secs(5);
/// How long Client Association Control blocks a non-compliant client on the source BSS.
pub const BLOCK_VALIDITY: Duration = Duration::from_secs(10);
/// Cooldown after a successful cross-AP move (anti-ping-pong).
pub const MOVED_COOLDOWN: Duration = Duration::from_secs(60);
/// Cooldown after a failed steer attempt.
pub const FAILED_COOLDOWN: Duration = Duration::from_secs(300);
/// Window in which repeated moves from the same origin BSS escalate cooldown.
pub const PING_PONG_WINDOW: Duration = Duration::from_secs(600);
/// Escalated cooldown after repeated moves from the same origin BSS.
pub const PING_PONG_BACKOFF: Duration = Duration::from_secs(1800);
/// Backoff after consecutive failures.
pub const GIVEN_UP_COOLDOWN: Duration = Duration::from_secs(24 * 3600);
pub const MAX_FAILURES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientReading {
    pub sta_mac: [u8; 6],
    pub al_mac: [u8; 6],
    pub bssid: [u8; 6],
    pub ssid: String,
    pub rcpi: u8,
    pub weak_rcpi: u8,
    pub bytes_total: u64,
    pub btm_capable: bool,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateAp {
    pub al_mac: [u8; 6],
    pub bssid: [u8; 6],
    pub ssid: String,
    pub op_class: u8,
    pub channel: u8,
    pub rcpi: u8,
    /// True when backed by an Unassociated STA or 802.11k Beacon Report measurement.
    pub measured: bool,
    /// Client MAC this measurement belongs to, or `None` for shared unmeasured fallback BSSes.
    pub sta_mac: Option<[u8; 6]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientSteerOutcome {
    Moved,
    Stayed,
    CameBack,
    Gone,
}

impl ClientSteerOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ClientSteerOutcome::Moved => "Moved",
            ClientSteerOutcome::Stayed => "Stayed",
            ClientSteerOutcome::CameBack => "CameBack",
            ClientSteerOutcome::Gone => "Gone",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientSteerAction {
    Btm {
        sta_mac: [u8; 6],
        from_al: [u8; 6],
        from_bssid: [u8; 6],
        target_bssid: [u8; 6],
        op_class: u8,
        channel: u8,
        disassoc_imminent: bool,
        disassoc_timer: u16,
    },
    AssocControl {
        sta_mac: [u8; 6],
        from_al: [u8; 6],
        from_bssid: [u8; 6],
        block: bool,
        validity_sec: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSteerRecord {
    pub sta_mac: [u8; 6],
    pub from_bssid: [u8; 6],
    pub to_bssid: Option<[u8; 6]>,
    pub forced: bool,
    pub took: Duration,
    pub rcpi_before: u8,
    pub rcpi_after: Option<u8>,
    pub outcome: ClientSteerOutcome,
}

struct DwellState {
    target_bssid: [u8; 6],
    since: Instant,
    samples: u32,
    bytes_start: u64,
}

struct ActiveMove {
    from_al: [u8; 6],
    from_bssid: [u8; 6],
    target_bssid: [u8; 6],
    started: Instant,
    until: Instant,
    rcpi_before: u8,
    force: bool,
    blocked: bool,
}

#[derive(Default)]
struct StaTrack {
    dwell: Option<DwellState>,
    active: Option<ActiveMove>,
    failures: u32,
    cooldown_until: Option<Instant>,
    last_moved: Option<([u8; 6], Instant, u32)>,
}

/// Centralized cross-AP client steering state machine run on the EasyMesh Controller.
#[derive(Default)]
pub struct ClientSteerer {
    tracks: BTreeMap<[u8; 6], StaTrack>,
    pub records: Vec<ClientSteerRecord>,
}

impl ClientSteerer {
    pub fn tick(
        &mut self,
        now: Instant,
        clients: &[ClientReading],
        candidates: &[CandidateAp],
    ) -> Vec<ClientSteerAction> {
        let mut actions = Vec::new();
        let by_mac: BTreeMap<[u8; 6], &ClientReading> = clients.iter().map(|c| (c.sta_mac, c)).collect();

        // Advance in-flight moves first.
        for (&sta_mac, track) in &mut self.tracks {
            let Some(mut mv) = track.active.take() else { continue };
            let current = by_mac.get(&sta_mac).copied();
            if let Some(cur) = current
                && cur.bssid != mv.from_bssid
            {
                if mv.blocked {
                    actions.push(ClientSteerAction::AssocControl {
                        sta_mac,
                        from_al: mv.from_al,
                        from_bssid: mv.from_bssid,
                        block: false,
                        validity_sec: 0,
                    });
                }
                self.records.push(ClientSteerRecord {
                    sta_mac,
                    from_bssid: mv.from_bssid,
                    to_bssid: Some(cur.bssid),
                    forced: mv.blocked,
                    took: now.saturating_duration_since(mv.started),
                    rcpi_before: mv.rcpi_before,
                    rcpi_after: Some(cur.rcpi),
                    outcome: ClientSteerOutcome::Moved,
                });
                track.failures = 0;
                let repeats = match track.last_moved {
                    Some((prev_from, prev_at, prev_n))
                        if prev_from == mv.from_bssid && now.saturating_duration_since(prev_at) < PING_PONG_WINDOW =>
                    {
                        prev_n + 1
                    }
                    _ => 1,
                };
                track.last_moved = Some((mv.from_bssid, now, repeats));
                let cooldown = match repeats {
                    1 => MOVED_COOLDOWN,
                    2 => FAILED_COOLDOWN,
                    _ => PING_PONG_BACKOFF,
                };
                track.cooldown_until = Some(now + cooldown);
                continue;
            }
            if now < mv.until {
                track.active = Some(mv);
                continue;
            }
            if !mv.blocked && mv.force {
                mv.blocked = true;
                mv.until = now + BLOCK_VALIDITY;
                actions.push(ClientSteerAction::AssocControl {
                    sta_mac,
                    from_al: mv.from_al,
                    from_bssid: mv.from_bssid,
                    block: true,
                    validity_sec: BLOCK_VALIDITY.as_secs() as u16,
                });
                track.active = Some(mv);
                continue;
            }
            if mv.blocked {
                actions.push(ClientSteerAction::AssocControl {
                    sta_mac,
                    from_al: mv.from_al,
                    from_bssid: mv.from_bssid,
                    block: false,
                    validity_sec: 0,
                });
            }
            let outcome = match (mv.blocked, current.is_some()) {
                (true, true) => ClientSteerOutcome::CameBack,
                (false, true) => ClientSteerOutcome::Stayed,
                (_, false) => ClientSteerOutcome::Gone,
            };
            self.records.push(ClientSteerRecord {
                sta_mac,
                from_bssid: mv.from_bssid,
                to_bssid: None,
                forced: mv.blocked,
                took: now.saturating_duration_since(mv.started),
                rcpi_before: mv.rcpi_before,
                rcpi_after: None,
                outcome,
            });
            track.failures += 1;
            if track.failures >= MAX_FAILURES {
                track.failures = 0;
                track.cooldown_until = Some(now + GIVEN_UP_COOLDOWN);
            } else {
                track.cooldown_until = Some(now + FAILED_COOLDOWN);
            }
            let _ = mv.target_bssid;
        }

        // Evaluate idle clients for new cross-AP steers.
        for cur in clients {
            let track = self.tracks.entry(cur.sta_mac).or_default();
            if track.active.is_some() || track.cooldown_until.is_some_and(|u| now < u) {
                track.dwell = None;
                continue;
            }
            if cur.rcpi == 255 {
                track.dwell = None;
                continue;
            }
            let weak_thresh = if cur.weak_rcpi == 0 { DEFAULT_WEAK_RCPI } else { cur.weak_rcpi };
            let is_weak = cur.rcpi < weak_thresh;
            let force_move = cur.force && is_weak;
            let measured_best = candidates
                .iter()
                .filter(|c| {
                    c.measured
                        && (c.sta_mac.is_none() || c.sta_mac == Some(cur.sta_mac))
                        && c.al_mac != cur.al_mac
                        && c.bssid != cur.bssid
                        && c.ssid == cur.ssid
                        && c.rcpi != 255
                })
                .filter(|c| c.rcpi >= cur.rcpi.saturating_add(STEER_MARGIN_RCPI))
                .filter(|c| is_weak || c.rcpi >= cur.rcpi.saturating_add(STEER_MARGIN_RCPI * 2))
                .max_by_key(|c| c.rcpi);
            let best = measured_best.or_else(|| {
                if !is_weak {
                    return None;
                }
                candidates
                    .iter()
                    .filter(|c| !c.measured && c.bssid != cur.bssid && c.al_mac != cur.al_mac && c.ssid == cur.ssid)
                    .max_by_key(|c| (c.op_class >= 115, c.rcpi))
            });
            let Some(target) = best else {
                track.dwell = None;
                continue;
            };
            match &mut track.dwell {
                Some(d) if d.target_bssid == target.bssid => {
                    d.samples += 1;
                    let waited = now.saturating_duration_since(d.since);
                    if waited < DWELL_DURATION || d.samples < 2 {
                        continue;
                    }
                    let delta_bytes = cur.bytes_total.saturating_sub(d.bytes_start);
                    let bps = if waited.as_millis() > 0 {
                        delta_bytes.saturating_mul(8_000) / waited.as_millis() as u64
                    } else {
                        0
                    };
                    if cur.rcpi >= SEVERE_RCPI && bps > BUSY_BPS {
                        // Hold off mid-traffic and restart dwell window.
                        d.since = now;
                        d.samples = 1;
                        d.bytes_start = cur.bytes_total;
                        continue;
                    }
                }
                _ => {
                    track.dwell = Some(DwellState {
                        target_bssid: target.bssid,
                        since: now,
                        samples: 1,
                        bytes_start: cur.bytes_total,
                    });
                    continue;
                }
            }
            track.dwell = None;
            if cur.btm_capable {
                // Give AssocControl fallback a deterministic window ahead of AP disassoc_timer backstop.
                let disassoc_timer =
                    if force_move { ((BTM_WAIT + Duration::from_secs(2)).as_millis() / 102) as u16 } else { 0 };
                actions.push(ClientSteerAction::Btm {
                    sta_mac: cur.sta_mac,
                    from_al: cur.al_mac,
                    from_bssid: cur.bssid,
                    target_bssid: target.bssid,
                    op_class: target.op_class,
                    channel: target.channel,
                    disassoc_imminent: force_move,
                    disassoc_timer,
                });
                track.active = Some(ActiveMove {
                    from_al: cur.al_mac,
                    from_bssid: cur.bssid,
                    target_bssid: target.bssid,
                    started: now,
                    until: now + BTM_WAIT,
                    rcpi_before: cur.rcpi,
                    force: force_move,
                    blocked: false,
                });
            } else if force_move {
                actions.push(ClientSteerAction::AssocControl {
                    sta_mac: cur.sta_mac,
                    from_al: cur.al_mac,
                    from_bssid: cur.bssid,
                    block: true,
                    validity_sec: BLOCK_VALIDITY.as_secs() as u16,
                });
                track.active = Some(ActiveMove {
                    from_al: cur.al_mac,
                    from_bssid: cur.bssid,
                    target_bssid: target.bssid,
                    started: now,
                    until: now + BLOCK_VALIDITY,
                    rcpi_before: cur.rcpi,
                    force: true,
                    blocked: true,
                });
            }
        }
        actions
    }

    pub fn is_busy(&self, sta_mac: &[u8; 6], now: Instant) -> bool {
        self.tracks.get(sta_mac).is_some_and(|t| t.active.is_some() || t.cooldown_until.is_some_and(|u| now < u))
    }

    pub fn take_records(&mut self) -> Vec<ClientSteerRecord> {
        std::mem::take(&mut self.records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GW: [u8; 6] = [0x02, 0, 0, 0, 1, 0];
    const GW_BSS: [u8; 6] = [0x02, 0, 0, 0, 1, 2];
    const EXT: [u8; 6] = [0x02, 0, 0, 0, 2, 0];
    const EXT_BSS: [u8; 6] = [0x02, 0, 0, 0, 2, 2];
    const STA: [u8; 6] = [0x02, 0, 0, 0, 9, 1];

    fn client(al: [u8; 6], bssid: [u8; 6], rcpi: u8, bytes_total: u64, btm: bool, force: bool) -> ClientReading {
        ClientReading {
            sta_mac: STA,
            al_mac: al,
            bssid,
            ssid: "Main".into(),
            rcpi,
            weak_rcpi: DEFAULT_WEAK_RCPI,
            bytes_total,
            btm_capable: btm,
            force,
        }
    }

    fn cand(al: [u8; 6], bssid: [u8; 6], rcpi: u8) -> CandidateAp {
        CandidateAp {
            al_mac: al,
            bssid,
            ssid: "Main".into(),
            op_class: 115,
            channel: 36,
            rcpi,
            measured: true,
            sta_mac: Some(STA),
        }
    }

    #[test]
    fn btm_steer_moves_client_and_applies_cooldown() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let c = [client(GW, GW_BSS, 56, 0, true, true)];
        let ap = [cand(EXT, EXT_BSS, 130)];
        assert!(!s.is_busy(&STA, t0));
        assert!(s.tick(t0, &c, &ap).is_empty());
        let acts = s.tick(t0 + Duration::from_secs(5), &c, &ap);
        assert!(matches!(acts[..], [ClientSteerAction::Btm { target_bssid: EXT_BSS, .. }]));
        assert!(s.is_busy(&STA, t0 + Duration::from_secs(6)));
        // Client moved to EXT.
        let moved = [client(EXT, EXT_BSS, 130, 0, true, true)];
        let back = [cand(GW, GW_BSS, 150)];
        assert!(s.tick(t0 + Duration::from_secs(7), &moved, &back).is_empty());
        let recs = s.take_records();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].outcome, ClientSteerOutcome::Moved);
        assert!(!recs[0].forced);
        assert_eq!(recs[0].to_bssid, Some(EXT_BSS));
        // Cooldown blocks immediate flip-back.
        assert!(s.is_busy(&STA, t0 + Duration::from_secs(20)));
        assert!(s.tick(t0 + Duration::from_secs(20), &moved, &back).is_empty());
        assert!(!s.is_busy(&STA, t0 + Duration::from_secs(7) + MOVED_COOLDOWN));
    }

    #[test]
    fn ignored_btm_falls_back_to_assoc_control_and_unblocks() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let c = [client(GW, GW_BSS, 56, 0, true, true)];
        let ap = [cand(EXT, EXT_BSS, 130)];
        assert!(s.tick(t0, &c, &ap).is_empty());
        assert!(matches!(s.tick(t0 + Duration::from_secs(5), &c, &ap)[..], [ClientSteerAction::Btm { .. }]));
        // Client ignores BTM past BTM_WAIT -> AssocControl block.
        let acts = s.tick(t0 + Duration::from_secs(11), &c, &ap);
        assert!(matches!(acts[..], [ClientSteerAction::AssocControl { block: true, .. }]));
        // Client moves to EXT -> AssocControl unblock.
        let moved = [client(EXT, EXT_BSS, 130, 0, true, true)];
        let acts = s.tick(t0 + Duration::from_secs(13), &moved, &[]);
        assert!(matches!(acts[..], [ClientSteerAction::AssocControl { block: false, .. }]));
        let recs = s.take_records();
        assert_eq!(recs.len(), 1);
        assert!(recs[0].forced);
        assert_eq!(recs[0].outcome, ClientSteerOutcome::Moved);
    }

    #[test]
    fn holds_off_busy_client_unless_severely_weak() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let ap = [cand(EXT, EXT_BSS, 140)];
        assert!(s.tick(t0, &[client(GW, GW_BSS, 70, 0, true, true)], &ap).is_empty());
        // 10 MB in 5 s = 16 Mbps > 6 Mbps, and RCPI 70 >= SEVERE_RCPI (60).
        assert!(s.tick(t0 + Duration::from_secs(5), &[client(GW, GW_BSS, 70, 10_000_000, true, true)], &ap).is_empty());
        // Severely weak (RCPI 50 < 60) overrides busy hold-off after dwell.
        let mut s2 = ClientSteerer::default();
        assert!(s2.tick(t0, &[client(GW, GW_BSS, 50, 0, true, true)], &ap).is_empty());
        let acts = s2.tick(t0 + Duration::from_secs(5), &[client(GW, GW_BSS, 50, 10_000_000, true, true)], &ap);
        assert_eq!(acts.len(), 1);
    }

    #[test]
    fn three_consecutive_failures_trigger_24h_backoff() {
        let mut s = ClientSteerer::default();
        let mut t = Instant::now();
        let c = [client(GW, GW_BSS, 56, 0, false, true)];
        let ap = [cand(EXT, EXT_BSS, 130)];
        for _ in 0..MAX_FAILURES {
            assert!(s.tick(t, &c, &ap).is_empty());
            t += Duration::from_secs(5);
            assert!(matches!(s.tick(t, &c, &ap)[..], [ClientSteerAction::AssocControl { block: true, .. }]));
            t += BLOCK_VALIDITY + Duration::from_secs(1);
            assert!(matches!(s.tick(t, &c, &ap)[..], [ClientSteerAction::AssocControl { block: false, .. }]));
            t += FAILED_COOLDOWN + Duration::from_secs(1);
        }
        assert!(s.tick(t, &c, &ap).is_empty());
        t += Duration::from_secs(3600);
        assert!(s.tick(t, &c, &ap).is_empty());
        t += GIVEN_UP_COOLDOWN;
        assert!(s.tick(t, &c, &ap).is_empty()); // first dwell sample
        t += Duration::from_secs(5);
        assert_eq!(s.tick(t, &c, &ap).len(), 1);
    }

    #[test]
    fn measured_candidate_beats_unmeasured_fallback_and_fallback_requires_weak_signal() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let alt_bss: [u8; 6] = [0x02, 0, 0, 0, 3, 2];
        let alt_al: [u8; 6] = [0x02, 0, 0, 0, 3, 0];
        let cands = [
            CandidateAp {
                al_mac: EXT,
                bssid: EXT_BSS,
                ssid: "Main".into(),
                op_class: 115,
                channel: 36,
                rcpi: 120,
                measured: true,
                sta_mac: Some(STA),
            },
            CandidateAp {
                al_mac: alt_al,
                bssid: alt_bss,
                ssid: "Main".into(),
                op_class: 115,
                channel: 44,
                rcpi: 200,
                measured: false,
                sta_mac: None,
            },
        ];
        // Strong client never falls back to unmeasured candidate.
        let strong = [client(GW, GW_BSS, DEFAULT_WEAK_RCPI + 10, 0, true, true)];
        let fallback_only = [cands[1].clone()];
        assert!(s.tick(t0, &strong, &fallback_only).is_empty());
        assert!(s.tick(t0 + Duration::from_secs(5), &strong, &fallback_only).is_empty());

        // Weak client prefers measured candidate over higher-placeholder unmeasured candidate.
        let weak = [client(GW, GW_BSS, 56, 0, true, true)];
        assert!(s.tick(t0, &weak, &cands).is_empty());
        let acts = s.tick(t0 + Duration::from_secs(5), &weak, &cands);
        assert!(matches!(acts[..], [ClientSteerAction::Btm { target_bssid: EXT_BSS, .. }]));

        // Weak client with only unmeasured peer BSS falls back to it.
        let mut s2 = ClientSteerer::default();
        assert!(s2.tick(t0, &weak, &fallback_only).is_empty());
        let acts2 = s2.tick(t0 + Duration::from_secs(5), &weak, &fallback_only);
        assert!(matches!(acts2[..], [ClientSteerAction::Btm { target_bssid, .. }] if target_bssid == alt_bss));
    }

    #[test]
    fn opportunistic_steer_sends_gentle_btm_without_blacklist_kick() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        // -59 dBm (RCPI 102) on EXT, measured GW at -40 dBm (RCPI 140) -> +38 RCPI (> +32 margin).
        let c = [client(EXT, EXT_BSS, 102, 0, true, true)];
        let ap = [cand(GW, GW_BSS, 140)];
        assert!(s.tick(t0, &c, &ap).is_empty());
        let acts = s.tick(t0 + Duration::from_secs(5), &c, &ap);
        assert!(matches!(
            acts[..],
            [ClientSteerAction::Btm { target_bssid: GW_BSS, disassoc_imminent: false, disassoc_timer: 0, .. }]
        ));
        // If declined past BTM_WAIT, no AssocControl block is emitted.
        let after = s.tick(t0 + Duration::from_secs(11), &c, &ap);
        assert!(after.is_empty());
        let recs = s.take_records();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].outcome, ClientSteerOutcome::Stayed);
        assert!(!recs[0].forced);
    }

    #[test]
    fn measured_candidate_is_scoped_to_matching_sta() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let sta_b: [u8; 6] = [0x02, 0, 0, 0, 9, 2];
        let mut c_b = client(EXT, EXT_BSS, 102, 0, true, true);
        c_b.sta_mac = sta_b;
        let ap_for_a = [cand(GW, GW_BSS, 140)];
        assert!(s.tick(t0, &[c_b.clone()], &ap_for_a).is_empty());
        assert!(s.tick(t0 + Duration::from_secs(5), &[c_b], &ap_for_a).is_empty());
    }

    #[test]
    fn unmeasured_fallback_prefers_5ghz_over_24ghz_peer() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let peer_2g: [u8; 6] = [0x02, 0, 0, 0, 2, 1];
        let peer_5g: [u8; 6] = [0x02, 0, 0, 0, 2, 2];
        let cands = [
            CandidateAp {
                al_mac: EXT,
                bssid: peer_2g,
                ssid: "Main".into(),
                op_class: 81,
                channel: 1,
                rcpi: 0,
                measured: false,
                sta_mac: None,
            },
            CandidateAp {
                al_mac: EXT,
                bssid: peer_5g,
                ssid: "Main".into(),
                op_class: 115,
                channel: 40,
                rcpi: 0,
                measured: false,
                sta_mac: None,
            },
        ];
        let weak = [client(GW, GW_BSS, 56, 0, true, true)];
        assert!(s.tick(t0, &weak, &cands).is_empty());
        let acts = s.tick(t0 + Duration::from_secs(5), &weak, &cands);
        assert!(matches!(acts[..], [ClientSteerAction::Btm { target_bssid, .. }] if target_bssid == peer_5g));
    }

    #[test]
    fn repeated_moves_from_same_bssid_escalate_cooldown() {
        let mut s = ClientSteerer::default();
        let t0 = Instant::now();
        let weak = [client(GW, GW_BSS, 56, 0, true, true)];
        let moved = [client(EXT, EXT_BSS, 130, 0, true, true)];
        let ap = [cand(EXT, EXT_BSS, 130)];

        // Move 1 -> 60 s cooldown.
        assert!(s.tick(t0, &weak, &ap).is_empty());
        assert!(matches!(s.tick(t0 + Duration::from_secs(5), &weak, &ap)[..], [ClientSteerAction::Btm { .. }]));
        assert!(s.tick(t0 + Duration::from_secs(6), &moved, &[]).is_empty());
        assert!(s.is_busy(&STA, t0 + Duration::from_secs(65)));
        assert!(!s.is_busy(&STA, t0 + Duration::from_secs(66)));

        // Move 2 within 5 min -> 300 s cooldown.
        let t2 = t0 + Duration::from_secs(66);
        assert!(s.tick(t2, &weak, &ap).is_empty());
        assert!(matches!(s.tick(t2 + Duration::from_secs(5), &weak, &ap)[..], [ClientSteerAction::Btm { .. }]));
        assert!(s.tick(t2 + Duration::from_secs(6), &moved, &[]).is_empty());
        assert!(s.is_busy(&STA, t2 + Duration::from_secs(305)));
        assert!(!s.is_busy(&STA, t2 + Duration::from_secs(306)));

        // Move 3 within 5 min -> 1800 s cooldown.
        let t3 = t2 + Duration::from_secs(306);
        assert!(s.tick(t3, &weak, &ap).is_empty());
        assert!(matches!(s.tick(t3 + Duration::from_secs(5), &weak, &ap)[..], [ClientSteerAction::Btm { .. }]));
        assert!(s.tick(t3 + Duration::from_secs(6), &moved, &[]).is_empty());
        assert!(s.is_busy(&STA, t3 + Duration::from_secs(1805)));
        assert!(!s.is_busy(&STA, t3 + Duration::from_secs(1806)));
    }
}
