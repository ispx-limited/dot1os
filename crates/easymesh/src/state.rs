//! Clock-injected EasyMesh Controller and Agent onboarding state machines.

use crate::cmdu::{
    Cmdu, MSG_AP_AUTOCONFIG_RENEW, MSG_AP_AUTOCONFIG_RESPONSE, MSG_AP_AUTOCONFIG_SEARCH, MSG_AP_AUTOCONFIG_WSC,
    MSG_AP_METRICS_QUERY, MSG_AP_METRICS_RESPONSE, MSG_ASSOC_STA_LINK_METRICS_QUERY,
    MSG_ASSOC_STA_LINK_METRICS_RESPONSE, MSG_BACKHAUL_STEERING_REQUEST, MSG_BACKHAUL_STEERING_RESPONSE,
    MSG_BEACON_METRICS_QUERY, MSG_BEACON_METRICS_RESPONSE, MSG_CLIENT_ASSOC_CONTROL_REQUEST,
    MSG_CLIENT_STEERING_BTM_REPORT, MSG_CLIENT_STEERING_REQUEST, MSG_LINK_METRIC_QUERY, MSG_LINK_METRIC_RESPONSE,
    MSG_MULTI_AP_POLICY_CONFIG_REQUEST, MSG_OPERATING_CHANNEL_REPORT, MSG_STEERING_COMPLETED, MSG_TOPOLOGY_DISCOVERY,
    MSG_TOPOLOGY_QUERY, MSG_TOPOLOGY_RESPONSE, MSG_UNASSOC_STA_LINK_METRICS_QUERY,
    MSG_UNASSOC_STA_LINK_METRICS_RESPONSE, MULTICAST_1905,
};
use crate::tlv::{
    Band, DeviceInterface, LinkMetricEntry, ROLE_REGISTRAR, Service, StaLinkMetric, SteerTargetBss, Tlv,
    UnassocStaMetric,
};
use crate::wsc::{
    AUTH_SAE, AUTH_WPA2_PSK, AUTH_WPA2_SAE, ENCR_AES, M1Context, MAP_EXT_FRONTHAUL_BSS, WscCredential, build_m2,
    parse_m1,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub const WPS_WINDOW: Duration = Duration::from_secs(120);
pub const AUTO_BUTTON_HOLD_MS: u64 = 3000;
const REJECT_RATE_LIMIT: Duration = Duration::from_secs(10);
const SEARCH_INTERVAL: Duration = Duration::from_secs(5);
const DISCOVERY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Controller,
    Agent,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    Wpa2,
    Wpa3,
    Transition,
}

impl AuthMode {
    pub fn to_wsc(self) -> u16 {
        match self {
            AuthMode::Wpa2 => AUTH_WPA2_PSK,
            AuthMode::Wpa3 => AUTH_SAE,
            AuthMode::Transition => AUTH_WPA2_SAE,
        }
    }

