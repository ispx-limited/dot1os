//! Clock-injected EasyMesh backhaul selection, debounce, anti-flapping, and credential helpers.

use openssl::rand::rand_bytes;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// Default Ethernet link-down debounce before falling back to wireless backhaul.
pub const DEFAULT_ETH_DEBOUNCE: Duration = Duration::from_secs(5);
/// Maximum wireless hops from the Controller (star preferred, cap at 2 hops).
pub const MAX_WIRELESS_HOPS: u8 = 2;
/// Hop penalty applied to 2-hop candidates when comparing against a 1-hop star link (15 dB).
pub const HOP_PENALTY_RCPI: i16 = 30;
/// Minimum RCPI margin a candidate must beat the current parent by (12 dB).
pub const HYSTERESIS_RCPI: i16 = 24;
/// Consecutive metric intervals a candidate must win before issuing a steer.
pub const SUSTAINED_INTERVALS: u8 = 3;
/// Per-agent cooldown after a backhaul steer or parent change (unless active link drops).
pub const STEER_COOLDOWN: Duration = Duration::from_secs(300);
/// Extra backoff against steering back to the just-left parent.
pub const REVERSE_BACKOFF: Duration = Duration::from_secs(600);
/// Rolling window for tracking `BackhaulChange!` churn rate.
pub const CHURN_WINDOW: Duration = Duration::from_secs(900);
/// Window and duration for temporary bSTA join-failure BSSID blacklisting (iopsys/map-agent 1b58074).
pub const BLACKLIST_WINDOW: Duration = Duration::from_secs(120);
pub const BLACKLIST_DURATION: Duration = Duration::from_secs(120);
pub const BLACKLIST_FAIL_LIMIT: usize = 4;

/// RCPI thresholds (`dBm = RCPI / 2 - 110`).
pub const RCPI_HEALTHY: u8 = 90; // -65 dBm
pub const RCPI_WEAK: u8 = 80; // -70 dBm

/// Generates a random hidden per-home backhaul SSID (16 hex chars, never derived from fronthaul SSID).
pub fn generate_backhaul_ssid() -> Result<String, String> {
    let mut raw = [0u8; 8];
    rand_bytes(&mut raw).map_err(|e| e.to_string())?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// Generates a random 32-character WPA3/WPA2 backhaul passphrase.
pub fn generate_backhaul_passphrase() -> Result<String, String> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut raw = [0u8; 32];
    rand_bytes(&mut raw).map_err(|e| e.to_string())?;
    Ok(raw.iter().map(|&b| ALPHABET[(b as usize) % ALPHABET.len()] as char).collect())
}

/// Active uplink transport on an EasyMesh Agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackhaulPath {
    Ethernet,
    Wireless,
    Down,
}

/// Health classification used by the `mesh` LED trigger with hysteresis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackhaulHealth {
    Connected,
    Weak,
    Down,
}

/// Classifies backhaul health with hysteresis between `-65 dBm` (RCPI 90) and `-70 dBm` (RCPI 80).
pub fn classify_backhaul_health(path: BackhaulPath, rcpi: u8, prev: BackhaulHealth) -> BackhaulHealth {
    match path {
        BackhaulPath::Ethernet => BackhaulHealth::Connected,
        BackhaulPath::Down => BackhaulHealth::Down,
        BackhaulPath::Wireless => {
            if rcpi == 255 {
                // Unmeasured link stays at prior state if already connected/weak.
                if prev == BackhaulHealth::Down { BackhaulHealth::Connected } else { prev }
            } else if rcpi >= RCPI_HEALTHY {
                BackhaulHealth::Connected
            } else if rcpi < RCPI_WEAK || prev == BackhaulHealth::Weak {
                BackhaulHealth::Weak
            } else {
                BackhaulHealth::Connected
            }
        }
    }
}