    pub fn from_wsc(code: u16) -> Self {
        if code & AUTH_WPA2_SAE == AUTH_WPA2_SAE {
            AuthMode::Transition
        } else if code & AUTH_SAE != 0 {
            AuthMode::Wpa3
        } else {
            AuthMode::Wpa2
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BssProfile {
    pub band: Band,
    pub ssid: String,
    pub auth: AuthMode,
    pub passphrase: String,
    pub map_ext: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioInfo {
    pub ruid: [u8; 6],
    pub band: Band,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerConfig {
    pub al_mac: [u8; 6],
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub profiles: Vec<BssProfile>,
    pub allowed_agents: BTreeSet<[u8; 6]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingEvent {
    WpsOpened,
    WpsClosed {
        timed_out: bool,
    },
    Accepted {
        al_mac: [u8; 6],
        via_allowlist: bool,
        already_enrolled: bool,
    },
    Rejected {
        al_mac: [u8; 6],
        reason: String,
    },
    Configured {
        controller: [u8; 6],
        profiles: Vec<BssProfile>,
    },
    TrafficPolicy {
        primary_vlan_id: u16,
        default_pcp: u8,
        ssid_vlans: Vec<(String, u16)>,
    },
    BackhaulSteerRequested {
        sta_mac: [u8; 6],
        target_bssid: [u8; 6],
        op_class: u8,
        channel: u8,
    },
    BackhaulSteerResult {
        agent: [u8; 6],
        sta_mac: [u8; 6],
        target_bssid: [u8; 6],
        result_code: u8,
    },
    LinkMetrics {
        agent: [u8; 6],
        neighbor_al: [u8; 6],
        entries: Vec<LinkMetricEntry>,
    },
    OperatingChannel {
        agent: [u8; 6],
        ruid: [u8; 6],
        classes: Vec<(u8, u8)>,
    },
    ApMetricsQuery {
        requester: [u8; 6],
        mid: u16,
    },
    ApMetricsReport {
        agent: [u8; 6],
        bssid: [u8; 6],
        channel_util: u8,
        sta_count: u16,
    },
    StaLinkMetricsQuery {
        requester: [u8; 6],
        mid: u16,
        sta_mac: Option<[u8; 6]>,
    },
    StaLinkMetricsReport {
        agent: [u8; 6],
        sta_mac: [u8; 6],
        entries: Vec<StaLinkMetric>,
    },
    UnassocQuery {
        controller: [u8; 6],
        mid: u16,
        op_class: u8,
        channels: Vec<(u8, Vec<[u8; 6]>)>,
    },
    UnassocReport {
        agent: [u8; 6],
        op_class: u8,
        entries: Vec<UnassocStaMetric>,
    },
    BeaconQuery {
        controller: [u8; 6],
        mid: u16,
        sta_mac: [u8; 6],
        op_class: u8,
        channel: u8,
        bssid: [u8; 6],
        ssid: String,
    },
    BeaconReport {
        agent: [u8; 6],
        sta_mac: [u8; 6],
        status: u8,
        elements: Vec<Vec<u8>>,
    },
    ClientSteerRequested {
        controller: [u8; 6],
        mid: u16,
        bssid: [u8; 6],
        mandate: bool,
        disassoc_imminent: bool,
        disassoc_timer: u16,
        sta_macs: Vec<[u8; 6]>,
        targets: Vec<SteerTargetBss>,
    },
    ClientBtmReport {
        agent: [u8; 6],
        bssid: [u8; 6],
        sta_mac: [u8; 6],
        status_code: u8,
        target_bssid: Option<[u8; 6]>,
    },
    ClientAssocControl {
        bssid: [u8; 6],
        block: bool,
        validity_sec: u16,
        sta_macs: Vec<[u8; 6]>,
    },
    DeviceIdentified {
        agent: [u8; 6],
        manufacturer: String,
        model: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerAction {
    Send { dst: [u8; 6], cmdu: Cmdu },
    Event(OnboardingEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAction {
    Send { dst: [u8; 6], cmdu: Cmdu },
    Event(OnboardingEvent),
}

/// Safe `Auto` transition: only a factory-unconfigured box with no WAN link may flip to `Agent`.
pub fn should_enter_agent(configured: bool, wan_up: bool, heard_controller: bool, button_hold_ms: u64) -> bool {
    !configured && !wan_up && (heard_controller || button_hold_ms >= AUTO_BUTTON_HOLD_MS)
}

type PeerAkms = (Vec<[u8; 4]>, Vec<[u8; 4]>);

pub struct Controller {
    cfg: ControllerConfig,
    mid: u16,
    wps_until: Option<Instant>,
    enrolled: BTreeSet<[u8; 6]>,
    peer_l2_to_al: BTreeMap<[u8; 6], [u8; 6]>,
    peer_akms: BTreeMap<[u8; 6], PeerAkms>,
    last_reject: BTreeMap<[u8; 6], Instant>,
    last_discovery: Option<Instant>,
}

impl Controller {
    pub fn new(cfg: ControllerConfig, enrolled: BTreeSet<[u8; 6]>) -> Self {
        Self {
            cfg,
            mid: 1,
            wps_until: None,
            enrolled,
            peer_l2_to_al: BTreeMap::new(),
            peer_akms: BTreeMap::new(),
            last_reject: BTreeMap::new(),
            last_discovery: None,
        }
    }

    pub fn set_al_mac(&mut self, al_mac: [u8; 6]) {
        self.cfg.al_mac = al_mac;
    }

    pub fn update_profiles(&mut self, profiles: Vec<BssProfile>) -> Vec<ControllerAction> {
        if self.cfg.profiles == profiles {
            return Vec::new();
        }
        self.cfg.profiles = profiles;
        if self.enrolled.is_empty() {
            return Vec::new();
        }
        let mut bands = BTreeSet::new();
        for p in &self.cfg.profiles {
            bands.insert(p.band);
        }
        let mut actions = Vec::new();
        for band in bands {
            let mid = self.next_mid();
            let tlvs = vec![
                Tlv::AlMac(self.cfg.al_mac).encode(),
                Tlv::SupportedRole(ROLE_REGISTRAR).encode(),
                Tlv::SupportedFreqBand(band).encode(),
            ];
            actions.push(ControllerAction::Send {
                dst: MULTICAST_1905,
                cmdu: Cmdu::new(MSG_AP_AUTOCONFIG_RENEW, mid, true, tlvs),
            });
        }
        actions
    }

    pub fn set_allowed_agents(&mut self, allowed: BTreeSet<[u8; 6]>) {
        self.cfg.allowed_agents = allowed;
    }

    pub fn enrolled(&self) -> &BTreeSet<[u8; 6]> {
        &self.enrolled
    }

    pub fn wps_open(&self, now: Instant) -> bool {
        self.wps_until.is_some_and(|until| now < until)
    }

    pub fn open_wps(&mut self, now: Instant) -> Vec<ControllerAction> {
        self.wps_until = Some(now + WPS_WINDOW);
        vec![ControllerAction::Event(OnboardingEvent::WpsOpened)]
    }

    pub fn tick(&mut self, now: Instant) -> Vec<ControllerAction> {
        let mut actions = self.expire_wps(now);
        let due = self.last_discovery.is_none_or(|last| now.saturating_duration_since(last) >= DISCOVERY_INTERVAL);
        if due {
            self.last_discovery = Some(now);
            let mid = self.next_mid();
            let tlvs = vec![Tlv::AlMac(self.cfg.al_mac).encode()];
            actions.push(ControllerAction::Send {
                dst: MULTICAST_1905,
                cmdu: Cmdu::new(MSG_TOPOLOGY_DISCOVERY, mid, false, tlvs),
            });
        }
        actions
    }

    fn expire_wps(&mut self, now: Instant) -> Vec<ControllerAction> {
        if let Some(until) = self.wps_until
            && now >= until
        {
            self.wps_until = None;
            return vec![ControllerAction::Event(OnboardingEvent::WpsClosed { timed_out: true })];
        }
        Vec::new()
    }

    pub fn handle(&mut self, src: [u8; 6], cmdu: &Cmdu, now: Instant) -> Vec<ControllerAction> {
        let mut actions = self.expire_wps(now);
        let decoded: Vec<Tlv> = cmdu.tlvs.iter().map(Tlv::decode).collect();
        let explicit_al = decoded.iter().find_map(|t| if let Tlv::AlMac(m) = t { Some(*m) } else { None });
        if let Some(m) = explicit_al {
            self.peer_l2_to_al.insert(src, m);
        }
        let al_mac = explicit_al.or_else(|| self.peer_l2_to_al.get(&src).copied()).unwrap_or(src);

        for tlv in &decoded {
            match tlv {
                Tlv::AkmSuiteCapabilities { backhaul, fronthaul } => {
                    self.peer_akms.insert(al_mac, (backhaul.clone(), fronthaul.clone()));
                }
                Tlv::DeviceIdentification { manufacturer, model, .. } => {
                    actions.push(ControllerAction::Event(OnboardingEvent::DeviceIdentified {
                        agent: al_mac,
                        manufacturer: manufacturer.clone(),
                        model: model.clone(),
                    }));
                }
                _ => {}
            }
        }

        match cmdu.msg_type {
            MSG_AP_AUTOCONFIG_SEARCH => {
                let Some(band) = decoded.iter().find_map(|t| match t {
                    Tlv::AutoconfigFreqBand(b) => Some(*b),
                    _ => None,
                }) else {
                    return actions;
                };
                if !self.is_authorized(al_mac, now) && !self.is_authorized(src, now) {
                    self.maybe_reject(al_mac, "unapproved agent search", now, &mut actions);
                    return actions;
                }
                let tlvs = vec![
                    Tlv::SupportedRole(ROLE_REGISTRAR).encode(),
                    Tlv::SupportedFreqBand(band).encode(),
                    Tlv::SupportedService(vec![Service::Controller]).encode(),
                    Tlv::MultiApProfile(2).encode(),
                ];
                actions.push(ControllerAction::Send {
                    dst: src,
                    cmdu: Cmdu::new(MSG_AP_AUTOCONFIG_RESPONSE, cmdu.mid, false, tlvs),
                });
            }
            MSG_AP_AUTOCONFIG_WSC => {
                let Some(wsc_bytes) = decoded.iter().find_map(|t| match t {
                    Tlv::Wsc(b) => Some(b.as_slice()),
                    _ => None,
                }) else {
                    return actions;
                };
                let m1 = match parse_m1(wsc_bytes) {
                    Ok(m1) => m1,
                    Err(e) => {
                        self.maybe_reject(al_mac, &format!("invalid WSC M1: {e}"), now, &mut actions);
                        return actions;
                    }
                };
                let agent_mac = if al_mac == src { m1.mac } else { al_mac };
                self.peer_l2_to_al.insert(src, agent_mac);
                if !self.is_authorized(agent_mac, now) && !self.is_authorized(src, now) {
                    self.maybe_reject(agent_mac, "unapproved agent WSC M1", now, &mut actions);
                    return actions;
                }
                let ruid = decoded
                    .iter()
                    .find_map(|t| if let Tlv::ApRadioIdentifier(r) = t { Some(*r) } else { None })
                    .unwrap_or(agent_mac);

                let peer_akm = self.peer_akms.get(&agent_mac);
                let matching: Vec<&BssProfile> = self
                    .cfg
                    .profiles
                    .iter()
                    .filter(|p| m1.rf_bands & p.band.wsc_rf_bit() != 0 && akm_allowed_for_profile(peer_akm, p))
                    .collect();
                let mut tlvs = vec![Tlv::ApRadioIdentifier(ruid).encode()];
                for profile in matching {
                    let cred = WscCredential {
                        ssid: profile.ssid.clone(),
                        auth_type: profile.auth.to_wsc(),
                        encr_type: ENCR_AES,
                        network_key: profile.passphrase.clone(),
                        mac: agent_mac,
                        map_ext: profile.map_ext,
                    };
                    if let Ok(m2) = build_m2(
                        &m1,
                        &cred,
                        profile.band.wsc_rf_bit(),
                        &self.cfg.manufacturer,
                        &self.cfg.model,
                        &self.cfg.serial,
                    ) {
                        tlvs.push(Tlv::Wsc(m2.raw).encode());
                    }
                }
                if tlvs.len() == 1 {
                    return actions;
                }
                let already_enrolled = !self.enrolled.insert(agent_mac);
                let via_allowlist = self.cfg.allowed_agents.contains(&agent_mac);
                if self.wps_until.is_some() && !already_enrolled && !via_allowlist {
                    self.wps_until = None;
                    actions.push(ControllerAction::Event(OnboardingEvent::WpsClosed { timed_out: false }));
                }
                actions.push(ControllerAction::Send {
                    dst: src,
                    cmdu: Cmdu::new(MSG_AP_AUTOCONFIG_WSC, cmdu.mid, false, tlvs),
                });
                actions.push(ControllerAction::Event(OnboardingEvent::Accepted {
                    al_mac: agent_mac,
                    via_allowlist,
                    already_enrolled,
                }));
            }
            MSG_TOPOLOGY_QUERY => {
                let tlvs = vec![
                    Tlv::DeviceInfo { al_mac: self.cfg.al_mac, interfaces: Vec::<DeviceInterface>::new() }.encode(),
                    Tlv::SupportedService(vec![Service::Controller]).encode(),
                ];
                actions.push(ControllerAction::Send {
                    dst: src,
                    cmdu: Cmdu::new(MSG_TOPOLOGY_RESPONSE, cmdu.mid, false, tlvs),
                });
            }
            MSG_LINK_METRIC_RESPONSE => {
                for tlv in &decoded {
                    if let Tlv::TxLinkMetric { al_mac: rep_al, neighbor_al, entries } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::LinkMetrics {
                            agent: *rep_al,
                            neighbor_al: *neighbor_al,
                            entries: entries.clone(),
                        }));
                    }
                }
            }
            MSG_OPERATING_CHANNEL_REPORT => {
                for tlv in &decoded {
                    if let Tlv::OperatingChannelReport { ruid, classes, .. } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::OperatingChannel {
                            agent: al_mac,
                            ruid: *ruid,
                            classes: classes.clone(),
                        }));
                    }
                }
            }
            MSG_BACKHAUL_STEERING_RESPONSE => {
                for tlv in &decoded {
                    if let Tlv::BackhaulSteeringResponse { sta_mac, target_bssid, result_code } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::BackhaulSteerResult {
                            agent: al_mac,
                            sta_mac: *sta_mac,
                            target_bssid: *target_bssid,
                            result_code: *result_code,
                        }));
                    }
                }
            }
            MSG_AP_METRICS_QUERY => {
                actions
                    .push(ControllerAction::Event(OnboardingEvent::ApMetricsQuery { requester: src, mid: cmdu.mid }));
            }
            MSG_ASSOC_STA_LINK_METRICS_QUERY => {
                let sta_mac = decoded.iter().find_map(|t| if let Tlv::Mac(m) = t { Some(*m) } else { None });
                actions.push(ControllerAction::Event(OnboardingEvent::StaLinkMetricsQuery {
                    requester: src,
                    mid: cmdu.mid,
                    sta_mac,
                }));
            }
            MSG_AP_METRICS_RESPONSE => {
                for tlv in &decoded {
                    if let Tlv::ApMetrics { bssid, channel_util, sta_count, .. } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::ApMetricsReport {
                            agent: al_mac,
                            bssid: *bssid,
                            channel_util: *channel_util,
                            sta_count: *sta_count,
                        }));
                    }
                }
            }
            MSG_ASSOC_STA_LINK_METRICS_RESPONSE => {
                for tlv in &decoded {
                    if let Tlv::AssociatedStaLinkMetrics { sta_mac, entries } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::StaLinkMetricsReport {
                            agent: al_mac,
                            sta_mac: *sta_mac,
                            entries: entries.clone(),
                        }));
                    }
                }
            }
            MSG_UNASSOC_STA_LINK_METRICS_RESPONSE => {
                for tlv in &decoded {
                    if let Tlv::UnassociatedStaLinkMetricsResponse { op_class, entries } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::UnassocReport {
                            agent: al_mac,
                            op_class: *op_class,
                            entries: entries.clone(),
                        }));
                    }
                }
            }
            MSG_BEACON_METRICS_RESPONSE => {
                for tlv in &decoded {
                    if let Tlv::BeaconMetricsResponse { sta_mac, status, elements } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::BeaconReport {
                            agent: al_mac,
                            sta_mac: *sta_mac,
                            status: *status,
                            elements: elements.clone(),
                        }));
                    }
                }
            }
            MSG_CLIENT_STEERING_BTM_REPORT => {
                for tlv in &decoded {
                    if let Tlv::SteeringBtmReport { bssid, sta_mac, status_code, target_bssid } = tlv {
                        actions.push(ControllerAction::Event(OnboardingEvent::ClientBtmReport {
                            agent: al_mac,
                            bssid: *bssid,
                            sta_mac: *sta_mac,
                            status_code: *status_code,
                            target_bssid: *target_bssid,
                        }));
                    }
                }
            }
            MSG_STEERING_COMPLETED => {}
            _ => {}
        }
        actions
    }

    fn is_authorized(&self, al_mac: [u8; 6], now: Instant) -> bool {
        self.wps_open(now) || self.cfg.allowed_agents.contains(&al_mac) || self.enrolled.contains(&al_mac)
    }

    fn maybe_reject(&mut self, al_mac: [u8; 6], reason: &str, now: Instant, out: &mut Vec<ControllerAction>) {
        if let Some(prev) = self.last_reject.get(&al_mac)
            && now.saturating_duration_since(*prev) < REJECT_RATE_LIMIT
        {
            return;
        }
        self.last_reject.insert(al_mac, now);
        out.push(ControllerAction::Event(OnboardingEvent::Rejected { al_mac, reason: reason.into() }));
    }

    fn next_mid(&mut self) -> u16 {
        let mid = self.mid;
        self.mid = self.mid.wrapping_add(1).max(1);
        mid
    }
}