/// Automatic Ethernet preference with link-flap debounce and Layer 2 loop prevention.
#[derive(Debug, Clone)]
pub struct EthernetDebounce {
    debounce: Duration,
    eth_up: bool,
    down_since: Option<Instant>,
    active: BackhaulPath,
}

impl EthernetDebounce {
    pub fn new(debounce: Duration) -> Self {
        Self { debounce, eth_up: false, down_since: None, active: BackhaulPath::Down }
    }

    pub fn set_debounce(&mut self, debounce: Duration) {
        self.debounce = debounce;
    }

    pub fn active(&self) -> BackhaulPath {
        self.active
    }

    /// Updates carrier state and returns `Some(new_path)` when the active uplink changes.
    ///
    /// Ethernet UP switches immediately to `Ethernet` so wired and wireless backhaul are never
    /// bridged simultaneously. Ethernet DOWN waits `debounce` before switching to `Wireless`.
    pub fn update(&mut self, eth_up: bool, now: Instant) -> Option<BackhaulPath> {
        self.eth_up = eth_up;
        if eth_up {
            self.down_since = None;
            if self.active != BackhaulPath::Ethernet {
                self.active = BackhaulPath::Ethernet;
                return Some(BackhaulPath::Ethernet);
            }
            return None;
        }
        let since = *self.down_since.get_or_insert(now);
        if self.active == BackhaulPath::Ethernet && now.saturating_duration_since(since) < self.debounce {
            return None;
        }
        if self.active != BackhaulPath::Wireless && now.saturating_duration_since(since) >= self.debounce {
            self.active = BackhaulPath::Wireless;
            return Some(BackhaulPath::Wireless);
        }
        None
    }
}

/// Tracks repeated `bsta` join failures per BSSID and temporarily blacklists failing parents.
#[derive(Debug, Default)]
pub struct BackhaulBlacklist {
    failures: BTreeMap<[u8; 6], VecDeque<Instant>>,
    blocked_until: BTreeMap<[u8; 6], Instant>,
}

impl BackhaulBlacklist {
    pub fn record_join_failure(&mut self, bssid: [u8; 6], now: Instant) -> bool {
        let q = self.failures.entry(bssid).or_default();
        while q.front().is_some_and(|t| now.saturating_duration_since(*t) > BLACKLIST_WINDOW) {
            q.pop_front();
        }
        q.push_back(now);
        if q.len() >= BLACKLIST_FAIL_LIMIT {
            q.clear();
            self.blocked_until.insert(bssid, now + BLACKLIST_DURATION);
            return true;
        }
        false
    }

    pub fn is_blacklisted(&mut self, bssid: [u8; 6], now: Instant) -> bool {
        if let Some(&until) = self.blocked_until.get(&bssid) {
            if now < until {
                return true;
            }
            self.blocked_until.remove(&bssid);
        }
        false
    }

    pub fn clear_bssid(&mut self, bssid: [u8; 6]) {
        self.failures.remove(&bssid);
        self.blocked_until.remove(&bssid);
    }

    pub fn clear_all(&mut self) {
        self.failures.clear();
        self.blocked_until.clear();
    }
}

/// Holds fronthaul AP island teardown on its own timer during DFS/radar backhaul fallbacks
/// (iopsys/map-agent d8ae388).
#[derive(Debug, Clone)]
pub struct DfsFallbackGuard {
    island_timeout: Duration,
    radar_fallback_at: Option<Instant>,
}

impl DfsFallbackGuard {
    pub fn new(island_timeout: Duration) -> Self {
        Self { island_timeout, radar_fallback_at: None }
    }

    pub fn on_radar_fallback(&mut self, now: Instant) {
        self.radar_fallback_at.get_or_insert(now);
    }

    pub fn on_connected(&mut self) {
        self.radar_fallback_at = None;
    }

    pub fn should_teardown_fronthaul(&self, now: Instant) -> bool {
        self.radar_fallback_at.is_some_and(|at| now.saturating_duration_since(at) >= self.island_timeout)
    }
}