/// Filters WSC M2 credentials by the peer's advertised AKM suite selectors (iopsys/map-controller 94c52a3).
/// Only skips a credential when the peer explicitly advertised a non-empty list for that single role
/// and none of the profile's AKMs match.
pub fn akm_allowed_for_profile(peer_akms: Option<&PeerAkms>, profile: &BssProfile) -> bool {
    let Some((bh, fh)) = peer_akms else { return true };
    let is_bh = profile.map_ext & 0x40 != 0;
    let is_fh = profile.map_ext & MAP_EXT_FRONTHAUL_BSS != 0;
    if is_bh && is_fh {
        return true;
    }
    let list = if is_bh { bh } else { fh };
    if list.is_empty() {
        return true;
    }
    const RSN_PSK: [u8; 4] = [0x00, 0x0f, 0xac, 0x02];
    const RSN_SAE: [u8; 4] = [0x00, 0x0f, 0xac, 0x08];
    match profile.auth {
        AuthMode::Wpa2 => list.contains(&RSN_PSK),
        AuthMode::Wpa3 => list.contains(&RSN_SAE),
        AuthMode::Transition => list.contains(&RSN_PSK) || list.contains(&RSN_SAE),
    }
}

pub struct Agent {
    al_mac: [u8; 6],
    manufacturer: String,
    model: String,
    serial: String,
    radios: Vec<RadioInfo>,
    mid: u16,
    enrolled_controller: Option<[u8; 6]>,
    pending_m1: BTreeMap<[u8; 6], (Band, M1Context)>,
    configured_ruids: BTreeSet<[u8; 6]>,
    last_search: Option<Instant>,
    configured: bool,
}

impl Agent {
    pub fn new(
        al_mac: [u8; 6],
        manufacturer: String,
        model: String,
        serial: String,
        radios: Vec<RadioInfo>,
        enrolled_controller: Option<[u8; 6]>,
    ) -> Self {
        Self {
            al_mac,
            manufacturer,
            model,
            serial,
            radios,
            mid: 1,
            enrolled_controller,
            pending_m1: BTreeMap::new(),
            configured_ruids: BTreeSet::new(),
            last_search: None,
            configured: false,
        }
    }

    pub fn enrolled_controller(&self) -> Option<[u8; 6]> {
        self.enrolled_controller
    }

    pub fn set_al_mac(&mut self, al_mac: [u8; 6]) {
        self.al_mac = al_mac;
    }

    pub fn set_radios(&mut self, radios: Vec<RadioInfo>) {
        self.radios = radios;
    }

    pub fn request_reconfig(&mut self) {
        self.configured = false;
        self.configured_ruids.clear();
        self.last_search = None;
    }

    pub fn mark_configured(&mut self, configured: bool) {
        self.configured = configured;
        if configured {
            self.configured_ruids = self.radios.iter().map(|r| r.ruid).collect();
            self.pending_m1.clear();
        } else {
            self.configured_ruids.clear();
        }
    }

    /// Sends periodic `AP-Autoconfiguration Search` while awaiting credentials.
    pub fn tick(&mut self, now: Instant) -> Vec<AgentAction> {
        if self.configured || self.radios.is_empty() {
            return Vec::new();
        }
        if let Some(last) = self.last_search
            && now.saturating_duration_since(last) < SEARCH_INTERVAL
        {
            return Vec::new();
        }
        self.last_search = Some(now);
        let mut seen_bands = BTreeSet::new();
        let bands: Vec<Band> = self
            .radios
            .iter()
            .filter(|r| !self.configured_ruids.contains(&r.ruid))
            .filter_map(|r| seen_bands.insert(r.band).then_some(r.band))
            .collect();
        let mut actions = Vec::new();
        for band in bands {
            let mid = self.next_mid();
            let tlvs = vec![
                Tlv::AlMac(self.al_mac).encode(),
                Tlv::SearchedRole(ROLE_REGISTRAR).encode(),
                Tlv::AutoconfigFreqBand(band).encode(),
                Tlv::SearchedService(vec![Service::Controller]).encode(),
                Tlv::MultiApProfile(2).encode(),
            ];
            actions.push(AgentAction::Send {
                dst: MULTICAST_1905,
                cmdu: Cmdu::new(MSG_AP_AUTOCONFIG_SEARCH, mid, true, tlvs),
            });
        }
        actions
    }