/// Candidate parent BSSID observed for an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentCandidate {
    pub al_mac: [u8; 6],
    pub bssid: [u8; 6],
    pub op_class: u8,
    pub channel: u8,
    pub rcpi: u8,
    pub is_ethernet_backed: bool,
}

/// Decision emitted by [`TopologySteerer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerDecision {
    pub agent: [u8; 6],
    pub from_parent: [u8; 6],
    pub to_parent: [u8; 6],
    pub target_bssid: [u8; 6],
    pub op_class: u8,
    pub channel: u8,
}

#[derive(Debug, Default)]
struct AgentTrack {
    current_parent: Option<[u8; 6]>,
    previous_parent: Option<[u8; 6]>,
    last_change: Option<Instant>,
    candidate_parent: Option<[u8; 6]>,
    streak: u8,
    changes: VecDeque<Instant>,
}

/// Controller-only backhaul parent selector with star preference, hop cap, cycle check,
/// sustained hysteresis, cooldown, reverse-steer backoff, and churn tracking.
#[derive(Debug, Default)]
pub struct TopologySteerer {
    controller_al: [u8; 6],
    tracks: BTreeMap<[u8; 6], AgentTrack>,
    parents: BTreeMap<[u8; 6], [u8; 6]>,
}

impl TopologySteerer {
    pub fn new(controller_al: [u8; 6]) -> Self {
        Self { controller_al, tracks: BTreeMap::new(), parents: BTreeMap::new() }
    }

    pub fn set_controller(&mut self, controller_al: [u8; 6]) {
        self.controller_al = controller_al;
    }

    /// Records the agent's current active parent (for example after onboarding or topology report).
    pub fn record_parent(&mut self, agent: [u8; 6], parent: [u8; 6], now: Instant) {
        self.parents.insert(agent, parent);
        let track = self.tracks.entry(agent).or_default();
        if track.current_parent != Some(parent) {
            track.previous_parent = track.current_parent;
            track.current_parent = Some(parent);
            track.last_change = Some(now);
            track.candidate_parent = None;
            track.streak = 0;
            track.changes.push_back(now);
            prune_window(&mut track.changes, now);
        }
    }

    /// Removes an agent that disconnected.
    pub fn remove_agent(&mut self, agent: [u8; 6]) {
        self.parents.remove(&agent);
        self.tracks.remove(&agent);
    }

    /// Number of parent changes for `agent` within the rolling 15-minute churn window.
    pub fn churn_count(&mut self, agent: [u8; 6], now: Instant) -> usize {
        let Some(track) = self.tracks.get_mut(&agent) else { return 0 };
        prune_window(&mut track.changes, now);
        track.changes.len()
    }

    /// Computes hop count from `node` to `controller_al`, returning `None` on a cycle or disconnect.
    pub fn hop_count(&self, node: [u8; 6]) -> Option<u8> {
        if node == self.controller_al {
            return Some(0);
        }
        let mut cur = node;
        let mut seen = BTreeSet::new();
        let mut hops = 0u8;
        while cur != self.controller_al {
            if !seen.insert(cur) || hops >= 8 {
                return None;
            }
            cur = *self.parents.get(&cur)?;
            hops += 1;
        }
        Some(hops)
    }

    /// True if `candidate` is `agent` itself or a descendant of `agent` (would create a cycle).
    pub fn would_cycle(&self, agent: [u8; 6], candidate: [u8; 6]) -> bool {
        if agent == candidate {
            return true;
        }
        let mut cur = candidate;
        let mut seen = BTreeSet::new();
        while cur != self.controller_al {
            if cur == agent || !seen.insert(cur) {
                return true;
            }
            match self.parents.get(&cur) {
                Some(&p) => cur = p,
                None => return false,
            }
        }
        false
    }