    pub fn handle(&mut self, src: [u8; 6], cmdu: &Cmdu, now: Instant) -> Vec<AgentAction> {
        let mut actions = Vec::new();
        let decoded: Vec<Tlv> = cmdu.tlvs.iter().map(Tlv::decode).collect();
        match cmdu.msg_type {
            MSG_AP_AUTOCONFIG_RESPONSE => {
                let is_controller =
                    decoded.iter().any(|t| matches!(t, Tlv::SupportedService(s) if s.contains(&Service::Controller)));
                if !is_controller {
                    return actions;
                }
                let band = decoded.iter().find_map(|t| match t {
                    Tlv::SupportedFreqBand(b) => Some(*b),
                    _ => None,
                });
                let Some(band) = band else { return actions };
                let matching: Vec<RadioInfo> = self
                    .radios
                    .iter()
                    .filter(|r| r.band == band && !self.configured_ruids.contains(&r.ruid))
                    .cloned()
                    .collect();
                for radio in matching {
                    if let Ok(ctx) = M1Context::build(
                        self.al_mac,
                        radio.band.wsc_rf_bit(),
                        &self.manufacturer,
                        &self.model,
                        &self.serial,
                    ) {
                        let mid = self.next_mid();
                        let tlvs = vec![
                            Tlv::AlMac(self.al_mac).encode(),
                            Tlv::ApRadioIdentifier(radio.ruid).encode(),
                            Tlv::Wsc(ctx.m1_bytes().to_vec()).encode(),
                        ];
                        self.pending_m1.insert(radio.ruid, (radio.band, ctx));
                        actions.push(AgentAction::Send {
                            dst: src,
                            cmdu: Cmdu::new(MSG_AP_AUTOCONFIG_WSC, mid, false, tlvs),
                        });
                    }
                }
            }
            MSG_AP_AUTOCONFIG_WSC => {
                let ruid = decoded.iter().find_map(|t| match t {
                    Tlv::ApRadioIdentifier(r) => Some(*r),
                    _ => None,
                });
                let Some(ruid) = ruid else { return actions };
                let Some((band, ctx)) = self.pending_m1.remove(&ruid) else { return actions };
                let mut profiles = Vec::new();
                for tlv in &decoded {
                    if let Tlv::Wsc(bytes) = tlv
                        && let Ok(cred) = ctx.decrypt_m2(bytes)
                        && (cred.map_ext & MAP_EXT_FRONTHAUL_BSS != 0 || cred.map_ext != 0)
                    {
                        profiles.push(BssProfile {
                            band,
                            ssid: cred.ssid,
                            auth: AuthMode::from_wsc(cred.auth_type),
                            passphrase: cred.network_key,
                            map_ext: cred.map_ext,
                        });
                    }
                }
                if !profiles.is_empty() {
                    self.enrolled_controller = Some(src);
                    self.configured_ruids.insert(ruid);
                    if self.radios.iter().all(|r| self.configured_ruids.contains(&r.ruid)) {
                        self.configured = true;
                    }
                    actions.push(AgentAction::Event(OnboardingEvent::Configured { controller: src, profiles }));
                }
            }
            MSG_AP_AUTOCONFIG_RENEW => {
                if let Some(ctrl) = self.enrolled_controller {
                    let from =
                        decoded.iter().find_map(|t| if let Tlv::AlMac(m) = t { Some(*m) } else { None }).unwrap_or(src);
                    if from != ctrl && src != ctrl {
                        return actions;
                    }
                }
                if !self.configured
                    && self.last_search.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(2))
                {
                    return actions;
                }
                self.configured = false;
                self.configured_ruids.clear();
                self.last_search = None;
                actions.extend(self.tick(now));
            }
            MSG_TOPOLOGY_DISCOVERY => {
                // Controller discovery is passive on Agent side; caller checks Auto role rule.
            }
            MSG_TOPOLOGY_QUERY => {
                let tlvs = vec![
                    Tlv::DeviceInfo { al_mac: self.al_mac, interfaces: Vec::new() }.encode(),
                    Tlv::SupportedService(vec![Service::Agent]).encode(),
                ];
                actions.push(AgentAction::Send {
                    dst: src,
                    cmdu: Cmdu::new(MSG_TOPOLOGY_RESPONSE, cmdu.mid, false, tlvs),
                });
            }
            MSG_MULTI_AP_POLICY_CONFIG_REQUEST => {
                let mut primary_vlan_id = 0u16;
                let mut default_pcp = 0u8;
                let mut ssid_vlans = Vec::new();
                let mut has_policy = false;
                for tlv in &decoded {
                    match tlv {
                        Tlv::Default8021QSettings { primary_vlan_id: pvid, default_pcp: pcp } => {
                            primary_vlan_id = *pvid;
                            default_pcp = *pcp;
                            has_policy = true;
                        }
                        Tlv::TrafficSeparationPolicy(entries) => {
                            ssid_vlans = entries.clone();
                            has_policy = true;
                        }
                        _ => {}
                    }
                }
                if has_policy {
                    actions.push(AgentAction::Event(OnboardingEvent::TrafficPolicy {
                        primary_vlan_id,
                        default_pcp,
                        ssid_vlans,
                    }));
                }
            }
            MSG_BACKHAUL_STEERING_REQUEST => {
                for tlv in &decoded {
                    if let Tlv::BackhaulSteeringRequest { sta_mac, target_bssid, op_class, channel } = tlv {
                        actions.push(AgentAction::Event(OnboardingEvent::BackhaulSteerRequested {
                            sta_mac: *sta_mac,
                            target_bssid: *target_bssid,
                            op_class: *op_class,
                            channel: *channel,
                        }));
                        actions.push(AgentAction::Send {
                            dst: src,
                            cmdu: Cmdu::new(
                                MSG_BACKHAUL_STEERING_RESPONSE,
                                cmdu.mid,
                                false,
                                vec![
                                    Tlv::BackhaulSteeringResponse {
                                        sta_mac: *sta_mac,
                                        target_bssid: *target_bssid,
                                        result_code: 0,
                                    }
                                    .encode(),
                                ],
                            ),
                        });
                    }
                }
            }
            MSG_LINK_METRIC_QUERY => {
                actions.push(AgentAction::Send {
                    dst: src,
                    cmdu: Cmdu::new(MSG_LINK_METRIC_RESPONSE, cmdu.mid, false, Vec::new()),
                });
            }
            MSG_AP_METRICS_QUERY => {
                actions.push(AgentAction::Event(OnboardingEvent::ApMetricsQuery { requester: src, mid: cmdu.mid }));
            }
            MSG_ASSOC_STA_LINK_METRICS_QUERY => {
                let sta_mac = decoded.iter().find_map(|t| if let Tlv::Mac(m) = t { Some(*m) } else { None });
                actions.push(AgentAction::Event(OnboardingEvent::StaLinkMetricsQuery {
                    requester: src,
                    mid: cmdu.mid,
                    sta_mac,
                }));
            }
            MSG_UNASSOC_STA_LINK_METRICS_QUERY => {
                for tlv in &decoded {
                    if let Tlv::UnassociatedStaLinkMetricsQuery { op_class, channels } = tlv {
                        actions.push(AgentAction::Event(OnboardingEvent::UnassocQuery {
                            controller: src,
                            mid: cmdu.mid,
                            op_class: *op_class,
                            channels: channels.clone(),
                        }));
                    }
                }
            }
            MSG_BEACON_METRICS_QUERY => {
                for tlv in &decoded {
                    if let Tlv::BeaconMetricsQuery { sta_mac, op_class, channel, bssid, ssid, .. } = tlv {
                        actions.push(AgentAction::Event(OnboardingEvent::BeaconQuery {
                            controller: src,
                            mid: cmdu.mid,
                            sta_mac: *sta_mac,
                            op_class: *op_class,
                            channel: *channel,
                            bssid: *bssid,
                            ssid: ssid.clone(),
                        }));
                    }
                }
            }
            MSG_CLIENT_STEERING_REQUEST => {
                for tlv in &decoded {
                    if let Tlv::SteeringRequest {
                        bssid,
                        mandate,
                        disassoc_imminent,
                        disassoc_timer,
                        sta_macs,
                        targets,
                        ..
                    } = tlv
                    {
                        actions.push(AgentAction::Event(OnboardingEvent::ClientSteerRequested {
                            controller: src,
                            mid: cmdu.mid,
                            bssid: *bssid,
                            mandate: *mandate,
                            disassoc_imminent: *disassoc_imminent,
                            disassoc_timer: *disassoc_timer,
                            sta_macs: sta_macs.clone(),
                            targets: targets.clone(),
                        }));
                    }
                }
            }
            MSG_CLIENT_ASSOC_CONTROL_REQUEST => {
                for tlv in &decoded {
                    if let Tlv::ClientAssocControlRequest { bssid, block, validity_sec, sta_macs } = tlv {
                        actions.push(AgentAction::Event(OnboardingEvent::ClientAssocControl {
                            bssid: *bssid,
                            block: *block,
                            validity_sec: *validity_sec,
                            sta_macs: sta_macs.clone(),
                        }));
                    }
                }
            }
            _ => {}
        }
        actions
    }

    fn next_mid(&mut self) -> u16 {
        let mid = self.mid;
        self.mid = self.mid.wrapping_add(1).max(1);
        mid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GW: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x01, 0x00];
    const EXT: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x02, 0x00];
    const STRANGER: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x99, 0x00];

    fn profile(pass: &str) -> BssProfile {
        BssProfile {
            band: Band::Ghz5,
            ssid: "Home".into(),
            auth: AuthMode::Wpa3,
            passphrase: pass.into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        }
    }

    fn gw_cfg(allowed: BTreeSet<[u8; 6]>) -> ControllerConfig {
        ControllerConfig {
            al_mac: GW,
            manufacturer: "ispx".into(),
            model: "GW".into(),
            serial: "GW1".into(),
            profiles: vec![profile("first-password")],
            allowed_agents: allowed,
        }
    }

    fn make_agent(enrolled: Option<[u8; 6]>) -> Agent {
        Agent::new(
            EXT,
            "ispx".into(),
            "EXT".into(),
            "EXT1".into(),
            vec![RadioInfo { ruid: [0x02, 0, 0, 0, 2, 1], band: Band::Ghz5 }],
            enrolled,
        )
    }

    #[test]
    fn stranger_is_denied_without_m2_and_rate_limited() {
        let now = Instant::now();
        let mut cfg = gw_cfg(BTreeSet::new());
        cfg.profiles.push(BssProfile {
            band: Band::Ghz24,
            ssid: "Home".into(),
            auth: AuthMode::Wpa3,
            passphrase: "first-password".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        });
        let mut ctrl = Controller::new(cfg, BTreeSet::new());
        let search = Cmdu::new(
            MSG_AP_AUTOCONFIG_SEARCH,
            1,
            true,
            vec![
                Tlv::AlMac(STRANGER).encode(),
                Tlv::SearchedRole(ROLE_REGISTRAR).encode(),
                Tlv::AutoconfigFreqBand(Band::Ghz5).encode(),
            ],
        );
        let acts = ctrl.handle(STRANGER, &search, now);
        assert!(acts.iter().all(|a| !matches!(a, ControllerAction::Send { .. })));
        assert!(acts.iter().any(|a| matches!(a, ControllerAction::Event(OnboardingEvent::Rejected { .. }))));
        // Duplicate within rate limit window produces no second event.
        assert!(ctrl.handle(STRANGER, &search, now + Duration::from_secs(2)).is_empty());
    }

    #[test]
    fn allowlist_onboards_and_renew_rotates_passphrase() {
        let now = Instant::now();
        let mut ctrl = Controller::new(gw_cfg([EXT].into()), BTreeSet::new());
        let mut agent = make_agent(None);

        let search_acts = agent.tick(now);
        assert_eq!(search_acts.len(), 1);
        let AgentAction::Send { cmdu: search, .. } = &search_acts[0] else { panic!() };
        let resp_acts = ctrl.handle(EXT, search, now);
        let ControllerAction::Send { cmdu: resp, .. } = &resp_acts[0] else { panic!() };
        let m1_acts = agent.handle(GW, resp, now);
        let AgentAction::Send { cmdu: m1, .. } = &m1_acts[0] else { panic!() };
        let m2_acts = ctrl.handle(EXT, m1, now);
        let ControllerAction::Send { cmdu: m2, .. } =
            m2_acts.iter().find(|a| matches!(a, ControllerAction::Send { .. })).unwrap()
        else {
            panic!()
        };
        let done = agent.handle(GW, m2, now);
        assert!(matches!(
            &done[0],
            AgentAction::Event(OnboardingEvent::Configured { controller, profiles })
                if *controller == GW && profiles[0].passphrase == "first-password"
        ));

        // Rotating password sends Renew; agent re-runs WSC and gets new password.
        let renew_acts = ctrl.update_profiles(vec![profile("rotated-password")]);
        let ControllerAction::Send { cmdu: renew, .. } = &renew_acts[0] else { panic!() };
        let re_search = agent.handle(GW, renew, now + Duration::from_secs(10));
        let AgentAction::Send { cmdu: s2, .. } = &re_search[0] else { panic!() };
        let r2_acts = ctrl.handle(EXT, s2, now + Duration::from_secs(10));
        let ControllerAction::Send { cmdu: r2, .. } = &r2_acts[0] else { panic!() };
        let m1b_acts = agent.handle(GW, r2, now + Duration::from_secs(10));
        let AgentAction::Send { cmdu: m1b, .. } = &m1b_acts[0] else { panic!() };
        let m2b_acts = ctrl.handle(EXT, m1b, now + Duration::from_secs(10));
        let ControllerAction::Send { cmdu: m2b, .. } =
            m2b_acts.iter().find(|a| matches!(a, ControllerAction::Send { .. })).unwrap()
        else {
            panic!()
        };
        let done2 = agent.handle(GW, m2b, now + Duration::from_secs(10));
        assert!(matches!(
            &done2[0],
            AgentAction::Event(OnboardingEvent::Configured { profiles, .. })
                if profiles[0].passphrase == "rotated-password"
        ));
    }

    #[test]
    fn auto_role_never_flips_configured_gateway_on_wan_loss() {
        assert!(!should_enter_agent(true, false, true, 5000));
        assert!(!should_enter_agent(false, true, true, 5000));
        assert!(!should_enter_agent(false, false, false, 1500));
        assert!(should_enter_agent(false, false, true, 0));
        assert!(should_enter_agent(false, false, false, 3000));
    }

    #[test]
    fn dual_band_agent_stays_unconfigured_until_both_radios_receive_m2() {
        let now = Instant::now();
        let mut cfg = gw_cfg([EXT].into());
        cfg.profiles.push(BssProfile {
            band: Band::Ghz24,
            ssid: "Home".into(),
            auth: AuthMode::Wpa3,
            passphrase: "first-password".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        });
        let mut ctrl = Controller::new(cfg, BTreeSet::new());
        let mut agent = Agent::new(
            EXT,
            "ispx".into(),
            "EXT".into(),
            "EXT1".into(),
            vec![
                RadioInfo { ruid: [0x02, 0, 0, 0, 2, 1], band: Band::Ghz24 },
                RadioInfo { ruid: [0x02, 0, 0, 0, 2, 2], band: Band::Ghz5 },
            ],
            None,
        );

        let searches = agent.tick(now);
        assert_eq!(searches.len(), 2);
        let mut m2s = Vec::new();
        for act in searches {
            let AgentAction::Send { cmdu: search, .. } = act else { panic!() };
            let resp_acts = ctrl.handle(EXT, &search, now);
            let ControllerAction::Send { cmdu: resp, .. } = &resp_acts[0] else { panic!() };
            let m1_acts = agent.handle(GW, resp, now);
            let AgentAction::Send { cmdu: m1, .. } = &m1_acts[0] else { panic!() };
            let m2_acts = ctrl.handle(EXT, m1, now);
            let ControllerAction::Send { cmdu: m2, .. } =
                m2_acts.iter().find(|a| matches!(a, ControllerAction::Send { .. })).unwrap()
            else {
                panic!()
            };
            m2s.push(m2.clone());
        }
        assert_eq!(m2s.len(), 2);
        let first = agent.handle(GW, &m2s[0], now);
        assert!(matches!(&first[0], AgentAction::Event(OnboardingEvent::Configured { .. })));
        assert!(!agent.configured);
        let second = agent.handle(GW, &m2s[1], now);
        assert!(matches!(&second[0], AgentAction::Event(OnboardingEvent::Configured { .. })));
        assert!(agent.configured);
    }

    #[test]
    fn dual_band_back_to_back_renew_preserves_in_flight_m1_contexts() {
        let t0 = Instant::now();
        let mut cfg = gw_cfg([EXT].into());
        cfg.profiles.push(BssProfile {
            band: Band::Ghz24,
            ssid: "Home".into(),
            auth: AuthMode::Wpa3,
            passphrase: "first-password".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        });
        let mut ctrl = Controller::new(cfg, BTreeSet::new());
        let mut agent = Agent::new(
            EXT,
            "ispx".into(),
            "EXT".into(),
            "EXT1".into(),
            vec![
                RadioInfo { ruid: [0x02, 0, 0, 0, 2, 1], band: Band::Ghz24 },
                RadioInfo { ruid: [0x02, 0, 0, 0, 2, 2], band: Band::Ghz5 },
            ],
            Some(GW),
        );
        agent.mark_configured(true);
        ctrl.enrolled.insert(EXT);

        let renew_acts = ctrl.update_profiles(vec![
            profile("rotated-pass"),
            BssProfile {
                band: Band::Ghz24,
                ssid: "Home".into(),
                auth: AuthMode::Wpa3,
                passphrase: "rotated-pass".into(),
                map_ext: MAP_EXT_FRONTHAUL_BSS,
            },
        ]);
        assert_eq!(renew_acts.len(), 2);

        let ControllerAction::Send { cmdu: r1, .. } = &renew_acts[0] else { panic!() };
        let ControllerAction::Send { cmdu: r2, .. } = &renew_acts[1] else { panic!() };
        let searches = agent.handle(GW, r1, t0);
        assert_eq!(searches.len(), 2);
        let ignored = agent.handle(GW, r2, t0 + Duration::from_millis(50));
        assert!(ignored.is_empty());

        let mut got_profiles = 0;
        for act in searches {
            let AgentAction::Send { cmdu: search, .. } = act else { panic!() };
            let resp_acts = ctrl.handle(EXT, &search, t0 + Duration::from_millis(100));
            let ControllerAction::Send { cmdu: resp, .. } = &resp_acts[0] else { panic!() };
            let m1_acts = agent.handle(GW, resp, t0 + Duration::from_millis(100));
            let AgentAction::Send { cmdu: m1, .. } = &m1_acts[0] else { panic!() };
            let m2_acts = ctrl.handle(EXT, m1, t0 + Duration::from_millis(100));
            let ControllerAction::Send { cmdu: m2, .. } =
                m2_acts.iter().find(|a| matches!(a, ControllerAction::Send { .. })).unwrap()
            else {
                panic!()
            };
            let done = agent.handle(GW, m2, t0 + Duration::from_millis(100));
            assert!(matches!(
                &done[0],
                AgentAction::Event(OnboardingEvent::Configured { profiles, .. })
                    if profiles[0].passphrase == "rotated-pass"
            ));
            got_profiles += 1;
        }
        assert_eq!(got_profiles, 2);
        assert!(agent.configured);
    }

    #[test]
    fn agent_keeps_searching_until_all_radios_are_configured() {
        let t0 = Instant::now();
        let mut cfg = gw_cfg(BTreeSet::new());
        cfg.profiles.push(BssProfile {
            band: Band::Ghz24,
            ssid: "Home".into(),
            auth: AuthMode::Wpa3,
            passphrase: "first-password".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        });
        let mut ctrl = Controller::new(cfg, BTreeSet::new());
        let mut agent = Agent::new(
            EXT,
            "ispx".into(),
            "ext".into(),
            "S1".into(),
            vec![
                RadioInfo { ruid: [0x02, 0, 0, 0, 0, 0x21], band: Band::Ghz24 },
                RadioInfo { ruid: [0x02, 0, 0, 0, 0, 0x22], band: Band::Ghz5 },
            ],
            None,
        );
        ctrl.open_wps(t0);
        let searches = agent.tick(t0);
        assert_eq!(searches.len(), 2);
        // Complete only the 2.4 GHz radio before 5 GHz responds.
        let AgentAction::Send { cmdu: search_2g, .. } = &searches[0] else { panic!() };
        let resp_acts = ctrl.handle(EXT, search_2g, t0);
        let ControllerAction::Send { cmdu: resp_2g, .. } = &resp_acts[0] else { panic!() };
        let m1_acts = agent.handle(GW, resp_2g, t0);
        let AgentAction::Send { cmdu: m1_2g, .. } = &m1_acts[0] else { panic!() };
        let m2_acts = ctrl.handle(EXT, m1_2g, t0);
        let ControllerAction::Send { cmdu: m2_2g, .. } =
            m2_acts.iter().find(|a| matches!(a, ControllerAction::Send { .. })).unwrap()
        else {
            panic!()
        };
        agent.handle(GW, m2_2g, t0);
        assert!(!agent.configured);
        let retry = agent.tick(t0 + SEARCH_INTERVAL);
        assert_eq!(retry.len(), 1);
        let AgentAction::Send { cmdu: search_5g, .. } = &retry[0] else { panic!() };
        assert!(search_5g.tlvs.iter().map(Tlv::decode).any(|t| matches!(t, Tlv::AutoconfigFreqBand(Band::Ghz5))));
    }

    #[test]
    fn controller_resolves_l2_src_to_enrolled_al_mac_for_metrics() {
        let t0 = Instant::now();
        let port_mac = [0x02, 0, 0, 0, 0x02, 0xee];
        let bssid = [0x02, 0, 0, 0, 0x02, 0x05];
        let sta_mac = [0x02, 0, 0, 0, 0x09, 0x01];
        let mut ctrl = Controller::new(gw_cfg([EXT].into()), BTreeSet::new());
        // Search carries explicit Tlv::AlMac(EXT) from port_mac.
        let search = Cmdu::new(
            MSG_AP_AUTOCONFIG_SEARCH,
            1,
            true,
            vec![
                Tlv::AlMac(EXT).encode(),
                Tlv::SearchedRole(ROLE_REGISTRAR).encode(),
                Tlv::AutoconfigFreqBand(Band::Ghz5).encode(),
            ],
        );
        ctrl.handle(port_mac, &search, t0);
        // Subsequent 0x800c / 0x800e without Tlv::AlMac resolve port_mac -> EXT.
        let ap_resp = Cmdu::new(
            MSG_AP_METRICS_RESPONSE,
            2,
            false,
            vec![Tlv::ApMetrics { bssid, channel_util: 10, sta_count: 1, esp_be: [0, 0, 0] }.encode()],
        );
        let acts = ctrl.handle(port_mac, &ap_resp, t0 + Duration::from_secs(1));
        assert!(matches!(
            acts.as_slice(),
            [ControllerAction::Event(OnboardingEvent::ApMetricsReport { agent, .. })] if *agent == EXT
        ));
        let sta_resp = Cmdu::new(
            MSG_ASSOC_STA_LINK_METRICS_RESPONSE,
            3,
            false,
            vec![
                Tlv::AssociatedStaLinkMetrics {
                    sta_mac,
                    entries: vec![StaLinkMetric { bssid, age_ms: 0, dl_kbps: 1000, ul_kbps: 1000, rcpi: 120 }],
                }
                .encode(),
            ],
        );
        let acts = ctrl.handle(port_mac, &sta_resp, t0 + Duration::from_secs(1));
        assert!(matches!(
            acts.as_slice(),
            [ControllerAction::Event(OnboardingEvent::StaLinkMetricsReport { agent, .. })] if *agent == EXT
        ));
    }

    #[test]
    fn akm_filter_and_device_identification_and_enrolled_search() {
        let t0 = Instant::now();
        let wpa3_bh = BssProfile {
            band: Band::Ghz5,
            ssid: "bh".into(),
            auth: AuthMode::Wpa3,
            passphrase: "bh-password-123".into(),
            map_ext: 0x40,
        };
        let wpa3_fh = BssProfile {
            band: Band::Ghz5,
            ssid: "Main".into(),
            auth: AuthMode::Wpa3,
            passphrase: "main-password-123".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        };
        let wpa2_fh = BssProfile {
            band: Band::Ghz5,
            ssid: "Legacy".into(),
            auth: AuthMode::Wpa2,
            passphrase: "legacy-password-1".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        };
        // Peer advertising only PSK for fronthaul skips WPA3-only fronthaul, keeps WPA2 fronthaul,
        // and keeps backhaul (empty backhaul list = allow through).
        let peer = (vec![], vec![[0x00, 0x0f, 0xac, 0x02]]);
        assert!(akm_allowed_for_profile(Some(&peer), &wpa3_bh));
        assert!(!akm_allowed_for_profile(Some(&peer), &wpa3_fh));
        assert!(akm_allowed_for_profile(Some(&peer), &wpa2_fh));
        assert!(akm_allowed_for_profile(None, &wpa3_fh));

        // DeviceIdentification TLV emits DeviceIdentified and enrolled agent search from secondary MAC succeeds.
        let mut enrolled = BTreeSet::new();
        enrolled.insert(EXT);
        let mut ctrl = Controller::new(
            ControllerConfig {
                al_mac: GW,
                manufacturer: "ispx".into(),
                model: "dot1os".into(),
                serial: "GW1".into(),
                profiles: vec![wpa3_fh],
                allowed_agents: BTreeSet::new(),
            },
            enrolled,
        );
        let id_cmdu = Cmdu::new(
            MSG_LINK_METRIC_RESPONSE,
            10,
            false,
            vec![
                Tlv::AlMac(EXT).encode(),
                Tlv::DeviceIdentification {
                    friendly_name: "WHW03 V2".into(),
                    manufacturer: "Linksys".into(),
                    model: "WHW03 V2".into(),
                }
                .encode(),
            ],
        );
        let acts = ctrl.handle([0xa2, 0, 0, 0, 0, 2], &id_cmdu, t0);
        assert!(acts.iter().any(|a| matches!(
            a,
            ControllerAction::Event(OnboardingEvent::DeviceIdentified { agent, manufacturer, model })
                if *agent == EXT && manufacturer == "Linksys" && model == "WHW03 V2"
        )));
    }
}