    /// Evaluates wireless backhaul candidates for `agent` and returns a steer decision only when
    /// every stability guard passes.
    pub fn evaluate(
        &mut self,
        agent: [u8; 6],
        current_rcpi: u8,
        active_link_down: bool,
        candidates: &[ParentCandidate],
        now: Instant,
    ) -> Option<SteerDecision> {
        let current_parent = self.parents.get(&agent).copied()?;
        if !active_link_down
            && let Some(last) = self.tracks.get(&agent).and_then(|t| t.last_change)
            && now.saturating_duration_since(last) < STEER_COOLDOWN
        {
            return None;
        }

        let cur_hops = self.hop_count(current_parent).unwrap_or(MAX_WIRELESS_HOPS);
        let cur_score = score(current_rcpi, cur_hops, false);

        // Pick best eligible candidate honoring cycle check, 2-hop cap, and reverse backoff.
        let mut best: Option<(i16, ParentCandidate)> = None;
        for &cand in candidates {
            if cand.al_mac == current_parent || cand.rcpi == 255 {
                continue;
            }
            if self.would_cycle(agent, cand.al_mac) {
                continue;
            }
            let Some(parent_hops) = self.hop_count(cand.al_mac) else { continue };
            if parent_hops.saturating_add(1) > MAX_WIRELESS_HOPS {
                continue;
            }
            if !active_link_down
                && let Some(track) = self.tracks.get(&agent)
                && track.previous_parent == Some(cand.al_mac)
                && track.last_change.is_some_and(|t| now.saturating_duration_since(t) < REVERSE_BACKOFF)
            {
                continue;
            }
            let cand_score = score(cand.rcpi, parent_hops, cand.is_ethernet_backed);
            if best.is_none_or(|(s, _)| cand_score > s) {
                best = Some((cand_score, cand));
            }
        }

        let track = self.tracks.entry(agent).or_default();
        let Some((best_score, cand)) = best else {
            track.candidate_parent = None;
            track.streak = 0;
            return None;
        };

        if active_link_down {
            self.record_parent(agent, cand.al_mac, now);
            return Some(SteerDecision {
                agent,
                from_parent: current_parent,
                to_parent: cand.al_mac,
                target_bssid: cand.bssid,
                op_class: cand.op_class,
                channel: cand.channel,
            });
        }

        if best_score < cur_score + HYSTERESIS_RCPI {
            track.candidate_parent = None;
            track.streak = 0;
            return None;
        }

        if track.candidate_parent == Some(cand.al_mac) {
            track.streak = track.streak.saturating_add(1);
        } else {
            track.candidate_parent = Some(cand.al_mac);
            track.streak = 1;
        }

        if track.streak >= SUSTAINED_INTERVALS {
            self.record_parent(agent, cand.al_mac, now);
            return Some(SteerDecision {
                agent,
                from_parent: current_parent,
                to_parent: cand.al_mac,
                target_bssid: cand.bssid,
                op_class: cand.op_class,
                channel: cand.channel,
            });
        }
        None
    }
}

fn score(rcpi: u8, parent_hops: u8, is_eth_parent: bool) -> i16 {
    let base = if rcpi == 255 { 0 } else { i16::from(rcpi) };
    let penalty = if parent_hops == 0 {
        0
    } else if is_eth_parent {
        // Ethernet-backed extender still adds one wireless hop compared to direct gateway star.
        HOP_PENALTY_RCPI / 2
    } else {
        i16::from(parent_hops) * HOP_PENALTY_RCPI
    };
    base - penalty
}

fn prune_window(events: &mut VecDeque<Instant>, now: Instant) {
    while events.front().is_some_and(|t| now.saturating_duration_since(*t) > CHURN_WINDOW) {
        events.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GW: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
    const EXT_A: [u8; 6] = [0x02, 0, 0, 0, 0, 2];
    const EXT_B: [u8; 6] = [0x02, 0, 0, 0, 0, 3];
    const EXT_C: [u8; 6] = [0x02, 0, 0, 0, 0, 4];

    fn cand(al: [u8; 6], rcpi: u8) -> ParentCandidate {
        ParentCandidate { al_mac: al, bssid: al, op_class: 115, channel: 36, rcpi, is_ethernet_backed: false }
    }

    #[test]
    fn random_backhaul_ssid_and_passphrase_are_unique_and_non_derived() {
        let s1 = generate_backhaul_ssid().unwrap();
        let s2 = generate_backhaul_ssid().unwrap();
        assert_eq!(s1.len(), 16);
        assert_ne!(s1, s2);
        assert!(!s1.ends_with("bh"));
        let p1 = generate_backhaul_passphrase().unwrap();
        assert_eq!(p1.len(), 32);
    }

    #[test]
    fn ethernet_debounce_ignores_brief_flap_and_switches_back_immediately() {
        let t0 = Instant::now();
        let mut deb = EthernetDebounce::new(Duration::from_secs(5));
        assert_eq!(deb.update(true, t0), Some(BackhaulPath::Ethernet));
        // Brief 3 s cable flap does not activate wireless backhaul.
        assert_eq!(deb.update(false, t0 + Duration::from_secs(1)), None);
        assert_eq!(deb.update(false, t0 + Duration::from_secs(4)), None);
        assert_eq!(deb.update(true, t0 + Duration::from_secs(4)), None);
        assert_eq!(deb.active(), BackhaulPath::Ethernet);

        // Sustained 6 s outage falls back to wireless.
        assert_eq!(deb.update(false, t0 + Duration::from_secs(10)), None);
        assert_eq!(deb.update(false, t0 + Duration::from_secs(16)), Some(BackhaulPath::Wireless));
        // Re-plugging Ethernet switches back immediately to prevent L2 loops.
        assert_eq!(deb.update(true, t0 + Duration::from_secs(17)), Some(BackhaulPath::Ethernet));
    }

    #[test]
    fn oscillating_rssi_near_boundary_causes_zero_flaps() {
        let t0 = Instant::now();
        let mut steerer = TopologySteerer::new(GW);
        steerer.record_parent(EXT_A, GW, t0);
        steerer.record_parent(EXT_B, GW, t0);

        for i in 0..50u64 {
            let now = t0 + Duration::from_secs(400 + i * 10);
            // Oscillate EXT_B RCPI around GW even slightly stronger than GW (within hysteresis + hop penalty).
            let ext_b_rcpi = if i % 2 == 0 { 118 } else { 96 };
            assert_eq!(steerer.evaluate(EXT_A, 100, false, &[cand(EXT_B, ext_b_rcpi)], now), None);
        }
        assert_eq!(steerer.churn_count(EXT_A, t0 + Duration::from_secs(900)), 1);
    }

    #[test]
    fn sustained_margin_steers_then_applies_cooldown_and_reverse_backoff() {
        let t0 = Instant::now();
        let mut steerer = TopologySteerer::new(GW);
        steerer.record_parent(EXT_A, GW, t0);
        steerer.record_parent(EXT_B, GW, t0);

        // GW very weak (RCPI 50 = -85 dBm); EXT_B strong (RCPI 130 = -45 dBm), beats penalty (30) + hysteresis (24).
        let base = t0 + Duration::from_secs(350);
        assert!(steerer.evaluate(EXT_A, 50, false, &[cand(EXT_B, 130)], base).is_none());
        assert!(steerer.evaluate(EXT_A, 50, false, &[cand(EXT_B, 130)], base + Duration::from_secs(10)).is_none());
        let decision = steerer.evaluate(EXT_A, 50, false, &[cand(EXT_B, 130)], base + Duration::from_secs(20));
        assert_eq!(decision.map(|d| d.to_parent), Some(EXT_B));

        // Cooldown prevents immediate steer back to GW even with strong signal.
        let during_cooldown = base + Duration::from_secs(60);
        assert!(steerer.evaluate(EXT_A, 50, false, &[cand(GW, 140)], during_cooldown).is_none());

        // Reverse backoff still prevents bouncing back to GW right after cooldown (300 s < 600 s).
        let after_cooldown = base + Duration::from_secs(380);
        for step in 0..4u64 {
            assert!(
                steerer
                    .evaluate(EXT_A, 50, false, &[cand(GW, 140)], after_cooldown + Duration::from_secs(step * 10))
                    .is_none()
            );
        }
    }

    #[test]
    fn cycle_check_and_max_two_hop_cap_reject_invalid_parents() {
        let t0 = Instant::now();
        let mut steerer = TopologySteerer::new(GW);
        steerer.record_parent(EXT_A, GW, t0);
        steerer.record_parent(EXT_B, EXT_A, t0);
        steerer.record_parent(EXT_C, EXT_B, t0);

        assert!(steerer.would_cycle(EXT_A, EXT_B));
        assert!(steerer.would_cycle(EXT_A, EXT_C));
        assert_eq!(steerer.hop_count(EXT_C), Some(3));
        // EXT_A cannot steer to its descendant EXT_B, and nobody can attach under 2-hop EXT_B (would be 3 hops).
        let after = t0 + Duration::from_secs(400);
        assert!(steerer.evaluate(EXT_A, 40, true, &[cand(EXT_B, 160)], after).is_none());
        assert!(steerer.evaluate(EXT_C, 40, true, &[cand(EXT_B, 160)], after).is_none());
    }

    #[test]
    fn backhaul_health_applies_hysteresis() {
        assert_eq!(
            classify_backhaul_health(BackhaulPath::Ethernet, 255, BackhaulHealth::Down),
            BackhaulHealth::Connected
        );
        assert_eq!(
            classify_backhaul_health(BackhaulPath::Wireless, 92, BackhaulHealth::Weak),
            BackhaulHealth::Connected
        );
        assert_eq!(
            classify_backhaul_health(BackhaulPath::Wireless, 84, BackhaulHealth::Connected),
            BackhaulHealth::Connected
        );
        assert_eq!(classify_backhaul_health(BackhaulPath::Wireless, 84, BackhaulHealth::Weak), BackhaulHealth::Weak);
        assert_eq!(
            classify_backhaul_health(BackhaulPath::Wireless, 75, BackhaulHealth::Connected),
            BackhaulHealth::Weak
        );
        assert_eq!(classify_backhaul_health(BackhaulPath::Down, 120, BackhaulHealth::Connected), BackhaulHealth::Down);
    }

    #[test]
    fn backhaul_blacklist_blocks_after_four_failures_and_expires() {
        let t0 = Instant::now();
        let bssid = [0x8e, 0x0c, 0x43, 0x26, 0x60, 0x30];
        let mut bl = BackhaulBlacklist::default();
        assert!(!bl.record_join_failure(bssid, t0));
        assert!(!bl.record_join_failure(bssid, t0 + Duration::from_secs(10)));
        assert!(!bl.record_join_failure(bssid, t0 + Duration::from_secs(20)));
        assert!(!bl.is_blacklisted(bssid, t0 + Duration::from_secs(20)));
        assert!(bl.record_join_failure(bssid, t0 + Duration::from_secs(30)));
        assert!(bl.is_blacklisted(bssid, t0 + Duration::from_secs(100)));
        assert!(!bl.is_blacklisted(bssid, t0 + Duration::from_secs(151)));
    }

    #[test]
    fn dfs_fallback_guard_defers_island_teardown_until_timeout() {
        let t0 = Instant::now();
        let mut guard = DfsFallbackGuard::new(Duration::from_secs(60));
        assert!(!guard.should_teardown_fronthaul(t0));
        guard.on_radar_fallback(t0);
        assert!(!guard.should_teardown_fronthaul(t0 + Duration::from_secs(59)));
        assert!(guard.should_teardown_fronthaul(t0 + Duration::from_secs(60)));
        guard.on_connected();
        assert!(!guard.should_teardown_fronthaul(t0 + Duration::from_secs(120)));
    }
}
