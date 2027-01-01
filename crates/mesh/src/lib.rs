//! Isolated EasyMesh onboarding and TR-181 `DataElements` manager.
//!
//! Runs with only the `packets` right (raw `0x893a` Layer 2 frames via `dot1os-pppox`),
//! owns `Device.WiFi.DataElements.Network.Device.` and network-wide onboarding state,
//! and coordinates with `wifi`, `led`, `network`, and `dhcp` strictly over the `core` bus.

#![forbid(unsafe_code)]

mod button;
mod objects;
mod transport;

pub use objects::defs;

use dot1os_bus::Op;
use dot1os_easymesh::{
    Agent, AgentAction, AuthMode, BackhaulBlacklist, BackhaulHealth, BackhaulPath, Band, BssProfile, CandidateAp,
    ClientReading, ClientSteerAction, ClientSteerOutcome, ClientSteerer, Controller, ControllerAction,
    ControllerConfig, DEFAULT_ETH_DEBOUNCE, DEFAULT_WEAK_RCPI, DfsFallbackGuard, EthernetDebounce, LinkMetricEntry,
    MAP_EXT_BACKHAUL_BSS, MAP_EXT_FRONTHAUL_BSS, MAX_ETH_MTU, MEDIA_ETH_GBE, MEDIA_WIFI_5G_AC, MEDIA_WIFI_5G_AX,
    MSG_AP_METRICS_QUERY, MSG_ASSOC_STA_LINK_METRICS_RESPONSE, MSG_BACKHAUL_STEERING_REQUEST, MSG_BEACON_METRICS_QUERY,
    MSG_BEACON_METRICS_RESPONSE, MSG_CLIENT_ASSOC_CONTROL_REQUEST, MSG_CLIENT_STEERING_BTM_REPORT,
    MSG_CLIENT_STEERING_REQUEST, MSG_LINK_METRIC_RESPONSE, MSG_MULTI_AP_POLICY_CONFIG_REQUEST,
    MSG_OPERATING_CHANNEL_REPORT, MSG_STEERING_COMPLETED, MSG_UNASSOC_STA_LINK_METRICS_QUERY,
    MSG_UNASSOC_STA_LINK_METRICS_RESPONSE, MULTICAST_1905, MidCache, OPPORTUNISTIC_QUERY_RCPI, OnboardingEvent,
    RadioInfo, Reassembler, StaLinkMetric, SteerTargetBss, TopologySteerer, UnassocStaMetric, classify_backhaul_health,
    cmdu, generate_backhaul_passphrase, generate_backhaul_ssid, should_enter_agent, tlv::Tlv,
};
use dot1os_sdk::{Bus, List, Mac, Next, Number, Object, Picture, Time, Values, Wrong};
use objects::{
    AGENT_ONBOARD, BackhaulChanged, BackhaulState, BackhaulStats, Bss, CLIENT_STEERED, CONTROLLER_BTM_STEER,
    ClientSteerEvent, CommandStatus, ControllerBtmSteer, ControllerOpMode, CurrentOpClass, Default8021Q, Fault, HOSTS,
    Host, JoinState, MeshState, NETWORK, NETWORK_SSIDS, NODES, NetConfig, NetState, NetworkSsid, NodeRadio, NodeState,
    NodeWpsConfig, NodeWpsState, ONBOARD_FAULT, Onboarded, Past, ROLE_PATH, Role, SET_SSID, SET_TRAFFIC_SEP, STEERED,
    SsidToVid, StaBlock, Station, SteeringSummary, UnassociatedSta, WpsStatus,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::thread;
use std::time::{Duration, Instant};
use transport::{LinuxTransport, Transport};

const WATCHED: &[&str] = &[
    "wifi.",
    "Device.WiFi.",
    "Device.Ethernet.Interface.",
    "Device.IP.Interface.",
    "Device.Bridging.",
    "Device.DHCPv4.Client.",
    "Device.DHCPv6.Client.",
    "Device.DHCPv4.Server.Pool.",
    "Device.DHCPv6.Server.Pool.",
    "Device.DeviceInfo.",
];
const POLL_EVERY: Duration = Duration::from_millis(100);
const HISTORY_PER_STA: usize = 16;
const HISTORY_MAX_STA: usize = 256;
const CONFIRM_FOR: Duration = Duration::from_secs(5);
const FAULT_FOR: Duration = Duration::from_secs(10);
const METRIC_INTERVAL: Duration = Duration::from_secs(10);
const CLIENT_METRIC_INTERVAL: Duration = Duration::from_secs(2);
const REMOTE_STALE_AFTER: Duration = Duration::from_secs(15);
const UNASSOC_QUERY_INTERVAL: Duration = Duration::from_secs(4);
const BEACON_QUERY_INTERVAL: Duration = Duration::from_secs(12);
const AGENT_NET_SYNC_INTERVAL: Duration = Duration::from_secs(5);
const ETH_PROBE_INTERVAL: Duration = Duration::from_secs(2);
const DFS_ISLAND_TIMEOUT: Duration = Duration::from_secs(60);
const L3_RECHECK_SETTLE: Duration = Duration::from_secs(20);
const ASSOCIATED_EVENT: &str = "Device.WiFi.DataElements.AssociationEvent.Associated!";
const DISASSOCIATED_EVENT: &str = "Device.WiFi.DataElements.DisassociationEvent.Disassociated!";
const BEACON_REPORT_EVENT: &str = "wifi.BeaconReport!";
const MAX_BEACON_STAS: usize = 64;
const MAX_BEACON_REPORTS_PER_STA: usize = 4;

struct StaEntry {
    mac: Mac,
    row: u32,
    seq: u32,
    entries: VecDeque<(u32, Past)>,
    summary: SteeringSummary,
}

#[derive(Default)]
struct StaHistory {
    last: u32,
    devices: Vec<StaEntry>,
}

impl StaHistory {
    fn entry_mut(&mut self, mac: Mac) -> &mut StaEntry {
        let pos = match self.devices.iter().position(|e| e.mac == mac) {
            Some(pos) => pos,
            None => {
                if self.devices.len() >= HISTORY_MAX_STA {
                    self.devices.remove(0);
                }
                self.last += 1;
                self.devices.push(StaEntry {
                    mac,
                    row: self.last,
                    seq: 0,
                    entries: VecDeque::new(),
                    summary: SteeringSummary {
                        NoCandidateAPFailures: 0,
                        BlacklistAttempts: 0,
                        BlacklistSuccesses: 0,
                        BlacklistFailures: 0,
                        BTMAttempts: 0,
                        BTMSuccesses: 0,
                        BTMFailures: 0,
                        BTMQueryResponses: 0,
                        LastSteerTime: 0,
                    },
                });
                self.devices.len() - 1
            }
        };
        &mut self.devices[pos]
    }

    fn push_raw(&mut self, mac: Mac, past: Past, forced: bool, outcome: Option<ClientSteerOutcome>) {
        let entry = self.entry_mut(mac);
        entry.summary.LastSteerTime = past.UpTime;
        if let Some(outcome) = outcome {
            if forced {
                entry.summary.BlacklistAttempts += 1;
                match outcome {
                    ClientSteerOutcome::Moved => entry.summary.BlacklistSuccesses += 1,
                    _ => entry.summary.BlacklistFailures += 1,
                }
            } else {
                entry.summary.BTMAttempts += 1;
                match outcome {
                    ClientSteerOutcome::Moved => entry.summary.BTMSuccesses += 1,
                    _ => entry.summary.BTMFailures += 1,
                }
            }
        }
        entry.seq += 1;
        entry.entries.push_back((entry.seq, past));
        if entry.entries.len() > HISTORY_PER_STA {
            entry.entries.pop_front();
        }
    }

    fn push(&mut self, values: &Values) {
        let Some(mac) = values.get("MACAddress").and_then(|s| Mac::parse(s)) else { return };
        let past = Past {
            Time: Time::now(),
            APOrigin: values.get("APOrigin").map(String::as_str).unwrap_or("").into(),
            TriggerEvent: values.get("TriggerEvent").map(String::as_str).unwrap_or("Wi-Fi Link Quality").into(),
            SteeringApproach: values.get("SteeringApproach").map(String::as_str).unwrap_or("").into(),
            APDestination: values.get("APDestination").map(String::as_str).unwrap_or("").into(),
            SteeringDuration: values.get("SteeringDuration").and_then(|s| s.parse().ok()).unwrap_or(0),
            UpTime: values.get("X_ISPX-CO_UpTime").and_then(|s| s.parse().ok()).unwrap_or(0),
            Outcome: values.get("X_ISPX-CO_Outcome").map(String::as_str).unwrap_or("").into(),
            SignalBefore: Number(values.get("X_ISPX-CO_SignalBefore").and_then(|s| s.parse().ok()).unwrap_or(0)),
            SignalAfter: values.get("X_ISPX-CO_SignalAfter").and_then(|s| s.parse().ok()).map(Number),
        };
        let forced = &*past.SteeringApproach == "Blacklist";
        let outcome = match &*past.Outcome {
            "Moved" => Some(ClientSteerOutcome::Moved),
            "Stayed" => Some(ClientSteerOutcome::Stayed),
            "CameBack" => Some(ClientSteerOutcome::CameBack),
            "Gone" => Some(ClientSteerOutcome::Gone),
            _ => None,
        };
        self.push_raw(mac, past, forced, outcome);
    }

    fn show_station(&mut self, picture: &mut Picture, bss_row: &str, station: Station) -> String {
        let entry = self.entry_mut(station.MACAddress);
        let sta_row = format!("{bss_row}STA.{}.", entry.row);
        picture.say(&sta_row, &station);
        picture.say(&format!("{sta_row}MultiAPSTA.SteeringSummaryStats."), &entry.summary);
        for (n, past) in &entry.entries {
            picture.say(&format!("{sta_row}MultiAPSTA.SteeringHistory.{n}."), past);
        }
        sta_row
    }
}

#[derive(Default)]
struct SavedState {
    enrolled_agents: BTreeSet<[u8; 6]>,
    enrolled_controller: Option<[u8; 6]>,
    auto_role: Option<Role>,
    backhaul_ssid: Option<String>,
    backhaul_pass: Option<String>,
}

impl SavedState {
    fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("agent=") {
                if let Some(m) = Mac::parse(rest.trim()) {
                    out.enrolled_agents.insert(m.0);
                }
            } else if let Some(rest) = line.strip_prefix("controller=") {
                out.enrolled_controller = Mac::parse(rest.trim()).map(|m| m.0);
            } else if let Some(rest) = line.strip_prefix("auto_role=") {
                out.auto_role = match rest.trim() {
                    "Agent" => Some(Role::Agent),
                    "Controller" => Some(Role::Controller),
                    _ => None,
                };
            } else if let Some(rest) = line.strip_prefix("bh_ssid=") {
                if !rest.trim().is_empty() {
                    out.backhaul_ssid = Some(rest.trim().to_string());
                }
            } else if let Some(rest) = line.strip_prefix("bh_pass=")
                && !rest.trim().is_empty()
            {
                out.backhaul_pass = Some(rest.trim().to_string());
            }
        }
        out
    }

    fn encode(&self) -> String {
        let mut lines = Vec::new();
        for mac in &self.enrolled_agents {
            lines.push(format!("agent={}", Mac(*mac)));
        }
        if let Some(ctrl) = self.enrolled_controller {
            lines.push(format!("controller={}", Mac(ctrl)));
        }
        if let Some(role) = self.auto_role {
            let word = match role {
                Role::Agent => "Agent",
                Role::Controller => "Controller",
                Role::Auto => "Auto",
            };
            lines.push(format!("auto_role={word}"));
        }
        if let Some(ref ssid) = self.backhaul_ssid {
            lines.push(format!("bh_ssid={ssid}"));
        }
        if let Some(ref pass) = self.backhaul_pass {
            lines.push(format!("bh_pass={pass}"));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, Default)]
struct AgentBackhaulInfo {
    peer_mac: [u8; 6],
    media_type: String,
    phy_rate: u32,
    rcpi: u8,
}

#[derive(Debug, Clone)]
struct RemoteBssInfo {
    al_mac: [u8; 6],
    bssid: [u8; 6],
    ssid: String,
    op_class: u8,
    channel: u8,
    channel_util: u8,
    sta_count: u16,
    updated: Instant,
}

#[derive(Debug, Clone)]
struct RemoteStaInfo {
    al_mac: [u8; 6],
    bssid: [u8; 6],
    rcpi: u8,
    dl_kbps: u32,
    ul_kbps: u32,
    updated: Instant,
}

#[derive(Debug, Clone)]
struct UnassocObs {
    candidate: CandidateAp,
    updated: Instant,
}

#[derive(Debug, Clone, Default)]
struct ClientIdentity {
    ipv4: String,
    ipv6: String,
    hostname: String,
    dhcp_client: String,
    layer3: String,
}

type PendingBeaconQueries = BTreeMap<[u8; 6], ([u8; 6], u16, u8, u8, Instant)>;

type TrafficPolicy = (u16, u8, Vec<(String, u16)>);

struct MeshEngine {
    role: Role,
    effective_role: Role,
    al_mac: [u8; 6],
    saved: SavedState,
    controller: Option<Controller>,
    agent: Option<Agent>,
    reasm: Reassembler,
    mids: MidCache,
    wps_status: WpsStatus,
    mesh_state: MeshState,
    join_state: JoinState,
    status_until: Option<Instant>,
    history: StaHistory,
    last_profiles: Vec<BssProfile>,
    eth_debounce: EthernetDebounce,
    steerer: TopologySteerer,
    client_steerer: ClientSteerer,
    backhaul_health: BackhaulHealth,
    last_metric_sent: Option<Instant>,
    last_client_metric_sent: Option<Instant>,
    last_client_steer_tick: Option<Instant>,
    last_unassoc_query: Option<Instant>,
    last_beacon_query: Option<Instant>,
    pending_beacon_queries: PendingBeaconQueries,
    last_agent_net_sync: Option<Instant>,
    last_eth_probe: Option<Instant>,
    last_up_eth_ports: BTreeSet<String>,
    last_policy_sent: Option<TrafficPolicy>,
    agent_backhaul: BTreeMap<[u8; 6], AgentBackhaulInfo>,
    agent_identities: BTreeMap<[u8; 6], (String, String)>,
    pending_agent_profiles: Option<Vec<BssProfile>>,
    bh_blacklist: BackhaulBlacklist,
    dfs_guard: DfsFallbackGuard,
    last_bsta_up: bool,
    l3_recheck_at: Option<Instant>,
    remote_bss: BTreeMap<[u8; 6], RemoteBssInfo>,
    remote_radio_channels: BTreeMap<([u8; 6], [u8; 6]), (u8, u8)>,
    remote_stas: BTreeMap<[u8; 6], RemoteStaInfo>,
    remote_unassoc: BTreeMap<([u8; 6], [u8; 6]), UnassocObs>,
    local_unassoc: BTreeMap<([u8; 6], [u8; 6]), UnassocObs>,
    host_changed: BTreeMap<[u8; 6], Time>,
    op_class_ts: BTreeMap<(String, u8, u8), Time>,
    sta_ts: BTreeMap<([u8; 6], [u8; 6]), Time>,
    last_local_stas: BTreeSet<[u8; 6]>,
    force_client_metrics: bool,
    force_steer_tick: bool,
    applied_sta_blocks: Vec<(Mac, Mac)>,
    beacon_reports: Vec<(Mac, Vec<String>)>,
    mid: u16,
    cmd_id: u64,
}

impl MeshEngine {
    fn new(al_mac: [u8; 6], saved: SavedState) -> Self {
        Self {
            role: Role::Controller,
            effective_role: Role::Controller,
            al_mac,
            saved,
            controller: None,
            agent: None,
            reasm: Reassembler::default(),
            mids: MidCache::default(),
            wps_status: WpsStatus::Configured,
            mesh_state: MeshState::Idle,
            join_state: JoinState::Idle,
            status_until: None,
            history: StaHistory::default(),
            last_profiles: Vec::new(),
            eth_debounce: EthernetDebounce::new(DEFAULT_ETH_DEBOUNCE),
            steerer: TopologySteerer::new(al_mac),
            client_steerer: ClientSteerer::default(),
            backhaul_health: BackhaulHealth::Connected,
            last_metric_sent: None,
            last_client_metric_sent: None,
            last_client_steer_tick: None,
            last_unassoc_query: None,
            last_beacon_query: None,
            pending_beacon_queries: BTreeMap::new(),
            last_agent_net_sync: None,
            last_eth_probe: None,
            last_up_eth_ports: BTreeSet::new(),
            last_policy_sent: None,
            agent_backhaul: BTreeMap::new(),
            agent_identities: BTreeMap::new(),
            pending_agent_profiles: None,
            bh_blacklist: BackhaulBlacklist::default(),
            dfs_guard: DfsFallbackGuard::new(DFS_ISLAND_TIMEOUT),
            last_bsta_up: false,
            l3_recheck_at: None,
            remote_bss: BTreeMap::new(),
            remote_radio_channels: BTreeMap::new(),
            remote_stas: BTreeMap::new(),
            remote_unassoc: BTreeMap::new(),
            local_unassoc: BTreeMap::new(),
            host_changed: BTreeMap::new(),
            op_class_ts: BTreeMap::new(),
            sta_ts: BTreeMap::new(),
            last_local_stas: BTreeSet::new(),
            force_client_metrics: false,
            force_steer_tick: false,
            applied_sta_blocks: Vec::new(),
            beacon_reports: Vec::new(),
            mid: 1000,
            cmd_id: 1,
        }
    }

    fn next_cmd_id(&mut self) -> u64 {
        let id = self.cmd_id;
        self.cmd_id = self.cmd_id.wrapping_add(1).max(1);
        id
    }

    fn next_mid(&mut self) -> u16 {
        let mid = self.mid;
        self.mid = self.mid.wrapping_add(1).max(1);
        mid
    }

    fn ensure_backhaul_creds(&mut self) -> bool {
        if self.saved.backhaul_ssid.is_some() && self.saved.backhaul_pass.is_some() {
            return false;
        }
        if let (Ok(ssid), Ok(pass)) = (generate_backhaul_ssid(), generate_backhaul_passphrase()) {
            self.saved.backhaul_ssid = Some(ssid);
            self.saved.backhaul_pass = Some(pass);
            return true;
        }
        false
    }

    fn ensure_mode(&mut self, values: &Values, al_mac: [u8; 6]) -> Vec<Vec<u8>> {
        if al_mac == [0; 6] {
            return Vec::new();
        }
        self.al_mac = al_mac;
        self.steerer.set_controller(al_mac);
        let cfg = NetConfig::read(values, NETWORK);
        self.eth_debounce.set_debounce(Duration::from_secs(cfg.EthDebounceSec.0 as u64));
        let configured_role = cfg.Role;
        let next_effective = match configured_role {
            Role::Controller => Role::Controller,
            Role::Agent => Role::Agent,
            Role::Auto => {
                if self.saved.auto_role == Some(Role::Agent) {
                    Role::Agent
                } else {
                    Role::Controller
                }
            }
        };

        let mut profiles = read_bss_profiles(values);
        let allowed: BTreeSet<[u8; 6]> = cfg.AllowedAgents.0.iter().map(|m| m.0).collect();
        let (maker, model, serial) = read_identity(values);
        let radios = read_radios(values);

        if next_effective == Role::Controller
            && let (Some(bh_ssid), Some(bh_pass)) = (&self.saved.backhaul_ssid, &self.saved.backhaul_pass)
        {
            let bh_band = if radios.iter().any(|r| r.band == Band::Ghz6) {
                Band::Ghz6
            } else if radios.iter().any(|r| r.band == Band::Ghz5) {
                Band::Ghz5
            } else {
                Band::Ghz24
            };
            profiles.push(BssProfile {
                band: bh_band,
                ssid: bh_ssid.clone(),
                auth: AuthMode::Wpa3,
                passphrase: bh_pass.clone(),
                map_ext: MAP_EXT_BACKHAUL_BSS,
            });
        }

        if self.role != configured_role
            || self.effective_role != next_effective
            || (self.controller.is_none() && self.agent.is_none())
        {
            self.role = configured_role;
            self.effective_role = next_effective;
            if next_effective == Role::Agent {
                self.controller = None;
                let mut agent = Agent::new(al_mac, maker, model, serial, radios, self.saved.enrolled_controller);
                if self.saved.enrolled_controller.is_some() {
                    agent.mark_configured(true);
                    if !profiles.is_empty() {
                        self.last_profiles = profiles;
                    }
                    self.wps_status = WpsStatus::Configured;
                    self.mesh_state = MeshState::Connected;
                    self.join_state = JoinState::Joined;
                } else {
                    self.wps_status = WpsStatus::Unconfigured;
                    self.mesh_state = MeshState::Searching;
                    self.join_state = JoinState::Waiting;
                }
                self.agent = Some(agent);
            } else {
                self.agent = None;
                let ccfg = ControllerConfig {
                    al_mac,
                    manufacturer: maker,
                    model,
                    serial,
                    profiles: profiles.clone(),
                    allowed_agents: allowed,
                };
                self.controller = Some(Controller::new(ccfg, self.saved.enrolled_agents.clone()));
                self.last_profiles = profiles;
                self.wps_status = WpsStatus::Configured;
                self.mesh_state = MeshState::Connected;
                self.join_state = JoinState::Idle;
            }
            return Vec::new();
        }

        if let Some(ctrl) = &mut self.controller {
            ctrl.set_al_mac(al_mac);
            ctrl.set_allowed_agents(allowed);
            let mut frames = Vec::new();
            if profiles != self.last_profiles {
                self.last_profiles = profiles.clone();
                for act in ctrl.update_profiles(profiles) {
                    if let ControllerAction::Send { dst, cmdu } = act {
                        frames.extend(cmdu.encode_frames(self.al_mac, dst, MAX_ETH_MTU));
                    }
                }
            }
            return frames;
        }
        if let Some(agent) = &mut self.agent {
            if self.saved.enrolled_controller.is_none() {
                agent.set_al_mac(al_mac);
            }
            agent.set_radios(radios);
        }
        Vec::new()
    }

    fn clear_expired_status(&mut self, now: Instant) {
        if let Some(until) = self.status_until
            && now >= until
        {
            self.status_until = None;
            if self.effective_role == Role::Controller {
                self.wps_status = if self.controller.as_ref().is_some_and(|c| c.wps_open(now)) {
                    WpsStatus::InProgress
                } else {
                    WpsStatus::Configured
                };
                self.join_state =
                    if self.saved.enrolled_agents.is_empty() { JoinState::Idle } else { JoinState::Joined };
            }
        }
    }
}

pub fn run() -> io::Result<()> {
    let mut bus = Bus::<button::ButtonEvent>::open(defs(), WATCHED, || {})?;
    let tell = bus.teller();
    spawn_button_watchers(tell);
    let mut tx = LinuxTransport::default();
    let saved = SavedState::parse(bus.remembered());
    let mut engine = MeshEngine::new([0; 6], saved);
    let mut local_row = String::new();
    let mut radio_rows = BTreeMap::<String, String>::new();
    let mut agent_rows = BTreeMap::<[u8; 6], String>::new();
    let mut remote_radio_rows = BTreeMap::<([u8; 6], [u8; 6]), String>::new();
    let mut commit_id = 1u64;
    let mut last_ports = Vec::<(String, u32, [u8; 6])>::new();
    let netlink = dot1os_net::Netlink::open().ok();
    let mut last_neigh_read: Option<Instant> = None;
    let mut arp_cache = BTreeMap::<[u8; 6], String>::new();
    let mut ipv6_cache = BTreeMap::<[u8; 6], String>::new();

    loop {
        let now = Instant::now();
        engine.clear_expired_status(now);

        let ports = discover_ports(&bus.values, engine.effective_role == Role::Agent);
        if ports != last_ports {
            tx.sync_ports(&ports);
            last_ports = ports;
        }
        let al_mac = local_al_mac(&bus.values, &tx);

        // Process mode/profile updates and send Renew frames if credentials changed.
        for frame in engine.ensure_mode(&bus.values, al_mac) {
            tx.send_all(&frame);
        }
        if engine.effective_role == Role::Controller && engine.ensure_backhaul_creds() {
            bus.remember(engine.saved.encode())?;
        }
        if engine.effective_role == Role::Controller
            && let (Some(bh_ssid), Some(bh_pass)) = (&engine.saved.backhaul_ssid, &engine.saved.backhaul_pass)
        {
            let ops = sync_controller_backhaul_ops(&bus.values, bh_ssid, bh_pass);
            if !ops.is_empty() {
                bus.commit_local(commit_id, ops)?;
                commit_id += 1;
            }
        }

        // Controller pushes 802.1Q traffic separation policy from standard Default8021Q / SSIDtoVIDMapping tables.
        if engine.effective_role == Role::Controller {
            let (primary_vid, default_pcp, ssid_vlans) = read_traffic_policy(&bus.values, &local_row);
            let policy_key = (primary_vid, default_pcp, ssid_vlans.clone());
            if !engine.saved.enrolled_agents.is_empty()
                && (primary_vid > 0 || !ssid_vlans.is_empty())
                && engine.last_policy_sent.as_ref() != Some(&policy_key)
            {
                let mid = engine.next_mid();
                let mut tlvs = vec![Tlv::AlMac(engine.al_mac).encode()];
                if primary_vid > 0 {
                    tlvs.push(Tlv::Default8021QSettings { primary_vlan_id: primary_vid, default_pcp }.encode());
                }
                if !ssid_vlans.is_empty() {
                    tlvs.push(Tlv::TrafficSeparationPolicy(ssid_vlans).encode());
                }
                if !tlvs.is_empty() {
                    let msg = cmdu::Cmdu::new(MSG_MULTI_AP_POLICY_CONFIG_REQUEST, mid, false, tlvs);
                    for frame in msg.encode_frames(engine.al_mac, MULTICAST_1905, MAX_ETH_MTU) {
                        tx.send_all(&frame);
                    }
                    engine.last_policy_sent = Some(policy_key);
                }
            }
            reconcile_sta_blocks(&mut engine, &mut tx, &mut bus);
        }

        // Agent auto-configures bridge/DHCP, checks Controller presence on Ethernet, runs debounce, and reports metrics.
        if engine.effective_role == Role::Agent {
            if engine.last_agent_net_sync.is_none_or(|t| now.saturating_duration_since(t) >= AGENT_NET_SYNC_INTERVAL) {
                let net_ops = build_agent_network_ops(&bus.values);
                if !net_ops.is_empty() {
                    engine.last_agent_net_sync = Some(now);
                    bus.commit_local(commit_id, net_ops)?;
                    commit_id += 1;
                }
            }
            let sys_net = std::path::Path::new("/sys/class/net");
            let (bridge_name, up_eth_devs) = up_bridged_eth_devs(&bus.values);
            let cur_up_set: BTreeSet<String> = up_eth_devs.iter().cloned().collect();
            let gained_eth = cur_up_set.iter().any(|d| !engine.last_up_eth_ports.contains(d));
            engine.last_up_eth_ports = cur_up_set;
            let eth_up = match (engine.saved.enrolled_controller, bridge_name.as_deref()) {
                (Some(ctrl_al), Some(br)) => controller_seen_on_eth(sys_net, br, &up_eth_devs, ctrl_al)
                    .unwrap_or_else(|| is_uplink_eth_up(&bus.values)),
                _ => is_uplink_eth_up(&bus.values),
            };
            let probe_due = gained_eth
                || engine.last_eth_probe.is_none_or(|t| now.saturating_duration_since(t) >= ETH_PROBE_INTERVAL);
            if engine.saved.enrolled_controller.is_some() && !up_eth_devs.is_empty() && !eth_up && probe_due {
                engine.last_eth_probe = Some(now);
                let mid = engine.next_mid();
                let msg = cmdu::Cmdu::new(MSG_AP_METRICS_QUERY, mid, false, Vec::new());
                for frame in msg.encode_frames(engine.al_mac, MULTICAST_1905, MAX_ETH_MTU) {
                    probe_eth_uplinks(sys_net, &up_eth_devs, &frame, &tx);
                }
            }
            if let Some(new_path) = engine.eth_debounce.update(eth_up, now) {
                let mut ops = Vec::new();
                if bus.values.contains_key("Device.WiFi.EndPoint.1.Enable") {
                    match new_path {
                        BackhaulPath::Ethernet => {
                            ops.push(Op::Set { path: "Device.WiFi.EndPoint.1.Enable".into(), value: "false".into() });
                        }
                        BackhaulPath::Wireless => {
                            if let (Some(ssid), Some(pass)) = (&engine.saved.backhaul_ssid, &engine.saved.backhaul_pass)
                            {
                                if bus.values.contains_key("Device.WiFi.EndPoint.1.Profile.1.SSID") {
                                    ops.push(Op::Set {
                                        path: "Device.WiFi.EndPoint.1.Profile.1.SSID".into(),
                                        value: ssid.clone(),
                                    });
                                    ops.push(Op::Set {
                                        path: "Device.WiFi.EndPoint.1.Profile.1.Security.SAEPassphrase".into(),
                                        value: pass.clone(),
                                    });
                                }
                                ops.push(Op::Set {
                                    path: "Device.WiFi.EndPoint.1.Enable".into(),
                                    value: "true".into(),
                                });
                            }
                        }
                        BackhaulPath::Down => {}
                    }
                }
                if !ops.is_empty() {
                    bus.commit_local(commit_id, ops)?;
                    commit_id += 1;
                }
                let target_bssid = endpoint_ssid_row(&bus.values)
                    .and_then(|srow| bus.values.get(&format!("{srow}BSSID")))
                    .cloned()
                    .unwrap_or_else(|| Mac(engine.saved.enrolled_controller.unwrap_or([0; 6])).to_string());
                let reason = if new_path == BackhaulPath::Down { "Not_Associated" } else { "Associated" };
                let evt_path = format!("{local_row}BackhaulChange!");
                bus.event(
                    &evt_path,
                    &BackhaulChanged {
                        MACAddress: Mac(engine.al_mac),
                        TargetBSSID: target_bssid.as_str().into(),
                        ResultCode: "Success".into(),
                        ReasonCode: reason.into(),
                    },
                )?;
            }
            // Defer M2 profile application until wifi finishes loading AccessPoint rows (iopsys a05e4ca).
            if let Some(pending) = engine.pending_agent_profiles.clone()
                && !row_prefixes(&bus.values, "Device.WiFi.AccessPoint.").is_empty()
            {
                let fh: Vec<BssProfile> =
                    pending.iter().filter(|p| p.map_ext & MAP_EXT_FRONTHAUL_BSS != 0).cloned().collect();
                let mut ops = build_agent_wifi_ops(&bus.values, if fh.is_empty() { &pending } else { &fh });
                ops.extend(build_agent_backhaul_ops(&bus.values, &pending));
                if !ops.is_empty() {
                    bus.commit_local(commit_id, ops)?;
                    commit_id += 1;
                }
                engine.pending_agent_profiles = None;
            }
            // Track bsta1 link transitions for join-failure blacklist and L3 retry reset (iopsys 1b58074, a622e8b).
            let bsta_bssid = endpoint_ssid_row(&bus.values)
                .and_then(|srow| bus.values.get(&format!("{srow}BSSID")))
                .and_then(|s| Mac::parse(s))
                .map(|m| m.0);
            let bsta_up =
                bus.values.get("Device.WiFi.EndPoint.1.Status").is_some_and(|s| s == "Enabled") && bsta_bssid.is_some();
            if bsta_up != engine.last_bsta_up {
                engine.last_bsta_up = bsta_up;
                engine.l3_recheck_at = Some(now + L3_RECHECK_SETTLE);
                if bsta_up {
                    engine.dfs_guard.on_connected();
                    if let Some(bssid) = bsta_bssid {
                        engine.bh_blacklist.clear_bssid(bssid);
                    }
                } else {
                    engine.dfs_guard.on_radar_fallback(now);
                    if let Some(bssid) = bsta_bssid {
                        engine.bh_blacklist.record_join_failure(bssid, now);
                    }
                }
            }
            let (rcpi, phy_rate, peer_mac) = read_agent_uplink_metrics(&bus.values, engine.eth_debounce.active());
            engine.backhaul_health =
                classify_backhaul_health(engine.eth_debounce.active(), rcpi, engine.backhaul_health);
            if engine.saved.enrolled_controller.is_some() {
                engine.mesh_state = match engine.backhaul_health {
                    BackhaulHealth::Connected => MeshState::Connected,
                    BackhaulHealth::Weak => MeshState::Weak,
                    BackhaulHealth::Down => MeshState::Down,
                };
            }
            let send_due =
                engine.last_metric_sent.is_none_or(|last| now.saturating_duration_since(last) >= METRIC_INTERVAL);
            if send_due && let Some(ctrl_mac) = engine.saved.enrolled_controller {
                engine.last_metric_sent = Some(now);
                let (wifi_code, _) = backhaul_wifi_media(&bus.values);
                let media_code =
                    if engine.eth_debounce.active() == BackhaulPath::Ethernet { MEDIA_ETH_GBE } else { wifi_code };
                let (maker, model, _serial) = read_identity(&bus.values);
                let mid = engine.next_mid();
                let msg = cmdu::Cmdu::new(
                    MSG_LINK_METRIC_RESPONSE,
                    mid,
                    false,
                    vec![
                        Tlv::AlMac(engine.al_mac).encode(),
                        Tlv::DeviceIdentification { friendly_name: model.clone(), manufacturer: maker, model }.encode(),
                        Tlv::TxLinkMetric {
                            al_mac: engine.al_mac,
                            neighbor_al: ctrl_mac,
                            entries: vec![LinkMetricEntry {
                                local_mac: engine.al_mac,
                                neighbor_mac: peer_mac.unwrap_or(ctrl_mac),
                                media_type: media_code,
                                phy_rate_mbps: phy_rate.min(u16::MAX as u32) as u16,
                                rcpi,
                            }],
                        }
                        .encode(),
                    ],
                );
                for frame in msg.encode_frames(engine.al_mac, ctrl_mac, MAX_ETH_MTU) {
                    tx.send_all(&frame);
                }
                send_local_op_channel_reports(&mut engine, &bus.values, &mut tx, ctrl_mac);
            }
            let cur_local_stas = local_associated_macs(&bus.values);
            if cur_local_stas != engine.last_local_stas {
                engine.last_local_stas = cur_local_stas;
                engine.force_client_metrics = true;
            }
            let client_due = engine.force_client_metrics
                || engine
                    .last_client_metric_sent
                    .is_none_or(|last| now.saturating_duration_since(last) >= CLIENT_METRIC_INTERVAL);
            if client_due && let Some(ctrl_mac) = engine.saved.enrolled_controller {
                engine.force_client_metrics = false;
                engine.last_client_metric_sent = Some(now);
                send_local_ap_metrics(&mut engine, &bus.values, &mut tx, ctrl_mac, None);
                send_local_sta_metrics(&mut engine, &bus.values, &mut tx, ctrl_mac, None, None);
            }
        }

        // Controller prunes stale remote observations and runs centralized cross-AP ClientSteerer.
        if engine.effective_role == Role::Controller {
            engine.remote_stas.retain(|_, s| now.saturating_duration_since(s.updated) < REMOTE_STALE_AFTER);
            engine.remote_unassoc.retain(|_, o| now.saturating_duration_since(o.updated) < REMOTE_STALE_AFTER);
            let steer_due = engine.force_steer_tick
                || engine
                    .last_client_steer_tick
                    .is_none_or(|last| now.saturating_duration_since(last) >= CLIENT_METRIC_INTERVAL);
            if steer_due {
                engine.force_steer_tick = false;
                engine.last_client_steer_tick = Some(now);
                let snapshot = bus.values.clone();
                tick_client_steering(&mut engine, &snapshot, &mut tx, &mut bus, now)?;
            }
        }

        // Tick Controller / Agent state machines.
        if let Some(ctrl) = &mut engine.controller {
            let acts = ctrl.tick(now);
            apply_controller_actions(&mut engine, acts, &mut tx, &mut bus, &mut agent_rows)?;
        }
        if let Some(agent) = &mut engine.agent {
            let acts = agent.tick(now);
            commit_id = apply_agent_actions(&mut engine, acts, &mut tx, &mut bus, commit_id)?;
        }

        // Drain incoming raw 0x893a frames.
        for (src, raw) in tx.recv() {
            let Some(frag) = cmdu::decode_frame(&raw) else { continue };
            let Some((fsrc, _fdst, msg)) = engine.reasm.push(frag, now) else { continue };
            if !engine.mids.accept(fsrc, msg.msg_type, msg.mid, now) {
                continue;
            }
            if engine.role == Role::Auto
                && engine.effective_role == Role::Controller
                && msg.msg_type == dot1os_easymesh::MSG_TOPOLOGY_DISCOVERY
                && should_enter_agent(engine.saved.enrolled_controller.is_some(), is_wan_up(&bus.values), true, 0)
            {
                engine.saved.auto_role = Some(Role::Agent);
                bus.remember(engine.saved.encode())?;
                bus.commit_local(commit_id, vec![Op::Set { path: ROLE_PATH.into(), value: "Agent".into() }])?;
                commit_id += 1;
                continue;
            }
            let peer = if src == [0; 6] { fsrc } else { src };
            if let Some(ctrl) = &mut engine.controller {
                let acts = ctrl.handle(peer, &msg, now);
                apply_controller_actions(&mut engine, acts, &mut tx, &mut bus, &mut agent_rows)?;
            } else if let Some(agent) = &mut engine.agent {
                let acts = agent.handle(peer, &msg, now);
                commit_id = apply_agent_actions(&mut engine, acts, &mut tx, &mut bus, commit_id)?;
            }
        }

        // Ensure gateway `Device.1.` and radio rows exist.
        if local_row.is_empty() {
            local_row = bus.find(NODES, "gateway")?.unwrap_or_default();
        }
        if !local_row.is_empty() {
            for (place, _band) in read_radio_places(&bus.values) {
                let raw = place.strip_prefix("cpe-").unwrap_or(&place);
                if !radio_rows.contains_key(&place)
                    && let Some(row) = bus.find(&format!("{local_row}Radio."), raw)?
                {
                    radio_rows.insert(place, row);
                }
            }
            for &mac in &engine.saved.enrolled_agents {
                if !agent_rows.contains_key(&mac)
                    && let Some(row) = bus.find(NODES, &Mac(mac).to_string())?
                {
                    agent_rows.insert(mac, row);
                }
            }
            for (&agent_mac, arow) in &agent_rows {
                let bssids: Vec<[u8; 6]> =
                    engine.remote_bss.values().filter(|b| b.al_mac == agent_mac).map(|b| b.bssid).collect();
                for bssid in bssids {
                    let key = (agent_mac, bssid);
                    if !remote_radio_rows.contains_key(&key)
                        && let Some(rrow) = bus.find(&format!("{arow}Radio."), &base64(&bssid))?
                    {
                        remote_radio_rows.insert(key, rrow);
                    }
                }
            }
            if last_neigh_read.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1)) {
                last_neigh_read = Some(now);
                arp_cache = fs::read_to_string("/proc/net/arp").map(|s| parse_arp_table(&s)).unwrap_or_default();
                ipv6_cache = read_ipv6_neighbors(netlink.as_ref());
            }
            publish(
                &mut bus,
                &mut engine,
                &local_row,
                &radio_rows,
                &agent_rows,
                &remote_radio_rows,
                (&arp_cache, &ipv6_cache),
            )?;
        }

        match bus.next(POLL_EVERY)? {
            Next::Check(id, wanted) => bus.answer(id, check(&wanted))?,
            Next::Run(id, path, args) => {
                if path.ends_with(".InitiateWPSPBC()") {
                    let result = if let Some(ctrl) = &mut engine.controller {
                        let acts = ctrl.open_wps(Instant::now());
                        apply_controller_actions(&mut engine, acts, &mut tx, &mut bus, &mut agent_rows)?;
                        trigger_wps_on_fronthaul(&mut engine, &mut bus);
                        let mut pic = Picture::default();
                        pic.say("", &CommandStatus { Status: "Success".into() });
                        Ok(pic)
                    } else if let Some(agent) = &mut engine.agent {
                        agent.request_reconfig();
                        engine.wps_status = WpsStatus::InProgress;
                        engine.join_state = JoinState::Waiting;
                        commit_id = trigger_wps_on_agent(&mut engine, &mut bus, commit_id)?;
                        let mut pic = Picture::default();
                        pic.say("", &CommandStatus { Status: "Success".into() });
                        Ok(pic)
                    } else {
                        Err("mesh role not active".into())
                    };
                    bus.ran(id, result)?;
                } else if path.ends_with(".MultiAPDevice.Backhaul.SteerWiFiBackhaul()") {
                    let result = handle_steer_backhaul(&mut engine, &path, &args, &agent_rows, &mut tx, &mut bus);
                    bus.ran(id, result)?;
                } else if path == SET_TRAFFIC_SEP {
                    let (result, next_id) = handle_set_traffic_separation(&local_row, &args, &mut bus, commit_id);
                    commit_id = next_id;
                    engine.last_policy_sent = None;
                    bus.ran(id, result)?;
                } else if path == SET_SSID {
                    let (result, next_id) = handle_set_ssid(&args, &mut bus, commit_id);
                    commit_id = next_id;
                    bus.ran(id, result)?;
                } else if path.ends_with(".ClientSteer()") {
                    let result = handle_client_steer(&mut engine, &path, &args, &mut tx, &mut bus);
                    bus.ran(id, result)?;
                } else {
                    bus.ran(id, Err("unknown mesh command".into()))?;
                }
            }
            Next::Event { path, values } if path == STEERED => engine.history.push(&values),
            Next::Event { path, values } if path == ASSOCIATED_EVENT => {
                engine.force_client_metrics = true;
                if let Some(mac) = values.get("MACAddress").and_then(|s| Mac::parse(s)) {
                    engine.remote_stas.remove(&mac.0);
                }
            }
            Next::Event { path, .. } if path == DISASSOCIATED_EVENT => {
                engine.force_client_metrics = true;
            }
            Next::Event { path, values } if path == BEACON_REPORT_EVENT => {
                if engine.effective_role == Role::Agent {
                    forward_agent_beacon_report(&mut engine, &values, &tx, now);
                } else {
                    record_beacon_report(&mut engine, &bus.values, &values, now);
                }
            }
            Next::Own(event) => {
                commit_id = handle_button(&mut engine, event, &mut tx, &mut bus, &mut agent_rows, commit_id)?;
            }
            Next::Changed | Next::Quiet | Next::Log { .. } | Next::Event { .. } => {}
        }
    }
}

fn spawn_button_watchers(tell: impl Fn(button::ButtonEvent) -> bool + Send + Clone + 'static) {
    let Ok(entries) = fs::read_dir("/dev/input") else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("event") {
            continue;
        }
        let path = entry.path();
        let tell = tell.clone();
        thread::spawn(move || {
            let Ok(mut file) = File::open(path) else { return };
            let mut tracker = button::ButtonTracker::default();
            let rec_len = if cfg!(target_pointer_width = "64") { 24 } else { 16 };
            let mut buf = vec![0u8; rec_len];
            while file.read_exact(&mut buf).is_ok() {
                if let Some((_kind, _code, value)) = button::parse_input_event(&buf)
                    && let Some(event) = tracker.on_key(value, Instant::now())
                    && !tell(event)
                {
                    break;
                }
            }
        });
    }
}

fn handle_button(
    engine: &mut MeshEngine,
    event: button::ButtonEvent,
    tx: &mut dyn Transport,
    bus: &mut Bus<button::ButtonEvent>,
    agent_rows: &mut BTreeMap<[u8; 6], String>,
    mut commit_id: u64,
) -> io::Result<u64> {
    match event {
        button::ButtonEvent::ShortPress => {
            if let Some(ctrl) = &mut engine.controller {
                let acts = ctrl.open_wps(Instant::now());
                apply_controller_actions(engine, acts, tx, bus, agent_rows)?;
                trigger_wps_on_fronthaul(engine, bus);
            } else if let Some(agent) = &mut engine.agent {
                agent.request_reconfig();
                engine.wps_status = WpsStatus::InProgress;
                engine.join_state = JoinState::Waiting;
                commit_id = trigger_wps_on_agent(engine, bus, commit_id)?;
            }
        }
        button::ButtonEvent::LongHold => {
            if engine.role == Role::Auto
                && engine.effective_role == Role::Controller
                && should_enter_agent(engine.saved.enrolled_controller.is_some(), is_wan_up(&bus.values), false, 3000)
            {
                engine.saved.auto_role = Some(Role::Agent);
                bus.remember(engine.saved.encode())?;
                bus.commit_local(commit_id, vec![Op::Set { path: ROLE_PATH.into(), value: "Agent".into() }])?;
                commit_id += 1;
            }
        }
    }
    Ok(commit_id)
}

fn check(wanted: &Values) -> Option<Wrong> {
    if let Some(role) = wanted.get(ROLE_PATH)
        && !matches!(role.as_str(), "Controller" | "Agent" | "Auto")
    {
        return Some((ROLE_PATH.into(), "role must be Controller, Agent, or Auto".into()));
    }
    None
}

fn apply_controller_actions(
    engine: &mut MeshEngine,
    acts: Vec<ControllerAction>,
    tx: &mut dyn Transport,
    bus: &mut Bus<button::ButtonEvent>,
    agent_rows: &mut BTreeMap<[u8; 6], String>,
) -> io::Result<()> {
    let now = Instant::now();
    for act in acts {
        match act {
            ControllerAction::Send { dst, cmdu } => {
                for frame in cmdu.encode_frames(engine.al_mac, dst, MAX_ETH_MTU) {
                    tx.send_all(&frame);
                }
            }
            ControllerAction::Event(ev) => match ev {
                OnboardingEvent::WpsOpened => {
                    engine.wps_status = WpsStatus::InProgress;
                    engine.status_until = None;
                }
                OnboardingEvent::WpsClosed { timed_out } => {
                    if timed_out {
                        engine.wps_status = WpsStatus::Error;
                        engine.join_state = JoinState::Timeout;
                        engine.status_until = Some(now + FAULT_FOR);
                    }
                }
                OnboardingEvent::Accepted { al_mac, via_allowlist: _, already_enrolled: _ } => {
                    engine.wps_status = WpsStatus::Configured;
                    engine.join_state = JoinState::Joined;
                    engine.status_until = Some(now + CONFIRM_FOR);
                    if engine.saved.enrolled_agents.insert(al_mac) {
                        bus.remember(engine.saved.encode())?;
                    }
                    if !agent_rows.contains_key(&al_mac)
                        && let Some(row) = bus.find(NODES, &Mac(al_mac).to_string())?
                    {
                        agent_rows.insert(al_mac, row);
                    }
                    let bh_mac =
                        engine.agent_backhaul.get(&al_mac).map(|i| Mac(i.peer_mac).to_string()).unwrap_or_default();
                    let bh_al = engine
                        .agent_backhaul
                        .get(&al_mac)
                        .map(|i| Mac(i.peer_mac).to_string())
                        .unwrap_or_else(|| Mac(engine.al_mac).to_string());
                    bus.event(
                        AGENT_ONBOARD,
                        &Onboarded {
                            DeviceID: Mac(al_mac),
                            BackhaulSta: "".into(),
                            BackhaulMACAddress: bh_mac.as_str().into(),
                            BackhaulALID: bh_al.as_str().into(),
                        },
                    )?;
                }
                OnboardingEvent::Rejected { al_mac, reason } => {
                    engine.wps_status = WpsStatus::Error;
                    engine.join_state = JoinState::Rejected;
                    engine.status_until = Some(now + FAULT_FOR);
                    bus.event(ONBOARD_FAULT, &Fault { ID: Mac(al_mac), Reason: reason.as_str().into() })?;
                }
                OnboardingEvent::LinkMetrics { agent, neighbor_al, entries } => {
                    if let Some(entry) = entries.first() {
                        let media = decode_media_type(entry.media_type);
                        let prev = engine.agent_backhaul.get(&agent).map(|i| (i.peer_mac, i.media_type.clone()));
                        let info = AgentBackhaulInfo {
                            peer_mac: neighbor_al,
                            media_type: media.into(),
                            phy_rate: u32::from(entry.phy_rate_mbps),
                            rcpi: entry.rcpi,
                        };
                        engine.steerer.record_parent(agent, neighbor_al, now);
                        let changed = prev.is_some_and(|(p, m)| p != neighbor_al || m != media);
                        engine.agent_backhaul.insert(agent, info);
                        if changed {
                            let evt_row = agent_rows
                                .get(&agent)
                                .map(String::as_str)
                                .unwrap_or("Device.WiFi.DataElements.Network.Device.1.");
                            let evt_path = format!("{evt_row}BackhaulChange!");
                            bus.event(
                                &evt_path,
                                &BackhaulChanged {
                                    MACAddress: Mac(agent),
                                    TargetBSSID: Mac(neighbor_al).to_string().as_str().into(),
                                    ResultCode: "Success".into(),
                                    ReasonCode: "Associated".into(),
                                },
                            )?;
                        }
                    }
                }
                OnboardingEvent::OperatingChannel { agent, ruid, classes } => {
                    apply_operating_channel(engine, agent, ruid, &classes, now);
                }
                OnboardingEvent::ApMetricsQuery { requester, mid } => {
                    send_local_ap_metrics(engine, &bus.values, tx, requester, Some(mid));
                }
                OnboardingEvent::StaLinkMetricsQuery { requester, mid, sta_mac } => {
                    send_local_sta_metrics(engine, &bus.values, tx, requester, Some(mid), sta_mac);
                }
                OnboardingEvent::ApMetricsReport { agent, bssid, channel_util, sta_count } => {
                    let default_ssid = default_fronthaul_ssid(&bus.values, &engine.last_profiles);
                    let (op_class, channel) = lookup_remote_radio_channel(&engine.remote_radio_channels, agent, bssid);
                    let entry = engine.remote_bss.entry(bssid).or_insert_with(|| RemoteBssInfo {
                        al_mac: agent,
                        bssid,
                        ssid: default_ssid,
                        op_class,
                        channel,
                        channel_util,
                        sta_count,
                        updated: now,
                    });
                    entry.al_mac = agent;
                    entry.channel_util = channel_util;
                    entry.sta_count = sta_count;
                    entry.updated = now;
                }
                OnboardingEvent::StaLinkMetricsReport { agent, sta_mac, entries } => {
                    if let Some(m) = entries.first() {
                        engine.force_steer_tick = true;
                        engine.remote_stas.insert(
                            sta_mac,
                            RemoteStaInfo {
                                al_mac: agent,
                                bssid: m.bssid,
                                rcpi: m.rcpi,
                                dl_kbps: m.dl_kbps,
                                ul_kbps: m.ul_kbps,
                                updated: now,
                            },
                        );
                        let default_ssid = default_fronthaul_ssid(&bus.values, &engine.last_profiles);
                        let (op_class, channel) =
                            lookup_remote_radio_channel(&engine.remote_radio_channels, agent, m.bssid);
                        engine.remote_bss.entry(m.bssid).or_insert_with(|| RemoteBssInfo {
                            al_mac: agent,
                            bssid: m.bssid,
                            ssid: default_ssid,
                            op_class,
                            channel,
                            channel_util: 0,
                            sta_count: 1,
                            updated: now,
                        });
                    }
                }
                OnboardingEvent::UnassocReport { agent, op_class, entries } => {
                    for e in entries {
                        let sta_ssid = sta_current_ssid(engine, &bus.values, e.sta_mac);
                        if let Some((bssid, ssid)) = match_unassoc_bss(&engine.remote_bss, agent, e.channel, &sta_ssid)
                        {
                            engine.remote_unassoc.insert(
                                (e.sta_mac, bssid),
                                UnassocObs {
                                    candidate: CandidateAp {
                                        al_mac: agent,
                                        bssid,
                                        ssid,
                                        op_class,
                                        channel: e.channel,
                                        rcpi: e.rcpi,
                                        measured: true,
                                        sta_mac: Some(e.sta_mac),
                                    },
                                    updated: now,
                                },
                            );
                        }
                    }
                }
                OnboardingEvent::BeaconReport { agent, sta_mac, status: 0, elements } => {
                    for elem in elements {
                        if elem.len() >= 21 {
                            let Ok(bssid) = <[u8; 6]>::try_from(&elem[15..21]) else { continue };
                            let mut op_class = elem[0];
                            let mut channel = elem[1];
                            if (op_class == 0 || channel == 0)
                                && let Some((c, ch)) = lookup_local_bss_channel(&bus.values, bssid)
                                    .or_else(|| engine.remote_bss.get(&bssid).map(|b| (b.op_class, b.channel)))
                            {
                                op_class = c;
                                channel = ch;
                            }
                            let rcpi = elem[13];
                            let (owner_al, ssid) = lookup_bss_owner(engine, &bus.values, bssid)
                                .unwrap_or((agent, default_fronthaul_ssid(&bus.values, &engine.last_profiles)));
                            engine.remote_unassoc.insert(
                                (sta_mac, bssid),
                                UnassocObs {
                                    candidate: CandidateAp {
                                        al_mac: owner_al,
                                        bssid,
                                        ssid,
                                        op_class,
                                        channel,
                                        rcpi,
                                        measured: true,
                                        sta_mac: Some(sta_mac),
                                    },
                                    updated: now,
                                },
                            );
                            engine.force_steer_tick = true;
                        }
                    }
                }
                OnboardingEvent::ClientBtmReport { bssid, sta_mac, .. } => {
                    let entry = engine.history.entry_mut(Mac(sta_mac));
                    entry.summary.BTMQueryResponses += 1;
                    let _ = bssid;
                }
                OnboardingEvent::DeviceIdentified { agent, manufacturer, model } => {
                    if !manufacturer.is_empty() || !model.is_empty() {
                        engine.agent_identities.insert(agent, (manufacturer, model));
                    }
                }
                OnboardingEvent::Configured { .. }
                | OnboardingEvent::TrafficPolicy { .. }
                | OnboardingEvent::BackhaulSteerRequested { .. }
                | OnboardingEvent::BackhaulSteerResult { .. }
                | OnboardingEvent::UnassocQuery { .. }
                | OnboardingEvent::BeaconQuery { .. }
                | OnboardingEvent::BeaconReport { .. }
                | OnboardingEvent::ClientSteerRequested { .. }
                | OnboardingEvent::ClientAssocControl { .. } => {}
            },
        }
    }
    Ok(())
}

fn apply_agent_actions(
    engine: &mut MeshEngine,
    acts: Vec<AgentAction>,
    tx: &mut dyn Transport,
    bus: &mut Bus<button::ButtonEvent>,
    mut commit_id: u64,
) -> io::Result<u64> {
    for act in acts {
        match act {
            AgentAction::Send { dst, cmdu } => {
                for frame in cmdu.encode_frames(engine.al_mac, dst, MAX_ETH_MTU) {
                    tx.send_all(&frame);
                }
            }
            AgentAction::Event(OnboardingEvent::Configured { controller, profiles }) => {
                engine.saved.enrolled_controller = Some(controller);
                if let Some(bh) = profiles.iter().find(|p| p.map_ext & MAP_EXT_BACKHAUL_BSS != 0) {
                    engine.saved.backhaul_ssid = Some(bh.ssid.clone());
                    engine.saved.backhaul_pass = Some(bh.passphrase.clone());
                }
                let fh: Vec<BssProfile> =
                    profiles.iter().filter(|p| p.map_ext & MAP_EXT_FRONTHAUL_BSS != 0).cloned().collect();
                engine.last_profiles = if fh.is_empty() { profiles.clone() } else { fh.clone() };
                engine.wps_status = WpsStatus::Configured;
                engine.mesh_state = MeshState::Connected;
                engine.join_state = JoinState::Joined;
                bus.remember(engine.saved.encode())?;
                if row_prefixes(&bus.values, "Device.WiFi.AccessPoint.").is_empty() {
                    // Defer until wifi loads AccessPoint rows (iopsys/map-agent a05e4ca).
                    engine.pending_agent_profiles = Some(profiles);
                } else {
                    let mut ops = build_agent_wifi_ops(&bus.values, if fh.is_empty() { &profiles } else { &fh });
                    ops.extend(build_agent_backhaul_ops(&bus.values, &profiles));
                    if !ops.is_empty() {
                        bus.commit_local(commit_id, ops)?;
                        commit_id += 1;
                    }
                }
            }
            AgentAction::Event(OnboardingEvent::TrafficPolicy { primary_vlan_id, ssid_vlans, .. }) => {
                let ops = build_vlan_separation_ops(&bus.values, primary_vlan_id, &ssid_vlans);
                if !ops.is_empty() {
                    bus.commit_local(commit_id, ops)?;
                    commit_id += 1;
                }
            }
            AgentAction::Event(OnboardingEvent::BackhaulSteerRequested { target_bssid, .. }) => {
                if bus.values.contains_key("Device.WiFi.EndPoint.1.Enable") {
                    let mut args = Values::new();
                    args.insert("TargetBSSID".into(), Mac(target_bssid).to_string());
                    let id = engine.next_cmd_id();
                    let _ = bus.run(id, "wifi.EndPoint.1.Steer()".into(), args);
                }
            }
            AgentAction::Event(OnboardingEvent::ApMetricsQuery { requester, mid }) => {
                send_local_ap_metrics(engine, &bus.values, tx, requester, Some(mid));
            }
            AgentAction::Event(OnboardingEvent::StaLinkMetricsQuery { requester, mid, sta_mac }) => {
                send_local_sta_metrics(engine, &bus.values, tx, requester, Some(mid), sta_mac);
            }
            AgentAction::Event(OnboardingEvent::UnassocQuery { controller, mid, op_class, channels }) => {
                let mut entries = Vec::new();
                for (ch, macs) in channels {
                    for mac in macs {
                        if let Some(obs) = engine
                            .local_unassoc
                            .values()
                            .find(|o| o.candidate.channel == ch && o.candidate.al_mac == engine.al_mac)
                        {
                            entries.push(UnassocStaMetric {
                                sta_mac: mac,
                                channel: ch,
                                age_ms: 0,
                                rcpi: obs.candidate.rcpi,
                            });
                        }
                    }
                }
                let msg = cmdu::Cmdu::new(
                    MSG_UNASSOC_STA_LINK_METRICS_RESPONSE,
                    mid,
                    false,
                    vec![Tlv::UnassociatedStaLinkMetricsResponse { op_class, entries }.encode()],
                );
                for frame in msg.encode_frames(engine.al_mac, controller, MAX_ETH_MTU) {
                    tx.send_all(&frame);
                }
            }
            AgentAction::Event(OnboardingEvent::BeaconQuery {
                controller,
                mid,
                sta_mac,
                op_class,
                channel,
                bssid,
                ssid,
            }) => {
                let now = Instant::now();
                engine
                    .pending_beacon_queries
                    .retain(|_, (_, _, _, _, at)| now.saturating_duration_since(*at) < Duration::from_secs(10));
                if let Some(ap_row) = find_ap_for_sta(&bus.values, sta_mac)
                    .or_else(|| find_ap_for_bssid(&bus.values, bssid))
                    .or_else(|| first_fronthaul_ap(&bus.values))
                {
                    engine.pending_beacon_queries.insert(sta_mac, (controller, mid, op_class, channel, now));
                    let mut args = Values::new();
                    args.insert("MACAddress".into(), Mac(sta_mac).to_string());
                    args.insert("OperatingClass".into(), op_class.to_string());
                    args.insert("Channel".into(), channel.to_string());
                    args.insert("SSID".into(), ssid);
                    let id = engine.next_cmd_id();
                    let _ = bus.run(id, wifi_ap_cmd(&ap_row, "ReqBeacon()"), args);
                } else {
                    let msg = cmdu::Cmdu::new(
                        MSG_BEACON_METRICS_RESPONSE,
                        mid,
                        false,
                        vec![Tlv::BeaconMetricsResponse { sta_mac, status: 0, elements: Vec::new() }.encode()],
                    );
                    for frame in msg.encode_frames(engine.al_mac, controller, MAX_ETH_MTU) {
                        tx.send_all(&frame);
                    }
                }
            }
            AgentAction::Event(OnboardingEvent::ClientSteerRequested {
                controller,
                mid,
                bssid,
                disassoc_imminent,
                disassoc_timer,
                sta_macs,
                targets,
                ..
            }) => {
                let ap_row = find_ap_for_bssid(&bus.values, bssid);
                let target = targets.first().copied();
                for sta_mac in sta_macs {
                    let status_code = if let (Some(ap_row), Some(tgt)) = (ap_row.as_ref(), target) {
                        let mut args = Values::new();
                        args.insert("MACAddress".into(), Mac(sta_mac).to_string());
                        args.insert("TargetBSSID".into(), Mac(tgt.bssid).to_string());
                        args.insert("OperatingClass".into(), tgt.op_class.to_string());
                        args.insert("Channel".into(), tgt.channel.to_string());
                        args.insert("DisassocImminent".into(), disassoc_imminent.to_string());
                        args.insert("DisassocTimer".into(), disassoc_timer.to_string());
                        args.insert(
                            "PhyType".into(),
                            target_phy_type_for_bssid(&bus.values, tgt.bssid, tgt.op_class).to_string(),
                        );
                        let id = engine.next_cmd_id();
                        let _ = bus.run(id, wifi_ap_cmd(ap_row, "Steer()"), args);
                        0
                    } else {
                        7
                    };
                    let report = cmdu::Cmdu::new(
                        MSG_CLIENT_STEERING_BTM_REPORT,
                        mid,
                        false,
                        vec![
                            Tlv::SteeringBtmReport {
                                bssid,
                                sta_mac,
                                status_code,
                                target_bssid: target.map(|t| t.bssid),
                            }
                            .encode(),
                        ],
                    );
                    for frame in report.encode_frames(engine.al_mac, controller, MAX_ETH_MTU) {
                        tx.send_all(&frame);
                    }
                }
                let done_mid = engine.next_mid();
                let done = cmdu::Cmdu::new(MSG_STEERING_COMPLETED, done_mid, false, Vec::new());
                for frame in done.encode_frames(engine.al_mac, controller, MAX_ETH_MTU) {
                    tx.send_all(&frame);
                }
            }
            AgentAction::Event(OnboardingEvent::ClientAssocControl { bssid, block, sta_macs, .. }) => {
                if let Some(ap_row) = find_ap_for_bssid(&bus.values, bssid) {
                    for sta_mac in sta_macs {
                        let mut args = Values::new();
                        args.insert("MACAddress".into(), Mac(sta_mac).to_string());
                        args.insert("Block".into(), block.to_string());
                        let id = engine.next_cmd_id();
                        let _ = bus.run(id, wifi_ap_cmd(&ap_row, "AssocControl()"), args);
                    }
                }
            }
            AgentAction::Event(_) => {}
        }
    }
    Ok(commit_id)
}

type MacIpMap = BTreeMap<[u8; 6], String>;

fn publish(
    bus: &mut Bus<button::ButtonEvent>,
    engine: &mut MeshEngine,
    local_row: &str,
    radio_rows: &BTreeMap<String, String>,
    agent_rows: &BTreeMap<[u8; 6], String>,
    remote_radio_rows: &BTreeMap<([u8; 6], [u8; 6]), String>,
    (arp, ipv6): (&MacIpMap, &MacIpMap),
) -> io::Result<()> {
    let mut pic = Picture::default();
    let op_mode = if engine.effective_role == Role::Agent {
        ControllerOpMode::SupportedNotEnabled
    } else {
        ControllerOpMode::Running
    };
    let (maker, model, serial) = read_identity(&bus.values);
    let version = bus.values.get("Device.DeviceInfo.SoftwareVersion").map(String::as_str).unwrap_or("");
    let identities = correlate_clients(&bus.values, arp, ipv6);
    let mut active_wifi_hosts = Vec::<(Mac, String, String, String)>::new();
    pic.say(
        NETWORK,
        &NetState {
            ControllerID: Mac(engine.saved.enrolled_controller.unwrap_or(engine.al_mac)).to_string().as_str().into(),
            ColocatedAgentID: Mac(engine.al_mac),
        },
    );
    pic.say(local_row, &objects::NodeId { ID: Mac(engine.al_mac).to_string().as_str().into() });
    pic.say(
        local_row,
        &NodeState {
            ControllerOperationMode: op_mode,
            Manufacturer: maker.as_str().into(),
            ManufacturerModel: model.as_str().into(),
            SerialNumber: serial.as_str().into(),
            SoftwareVersion: version.into(),
            MeshState: engine.mesh_state,
            JoinState: engine.join_state,
        },
    );
    pic.say(&format!("{local_row}WPS."), &NodeWpsState { Status: engine.wps_status });
    let _ = NodeWpsConfig::read(&bus.values, &format!("{local_row}WPS."));
    let _ = NodeRadio::first();

    // Mirror local radio, CurrentOperatingClassProfile, BSS, STA, and steering history rows under Device.1.
    let mut live_sta_keys = BTreeSet::<([u8; 6], [u8; 6])>::new();
    for (place, rrow) in radio_rows {
        let rmac = radio_mac(&bus.values, place).unwrap_or(engine.al_mac);
        pic.say(rrow, &objects::NodeRadioId { ID: base64(&rmac).as_str().into() });
        let radio_row = find_radio_row(&bus.values, place);
        let Some(radio_row) = radio_row else { continue };
        if let Some(mut op) = read_current_op_class(&bus.values, &radio_row) {
            let key = (rrow.clone(), op.Class.0 as u8, op.Channel.0 as u8);
            op.TimeStamp = cached_op_time(&mut engine.op_class_ts, key, Time::now());
            pic.say(&format!("{rrow}CurrentOperatingClassProfile.1."), &op);
        }
        for (srow, ssid_name, bssid, port_name) in read_ssids_on_radio(&bus.values, &radio_row) {
            let number = port_name.trim_start_matches(|c: char| !c.is_ascii_digit());
            let bss_num =
                if number.is_empty() { srow.trim_end_matches('.').rsplit('.').next().unwrap_or("1") } else { number };
            let bss_row = format!("{rrow}BSS.{bss_num}.");
            let multi_ap = read_ssid_multi_ap(&bus.values, &srow);
            pic.say(
                &bss_row,
                &Bss {
                    BSSID: bssid,
                    SSID: ssid_name.as_str().into(),
                    BackhaulUse: multi_ap == 1 || multi_ap == 3,
                    FronthaulUse: multi_ap == 0 || multi_ap == 2 || multi_ap == 3,
                },
            );
            for mut sta in read_associated_sta_details(&bus.values, &srow, &identities) {
                let mac = sta.MACAddress;
                // A client that roamed without sending Deauth may linger locally in hostapd;
                // suppress the stale ghost row while an Agent reports it as currently associated.
                if engine.effective_role == Role::Controller && engine.remote_stas.contains_key(&mac.0) {
                    continue;
                }
                let sta_key = (mac.0, bssid.0);
                live_sta_keys.insert(sta_key);
                sta.TimeStamp = *engine.sta_ts.entry(sta_key).or_insert_with(Time::now);
                sta.MeasurementReport = sta_measurement_reports(&engine.beacon_reports, mac);
                let sta_row = engine.history.show_station(&mut pic, &bss_row, sta);
                active_wifi_hosts.push((
                    mac,
                    sta_row.trim_end_matches('.').to_string(),
                    srow.trim_end_matches('.').to_string(),
                    identities.get(&mac.0).map(|i| i.layer3.clone()).unwrap_or_default(),
                ));
            }
        }
    }

    // Publish local backhaul telemetry on Agent nodes (TR-181 2.22.0 non-deleted paths only).
    if engine.effective_role == Role::Agent {
        let path = engine.eth_debounce.active();
        let (rcpi, phy_rate, peer_mac) = read_agent_uplink_metrics(&bus.values, path);
        let (_, media_wifi) = backhaul_wifi_media(&bus.values);
        let media = match path {
            BackhaulPath::Ethernet => "IEEE 802.3ab",
            BackhaulPath::Wireless => media_wifi,
            BackhaulPath::Down => "",
        };
        let al = engine.saved.enrolled_controller.unwrap_or([0; 6]);
        let bmac = peer_mac.unwrap_or(al);
        pic.say(
            local_row,
            &BackhaulState {
                BackhaulMACAddress: Mac(bmac).to_string().as_str().into(),
                BackhaulALID: Mac(al).to_string().as_str().into(),
                BackhaulMediaType: media.into(),
                BackhaulPHYRate: phy_rate,
            },
        );
        let uplink_dev = if path == BackhaulPath::Wireless { "bsta1" } else { "eth1" };
        let (tx_b, rx_b, tx_p, rx_p, tx_e, rx_e) = read_netdev_stats(uplink_dev);
        pic.say(
            &format!("{local_row}MultiAPDevice.Backhaul.Stats."),
            &BackhaulStats {
                BytesSent: tx_b,
                BytesReceived: rx_b,
                PacketsSent: tx_p,
                PacketsReceived: rx_p,
                ErrorsSent: tx_e,
                ErrorsReceived: rx_e,
                SignalStrength: Number(i64::from(rcpi)),
            },
        );
    }

    // Publish enrolled remote EasyMesh agents as Device.{2+} with BSS, STA, op class, and UnassociatedSTA.
    for (&mac, row) in agent_rows {
        pic.say(row, &objects::NodeId { ID: Mac(mac).to_string().as_str().into() });
        let (agent_maker, agent_model) =
            engine.agent_identities.get(&mac).map(|(m, md)| (m.as_str(), md.as_str())).unwrap_or(("", ""));
        pic.say(
            row,
            &NodeState {
                ControllerOperationMode: ControllerOpMode::SupportedNotEnabled,
                Manufacturer: agent_maker.into(),
                ManufacturerModel: agent_model.into(),
                SerialNumber: "".into(),
                SoftwareVersion: "".into(),
                MeshState: MeshState::Connected,
                JoinState: JoinState::Joined,
            },
        );
        pic.say(&format!("{row}WPS."), &NodeWpsState { Status: WpsStatus::Configured });
        if let Some(info) = engine.agent_backhaul.get(&mac) {
            pic.say(
                row,
                &BackhaulState {
                    BackhaulMACAddress: Mac(info.peer_mac).to_string().as_str().into(),
                    BackhaulALID: Mac(info.peer_mac).to_string().as_str().into(),
                    BackhaulMediaType: info.media_type.as_str().into(),
                    BackhaulPHYRate: info.phy_rate,
                },
            );
            pic.say(
                &format!("{row}MultiAPDevice.Backhaul.Stats."),
                &BackhaulStats {
                    BytesSent: 0,
                    BytesReceived: 0,
                    PacketsSent: 0,
                    PacketsReceived: 0,
                    ErrorsSent: 0,
                    ErrorsReceived: 0,
                    SignalStrength: Number(i64::from(info.rcpi)),
                },
            );
        }
        let remote_bsses: Vec<&RemoteBssInfo> = engine.remote_bss.values().filter(|b| b.al_mac == mac).collect();
        for binfo in remote_bsses {
            let Some(rrow) = remote_radio_rows.get(&(mac, binfo.bssid)).cloned() else { continue };
            pic.say(&rrow, &objects::NodeRadioId { ID: base64(&binfo.bssid).as_str().into() });
            let op_key = (rrow.clone(), binfo.op_class, binfo.channel);
            let op_ts = cached_op_time(&mut engine.op_class_ts, op_key, Time::now());
            pic.say(
                &format!("{rrow}CurrentOperatingClassProfile.1."),
                &CurrentOpClass {
                    Class: Number(i64::from(binfo.op_class)),
                    Channel: Number(i64::from(binfo.channel)),
                    TxPower: Number(20),
                    TransmitPowerLimit: Number(20),
                    TimeStamp: op_ts,
                },
            );
            let mut unassoc_idx = 0usize;
            for ((sta_mac, obs_bssid), obs) in &engine.remote_unassoc {
                if *obs_bssid == binfo.bssid {
                    unassoc_idx += 1;
                    pic.say(
                        &format!("{rrow}UnassociatedSTA.{unassoc_idx}."),
                        &UnassociatedSta {
                            MACAddress: Mac(*sta_mac),
                            SignalStrength: Number(i64::from(obs.candidate.rcpi)),
                            OperatingClass: Number(i64::from(obs.candidate.op_class)),
                            Channel: Number(i64::from(obs.candidate.channel)),
                            MaxSupportedBandwidth: Number(80),
                        },
                    );
                }
            }
            let bss_row = format!("{rrow}BSS.1.");
            pic.say(
                &bss_row,
                &Bss {
                    BSSID: Mac(binfo.bssid),
                    SSID: binfo.ssid.as_str().into(),
                    BackhaulUse: false,
                    FronthaulUse: true,
                },
            );
            let rstas: Vec<(&[u8; 6], &RemoteStaInfo)> =
                engine.remote_stas.iter().filter(|(_, s)| s.al_mac == mac && s.bssid == binfo.bssid).collect();
            for (&sta_mac, sinfo) in rstas {
                let id = identities.get(&sta_mac);
                let sta_key = (sta_mac, binfo.bssid);
                live_sta_keys.insert(sta_key);
                let sta_ts = *engine.sta_ts.entry(sta_key).or_insert_with(Time::now);
                let station = Station {
                    MACAddress: Mac(sta_mac),
                    TimeStamp: sta_ts,
                    SignalStrength: Number(i64::from(sinfo.rcpi)),
                    LastDataDownlinkRate: Some(sinfo.dl_kbps),
                    LastDataUplinkRate: Some(sinfo.ul_kbps),
                    EstMACDataRateDownlink: Some(sinfo.dl_kbps),
                    EstMACDataRateUplink: Some(sinfo.ul_kbps),
                    BytesSent: 0,
                    BytesReceived: 0,
                    PacketsSent: 0,
                    PacketsReceived: 0,
                    ErrorsSent: 0,
                    ErrorsReceived: 0,
                    RetransCount: 0,
                    MeasurementReport: sta_measurement_reports(&engine.beacon_reports, Mac(sta_mac)),
                    IPV4Address: id.map(|i| i.ipv4.as_str()).unwrap_or("").into(),
                    IPV6Address: id.map(|i| i.ipv6.as_str()).unwrap_or("").into(),
                    Hostname: id.map(|i| i.hostname.as_str()).unwrap_or("").into(),
                };
                let sta_row = engine.history.show_station(&mut pic, &bss_row, station);
                active_wifi_hosts.push((
                    Mac(sta_mac),
                    sta_row.trim_end_matches('.').to_string(),
                    format!("{rrow}BSS.1"),
                    id.map(|i| i.layer3.clone()).unwrap_or_default(),
                ));
            }
        }
    }

    // Publish Device.Hosts.Host.{i}. on Controller for wired and wireless clients.
    engine.sta_ts.retain(|k, _| live_sta_keys.contains(k));
    if engine.effective_role == Role::Controller {
        let lan_iface = first_lan_ip_iface(&bus.values);
        let mut excluded_mesh = engine.saved.enrolled_agents.clone();
        for &m in engine.agent_backhaul.keys() {
            excluded_mesh.insert(m);
        }
        let hosts = build_hosts(&active_wifi_hosts, &identities, &lan_iface, &excluded_mesh, &mut engine.host_changed);
        for host in hosts {
            pic.say_in(HOSTS, &host);
        }
    }
    bus.show(pic)
}

fn resolve_bridge_or_port(sys_net: &std::path::Path, name: &str) -> String {
    if let Ok(target) = fs::read_link(sys_net.join(name).join("master"))
        && let Some(br) = target.file_name().and_then(|s| s.to_str())
        && !br.is_empty()
    {
        return br.to_string();
    }
    name.to_string()
}

fn push_unique_port(ports: &mut Vec<(String, u32, [u8; 6])>, name: &str, fallback_mac: Option<[u8; 6]>) {
    if ports.iter().any(|(n, _, _)| n == name) {
        return;
    }
    let ifindex = fs::read_to_string(format!("/sys/class/net/{name}/ifindex"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if ifindex == 0 {
        return;
    }
    let mac = fs::read_to_string(format!("/sys/class/net/{name}/address"))
        .ok()
        .and_then(|s| Mac::parse(s.trim()))
        .map(|m| m.0)
        .filter(|m| *m != [0; 6])
        .or(fallback_mac.filter(|m| *m != [0; 6]))
        .unwrap_or([0; 6]);
    ports.push((name.to_string(), ifindex, mac));
}

fn discover_ports(values: &Values, include_wan: bool) -> Vec<(String, u32, [u8; 6])> {
    let sys_net = std::path::Path::new("/sys/class/net");
    let wan_eth = if include_wan {
        None
    } else {
        row_prefixes(values, "Device.IP.Interface.").into_iter().find_map(|row| {
            let alias = values.get(&format!("{row}Alias"))?;
            if alias == "internet" {
                let ll = values.get(&format!("{row}LowerLayers"))?;
                resolve_ref(values, ll)
            } else {
                None
            }
        })
    };
    let mut bridged_eth = BTreeSet::<String>::new();
    let mut mgmt_bridges = Vec::<String>::new();
    for bridge in row_prefixes(values, "Device.Bridging.Bridge.") {
        for port in row_prefixes(values, &format!("{bridge}Port.")) {
            if values.get(&format!("{port}ManagementPort")).is_some_and(|v| v == "true")
                && let Some(name) = values.get(&format!("{port}Name")).filter(|n| !n.is_empty())
            {
                mgmt_bridges.push(name.clone());
            }
            if let Some(ll) = values.get(&format!("{port}LowerLayers"))
                && let Some(resolved) = resolve_ref(values, ll)
            {
                let norm = resolved.trim_end_matches('.');
                if norm.starts_with("Device.Ethernet.Interface.") {
                    bridged_eth.insert(norm.to_string());
                }
            }
        }
    }
    let mut ports = Vec::new();
    // On Linux, AF_PACKET sockets for a specific EtherType (0x893a) see frames on the
    // master bridge device (after br_handle_frame rewrites skb->dev), not on enslaved ports.
    for row in row_prefixes(values, "Device.Ethernet.Interface.") {
        let norm = row.trim_end_matches('.');
        if let Some(ref wan) = wan_eth
            && wan.trim_end_matches('.') == norm
        {
            continue;
        }
        // Never bind 0x893a on unbridged management interfaces (such as container eth0).
        if !bridged_eth.is_empty() && !bridged_eth.contains(norm) {
            continue;
        }
        let Some(name) = values.get(&format!("{row}Name")).filter(|n| !n.is_empty()) else { continue };
        let mac = values.get(&format!("{row}MACAddress")).and_then(|s| Mac::parse(s)).map(|m| m.0);
        let target = resolve_bridge_or_port(sys_net, name);
        let fallback = if target == *name { mac } else { None };
        push_unique_port(&mut ports, &target, fallback);
    }
    for br in mgmt_bridges {
        push_unique_port(&mut ports, &br, None);
    }
    // Also bind unbridged 4-address WDS backhaul STA / WDS AP links (or their master bridge).
    if let Ok(entries) = fs::read_dir(sys_net) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("bsta") || name.contains(".sta")) {
                continue;
            }
            let target = resolve_bridge_or_port(sys_net, &name);
            push_unique_port(&mut ports, &target, None);
        }
    }
    ports
}

fn local_al_mac(values: &Values, tx: &dyn Transport) -> [u8; 6] {
    let rows = row_prefixes(values, "Device.Ethernet.Interface.");
    for row in &rows {
        let name = values.get(&format!("{row}Name")).map(String::as_str);
        if matches!(name, Some("lo" | "eth0")) {
            continue;
        }
        if let Some(mac) = values.get(&format!("{row}MACAddress")).and_then(|s| Mac::parse(s))
            && mac.0 != [0; 6]
        {
            return mac.0;
        }
    }
    for row in &rows {
        let Some(name) = values.get(&format!("{row}Name")).map(String::as_str) else {
            continue;
        };
        if matches!(name, "lo" | "eth0") {
            continue;
        }
        if let Ok(text) = fs::read_to_string(format!("/sys/class/net/{name}/address"))
            && let Some(mac) = Mac::parse(text.trim())
            && mac.0 != [0; 6]
        {
            return mac.0;
        }
    }
    if rows.is_empty() {
        if let Some(mac) = tx.first_mac()
            && mac != [0; 6]
        {
            return mac;
        }
        if let Ok(text) = fs::read_to_string("/sys/class/net/eth1/address")
            && let Some(mac) = Mac::parse(text.trim())
            && mac.0 != [0; 6]
        {
            return mac.0;
        }
    }
    [0; 6]
}

fn is_wan_up(values: &Values) -> bool {
    row_prefixes(values, "Device.IP.Interface.").into_iter().any(|row| {
        values.get(&format!("{row}Alias")).is_some_and(|a| a == "internet")
            && values.get(&format!("{row}Status")).is_some_and(|s| s == "Up")
    })
}

fn handle_steer_backhaul(
    engine: &mut MeshEngine,
    path: &str,
    args: &Values,
    agent_rows: &BTreeMap<[u8; 6], String>,
    tx: &mut dyn Transport,
    bus: &mut Bus<button::ButtonEvent>,
) -> Result<Picture, String> {
    let Some(target) = args.get("TargetBSS").and_then(|s| Mac::parse(s)) else {
        return Err("missing or invalid TargetBSS".into());
    };
    let dev_prefix = path.strip_suffix("MultiAPDevice.Backhaul.SteerWiFiBackhaul()").unwrap_or("");
    let Some((&agent_mac, _)) = agent_rows.iter().find(|(_, row)| row.as_str() == dev_prefix) else {
        return Err("unknown mesh agent".into());
    };
    let channel = args.get("Channel").and_then(|s| s.parse::<u8>().ok()).unwrap_or(36);
    let mid = engine.next_mid();
    let msg = cmdu::Cmdu::new(
        MSG_BACKHAUL_STEERING_REQUEST,
        mid,
        false,
        vec![
            Tlv::BackhaulSteeringRequest { sta_mac: agent_mac, target_bssid: target.0, op_class: 115, channel }
                .encode(),
        ],
    );
    for frame in msg.encode_frames(engine.al_mac, agent_mac, MAX_ETH_MTU) {
        tx.send_all(&frame);
    }
    let evt_path = format!("{dev_prefix}BackhaulChange!");
    let _ = bus.event(
        &evt_path,
        &BackhaulChanged {
            MACAddress: Mac(agent_mac),
            TargetBSSID: target.to_string().as_str().into(),
            ResultCode: "Success".into(),
            ReasonCode: "Associated".into(),
        },
    );
    let mut pic = Picture::default();
    pic.say("", &CommandStatus { Status: "Success".into() });
    Ok(pic)
}

fn wifi_ap_cmd(ap_row: &str, name: &str) -> String {
    let n = ap_row.strip_prefix("Device.WiFi.AccessPoint.").unwrap_or(ap_row);
    let n = if n.ends_with('.') { n.to_string() } else { format!("{n}.") };
    format!("wifi.AccessPoint.{n}{name}")
}

fn endpoint_ssid_row(values: &Values) -> Option<String> {
    values.get("Device.WiFi.EndPoint.1.SSIDReference").and_then(|r| resolve_ref(values, r))
}

fn read_traffic_policy(values: &Values, local_row: &str) -> (u16, u8, Vec<(String, u16)>) {
    let dev_row = if local_row.is_empty() { "Device.WiFi.DataElements.Network.Device.1." } else { local_row };
    let mut primary_vid = 0u16;
    let mut default_pcp = 0u8;
    for (_, cfg) in Default8021Q::inside(values, dev_row) {
        if cfg.Enable && cfg.PrimaryVID.0 > 0 {
            primary_vid = cfg.PrimaryVID.0 as u16;
            default_pcp = cfg.DefaultPCP.0 as u8;
            break;
        }
    }
    let mut mappings = Vec::new();
    for (_, m) in SsidToVid::inside(values, dev_row) {
        let vid = m.VID.0 as u16;
        if !m.SSID.is_empty() && (1..=4094).contains(&vid) {
            mappings.push((m.SSID.0, vid));
        }
    }
    (primary_vid, default_pcp, mappings)
}

fn handle_set_traffic_separation(
    local_row: &str,
    args: &Values,
    bus: &mut Bus<button::ButtonEvent>,
    mut commit_id: u64,
) -> (Result<Picture, String>, u64) {
    let dev_row = if local_row.is_empty() { "Device.WiFi.DataElements.Network.Device.1." } else { local_row };
    let enable = args.get("Enable").is_some_and(|v| v == "true");
    let mut ops = Vec::new();
    for (row, _) in Default8021Q::inside(&bus.values, dev_row) {
        ops.push(Op::Set { path: format!("{row}Enable"), value: enable.to_string() });
    }
    if enable {
        let mut idx = 1usize;
        loop {
            let ssid_key = format!("SSIDtoVIDMapping.{idx}.SSID");
            let vid_key = format!("SSIDtoVIDMapping.{idx}.VID");
            let Some(ssid) = args.get(&ssid_key) else { break };
            let Some(vid) = args.get(&vid_key).and_then(|v| v.parse::<u16>().ok()) else { break };
            let existing =
                SsidToVid::inside(&bus.values, dev_row).into_iter().find(|(_, m)| m.SSID.0 == *ssid).map(|(r, _)| r);
            if let Some(row) = existing {
                ops.push(Op::Set { path: format!("{row}VID"), value: vid.to_string() });
            } else {
                let target = format!("{dev_row}SSIDtoVIDMapping.{idx}.");
                ops.push(Op::Set { path: format!("{target}SSID"), value: ssid.clone() });
                ops.push(Op::Set { path: format!("{target}VID"), value: vid.to_string() });
            }
            idx += 1;
        }
    }
    if !ops.is_empty() {
        if let Err(e) = bus.commit_local(commit_id, ops) {
            return (Err(e.to_string()), commit_id);
        }
        commit_id += 1;
    }
    let mut pic = Picture::default();
    pic.say("", &CommandStatus { Status: "Success".into() });
    (Ok(pic), commit_id)
}

fn handle_set_ssid(
    args: &Values,
    bus: &mut Bus<button::ButtonEvent>,
    mut commit_id: u64,
) -> (Result<Picture, String>, u64) {
    let Some(ssid) = args.get("SSID").filter(|s| !s.is_empty()) else {
        return (Err("missing SSID".into()), commit_id);
    };
    let existing = NetworkSsid::all(&bus.values).into_iter().find(|(_, e)| e.SSID.0 == *ssid).map(|(r, _)| r);
    let action = args.get("AddRemoveChange").map(String::as_str).unwrap_or("Change");
    let mut ops = Vec::new();
    if action.eq_ignore_ascii_case("Remove") {
        if let Some(row) = existing {
            ops.push(Op::Set { path: format!("{row}Enable"), value: "false".into() });
        }
    } else if let Some(row) = existing {
        if let Some(en) = args.get("Enable") {
            ops.push(Op::Set { path: format!("{row}Enable"), value: en.clone() });
        }
        if let Some(adv) = args.get("AdvertisementEnabled") {
            ops.push(Op::Set { path: format!("{row}AdvertisementEnabled"), value: adv.clone() });
        }
        if let Some(ht) = args.get("HaulType").filter(|s| !s.is_empty()) {
            ops.push(Op::Set { path: format!("{row}HaulType"), value: ht.clone() });
        }
        if let Some(band) = args.get("Band").filter(|s| !s.is_empty()) {
            ops.push(Op::Set { path: format!("{row}Band"), value: band.clone() });
        }
    } else {
        let next = NetworkSsid::all(&bus.values).len() + 1;
        let row = format!("{NETWORK_SSIDS}{next}.");
        ops.push(Op::Set { path: format!("{row}Alias"), value: ssid.clone() });
        ops.push(Op::Set { path: format!("{row}SSID"), value: ssid.clone() });
        if let Some(en) = args.get("Enable") {
            ops.push(Op::Set { path: format!("{row}Enable"), value: en.clone() });
        }
        if let Some(ht) = args.get("HaulType").filter(|s| !s.is_empty()) {
            ops.push(Op::Set { path: format!("{row}HaulType"), value: ht.clone() });
        }
    }
    if let Some(pass) = args.get("PassPhrase").filter(|p| !p.is_empty()) {
        for ap in row_prefixes(&bus.values, "Device.WiFi.AccessPoint.") {
            if let Some(sref) = bus.values.get(&format!("{ap}SSIDReference"))
                && let Some(srow) = resolve_ref(&bus.values, sref)
                && bus.values.get(&format!("{srow}SSID")).is_some_and(|s| s == ssid)
            {
                ops.push(Op::Set { path: format!("{ap}Security.SAEPassphrase"), value: pass.clone() });
            }
        }
    }
    if !ops.is_empty() {
        if let Err(e) = bus.commit_local(commit_id, ops) {
            return (Err(e.to_string()), commit_id);
        }
        commit_id += 1;
    }
    let mut pic = Picture::default();
    pic.say("", &CommandStatus { Status: "Success".into() });
    (Ok(pic), commit_id)
}

fn handle_client_steer(
    engine: &mut MeshEngine,
    path: &str,
    args: &Values,
    tx: &mut dyn Transport,
    bus: &mut Bus<button::ButtonEvent>,
) -> Result<Picture, String> {
    let Some(target) = args.get("TargetBSSID").and_then(|s| Mac::parse(s)) else {
        return Err("missing or invalid TargetBSSID".into());
    };
    let sta_row = path.strip_suffix("ClientSteer()").unwrap_or("");
    let Some(sta_mac) = bus.values.get(&format!("{sta_row}MACAddress")).and_then(|s| Mac::parse(s)).map(|m| m.0) else {
        return Err("unknown STA".into());
    };
    let imminent = args.get("BTMDisassociationImminent").is_some_and(|s| s == "true");
    let timer = args.get("BTMDisassociationTimer").and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let op_class = args.get("TargetBSSOperatingClass").and_then(|s| s.parse::<u8>().ok()).unwrap_or(115);
    let channel = args.get("TargetBSSChannel").and_then(|s| s.parse::<u8>().ok()).unwrap_or(36);
    if let Some(ap_row) = find_ap_for_sta(&bus.values, sta_mac) {
        let mut wargs = Values::new();
        wargs.insert("MACAddress".into(), Mac(sta_mac).to_string());
        wargs.insert("TargetBSSID".into(), target.to_string());
        wargs.insert("OperatingClass".into(), op_class.to_string());
        wargs.insert("Channel".into(), channel.to_string());
        wargs.insert("DisassocImminent".into(), imminent.to_string());
        wargs.insert("DisassocTimer".into(), timer.to_string());
        wargs.insert("PhyType".into(), target_phy_type_for_bssid(&bus.values, target.0, op_class).to_string());
        let id = engine.next_cmd_id();
        let _ = bus.run(id, wifi_ap_cmd(&ap_row, "Steer()"), wargs);
    } else if let Some(rs) = engine.remote_stas.get(&sta_mac) {
        let (from_al, from_bssid) = (rs.al_mac, rs.bssid);
        let mid = engine.next_mid();
        let msg = cmdu::Cmdu::new(
            MSG_CLIENT_STEERING_REQUEST,
            mid,
            false,
            vec![
                Tlv::SteeringRequest {
                    bssid: from_bssid,
                    mandate: imminent,
                    disassoc_imminent: imminent,
                    abridged: true,
                    window_sec: 10,
                    disassoc_timer: timer,
                    sta_macs: vec![sta_mac],
                    targets: vec![SteerTargetBss { bssid: target.0, op_class, channel }],
                }
                .encode(),
            ],
        );
        for frame in msg.encode_frames(engine.al_mac, from_al, MAX_ETH_MTU) {
            tx.send_all(&frame);
        }
    } else {
        return Err("STA is not associated".into());
    }
    let mut pic = Picture::default();
    pic.say("", &CommandStatus { Status: "Success".into() });
    Ok(pic)
}

fn reconcile_sta_blocks(engine: &mut MeshEngine, tx: &mut dyn Transport, bus: &mut Bus<button::ButtonEvent>) {
    let mut desired = Vec::<(Mac, Mac)>::new();
    for (_, entry) in StaBlock::inside(&bus.values, NETWORK) {
        if entry.BlockedSTA == Mac([0; 6]) {
            continue;
        }
        if entry.BSSID.0.is_empty() {
            for ap in row_prefixes(&bus.values, "Device.WiFi.AccessPoint.") {
                if let Some(sref) = bus.values.get(&format!("{ap}SSIDReference"))
                    && let Some(srow) = resolve_ref(&bus.values, sref)
                    && let Some(bssid) = bus.values.get(&format!("{srow}BSSID")).and_then(|s| Mac::parse(s))
                {
                    desired.push((entry.BlockedSTA, bssid));
                }
            }
            for &bssid in engine.remote_bss.keys() {
                desired.push((entry.BlockedSTA, Mac(bssid)));
            }
        } else {
            for bssid in entry.BSSID.0 {
                desired.push((entry.BlockedSTA, bssid));
            }
        }
    }
    desired.sort();
    desired.dedup();
    if desired == engine.applied_sta_blocks {
        return;
    }
    let send_block = |engine: &mut MeshEngine,
                      sta: Mac,
                      bssid: Mac,
                      block: bool,
                      tx: &mut dyn Transport,
                      bus: &mut Bus<button::ButtonEvent>| {
        if let Some(ap_row) = find_ap_for_bssid(&bus.values, bssid.0) {
            let mut args = Values::new();
            args.insert("MACAddress".into(), sta.to_string());
            args.insert("Block".into(), block.to_string());
            let id = engine.next_cmd_id();
            let _ = bus.run(id, wifi_ap_cmd(&ap_row, "AssocControl()"), args);
        } else if let Some(rb) = engine.remote_bss.get(&bssid.0) {
            let from_al = rb.al_mac;
            let mid = engine.next_mid();
            let msg = cmdu::Cmdu::new(
                MSG_CLIENT_ASSOC_CONTROL_REQUEST,
                mid,
                false,
                vec![
                    Tlv::ClientAssocControlRequest { bssid: bssid.0, block, validity_sec: 0, sta_macs: vec![sta.0] }
                        .encode(),
                ],
            );
            for frame in msg.encode_frames(engine.al_mac, from_al, MAX_ETH_MTU) {
                tx.send_all(&frame);
            }
        }
    };
    let old = std::mem::take(&mut engine.applied_sta_blocks);
    for &(sta, bssid) in &old {
        if !desired.contains(&(sta, bssid)) {
            send_block(engine, sta, bssid, false, tx, bus);
        }
    }
    for &(sta, bssid) in &desired {
        if !old.contains(&(sta, bssid)) {
            send_block(engine, sta, bssid, true, tx, bus);
        }
    }
    engine.applied_sta_blocks = desired;
}

fn sta_measurement_reports(reports: &[(Mac, Vec<String>)], mac: Mac) -> List<dot1os_sdk::Text<64>, 8> {
    let mut out = Vec::new();
    if let Some((_, raw)) = reports.iter().find(|(m, _)| *m == mac) {
        for r in raw.iter().take(8) {
            let end = r.floor_char_boundary(64.min(r.len()));
            out.push(r[..end].into());
        }
    }
    List(out)
}

fn ssid_haul_type(values: &Values, ap_row: &str, ssid_row: &str) -> u8 {
    let ap_alias = values.get(&format!("{ap_row}Alias")).map(String::as_str).unwrap_or("");
    let ssid_alias = values.get(&format!("{ssid_row}Alias")).map(String::as_str).unwrap_or("");
    let ssid_val = values.get(&format!("{ssid_row}SSID")).map(String::as_str).unwrap_or("");
    let entries = NetworkSsid::all(values);
    let matched = entries
        .iter()
        .find(|(_, e)| {
            !e.Alias.is_empty() && ((!ap_alias.is_empty() && e.Alias.0 == ap_alias) || e.Alias.0 == ssid_alias)
        })
        .or_else(|| {
            (!ssid_val.is_empty() && ssid_val != "unconfigured" && ssid_val != "placeholder-bh")
                .then(|| entries.iter().find(|(_, e)| e.SSID.0 == ssid_val))
                .flatten()
        });
    let Some((_, entry)) = matched else { return 0 };
    let bh = entry.HaulType.0.iter().any(|h| h.eq_ignore_ascii_case("Backhaul"));
    let fh = entry.HaulType.0.iter().any(|h| h.eq_ignore_ascii_case("Fronthaul"));
    match (bh, fh) {
        (true, true) => 3,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 0,
    }
}

fn build_vlan_separation_ops(values: &Values, primary_vlan: u16, ssid_vlans: &[(String, u16)]) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut seen_vids = BTreeSet::new();
    if primary_vlan > 0 {
        seen_vids.insert(primary_vlan);
    }
    for &(_, vid) in ssid_vlans {
        if vid > 0 {
            seen_vids.insert(vid);
        }
    }
    for vid in seen_vids {
        let existing = row_prefixes(values, "Device.Bridging.Bridge.1.VLAN.")
            .into_iter()
            .find(|r| values.get(&format!("{r}VLANID")).and_then(|s| s.parse::<u16>().ok()) == Some(vid));
        if let Some(row) = existing {
            if values.get(&format!("{row}Enable")).map(String::as_str) != Some("true") {
                ops.push(Op::Set { path: format!("{row}Enable"), value: "true".into() });
            }
        } else {
            let mut row_vals = BTreeMap::new();
            row_vals.insert("Enable".into(), "true".into());
            row_vals.insert("VLANID".into(), vid.to_string());
            ops.push(Op::Add { table: "Device.Bridging.Bridge.1.VLAN.".into(), number: None, values: row_vals });
        }
    }
    if primary_vlan > 0 {
        for prow in row_prefixes(values, "Device.Bridging.Bridge.1.Port.") {
            if values.get(&format!("{prow}Alias")).is_some_and(|a| a == "uplink")
                && values.get(&format!("{prow}PVID")).and_then(|s| s.parse::<u16>().ok()) != Some(primary_vlan)
            {
                ops.push(Op::Set { path: format!("{prow}PVID"), value: primary_vlan.to_string() });
            }
        }
    }
    ops
}

fn resolve_ref(values: &Values, reference: &str) -> Option<String> {
    let trimmed = reference.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    if let Some((prefix, rest)) = trimmed.split_once(".[")
        && let Some(expr) = rest.strip_suffix(']')
        && let Some((field, val_raw)) = expr.split_once("==")
        && let Some(val) = val_raw.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
    {
        let table = format!("{prefix}.");
        return row_prefixes(values, &table)
            .into_iter()
            .find(|row| values.get(&format!("{row}{field}")).is_some_and(|v| v == val));
    }
    Some(format!("{trimmed}."))
}

fn cached_op_time(cache: &mut BTreeMap<(String, u8, u8), Time>, key: (String, u8, u8), now: Time) -> Time {
    let entry = cache.entry(key).or_insert(now);
    if entry.0.is_none() && now.0.is_some() {
        *entry = now;
    }
    *entry
}

fn apply_operating_channel(engine: &mut MeshEngine, agent: [u8; 6], ruid: [u8; 6], classes: &[(u8, u8)], now: Instant) {
    let Some(&(op_class, channel)) = classes.first() else { return };
    engine.remote_radio_channels.insert((agent, ruid), (op_class, channel));
    for info in engine.remote_bss.values_mut().filter(|b| b.al_mac == agent) {
        if info.bssid == ruid || info.bssid[1..] == ruid[1..] {
            info.op_class = op_class;
            info.channel = channel;
            info.updated = now;
        }
    }
}

type RemoteRadioChannels = BTreeMap<([u8; 6], [u8; 6]), (u8, u8)>;

fn lookup_remote_radio_channel(channels: &RemoteRadioChannels, agent: [u8; 6], bssid: [u8; 6]) -> (u8, u8) {
    channels
        .get(&(agent, bssid))
        .copied()
        .or_else(|| channels.iter().find(|((a, r), _)| *a == agent && r[1..] == bssid[1..]).map(|(_, v)| *v))
        .unwrap_or((115, 36))
}

fn primary_bridge(values: &Values) -> Option<(String, String, String)> {
    for bridge_row in row_prefixes(values, "Device.Bridging.Bridge.") {
        if values.get(&format!("{bridge_row}Enable")).is_some_and(|e| e == "false") {
            continue;
        }
        for port_row in row_prefixes(values, &format!("{bridge_row}Port.")) {
            if values.get(&format!("{port_row}ManagementPort")).is_some_and(|v| v == "true") {
                let br = format!("br{}", row_index(&bridge_row));
                return Some((bridge_row, port_row, br));
            }
        }
    }
    None
}

fn row_index(row: &str) -> &str {
    row.trim_end_matches('.').rsplit('.').next().unwrap_or("")
}

fn active_wan_eth(values: &Values) -> Option<String> {
    row_prefixes(values, "Device.IP.Interface.").into_iter().find_map(|row| {
        if values.get(&format!("{row}Alias")).is_some_and(|a| a == "internet")
            && values.get(&format!("{row}Enable")).is_none_or(|e| e != "false")
        {
            let ll = values.get(&format!("{row}LowerLayers"))?;
            resolve_ref(values, ll)
        } else {
            None
        }
    })
}

fn build_agent_network_ops(values: &Values) -> Vec<Op> {
    let Some((bridge_row, mgmt_port, _)) = primary_bridge(values) else {
        return Vec::new();
    };
    let Some(bridge_ip_row) = row_prefixes(values, "Device.IP.Interface.").into_iter().find(|row| {
        values
            .get(&format!("{row}LowerLayers"))
            .and_then(|ll| resolve_ref(values, ll))
            .is_some_and(|resolved| resolved == mgmt_port)
    }) else {
        return Vec::new();
    };
    let mut ops = Vec::new();

    for ip_row in row_prefixes(values, "Device.IP.Interface.") {
        if ip_row != bridge_ip_row && values.get(&format!("{ip_row}Enable")).is_none_or(|e| e != "false") {
            ops.push(Op::Set { path: format!("{ip_row}Enable"), value: "false".into() });
        }
    }
    for addr_row in row_prefixes(values, &format!("{bridge_ip_row}IPv4Address.")) {
        if values.get(&format!("{addr_row}Enable")).is_none_or(|e| e != "false") {
            ops.push(Op::Set { path: format!("{addr_row}Enable"), value: "false".into() });
        }
    }
    let bridge_ip_target = bridge_ip_row.trim_end_matches('.');
    if let Some(dhcp_row) = row_prefixes(values, "Device.DHCPv4.Client.").into_iter().next() {
        let iface_matches = values
            .get(&format!("{dhcp_row}Interface"))
            .and_then(|r| resolve_ref(values, r))
            .is_some_and(|r| r == bridge_ip_row);
        if !iface_matches {
            ops.push(Op::Set { path: format!("{dhcp_row}Interface"), value: bridge_ip_target.into() });
        }
        if values.get(&format!("{dhcp_row}Enable")).map(String::as_str) != Some("true") {
            ops.push(Op::Set { path: format!("{dhcp_row}Enable"), value: "true".into() });
        }
    }
    for dhcp6_row in row_prefixes(values, "Device.DHCPv6.Client.") {
        let iface_matches = values
            .get(&format!("{dhcp6_row}Interface"))
            .and_then(|r| resolve_ref(values, r))
            .is_some_and(|r| r == bridge_ip_row);
        if !iface_matches && values.get(&format!("{dhcp6_row}Enable")).is_none_or(|e| e != "false") {
            ops.push(Op::Set { path: format!("{dhcp6_row}Enable"), value: "false".into() });
        }
    }

    let pvid = values.get(&format!("{mgmt_port}PVID")).filter(|s| !s.is_empty()).map(String::as_str).unwrap_or("1");
    let vlan_row = row_prefixes(values, &format!("{bridge_row}VLAN."))
        .into_iter()
        .find(|vr| values.get(&format!("{vr}VLANID")).is_some_and(|v| v == pvid));
    let ports_table = format!("{bridge_row}Port.");
    let existing_ports: Vec<String> = row_prefixes(values, &ports_table);
    let mut bridged_eth = BTreeSet::new();
    let mut port_aliases = BTreeSet::new();
    for prow in &existing_ports {
        if let Some(alias) = values.get(&format!("{prow}Alias")) {
            port_aliases.insert(alias.clone());
        }
        if let Some(ll) = values.get(&format!("{prow}LowerLayers"))
            && let Some(resolved) = resolve_ref(values, ll)
        {
            bridged_eth.insert(resolved);
        }
    }
    let vlan_ports_table = format!("{bridge_row}VLANPort.");
    for eth_row in row_prefixes(values, "Device.Ethernet.Interface.") {
        let name = values.get(&format!("{eth_row}Name")).map(String::as_str).unwrap_or("");
        if name.is_empty() || name == "lo" || name == "eth0" {
            continue;
        }
        let idx = row_index(&eth_row);
        let port_alias = format!("agent-eth{idx}");
        if bridged_eth.contains(&eth_row) || port_aliases.contains(&port_alias) {
            continue;
        }
        let mut pvals = BTreeMap::new();
        pvals.insert("Alias".into(), port_alias.clone());
        pvals.insert("Enable".into(), "true".into());
        pvals.insert("LowerLayers".into(), eth_row.trim_end_matches('.').into());
        pvals.insert("PVID".into(), pvid.into());
        ops.push(Op::Add { table: ports_table.clone(), number: None, values: pvals });
        if let Some(ref vr) = vlan_row {
            let vp_alias = format!("agent-eth{idx}-vlan");
            let mut vpvals = BTreeMap::new();
            vpvals.insert("Alias".into(), vp_alias);
            vpvals.insert("Enable".into(), "true".into());
            vpvals.insert("VLAN".into(), vr.trim_end_matches('.').into());
            vpvals.insert("Port".into(), format!("{ports_table}[Alias==\"{port_alias}\"]"));
            vpvals.insert("Untagged".into(), "true".into());
            ops.push(Op::Add { table: vlan_ports_table.clone(), number: None, values: vpvals });
        }
    }
    ops
}

fn read_bridge_fdb_ports_for_mac(sys_net: &std::path::Path, bridge: &str, target_mac: [u8; 6]) -> Vec<u16> {
    let Ok(data) = fs::read(sys_net.join(bridge).join("brforward")) else {
        return Vec::new();
    };
    let mut ports = Vec::new();
    for chunk in data.as_chunks::<16>().0 {
        if chunk[7] == 0 && chunk[..6] == target_mac {
            let port_no = u16::from(chunk[6]) | (u16::from(chunk[12]) << 8);
            if !ports.contains(&port_no) {
                ports.push(port_no);
            }
        }
    }
    ports
}

fn read_brport_no(sys_net: &std::path::Path, dev: &str) -> Option<u16> {
    let text = fs::read_to_string(sys_net.join(dev).join("brport/port_no")).ok()?;
    let trimmed = text.trim();
    let hex = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")).unwrap_or(trimmed);
    u16::from_str_radix(hex, 16).ok()
}

fn up_bridged_eth_devs(values: &Values) -> (Option<String>, Vec<String>) {
    let Some((bridge_row, mgmt_port, fallback_br)) = primary_bridge(values) else {
        return (None, Vec::new());
    };
    let br_name = values.get(&format!("{mgmt_port}Name")).filter(|n| !n.is_empty()).cloned().unwrap_or(fallback_br);
    let wan_eth = active_wan_eth(values);
    let mut devs = Vec::new();
    for port in row_prefixes(values, &format!("{bridge_row}Port.")) {
        if values.get(&format!("{port}ManagementPort")).is_some_and(|v| v == "true")
            || values.get(&format!("{port}Enable")).is_some_and(|v| v == "false")
        {
            continue;
        }
        if let Some(ll) = values.get(&format!("{port}LowerLayers"))
            && let Some(resolved) = resolve_ref(values, ll)
            && resolved.starts_with("Device.Ethernet.Interface.")
            && wan_eth.as_deref() != Some(resolved.as_str())
            && values.get(&format!("{resolved}Status")).is_some_and(|s| s == "Up")
            && let Some(name) = values.get(&format!("{resolved}Name")).filter(|n| !n.is_empty())
        {
            devs.push(name.clone());
        }
    }
    (Some(br_name), devs)
}

fn controller_seen_on_eth(
    sys_net: &std::path::Path,
    bridge: &str,
    up_eth_devs: &[String],
    controller_al: [u8; 6],
) -> Option<bool> {
    if !sys_net.join(bridge).join("brforward").exists() {
        return None;
    }
    if up_eth_devs.is_empty() {
        return Some(false);
    }
    let fdb_ports = read_bridge_fdb_ports_for_mac(sys_net, bridge, controller_al);
    if fdb_ports.is_empty() {
        return Some(false);
    }
    Some(up_eth_devs.iter().any(|dev| read_brport_no(sys_net, dev).is_some_and(|p| fdb_ports.contains(&p))))
}

fn probe_eth_uplinks(sys_net: &std::path::Path, up_eth_devs: &[String], frame: &[u8], tx: &dyn Transport) {
    let mut sent = false;
    for dev in up_eth_devs {
        if let Ok(text) = fs::read_to_string(sys_net.join(dev).join("ifindex"))
            && let Ok(idx) = text.trim().parse::<u32>()
            && idx != 0
        {
            tx.send_on(idx, frame);
            sent = true;
        }
    }
    if !sent {
        tx.send_all(frame);
    }
}

fn is_uplink_eth_up(values: &Values) -> bool {
    let wan_eth = active_wan_eth(values);
    let mut bridged_eth = Vec::new();
    for bridge in row_prefixes(values, "Device.Bridging.Bridge.") {
        for port in row_prefixes(values, &format!("{bridge}Port.")) {
            if values.get(&format!("{port}ManagementPort")).is_some_and(|v| v == "true")
                || values.get(&format!("{port}Enable")).is_some_and(|v| v == "false")
            {
                continue;
            }
            if let Some(ll) = values.get(&format!("{port}LowerLayers"))
                && let Some(resolved) = resolve_ref(values, ll)
                && resolved.starts_with("Device.Ethernet.Interface.")
                && wan_eth.as_deref() != Some(resolved.as_str())
            {
                bridged_eth.push(resolved);
            }
        }
    }
    if !bridged_eth.is_empty() {
        return bridged_eth.iter().any(|row| values.get(&format!("{row}Status")).is_some_and(|s| s == "Up"));
    }
    row_prefixes(values, "Device.Ethernet.Interface.").into_iter().any(|row| {
        wan_eth.as_deref() != Some(row.as_str()) && values.get(&format!("{row}Status")).is_some_and(|s| s == "Up")
    })
}

fn read_agent_uplink_metrics(values: &Values, path: BackhaulPath) -> (u8, u32, Option<[u8; 6]>) {
    match path {
        BackhaulPath::Ethernet => (255, 1000, None),
        BackhaulPath::Down => (255, 0, None),
        BackhaulPath::Wireless => {
            let bssid = endpoint_ssid_row(values)
                .and_then(|srow| values.get(&format!("{srow}BSSID")))
                .and_then(|s| Mac::parse(s))
                .map(|m| m.0);
            let dbm = values.get("Device.WiFi.EndPoint.1.Stats.SignalStrength").and_then(|s| s.parse::<i32>().ok());
            let rcpi = dbm_to_rcpi(dbm);
            let rate_kbps = values
                .get("Device.WiFi.EndPoint.1.Stats.LastDataDownlinkRate")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            (rcpi, rate_kbps / 1000, bssid)
        }
    }
}

fn read_netdev_stats(dev: &str) -> (u64, u64, u64, u64, u32, u32) {
    let read_u64 = |name: &str| {
        fs::read_to_string(format!("/sys/class/net/{dev}/statistics/{name}"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    (
        read_u64("tx_bytes"),
        read_u64("rx_bytes"),
        read_u64("tx_packets"),
        read_u64("rx_packets"),
        read_u64("tx_errors") as u32,
        read_u64("rx_errors") as u32,
    )
}

fn read_ssid_multi_ap(values: &Values, ssid_row: &str) -> u8 {
    let target = format!("{}.", ssid_row.trim_end_matches('.'));
    row_prefixes(values, "Device.WiFi.AccessPoint.")
        .into_iter()
        .find(|ap| {
            values.get(&format!("{ap}SSIDReference")).and_then(|r| resolve_ref(values, r)).is_some_and(|r| r == target)
        })
        .map(|ap| ssid_haul_type(values, &ap, &target))
        .unwrap_or(0)
}

fn read_identity(values: &Values) -> (String, String, String) {
    (
        values.get("Device.DeviceInfo.Manufacturer").cloned().unwrap_or_else(|| "ispx".into()),
        values.get("Device.DeviceInfo.ModelName").cloned().unwrap_or_else(|| "dot1os".into()),
        values.get("Device.DeviceInfo.SerialNumber").cloned().unwrap_or_default(),
    )
}

fn read_radio_places(values: &Values) -> Vec<(String, Band)> {
    let mut out = Vec::new();
    for row in row_prefixes(values, "Device.WiFi.Radio.") {
        let Some(place) = values.get(&format!("{row}Alias")).filter(|p| !p.is_empty()) else { continue };
        let band_name = values.get(&format!("{row}OperatingFrequencyBand")).map(String::as_str).unwrap_or("");
        if let Some(band) = Band::from_name(band_name) {
            out.push((place.clone(), band));
        }
    }
    out
}

fn read_radios(values: &Values) -> Vec<RadioInfo> {
    let mut out = Vec::new();
    for row in row_prefixes(values, "Device.WiFi.Radio.") {
        let band_name = values.get(&format!("{row}OperatingFrequencyBand")).map(String::as_str).unwrap_or("");
        let Some(band) = Band::from_name(band_name) else { continue };
        let ruid = row_prefixes(values, "Device.WiFi.SSID.")
            .into_iter()
            .find(|s| {
                values.get(&format!("{s}LowerLayers")).and_then(|l| resolve_ref(values, l)).is_some_and(|l| l == row)
            })
            .and_then(|s| values.get(&format!("{s}BSSID")).and_then(|m| Mac::parse(m)))
            .map(|m| m.0)
            .unwrap_or([0x02, 0xd1, 0x05, 0xaa, 0x00, out.len() as u8 + 1]);
        out.push(RadioInfo { ruid, band });
    }
    out
}

fn sync_controller_backhaul_ops(values: &Values, bh_ssid: &str, bh_pass: &str) -> Vec<Op> {
    let aps = row_prefixes(values, "Device.WiFi.AccessPoint.");
    let multi_ap = |ap: &str| {
        values
            .get(&format!("{ap}SSIDReference"))
            .and_then(|r| resolve_ref(values, r))
            .map(|srow| ssid_haul_type(values, ap, &srow))
            .unwrap_or(0)
    };
    let target = aps.iter().find(|ap| multi_ap(ap) == 1).or_else(|| aps.iter().find(|ap| multi_ap(ap) == 3));
    let Some(ap) = target else { return Vec::new() };
    let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference")) else { return Vec::new() };
    let Some(ssid_row) = resolve_ref(values, ssid_ref) else { return Vec::new() };
    let mut ops = Vec::new();
    let is_dedicated = multi_ap(ap) == 1;
    if is_dedicated {
        if values.get(&format!("{ssid_row}Enable")).map(String::as_str) != Some("true") {
            ops.push(Op::Set { path: format!("{ssid_row}Enable"), value: "true".into() });
        }
        if values.get(&format!("{ap}Enable")).map(String::as_str) != Some("true") {
            ops.push(Op::Set { path: format!("{ap}Enable"), value: "true".into() });
        }
    }
    if values.get(&format!("{ssid_row}SSID")).map(String::as_str) != Some(bh_ssid) {
        ops.push(Op::Set { path: format!("{ssid_row}SSID"), value: bh_ssid.into() });
    }
    let ap_alias = values.get(&format!("{ap}Alias")).map(String::as_str).unwrap_or("");
    let ssid_alias = values.get(&format!("{ssid_row}Alias")).map(String::as_str).unwrap_or("");
    for (nrow, entry) in NetworkSsid::all(values) {
        if !entry.Alias.is_empty()
            && ((!ap_alias.is_empty() && entry.Alias.0 == ap_alias) || entry.Alias.0 == ssid_alias)
            && entry.SSID.0 != bh_ssid
        {
            ops.push(Op::Set { path: format!("{nrow}SSID"), value: bh_ssid.into() });
        }
    }
    if values.get(&format!("{ap}Security.ModeEnabled")).map(String::as_str) != Some("WPA3-Personal") {
        ops.push(Op::Set { path: format!("{ap}Security.ModeEnabled"), value: "WPA3-Personal".into() });
    }
    if values.get(&format!("{ap}Security.SAEPassphrase")).map(String::as_str) != Some(bh_pass) {
        ops.push(Op::Set { path: format!("{ap}Security.SAEPassphrase"), value: bh_pass.into() });
    }
    ops
}

fn read_bss_profiles(values: &Values) -> Vec<BssProfile> {
    let mut out = Vec::new();
    for ap in row_prefixes(values, "Device.WiFi.AccessPoint.") {
        if values.get(&format!("{ap}Enable")).is_some_and(|e| e == "false") {
            continue;
        }
        let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference")) else { continue };
        let Some(ssid_row) = resolve_ref(values, ssid_ref) else { continue };
        if ssid_haul_type(values, &ap, &ssid_row) == 1 {
            continue;
        }
        let Some(ssid) = values.get(&format!("{ssid_row}SSID")).filter(|s| !s.is_empty()) else { continue };
        let Some(radio_ref) = values.get(&format!("{ssid_row}LowerLayers")) else { continue };
        let Some(radio_row) = resolve_ref(values, radio_ref) else { continue };
        let band_name = values.get(&format!("{radio_row}OperatingFrequencyBand")).map(String::as_str).unwrap_or("");
        let Some(band) = Band::from_name(band_name) else { continue };
        let mode = values.get(&format!("{ap}Security.ModeEnabled")).map(String::as_str).unwrap_or("");
        let (auth, pass) = match mode {
            "WPA3-Personal" => {
                (AuthMode::Wpa3, values.get(&format!("{ap}Security.SAEPassphrase")).cloned().unwrap_or_default())
            }
            "WPA2-Personal" => {
                (AuthMode::Wpa2, values.get(&format!("{ap}Security.KeyPassphrase")).cloned().unwrap_or_default())
            }
            _ => (
                AuthMode::Transition,
                values
                    .get(&format!("{ap}Security.SAEPassphrase"))
                    .filter(|s| !s.is_empty())
                    .or_else(|| values.get(&format!("{ap}Security.KeyPassphrase")))
                    .cloned()
                    .unwrap_or_default(),
            ),
        };
        if !pass.is_empty() {
            out.push(BssProfile { band, ssid: ssid.clone(), auth, passphrase: pass, map_ext: MAP_EXT_FRONTHAUL_BSS });
        }
    }
    out
}

fn build_agent_backhaul_ops(values: &Values, profiles: &[BssProfile]) -> Vec<Op> {
    if !values.contains_key("Device.WiFi.EndPoint.1.Profile.1.SSID") {
        return Vec::new();
    }
    let Some(bh) = profiles.iter().find(|p| p.map_ext & MAP_EXT_BACKHAUL_BSS != 0) else {
        return Vec::new();
    };
    vec![
        Op::Set { path: "Device.WiFi.EndPoint.1.Profile.1.SSID".into(), value: bh.ssid.clone() },
        Op::Set {
            path: "Device.WiFi.EndPoint.1.Profile.1.Security.SAEPassphrase".into(),
            value: bh.passphrase.clone(),
        },
    ]
}

fn build_agent_wifi_ops(values: &Values, profiles: &[BssProfile]) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut used_aps = BTreeSet::new();
    for profile in profiles {
        let matching_ap = row_prefixes(values, "Device.WiFi.AccessPoint.").into_iter().find(|ap| {
            if used_aps.contains(ap) {
                return false;
            }
            let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference")) else { return false };
            let Some(ssid_row) = resolve_ref(values, ssid_ref) else { return false };
            if ssid_haul_type(values, ap, &ssid_row) == 1 {
                return false;
            }
            let Some(radio_ref) = values.get(&format!("{ssid_row}LowerLayers")) else { return false };
            let Some(radio_row) = resolve_ref(values, radio_ref) else { return false };
            values.get(&format!("{radio_row}OperatingFrequencyBand")).is_some_and(|b| b == profile.band.as_name())
        });
        let Some(ap) = matching_ap else { continue };
        used_aps.insert(ap.clone());
        let Some(ssid_row) = resolve_ref(values, &values[&format!("{ap}SSIDReference")]) else { continue };
        if values.get(&format!("{ssid_row}Enable")).map(String::as_str) != Some("true") {
            ops.push(Op::Set { path: format!("{ssid_row}Enable"), value: "true".into() });
        }
        if values.get(&format!("{ap}Enable")).map(String::as_str) != Some("true") {
            ops.push(Op::Set { path: format!("{ap}Enable"), value: "true".into() });
        }
        if values.get(&format!("{ssid_row}SSID")).map(String::as_str) != Some(profile.ssid.as_str()) {
            ops.push(Op::Set { path: format!("{ssid_row}SSID"), value: profile.ssid.clone() });
        }
        let mode = match profile.auth {
            AuthMode::Wpa2 => "WPA2-Personal",
            AuthMode::Wpa3 => "WPA3-Personal",
            AuthMode::Transition => "WPA3-Personal-Transition",
        };
        if values.get(&format!("{ap}Security.ModeEnabled")).map(String::as_str) != Some(mode) {
            ops.push(Op::Set { path: format!("{ap}Security.ModeEnabled"), value: mode.into() });
        }
        if matches!(profile.auth, AuthMode::Wpa3 | AuthMode::Transition) {
            ops.push(Op::Set { path: format!("{ap}Security.SAEPassphrase"), value: profile.passphrase.clone() });
        }
        if matches!(profile.auth, AuthMode::Wpa2 | AuthMode::Transition) {
            ops.push(Op::Set { path: format!("{ap}Security.KeyPassphrase"), value: profile.passphrase.clone() });
        }
    }
    ops
}

fn find_radio_row(values: &Values, place: &str) -> Option<String> {
    row_prefixes(values, "Device.WiFi.Radio.")
        .into_iter()
        .find(|row| values.get(&format!("{row}Alias")).is_some_and(|a| a == place))
}

fn radio_mac(values: &Values, place: &str) -> Option<[u8; 6]> {
    let radio_row = find_radio_row(values, place)?;
    row_prefixes(values, "Device.WiFi.SSID.")
        .into_iter()
        .find(|s| {
            values.get(&format!("{s}LowerLayers")).and_then(|l| resolve_ref(values, l)).is_some_and(|l| l == radio_row)
        })
        .and_then(|s| values.get(&format!("{s}BSSID")).and_then(|m| Mac::parse(m)))
        .map(|m| m.0)
}

fn read_ssids_on_radio(values: &Values, radio_row: &str) -> Vec<(String, String, Mac, String)> {
    let target = format!("{}.", radio_row.trim_end_matches('.'));
    let mut out = Vec::new();
    for srow in row_prefixes(values, "Device.WiFi.SSID.") {
        if !values.get(&format!("{srow}LowerLayers")).and_then(|l| resolve_ref(values, l)).is_some_and(|l| l == target)
        {
            continue;
        }
        let Some(bssid) = values.get(&format!("{srow}BSSID")).and_then(|s| Mac::parse(s)) else { continue };
        let name = values.get(&format!("{srow}SSID")).cloned().unwrap_or_default();
        let port = values.get(&format!("{srow}Name")).cloned().unwrap_or_default();
        out.push((srow, name, bssid, port));
    }
    out
}

fn read_associated_sta_details(
    values: &Values,
    ssid_row: &str,
    identities: &BTreeMap<[u8; 6], ClientIdentity>,
) -> Vec<Station> {
    let mut out = Vec::new();
    let Some(ap_row) = find_ap_for_ssid(values, ssid_row) else { return out };
    let port_name = values.get(&format!("{ssid_row}Name")).map(String::as_str).unwrap_or("");
    let (tx_b, rx_b, tx_p, rx_p, tx_e, rx_e) =
        if port_name.is_empty() { (0, 0, 0, 0, 0, 0) } else { read_netdev_stats(port_name) };
    for sta_row in row_prefixes(values, &format!("{ap_row}AssociatedDevice.")) {
        if !values.get(&format!("{sta_row}Active")).is_some_and(|a| a == "true") {
            continue;
        }
        let Some(mac) = values.get(&format!("{sta_row}MACAddress")).and_then(|s| Mac::parse(s)) else { continue };
        let dbm = values.get(&format!("{sta_row}SignalStrength")).and_then(|s| s.parse::<i32>().ok());
        let rcpi = dbm_to_rcpi(dbm);
        let dl = values.get(&format!("{sta_row}LastDataDownlinkRate")).and_then(|s| s.parse::<u32>().ok());
        let ul = values.get(&format!("{sta_row}LastDataUplinkRate")).and_then(|s| s.parse::<u32>().ok());
        let id = identities.get(&mac.0);
        out.push(Station {
            MACAddress: mac,
            TimeStamp: Time::now(),
            SignalStrength: Number(i64::from(rcpi)),
            LastDataDownlinkRate: dl,
            LastDataUplinkRate: ul,
            EstMACDataRateDownlink: dl,
            EstMACDataRateUplink: ul,
            BytesSent: tx_b,
            BytesReceived: rx_b,
            PacketsSent: tx_p,
            PacketsReceived: rx_p,
            ErrorsSent: tx_e,
            ErrorsReceived: rx_e,
            RetransCount: 0,
            MeasurementReport: List::default(),
            IPV4Address: id.map(|i| i.ipv4.as_str()).unwrap_or("").into(),
            IPV6Address: id.map(|i| i.ipv6.as_str()).unwrap_or("").into(),
            Hostname: id.map(|i| i.hostname.as_str()).unwrap_or("").into(),
        });
    }
    out
}

fn local_associated_macs(values: &Values) -> BTreeSet<[u8; 6]> {
    let mut out = BTreeSet::new();
    for ap in row_prefixes(values, "Device.WiFi.AccessPoint.") {
        for sta_row in row_prefixes(values, &format!("{ap}AssociatedDevice.")) {
            if values.get(&format!("{sta_row}Active")).is_some_and(|a| a == "true")
                && let Some(mac) = values.get(&format!("{sta_row}MACAddress")).and_then(|s| Mac::parse(s))
            {
                out.insert(mac.0);
            }
        }
    }
    out
}

fn find_ap_for_ssid(values: &Values, ssid_row: &str) -> Option<String> {
    let target = format!("{}.", ssid_row.trim_end_matches('.'));
    row_prefixes(values, "Device.WiFi.AccessPoint.").into_iter().find(|ap| {
        values.get(&format!("{ap}SSIDReference")).and_then(|r| resolve_ref(values, r)).is_some_and(|r| r == target)
    })
}

fn find_ap_for_bssid(values: &Values, bssid: [u8; 6]) -> Option<String> {
    let target = Mac(bssid).to_string();
    let ssid_row = row_prefixes(values, "Device.WiFi.SSID.")
        .into_iter()
        .find(|s| values.get(&format!("{s}BSSID")).is_some_and(|b| b.eq_ignore_ascii_case(&target)))?;
    find_ap_for_ssid(values, &ssid_row)
}

fn first_fronthaul_ap(values: &Values) -> Option<String> {
    row_prefixes(values, "Device.WiFi.AccessPoint.").into_iter().find(|ap| {
        values.get(&format!("{ap}Enable")).is_some_and(|e| e == "true")
            && !values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "1")
    })
}

fn first_lan_ip_iface(values: &Values) -> String {
    row_prefixes(values, "Device.IP.Interface.")
        .into_iter()
        .find(|row| values.get(&format!("{row}Alias")).is_some_and(|a| a == "home" || a == "lan"))
        .map(|row| row.trim_end_matches('.').to_string())
        .unwrap_or_default()
}

fn default_fronthaul_ssid(values: &Values, profiles: &[BssProfile]) -> String {
    if let Some(p) = profiles.iter().find(|p| p.map_ext & MAP_EXT_FRONTHAUL_BSS != 0) {
        return p.ssid.clone();
    }
    for ap in row_prefixes(values, "Device.WiFi.AccessPoint.") {
        if values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "1") {
            continue;
        }
        if let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference"))
            && let Some(srow) = resolve_ref(values, ssid_ref)
            && let Some(ssid) = values.get(&format!("{srow}SSID")).filter(|s| !s.is_empty())
        {
            return ssid.clone();
        }
    }
    String::new()
}

fn lookup_bss_owner(engine: &MeshEngine, values: &Values, bssid: [u8; 6]) -> Option<([u8; 6], String)> {
    if let Some(info) = engine.remote_bss.get(&bssid) {
        return Some((info.al_mac, info.ssid.clone()));
    }
    let target = Mac(bssid).to_string();
    for srow in row_prefixes(values, "Device.WiFi.SSID.") {
        if values.get(&format!("{srow}BSSID")).is_some_and(|b| b.eq_ignore_ascii_case(&target)) {
            let ssid = values.get(&format!("{srow}SSID")).cloned().unwrap_or_default();
            return Some((engine.al_mac, ssid));
        }
    }
    None
}

fn dbm_to_rcpi(dbm: Option<i32>) -> u8 {
    dbm.map(|d| ((d + 110) * 2).clamp(0, 220) as u8).unwrap_or(255)
}

fn rcpi_to_dbm(rcpi: u8) -> i64 {
    if rcpi == 255 { 0 } else { (i64::from(rcpi) / 2) - 110 }
}

fn parse_bw_mhz(bw: &str) -> u16 {
    match bw.trim() {
        "160MHz" => 160,
        "80MHz" => 80,
        "40MHz" => 40,
        _ => 20,
    }
}

fn live_radio_channel(values: &Values, radio_row: &str) -> Option<u8> {
    if let Some(in_use) = values.get(&format!("{radio_row}ChannelsInUse"))
        && let Some(ch) = in_use.split(',').find_map(|part| part.trim().parse::<u8>().ok().filter(|&c| c > 0))
    {
        return Some(ch);
    }
    values.get(&format!("{radio_row}Channel")).and_then(|s| s.parse::<u8>().ok()).filter(|&c| c > 0)
}

fn channel_to_op_class(band: Band, channel: u8, bw_mhz: u16) -> u8 {
    match band {
        Band::Ghz24 if bw_mhz >= 40 && channel <= 7 => 83,
        Band::Ghz24 if bw_mhz >= 40 => 84,
        Band::Ghz24 => 81,
        Band::Ghz5 if bw_mhz >= 160 => 129,
        Band::Ghz5 if bw_mhz >= 80 => 128,
        Band::Ghz5 if bw_mhz >= 40 && channel <= 48 => {
            if (channel / 4) % 2 == 1 {
                116
            } else {
                117
            }
        }
        Band::Ghz5 if bw_mhz >= 40 && channel <= 64 => {
            if (channel / 4) % 2 == 1 {
                119
            } else {
                120
            }
        }
        Band::Ghz5 if bw_mhz >= 40 && channel <= 144 => {
            if (channel / 4) % 2 == 1 {
                122
            } else {
                123
            }
        }
        Band::Ghz5 if bw_mhz >= 40 => {
            if (channel - 149) % 8 == 0 {
                126
            } else {
                127
            }
        }
        Band::Ghz5 if channel <= 48 => 115,
        Band::Ghz5 if channel <= 64 => 118,
        Band::Ghz5 if channel <= 144 => 121,
        Band::Ghz5 => 124,
        Band::Ghz6 if bw_mhz >= 160 => 134,
        Band::Ghz6 if bw_mhz >= 80 => 133,
        Band::Ghz6 if bw_mhz >= 40 => 132,
        Band::Ghz6 => 131,
        Band::Ghz60 => 180,
    }
}

fn read_current_op_class(values: &Values, radio_row: &str) -> Option<CurrentOpClass> {
    let channel = live_radio_channel(values, radio_row)?;
    let band_name = values.get(&format!("{radio_row}OperatingFrequencyBand")).map(String::as_str).unwrap_or("5GHz");
    let band = Band::from_name(band_name).unwrap_or(Band::Ghz5);
    let bw = values
        .get(&format!("{radio_row}CurrentOperatingChannelBandwidth"))
        .or_else(|| values.get(&format!("{radio_row}OperatingChannelBandwidth")))
        .map(|s| parse_bw_mhz(s))
        .unwrap_or(20);
    let class = channel_to_op_class(band, channel, bw);
    Some(CurrentOpClass {
        Class: Number(i64::from(class)),
        Channel: Number(i64::from(channel)),
        TxPower: Number(20),
        TransmitPowerLimit: Number(20),
        TimeStamp: Time::now(),
    })
}

fn decode_media_type(code: u16) -> &'static str {
    match code {
        MEDIA_ETH_GBE => "IEEE 802.3ab",
        MEDIA_WIFI_5G_AC => "IEEE 802.11ac",
        MEDIA_WIFI_5G_AX => "IEEE 802.11ax",
        _ => "IEEE 802.11n",
    }
}

fn backhaul_wifi_media(values: &Values) -> (u16, &'static str) {
    let stds = endpoint_ssid_row(values)
        .and_then(|srow| values.get(&format!("{srow}LowerLayers")))
        .and_then(|ll| resolve_ref(values, ll))
        .and_then(|rrow| {
            values
                .get(&format!("{rrow}OperatingStandards"))
                .or_else(|| values.get(&format!("{rrow}SupportedStandards")))
        })
        .map(String::as_str)
        .unwrap_or("");
    if stds.split(',').any(|s| matches!(s.trim(), "ax" | "be")) {
        (MEDIA_WIFI_5G_AX, "IEEE 802.11ax")
    } else if stds.split(',').any(|s| s.trim() == "ac") {
        (MEDIA_WIFI_5G_AC, "IEEE 802.11ac")
    } else {
        (MEDIA_WIFI_5G_AC, "IEEE 802.11n")
    }
}

fn target_phy_type_for_bssid(values: &Values, bssid: [u8; 6], op_class: u8) -> u8 {
    let target = Mac(bssid).to_string();
    if let Some(srow) = row_prefixes(values, "Device.WiFi.SSID.")
        .into_iter()
        .find(|s| values.get(&format!("{s}BSSID")).is_some_and(|b| b.eq_ignore_ascii_case(&target)))
        && let Some(ll) = values.get(&format!("{srow}LowerLayers"))
        && let Some(rrow) = resolve_ref(values, ll)
        && let Some(stds) = values
            .get(&format!("{rrow}OperatingStandards"))
            .or_else(|| values.get(&format!("{rrow}SupportedStandards")))
    {
        let items: Vec<&str> = stds.split(',').map(str::trim).collect();
        if items.iter().any(|s| matches!(*s, "ax" | "be")) {
            return 14;
        }
        if items.contains(&"ac") {
            return 9;
        }
        return 7;
    }
    match op_class {
        131..=137 => 14,
        115..=130 => 9,
        _ => 7,
    }
}

fn find_ap_for_sta(values: &Values, sta_mac: [u8; 6]) -> Option<String> {
    let target = Mac(sta_mac).to_string();
    row_prefixes(values, "Device.WiFi.AccessPoint.").into_iter().find(|ap| {
        row_prefixes(values, &format!("{ap}AssociatedDevice.")).into_iter().any(|sr| {
            values.get(&format!("{sr}Active")).is_some_and(|a| a == "true")
                && values.get(&format!("{sr}MACAddress")).is_some_and(|m| m.eq_ignore_ascii_case(&target))
        })
    })
}

fn lookup_local_bss_channel(values: &Values, bssid: [u8; 6]) -> Option<(u8, u8)> {
    let target = Mac(bssid).to_string();
    let srow = row_prefixes(values, "Device.WiFi.SSID.")
        .into_iter()
        .find(|s| values.get(&format!("{s}BSSID")).is_some_and(|b| b.eq_ignore_ascii_case(&target)))?;
    let ll = values.get(&format!("{srow}LowerLayers"))?;
    let rrow = resolve_ref(values, ll)?;
    let band_name = values.get(&format!("{rrow}OperatingFrequencyBand")).map(String::as_str).unwrap_or("5GHz");
    let band = Band::from_name(band_name).unwrap_or(Band::Ghz5);
    let ch = live_radio_channel(values, &rrow)?;
    let bw = values
        .get(&format!("{rrow}CurrentOperatingChannelBandwidth"))
        .or_else(|| values.get(&format!("{rrow}OperatingChannelBandwidth")))
        .map(|s| parse_bw_mhz(s))
        .unwrap_or(20);
    Some((channel_to_op_class(band, ch, bw), ch))
}

fn forward_agent_beacon_report(engine: &mut MeshEngine, event: &Values, tx: &dyn Transport, now: Instant) {
    let Some(ctrl) = engine.saved.enrolled_controller else { return };
    let Some(sta) = event.get("MACAddress").and_then(|s| Mac::parse(s)) else { return };
    let Some(bssid) = event.get("BSSID").and_then(|s| Mac::parse(s)) else { return };
    let Some(rcpi) = event.get("SignalStrength").and_then(|s| s.parse::<u8>().ok()) else { return };
    engine
        .pending_beacon_queries
        .retain(|_, (_, _, _, _, at)| now.saturating_duration_since(*at) < Duration::from_secs(10));
    let (target_ctrl, mid, op_class, channel) = engine
        .pending_beacon_queries
        .get(&sta.0)
        .copied()
        .map(|(c, m, oc, ch, _)| (c, m, oc, ch))
        .unwrap_or_else(|| (ctrl, engine.next_mid(), 0, 0));
    let mut elem = vec![0u8; 21];
    elem[0] = op_class;
    elem[1] = channel;
    elem[13] = rcpi;
    elem[15..21].copy_from_slice(&bssid.0);
    let msg = cmdu::Cmdu::new(
        MSG_BEACON_METRICS_RESPONSE,
        mid,
        false,
        vec![Tlv::BeaconMetricsResponse { sta_mac: sta.0, status: 0, elements: vec![elem] }.encode()],
    );
    for frame in msg.encode_frames(engine.al_mac, target_ctrl, MAX_ETH_MTU) {
        tx.send_all(&frame);
    }
}

fn sta_current_ssid(engine: &MeshEngine, values: &Values, sta_mac: [u8; 6]) -> String {
    if let Some(rs) = engine.remote_stas.get(&sta_mac)
        && let Some(rb) = engine.remote_bss.get(&rs.bssid)
    {
        return rb.ssid.clone();
    }
    let target = Mac(sta_mac).to_string();
    for ap in row_prefixes(values, "Device.WiFi.AccessPoint.") {
        let matched = row_prefixes(values, &format!("{ap}AssociatedDevice.")).into_iter().any(|sr| {
            values.get(&format!("{sr}Active")).is_some_and(|a| a == "true")
                && values.get(&format!("{sr}MACAddress")).is_some_and(|m| m.eq_ignore_ascii_case(&target))
        });
        if matched
            && let Some(sref) = values.get(&format!("{ap}SSIDReference"))
            && let Some(srow) = resolve_ref(values, sref)
            && let Some(ssid) = values.get(&format!("{srow}SSID"))
        {
            return ssid.clone();
        }
    }
    String::new()
}

fn match_unassoc_bss(
    remote_bss: &BTreeMap<[u8; 6], RemoteBssInfo>,
    agent: [u8; 6],
    channel: u8,
    sta_ssid: &str,
) -> Option<([u8; 6], String)> {
    remote_bss
        .values()
        .find(|b| b.al_mac == agent && b.channel == channel && (sta_ssid.is_empty() || b.ssid == sta_ssid))
        .map(|b| (b.bssid, b.ssid.clone()))
}

fn is_mesh_node_mac(mac: [u8; 6], excluded: &BTreeSet<[u8; 6]>) -> bool {
    excluded.contains(&mac) || (mac[0] & 0x02 != 0 && excluded.iter().any(|e| e[1..5] == mac[1..5]))
}

fn trigger_wps_on_fronthaul(engine: &mut MeshEngine, bus: &mut Bus<button::ButtonEvent>) {
    let aps: Vec<String> = row_prefixes(&bus.values, "Device.WiFi.AccessPoint.")
        .into_iter()
        .filter(|ap| {
            bus.values.get(&format!("{ap}Enable")).is_some_and(|e| e == "true")
                && bus
                    .values
                    .get(&format!("{ap}SSIDReference"))
                    .and_then(|r| resolve_ref(&bus.values, r))
                    .map(|srow| ssid_haul_type(&bus.values, ap, &srow))
                    != Some(1)
        })
        .collect();
    for ap in aps {
        let id = engine.next_cmd_id();
        let _ = bus.run(id, format!("{ap}WPS.InitiateWPSPBC()"), Values::new());
    }
}

fn trigger_wps_on_agent(
    engine: &mut MeshEngine,
    bus: &mut Bus<button::ButtonEvent>,
    mut commit_id: u64,
) -> io::Result<u64> {
    if bus.values.contains_key("Device.WiFi.EndPoint.1.Enable") {
        if bus.values.get("Device.WiFi.EndPoint.1.Enable").map(String::as_str) != Some("true") {
            bus.commit_local(
                commit_id,
                vec![Op::Set { path: "Device.WiFi.EndPoint.1.Enable".into(), value: "true".into() }],
            )?;
            commit_id += 1;
        }
        let id = engine.next_cmd_id();
        let _ = bus.run(id, "wifi.EndPoint.1.WpsPbc()".into(), Values::new());
    }
    Ok(commit_id)
}

fn decode_hex_ascii(hex: &str) -> String {
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .filter_map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok())
        .filter(|b| b.is_ascii_graphic() || *b == b'-' || *b == b'_')
        .take(64)
        .collect();
    String::from_utf8(bytes).unwrap_or_default()
}

fn parse_arp_table(text: &str) -> BTreeMap<[u8; 6], String> {
    let mut out = BTreeMap::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 || cols[2] == "0x0" {
            continue;
        }
        if let Some(mac) = Mac::parse(cols[3])
            && mac.0 != [0; 6]
        {
            out.insert(mac.0, cols[0].to_string());
        }
    }
    out
}

fn read_ipv6_neighbors(netlink: Option<&dot1os_net::Netlink>) -> BTreeMap<[u8; 6], String> {
    let mut out = BTreeMap::<[u8; 6], String>::new();
    let Some(nl) = netlink else { return out };
    let Ok(neighs) = nl.neighbors6() else { return out };
    for (_ifidx, mac, addr) in neighs {
        if mac == [0; 6] || addr.is_unspecified() {
            continue;
        }
        let is_ll = addr.segments()[0] & 0xffc0 == 0xfe80;
        match out.get(&mac) {
            Some(existing) if is_ll && !existing.starts_with("fe80:") => continue,
            _ => {
                out.insert(mac, addr.to_string());
            }
        }
    }
    out
}

fn correlate_clients(
    values: &Values,
    arp: &BTreeMap<[u8; 6], String>,
    ipv6: &BTreeMap<[u8; 6], String>,
) -> BTreeMap<[u8; 6], ClientIdentity> {
    let mut out = BTreeMap::<[u8; 6], ClientIdentity>::new();
    for pool in row_prefixes(values, "Device.DHCPv4.Server.Pool.") {
        let l3 =
            values.get(&format!("{pool}Interface")).map(|s| s.trim_end_matches('.').to_string()).unwrap_or_default();
        for crow in row_prefixes(values, &format!("{pool}Client.")) {
            let Some(mac) = values.get(&format!("{crow}Chaddr")).and_then(|s| Mac::parse(s)) else { continue };
            let entry = out.entry(mac.0).or_default();
            entry.dhcp_client = crow.trim_end_matches('.').to_string();
            if entry.layer3.is_empty() {
                entry.layer3 = l3.clone();
            }
            for arow in row_prefixes(values, &format!("{crow}IPv4Address.")) {
                if let Some(ip) = values.get(&format!("{arow}IPAddress")).filter(|s| !s.is_empty()) {
                    entry.ipv4 = ip.clone();
                    break;
                }
            }
            for orow in row_prefixes(values, &format!("{crow}Option.")) {
                if values.get(&format!("{orow}Tag")).is_some_and(|t| t == "12")
                    && let Some(hex) = values.get(&format!("{orow}Value"))
                {
                    let name = decode_hex_ascii(hex);
                    if !name.is_empty() {
                        entry.hostname = name;
                    }
                    break;
                }
            }
        }
    }
    for (mac, ip) in arp {
        let entry = out.entry(*mac).or_default();
        if entry.ipv4.is_empty() {
            entry.ipv4 = ip.clone();
        }
    }
    for (mac, ip6) in ipv6 {
        let entry = out.entry(*mac).or_default();
        entry.ipv6 = ip6.clone();
    }
    out
}

fn build_hosts(
    active_wifi: &[(Mac, String, String, String)],
    identities: &BTreeMap<[u8; 6], ClientIdentity>,
    lan_iface: &str,
    excluded_mesh: &BTreeSet<[u8; 6]>,
    changed: &mut BTreeMap<[u8; 6], Time>,
) -> Vec<Host> {
    let mut hosts = Vec::new();
    let mut seen = BTreeSet::<[u8; 6]>::new();
    for (mac, sta_path, layer1, l3) in active_wifi {
        seen.insert(mac.0);
        let id = identities.get(&mac.0);
        let ip = id.map(|i| if !i.ipv4.is_empty() { i.ipv4.as_str() } else { i.ipv6.as_str() }).unwrap_or("");
        let when = *changed.entry(mac.0).or_insert_with(Time::now);
        hosts.push(Host {
            PhysAddress: *mac,
            IPAddress: ip.into(),
            DHCPClient: id.map(|i| i.dhcp_client.as_str()).unwrap_or("").into(),
            AssociatedDevice: sta_path.as_str().into(),
            Layer1Interface: layer1.as_str().into(),
            Layer3Interface: if l3.is_empty() { lan_iface } else { l3.as_str() }.into(),
            InterfaceType: "Wi-Fi".into(),
            HostName: id.map(|i| i.hostname.as_str()).unwrap_or("").into(),
            Active: true,
            ActiveLastChange: when,
        });
    }
    for (&mac, id) in identities {
        if seen.contains(&mac) || is_mesh_node_mac(mac, excluded_mesh) || (id.ipv4.is_empty() && id.ipv6.is_empty()) {
            continue;
        }
        // Only emit wired hosts learned from DHCP leases (avoid router/peer multicast ARP noise).
        if id.dhcp_client.is_empty() {
            continue;
        }
        let ip = if !id.ipv4.is_empty() { id.ipv4.as_str() } else { id.ipv6.as_str() };
        let when = *changed.entry(mac).or_insert_with(Time::now);
        hosts.push(Host {
            PhysAddress: Mac(mac),
            IPAddress: ip.into(),
            DHCPClient: id.dhcp_client.as_str().into(),
            AssociatedDevice: "".into(),
            Layer1Interface: lan_iface.into(),
            Layer3Interface: if id.layer3.is_empty() { lan_iface } else { id.layer3.as_str() }.into(),
            InterfaceType: "Ethernet".into(),
            HostName: id.hostname.as_str().into(),
            Active: true,
            ActiveLastChange: when,
        });
    }
    hosts
}

fn send_local_op_channel_reports(engine: &mut MeshEngine, values: &Values, tx: &mut dyn Transport, dst: [u8; 6]) {
    for rrow in row_prefixes(values, "Device.WiFi.Radio.") {
        let Some(op) = read_current_op_class(values, &rrow) else { continue };
        let place = values.get(&format!("{rrow}Alias")).map(String::as_str).unwrap_or("");
        let ruid = radio_mac(values, place).unwrap_or(engine.al_mac);
        let mid = engine.next_mid();
        let msg = cmdu::Cmdu::new(
            MSG_OPERATING_CHANNEL_REPORT,
            mid,
            false,
            vec![
                Tlv::AlMac(engine.al_mac).encode(),
                Tlv::OperatingChannelReport {
                    ruid,
                    classes: vec![(op.Class.0 as u8, op.Channel.0 as u8)],
                    tx_power: op.TxPower.0 as i8,
                }
                .encode(),
            ],
        );
        for frame in msg.encode_frames(engine.al_mac, dst, MAX_ETH_MTU) {
            tx.send_all(&frame);
        }
    }
}

fn send_local_ap_metrics(
    engine: &mut MeshEngine,
    values: &Values,
    tx: &mut dyn Transport,
    dst: [u8; 6],
    reply_mid: Option<u16>,
) {
    let mut tlvs = vec![Tlv::AlMac(engine.al_mac).encode()];
    for srow in row_prefixes(values, "Device.WiFi.SSID.") {
        if read_ssid_multi_ap(values, &srow) == 1 {
            continue;
        }
        let Some(bssid) = values.get(&format!("{srow}BSSID")).and_then(|s| Mac::parse(s)) else { continue };
        let sta_count = find_ap_for_ssid(values, &srow)
            .map(|ap| {
                row_prefixes(values, &format!("{ap}AssociatedDevice."))
                    .into_iter()
                    .filter(|r| values.get(&format!("{r}Active")).is_some_and(|a| a == "true"))
                    .count() as u16
            })
            .unwrap_or(0);
        tlvs.push(Tlv::ApMetrics { bssid: bssid.0, channel_util: 0, sta_count, esp_be: [0xf9, 0x0f, 0x00] }.encode());
    }
    if tlvs.len() == 1 && reply_mid.is_none() {
        return;
    }
    let mid = reply_mid.unwrap_or_else(|| engine.next_mid());
    let msg = cmdu::Cmdu::new(dot1os_easymesh::MSG_AP_METRICS_RESPONSE, mid, false, tlvs);
    for frame in msg.encode_frames(engine.al_mac, dst, MAX_ETH_MTU) {
        tx.send_all(&frame);
    }
}

fn send_local_sta_metrics(
    engine: &mut MeshEngine,
    values: &Values,
    tx: &mut dyn Transport,
    dst: [u8; 6],
    reply_mid: Option<u16>,
    filter_sta: Option<[u8; 6]>,
) {
    let mut sent = false;
    for srow in row_prefixes(values, "Device.WiFi.SSID.") {
        if read_ssid_multi_ap(values, &srow) == 1 {
            continue;
        }
        let Some(bssid) = values.get(&format!("{srow}BSSID")).and_then(|s| Mac::parse(s)) else { continue };
        let Some(ap_row) = find_ap_for_ssid(values, &srow) else { continue };
        for sta_row in row_prefixes(values, &format!("{ap_row}AssociatedDevice.")) {
            if !values.get(&format!("{sta_row}Active")).is_some_and(|a| a == "true") {
                continue;
            }
            let Some(mac) = values.get(&format!("{sta_row}MACAddress")).and_then(|s| Mac::parse(s)) else { continue };
            if filter_sta.is_some_and(|f| f != mac.0) {
                continue;
            }
            let dbm = values.get(&format!("{sta_row}SignalStrength")).and_then(|s| s.parse::<i32>().ok());
            let rcpi = dbm_to_rcpi(dbm);
            let dl_kbps =
                values.get(&format!("{sta_row}LastDataDownlinkRate")).and_then(|s| s.parse().ok()).unwrap_or(0);
            let ul_kbps = values.get(&format!("{sta_row}LastDataUplinkRate")).and_then(|s| s.parse().ok()).unwrap_or(0);
            let mid = reply_mid.unwrap_or_else(|| engine.next_mid());
            let msg = cmdu::Cmdu::new(
                MSG_ASSOC_STA_LINK_METRICS_RESPONSE,
                mid,
                false,
                vec![
                    Tlv::AlMac(engine.al_mac).encode(),
                    Tlv::AssociatedStaLinkMetrics {
                        sta_mac: mac.0,
                        entries: vec![StaLinkMetric { bssid: bssid.0, age_ms: 0, dl_kbps, ul_kbps, rcpi }],
                    }
                    .encode(),
                ],
            );
            for frame in msg.encode_frames(engine.al_mac, dst, MAX_ETH_MTU) {
                tx.send_all(&frame);
            }
            sent = true;
        }
    }
    if !sent && let Some(mid) = reply_mid {
        let msg = cmdu::Cmdu::new(MSG_ASSOC_STA_LINK_METRICS_RESPONSE, mid, false, Vec::new());
        for frame in msg.encode_frames(engine.al_mac, dst, MAX_ETH_MTU) {
            tx.send_all(&frame);
        }
    }
}

fn record_beacon_report(engine: &mut MeshEngine, values: &Values, event: &Values, now: Instant) {
    let Some(sta) = event.get("MACAddress").and_then(|s| Mac::parse(s)) else { return };
    let Some(bssid) = event.get("BSSID").and_then(|s| Mac::parse(s)) else { return };
    let Some(rcpi) = event.get("SignalStrength").and_then(|s| s.parse::<u8>().ok()) else { return };
    if let Some(raw) = event.get("RawReport").filter(|s| !s.is_empty()) {
        if let Some((_, list)) = engine.beacon_reports.iter_mut().find(|(m, _)| *m == sta) {
            if list.len() >= MAX_BEACON_REPORTS_PER_STA {
                list.remove(0);
            }
            list.push(raw.clone());
        } else {
            if engine.beacon_reports.len() >= MAX_BEACON_STAS {
                engine.beacon_reports.remove(0);
            }
            engine.beacon_reports.push((sta, vec![raw.clone()]));
        }
    }
    let (al_mac, ssid) = lookup_bss_owner(engine, values, bssid.0)
        .unwrap_or((engine.al_mac, default_fronthaul_ssid(values, &engine.last_profiles)));
    let (op_class, channel) = lookup_local_bss_channel(values, bssid.0)
        .or_else(|| engine.remote_bss.get(&bssid.0).map(|b| (b.op_class, b.channel)))
        .unwrap_or((115, 36));
    engine.remote_unassoc.insert(
        (sta.0, bssid.0),
        UnassocObs {
            candidate: CandidateAp {
                al_mac,
                bssid: bssid.0,
                ssid,
                op_class,
                channel,
                rcpi,
                measured: true,
                sta_mac: Some(sta.0),
            },
            updated: now,
        },
    );
}

fn tick_client_steering(
    engine: &mut MeshEngine,
    values: &Values,
    tx: &mut dyn Transport,
    bus: &mut Bus<button::ButtonEvent>,
    now: Instant,
) -> io::Result<()> {
    // Intra-node band steering belongs to `wifi`; skip cross-AP steering and off-channel
    // 802.11k beacon scans when there are no peer mesh APs.
    if engine.saved.enrolled_agents.is_empty() && engine.remote_bss.is_empty() {
        return Ok(());
    }
    let mut clients = Vec::<ClientReading>::new();
    let mut candidates = Vec::<CandidateAp>::new();
    let mut local_targets = Vec::<(String, u8, u8)>::new();
    let mut bss_bytes = BTreeMap::<[u8; 6], u64>::new();

    // Local fronthaul BSSes & associated STAs.
    for rrow in row_prefixes(values, "Device.WiFi.Radio.") {
        let band_name = values.get(&format!("{rrow}OperatingFrequencyBand")).map(String::as_str).unwrap_or("5GHz");
        let band = Band::from_name(band_name).unwrap_or(Band::Ghz5);
        let ch = live_radio_channel(values, &rrow).unwrap_or(36);
        let bw = values
            .get(&format!("{rrow}CurrentOperatingChannelBandwidth"))
            .or_else(|| values.get(&format!("{rrow}OperatingChannelBandwidth")))
            .map(|s| parse_bw_mhz(s))
            .unwrap_or(20);
        let op_class = channel_to_op_class(band, ch, bw);
        for (srow, ssid_name, bssid, port_name) in read_ssids_on_radio(values, &rrow) {
            if read_ssid_multi_ap(values, &srow) == 1 || ssid_name.is_empty() {
                continue;
            }
            let (tx_b, rx_b, ..) =
                if port_name.is_empty() { (0, 0, 0, 0, 0, 0) } else { read_netdev_stats(&port_name) };
            let total = tx_b.saturating_add(rx_b);
            bss_bytes.insert(bssid.0, total);
            local_targets.push((ssid_name.clone(), op_class, ch));
            candidates.push(CandidateAp {
                al_mac: engine.al_mac,
                bssid: bssid.0,
                ssid: ssid_name.clone(),
                op_class,
                channel: ch,
                rcpi: 0,
                measured: false,
                sta_mac: None,
            });
            let Some(ap_row) = find_ap_for_ssid(values, &srow) else { continue };
            for sta_row in row_prefixes(values, &format!("{ap_row}AssociatedDevice.")) {
                if !values.get(&format!("{sta_row}Active")).is_some_and(|a| a == "true") {
                    continue;
                }
                let Some(mac) = values.get(&format!("{sta_row}MACAddress")).and_then(|s| Mac::parse(s)) else {
                    continue;
                };
                let dbm = values.get(&format!("{sta_row}SignalStrength")).and_then(|s| s.parse::<i32>().ok());
                clients.push(ClientReading {
                    sta_mac: mac.0,
                    al_mac: engine.al_mac,
                    bssid: bssid.0,
                    ssid: ssid_name.clone(),
                    rcpi: dbm_to_rcpi(dbm),
                    weak_rcpi: DEFAULT_WEAK_RCPI,
                    bytes_total: total,
                    btm_capable: true,
                    force: true,
                });
            }
        }
    }

    // Remote BSS fallback candidates and remote associated STAs.
    for b in engine.remote_bss.values() {
        candidates.push(CandidateAp {
            al_mac: b.al_mac,
            bssid: b.bssid,
            ssid: b.ssid.clone(),
            op_class: b.op_class,
            channel: b.channel,
            rcpi: 0,
            measured: false,
            sta_mac: None,
        });
    }
    for (&sta_mac, s) in &engine.remote_stas {
        let ssid = engine
            .remote_bss
            .get(&s.bssid)
            .map(|b| b.ssid.clone())
            .unwrap_or_else(|| default_fronthaul_ssid(values, &engine.last_profiles));
        clients.push(ClientReading {
            sta_mac,
            al_mac: s.al_mac,
            bssid: s.bssid,
            ssid,
            rcpi: s.rcpi,
            weak_rcpi: DEFAULT_WEAK_RCPI,
            bytes_total: 0,
            btm_capable: true,
            force: true,
        });
    }
    // Measured candidates (802.11k Beacon Reports and Unassociated STA observations).
    for (&(sta_mac, _), obs) in &engine.remote_unassoc {
        let mut c = obs.candidate.clone();
        c.sta_mac = Some(sta_mac);
        candidates.push(c);
    }

    // Tick the centralized state machine and dispatch actions locally or over 0x893a.
    let acts = engine.client_steerer.tick(now, &clients, &candidates);
    for act in acts {
        match act {
            ClientSteerAction::Btm {
                sta_mac,
                from_al,
                from_bssid,
                target_bssid,
                op_class,
                channel,
                disassoc_imminent,
                disassoc_timer,
            } => {
                if from_al == engine.al_mac {
                    if let Some(ap_row) = find_ap_for_bssid(values, from_bssid) {
                        let mut args = Values::new();
                        args.insert("MACAddress".into(), Mac(sta_mac).to_string());
                        args.insert("TargetBSSID".into(), Mac(target_bssid).to_string());
                        args.insert("OperatingClass".into(), op_class.to_string());
                        args.insert("Channel".into(), channel.to_string());
                        args.insert("DisassocImminent".into(), disassoc_imminent.to_string());
                        args.insert("DisassocTimer".into(), disassoc_timer.to_string());
                        args.insert(
                            "PhyType".into(),
                            target_phy_type_for_bssid(values, target_bssid, op_class).to_string(),
                        );
                        let id = engine.next_cmd_id();
                        let _ = bus.run(id, wifi_ap_cmd(&ap_row, "Steer()"), args);
                    }
                } else {
                    let mid = engine.next_mid();
                    let msg = cmdu::Cmdu::new(
                        MSG_CLIENT_STEERING_REQUEST,
                        mid,
                        false,
                        vec![
                            Tlv::SteeringRequest {
                                bssid: from_bssid,
                                mandate: disassoc_imminent,
                                disassoc_imminent,
                                abridged: true,
                                window_sec: 10,
                                disassoc_timer,
                                sta_macs: vec![sta_mac],
                                targets: vec![SteerTargetBss { bssid: target_bssid, op_class, channel }],
                            }
                            .encode(),
                        ],
                    );
                    for frame in msg.encode_frames(engine.al_mac, from_al, MAX_ETH_MTU) {
                        tx.send_all(&frame);
                    }
                }
            }
            ClientSteerAction::AssocControl { sta_mac, from_al, from_bssid, block, validity_sec } => {
                if from_al == engine.al_mac {
                    if let Some(ap_row) = find_ap_for_bssid(values, from_bssid) {
                        let mut args = Values::new();
                        args.insert("MACAddress".into(), Mac(sta_mac).to_string());
                        args.insert("Block".into(), block.to_string());
                        let id = engine.next_cmd_id();
                        let _ = bus.run(id, wifi_ap_cmd(&ap_row, "AssocControl()"), args);
                    }
                } else {
                    let mid = engine.next_mid();
                    let msg = cmdu::Cmdu::new(
                        MSG_CLIENT_ASSOC_CONTROL_REQUEST,
                        mid,
                        false,
                        vec![
                            Tlv::ClientAssocControlRequest {
                                bssid: from_bssid,
                                block,
                                validity_sec,
                                sta_macs: vec![sta_mac],
                            }
                            .encode(),
                        ],
                    );
                    for frame in msg.encode_frames(engine.al_mac, from_al, MAX_ETH_MTU) {
                        tx.send_all(&frame);
                    }
                }
            }
        }
    }

    // Query peer Agents and idle STAs after steering dispatch so ReqBeacon
    // never collides with an in-flight BSS_TM_REQ on wpa_supplicant.
    let unassoc_due =
        engine.last_unassoc_query.is_none_or(|last| now.saturating_duration_since(last) >= UNASSOC_QUERY_INTERVAL);
    let beacon_due =
        engine.last_beacon_query.is_none_or(|last| now.saturating_duration_since(last) >= BEACON_QUERY_INTERVAL);
    let weak_macs: Vec<[u8; 6]> = clients
        .iter()
        .filter(|c| c.rcpi != 255 && c.rcpi < c.weak_rcpi && !engine.client_steerer.is_busy(&c.sta_mac, now))
        .map(|c| c.sta_mac)
        .collect();
    if unassoc_due && !weak_macs.is_empty() {
        engine.last_unassoc_query = Some(now);
        let agents: Vec<[u8; 6]> = engine.saved.enrolled_agents.iter().copied().collect();
        for agent in agents {
            let mid = engine.next_mid();
            let q = cmdu::Cmdu::new(
                MSG_UNASSOC_STA_LINK_METRICS_QUERY,
                mid,
                false,
                vec![
                    Tlv::UnassociatedStaLinkMetricsQuery { op_class: 115, channels: vec![(36, weak_macs.clone())] }
                        .encode(),
                ],
            );
            for frame in q.encode_frames(engine.al_mac, agent, MAX_ETH_MTU) {
                tx.send_all(&frame);
            }
        }
    }
    let local_al = engine.al_mac;
    let mut sent_beacon_query = false;
    for c in &clients {
        if c.rcpi == 255 || engine.client_steerer.is_busy(&c.sta_mac, now) {
            continue;
        }
        let query_weak = unassoc_due && c.rcpi < c.weak_rcpi;
        let query_opp = beacon_due && c.rcpi < OPPORTUNISTIC_QUERY_RCPI;
        if !query_weak && !query_opp {
            continue;
        }
        sent_beacon_query = true;
        if c.al_mac == local_al {
            let Some(ap_row) = find_ap_for_bssid(values, c.bssid) else { continue };
            let peer_targets: BTreeSet<(u8, u8)> =
                engine.remote_bss.values().filter(|b| b.ssid == c.ssid).map(|b| (b.op_class, b.channel)).collect();
            for (op_class, channel) in peer_targets {
                let mut args = Values::new();
                args.insert("MACAddress".into(), Mac(c.sta_mac).to_string());
                args.insert("OperatingClass".into(), op_class.to_string());
                args.insert("Channel".into(), channel.to_string());
                args.insert("SSID".into(), c.ssid.clone());
                let id = engine.next_cmd_id();
                let _ = bus.run(id, wifi_ap_cmd(&ap_row, "ReqBeacon()"), args);
            }
        } else {
            let mut targets = BTreeSet::<(u8, u8)>::new();
            for (ssid, op_class, ch) in &local_targets {
                if *ssid == c.ssid {
                    targets.insert((*op_class, *ch));
                }
            }
            for b in engine.remote_bss.values() {
                if b.al_mac != c.al_mac && b.ssid == c.ssid {
                    targets.insert((b.op_class, b.channel));
                }
            }
            for (op_class, channel) in targets {
                let mid = engine.next_mid();
                let q = cmdu::Cmdu::new(
                    MSG_BEACON_METRICS_QUERY,
                    mid,
                    false,
                    vec![
                        Tlv::BeaconMetricsQuery {
                            sta_mac: c.sta_mac,
                            op_class,
                            channel,
                            bssid: [0xff; 6],
                            reporting_detail: 0,
                            ssid: c.ssid.clone(),
                        }
                        .encode(),
                    ],
                );
                for frame in q.encode_frames(engine.al_mac, c.al_mac, MAX_ETH_MTU) {
                    tx.send_all(&frame);
                }
            }
        }
    }
    if beacon_due && sent_beacon_query {
        engine.last_beacon_query = Some(now);
    }

    let up = read_uptime();
    for rec in engine.client_steerer.take_records() {
        let approach = if rec.forced { "Blacklist" } else { "BTM" };
        let origin = Mac(rec.from_bssid).to_string();
        let dest = rec.to_bssid.map(|m| Mac(m).to_string()).unwrap_or_default();
        let outcome = rec.outcome.as_str();
        let sig_before = rcpi_to_dbm(rec.rcpi_before);
        let sig_after = rec.rcpi_after.map(|r| Number(rcpi_to_dbm(r)));
        let past = Past {
            Time: Time::now(),
            APOrigin: origin.as_str().into(),
            TriggerEvent: "Wi-Fi Link Quality".into(),
            SteeringApproach: approach.into(),
            APDestination: dest.as_str().into(),
            SteeringDuration: rec.took.as_millis().min(u32::MAX as u128) as u32,
            UpTime: up,
            Outcome: outcome.into(),
            SignalBefore: Number(sig_before),
            SignalAfter: sig_after,
        };
        engine.history.push_raw(Mac(rec.sta_mac), past, rec.forced, Some(rec.outcome));
        bus.event(
            CLIENT_STEERED,
            &ClientSteerEvent {
                MACAddress: Mac(rec.sta_mac),
                APOrigin: origin.as_str().into(),
                TriggerEvent: "Wi-Fi Link Quality".into(),
                SteeringApproach: approach.into(),
                APDestination: dest.as_str().into(),
                SteeringDuration: rec.took.as_millis().min(u32::MAX as u128) as u32,
                Outcome: outcome.into(),
                SignalBefore: Number(sig_before),
                SignalAfter: sig_after,
            },
        )?;
        let btm_bssid = rec.to_bssid.unwrap_or(rec.from_bssid);
        let btm_code = if rec.outcome == ClientSteerOutcome::Moved { "Accept" } else { "Reject_Unspecified" };
        bus.event(
            CONTROLLER_BTM_STEER,
            &ControllerBtmSteer { BSSID: Mac(btm_bssid), STAMAC: Mac(rec.sta_mac), BTMStatusCode: btm_code.into() },
        )?;
    }
    Ok(())
}

fn read_uptime() -> u32 {
    fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split('.').next()?.parse().ok()).unwrap_or(0)
}

fn row_prefixes(values: &Values, table: &str) -> Vec<String> {
    let mut rows = BTreeSet::new();
    for key in values.keys() {
        if let Some(rest) = key.strip_prefix(table)
            && let Some((num, _)) = rest.split_once('.')
            && num.bytes().all(|b| b.is_ascii_digit())
            && !num.is_empty()
        {
            rows.insert(format!("{table}{num}."));
        }
    }
    rows.into_iter().collect()
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3f) as usize] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_state_roundtrips_agents_controller_and_auto_role() {
        let mut s = SavedState::default();
        s.enrolled_agents.insert([0x02, 0, 0, 0, 0, 2]);
        s.enrolled_controller = Some([0x02, 0, 0, 0, 0, 1]);
        s.auto_role = Some(Role::Agent);
        let parsed = SavedState::parse(&s.encode());
        assert_eq!(parsed.enrolled_agents, s.enrolled_agents);
        assert_eq!(parsed.enrolled_controller, s.enrolled_controller);
        assert_eq!(parsed.auto_role, Some(Role::Agent));
    }

    #[test]
    fn agent_wifi_ops_updates_matching_band_ssid_and_passphrase() {
        let mut values = Values::new();
        values.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "5GHz".into());
        values.insert("Device.WiFi.SSID.1.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.1.Enable".into(), "false".into());
        values.insert("Device.WiFi.SSID.1.SSID".into(), "Old".into());
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "false".into());
        values.insert("Device.WiFi.AccessPoint.1.SSIDReference".into(), "Device.WiFi.SSID.1".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.ModeEnabled".into(), "WPA3-Personal".into());
        let profiles = vec![BssProfile {
            band: Band::Ghz5,
            ssid: "NewHome".into(),
            auth: AuthMode::Wpa3,
            passphrase: "new-password".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        }];
        let ops = build_agent_wifi_ops(&values, &profiles);
        assert!(
            ops.iter().any(
                |op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.SSID.1.Enable" && value == "true")
            )
        );
        assert!(ops.iter().any(
            |op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.AccessPoint.1.Enable" && value == "true")
        ));
        assert!(ops.iter().any(
            |op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.SSID.1.SSID" && value == "NewHome")
        ));
        assert!(ops.iter().any(|op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.AccessPoint.1.Security.SAEPassphrase" && value == "new-password")));
    }

    #[test]
    fn read_bss_profiles_skips_disabled_access_points() {
        let mut values = Values::new();
        values.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "5GHz".into());
        values.insert("Device.WiFi.SSID.1.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.1.SSID".into(), "Hidden".into());
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "false".into());
        values.insert("Device.WiFi.AccessPoint.1.SSIDReference".into(), "Device.WiFi.SSID.1".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.ModeEnabled".into(), "WPA3-Personal".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.SAEPassphrase".into(), "secret-pass".into());
        assert!(read_bss_profiles(&values).is_empty());
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "true".into());
        assert_eq!(read_bss_profiles(&values).len(), 1);
    }

    #[test]
    fn check_rejects_bad_role() {
        let mut v = Values::new();
        v.insert(ROLE_PATH.into(), "Master".into());
        assert!(check(&v).is_some());
        v.insert(ROLE_PATH.into(), "Agent".into());
        assert!(check(&v).is_none());
    }

    #[test]
    fn reads_traffic_policy_from_standard_tables_and_ignores_invalid_vids() {
        let mut v = Values::new();
        let dev = "Device.WiFi.DataElements.Network.Device.1.";
        v.insert(format!("{dev}Default8021Q.1.Enable"), "true".into());
        v.insert(format!("{dev}Default8021Q.1.PrimaryVID"), "10".into());
        v.insert(format!("{dev}Default8021Q.1.DefaultPCP"), "3".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.1.SSID"), "Main".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.1.VID"), "10".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.2.SSID"), "Guest".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.2.VID"), "20".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.3.SSID"), "Zero".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.3.VID"), "0".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.4.SSID"), "TooHigh".into());
        v.insert(format!("{dev}SSIDtoVIDMapping.4.VID"), "4095".into());
        let (primary, pcp, mappings) = read_traffic_policy(&v, dev);
        assert_eq!((primary, pcp), (10, 3));
        assert_eq!(mappings, vec![("Main".to_string(), 10), ("Guest".to_string(), 20)]);
    }

    #[test]
    fn builds_vlan_separation_ops_for_missing_vlans_and_uplink_pvid() {
        let mut v = Values::new();
        v.insert("Device.Bridging.Bridge.1.VLAN.1.VLANID".into(), "10".into());
        v.insert("Device.Bridging.Bridge.1.VLAN.1.Enable".into(), "false".into());
        v.insert("Device.Bridging.Bridge.1.Port.1.Alias".into(), "uplink".into());
        v.insert("Device.Bridging.Bridge.1.Port.1.PVID".into(), "1".into());
        let ops = build_vlan_separation_ops(&v, 10, &[("Main".into(), 10), ("Guest".into(), 20)]);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.Bridging.Bridge.1.VLAN.1.Enable" && value == "true"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Add { table, number: None, values }
                if table == "Device.Bridging.Bridge.1.VLAN."
                    && values.get("Enable").map(String::as_str) == Some("true")
                    && values.get("VLANID").map(String::as_str) == Some("20")
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.Bridging.Bridge.1.Port.1.PVID" && value == "10"
        )));
    }

    #[test]
    fn agent_wifi_ops_pairs_multiple_ssids_on_same_band_and_skips_backhaul_ap() {
        let mut values = Values::new();
        values.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "5GHz".into());
        for (i, haul) in [(1, "Backhaul"), (2, "Fronthaul"), (3, "")] {
            values.insert(format!("Device.WiFi.SSID.{i}.Alias"), format!("s{i}"));
            values.insert(format!("Device.WiFi.SSID.{i}.LowerLayers"), "Device.WiFi.Radio.1".into());
            values.insert(format!("Device.WiFi.SSID.{i}.Enable"), "true".into());
            values.insert(format!("Device.WiFi.SSID.{i}.SSID"), format!("Old{i}"));
            values.insert(format!("Device.WiFi.AccessPoint.{i}.Alias"), format!("s{i}"));
            values.insert(format!("Device.WiFi.AccessPoint.{i}.Enable"), "true".into());
            values.insert(format!("Device.WiFi.AccessPoint.{i}.SSIDReference"), format!("Device.WiFi.SSID.{i}"));
            if !haul.is_empty() {
                values.insert(format!("Device.WiFi.DataElements.Network.SSID.{i}.Alias"), format!("s{i}"));
                values.insert(format!("Device.WiFi.DataElements.Network.SSID.{i}.HaulType"), haul.into());
            }
            values.insert(format!("Device.WiFi.AccessPoint.{i}.Security.ModeEnabled"), "WPA3-Personal".into());
        }
        let profiles = vec![
            BssProfile {
                band: Band::Ghz5,
                ssid: "Main".into(),
                auth: AuthMode::Wpa3,
                passphrase: "main-password".into(),
                map_ext: MAP_EXT_FRONTHAUL_BSS,
            },
            BssProfile {
                band: Band::Ghz5,
                ssid: "Guest".into(),
                auth: AuthMode::Wpa3,
                passphrase: "guest-password".into(),
                map_ext: MAP_EXT_FRONTHAUL_BSS,
            },
        ];
        let ops = build_agent_wifi_ops(&values, &profiles);
        assert!(
            ops.iter().any(
                |op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.SSID.2.SSID" && value == "Main")
            )
        );
        assert!(
            ops.iter().any(
                |op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.SSID.3.SSID" && value == "Guest")
            )
        );
        assert!(!ops.iter().any(
            |op| matches!(op, Op::Set { path, .. } if path.contains("SSID.1.") || path.contains("AccessPoint.1."))
        ));
    }

    #[test]
    fn sync_controller_backhaul_and_read_profiles_handle_dedicated_backhaul() {
        let mut values = Values::new();
        values.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "5GHz".into());
        values.insert("Device.WiFi.SSID.1.Alias".into(), "main".into());
        values.insert("Device.WiFi.SSID.1.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.1.SSID".into(), "Main".into());
        values.insert("Device.WiFi.AccessPoint.1.Alias".into(), "main".into());
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "true".into());
        values.insert("Device.WiFi.AccessPoint.1.SSIDReference".into(), "Device.WiFi.SSID.1".into());
        values.insert("Device.WiFi.DataElements.Network.SSID.1.Alias".into(), "main".into());
        values.insert("Device.WiFi.DataElements.Network.SSID.1.HaulType".into(), "Fronthaul".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.ModeEnabled".into(), "WPA3-Personal".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.SAEPassphrase".into(), "main-pass".into());

        values.insert("Device.WiFi.SSID.2.Alias".into(), "bh".into());
        values.insert("Device.WiFi.SSID.2.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.2.Enable".into(), "false".into());
        values.insert("Device.WiFi.SSID.2.SSID".into(), "Placeholder".into());
        values.insert("Device.WiFi.AccessPoint.2.Alias".into(), "bh".into());
        values.insert("Device.WiFi.AccessPoint.2.Enable".into(), "false".into());
        values.insert("Device.WiFi.AccessPoint.2.SSIDReference".into(), "Device.WiFi.SSID.2".into());
        values.insert("Device.WiFi.DataElements.Network.SSID.2.Alias".into(), "bh".into());
        values.insert("Device.WiFi.DataElements.Network.SSID.2.HaulType".into(), "Backhaul".into());
        values.insert("Device.WiFi.AccessPoint.2.Security.ModeEnabled".into(), "WPA2-Personal".into());

        let ops = sync_controller_backhaul_ops(&values, "a1b2c3d4e5f60708", "random-bh-pass");
        assert!(ops.iter().any(|op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.SSID.2.SSID" && value == "a1b2c3d4e5f60708")));
        assert!(ops.iter().any(|op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.AccessPoint.2.Security.SAEPassphrase" && value == "random-bh-pass")));
        assert!(ops.iter().any(|op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.AccessPoint.2.Security.ModeEnabled" && value == "WPA3-Personal")));
        assert!(ops.iter().any(
            |op| matches!(op, Op::Set { path, value } if path == "Device.WiFi.AccessPoint.2.Enable" && value == "true")
        ));

        values.insert("Device.WiFi.AccessPoint.2.Enable".into(), "true".into());
        values.insert("Device.WiFi.AccessPoint.2.Security.SAEPassphrase".into(), "random-bh-pass".into());
        let profiles = read_bss_profiles(&values);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].ssid, "Main");
    }

    #[test]
    fn reads_agent_uplink_metrics_with_strict_rcpi_bounds() {
        let v = Values::new();
        assert_eq!(read_agent_uplink_metrics(&v, BackhaulPath::Ethernet), (255, 1000, None));
        assert_eq!(read_agent_uplink_metrics(&v, BackhaulPath::Down), (255, 0, None));
        assert_eq!(read_agent_uplink_metrics(&v, BackhaulPath::Wireless), (255, 0, None));

        let mut w = Values::new();
        w.insert("Device.WiFi.EndPoint.1.SSIDReference".into(), "Device.WiFi.SSID.4".into());
        w.insert("Device.WiFi.SSID.4.BSSID".into(), "02:aa:bb:cc:dd:ee".into());
        w.insert("Device.WiFi.EndPoint.1.Stats.SignalStrength".into(), "-65".into());
        w.insert("Device.WiFi.EndPoint.1.Stats.LastDataDownlinkRate".into(), "866700".into());
        assert_eq!(
            read_agent_uplink_metrics(&w, BackhaulPath::Wireless),
            (90, 866, Some([0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]))
        );

        w.insert("Device.WiFi.EndPoint.1.Stats.SignalStrength".into(), "-130".into());
        assert_eq!(read_agent_uplink_metrics(&w, BackhaulPath::Wireless).0, 0);
        w.insert("Device.WiFi.EndPoint.1.Stats.SignalStrength".into(), "10".into());
        assert_eq!(read_agent_uplink_metrics(&w, BackhaulPath::Wireless).0, 220);
    }

    #[test]
    fn ensure_mode_waits_for_real_al_mac() {
        let mut engine = MeshEngine::new([0; 6], SavedState::default());
        let mut values = Values::new();
        values.insert(ROLE_PATH.into(), "Agent".into());
        assert!(engine.ensure_mode(&values, [0; 6]).is_empty());
        assert!(engine.agent.is_none());
        assert!(engine.controller.is_none());
        let mac = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0x02];
        engine.ensure_mode(&values, mac);
        assert!(engine.agent.is_some());
        assert_eq!(engine.al_mac, mac);
    }

    #[test]
    fn build_agent_backhaul_ops_skips_missing_endpoint() {
        let profiles = vec![BssProfile {
            band: Band::Ghz5,
            ssid: "a1b2c3d4e5f60708".into(),
            auth: AuthMode::Wpa3,
            passphrase: "random-backhaul-pass".into(),
            map_ext: MAP_EXT_BACKHAUL_BSS,
        }];
        let mut values = Values::new();
        assert!(build_agent_backhaul_ops(&values, &profiles).is_empty());
        values.insert("Device.WiFi.EndPoint.1.Profile.1.SSID".into(), "unconfigured".into());
        let ops = build_agent_backhaul_ops(&values, &profiles);
        assert_eq!(ops.len(), 2);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.WiFi.EndPoint.1.Profile.1.SSID" && value == "a1b2c3d4e5f60708"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value }
                if path == "Device.WiFi.EndPoint.1.Profile.1.Security.SAEPassphrase"
                    && value == "random-backhaul-pass"
        )));
    }

    #[test]
    fn decodes_option_12_hostname_and_strict_rcpi_and_op_class() {
        assert_eq!(decode_hex_ascii("70686f6e652d31"), "phone-1");
        assert_eq!(decode_hex_ascii("6100622063"), "abc");
        assert_eq!(dbm_to_rcpi(None), 255);
        assert_eq!(dbm_to_rcpi(Some(-110)), 0);
        assert_eq!(dbm_to_rcpi(Some(-65)), 90);
        assert_eq!(dbm_to_rcpi(Some(10)), 220);
        assert_eq!(channel_to_op_class(Band::Ghz24, 6, 20), 81);
        assert_eq!(channel_to_op_class(Band::Ghz24, 6, 40), 83);
        assert_eq!(channel_to_op_class(Band::Ghz5, 36, 20), 115);
        assert_eq!(channel_to_op_class(Band::Ghz5, 100, 20), 121);
        assert_eq!(channel_to_op_class(Band::Ghz5, 153, 20), 124);
        assert_eq!(channel_to_op_class(Band::Ghz5, 153, 80), 128);
        assert_eq!(channel_to_op_class(Band::Ghz6, 5, 20), 131);
        assert_eq!(channel_to_op_class(Band::Ghz6, 5, 80), 133);
    }

    #[test]
    fn parses_arp_and_correlates_dhcp_and_ipv6_into_hosts() {
        let arp_text = "\
IP address       HW type     Flags       HW address            Mask     Device\n\
192.168.1.10     0x1         0x2         02:00:00:00:09:01     *        br1\n\
192.168.1.11     0x1         0x0         02:00:00:00:09:02     *        br1\n";
        let arp = parse_arp_table(arp_text);
        assert_eq!(arp.len(), 1);
        assert_eq!(arp.get(&[0x02, 0, 0, 0, 9, 1]).map(String::as_str), Some("192.168.1.10"));

        let mut ipv6 = BTreeMap::new();
        ipv6.insert([0x02, 0, 0, 0, 9, 1], "fd00::10".to_string());

        let mut values = Values::new();
        values.insert("Device.DHCPv4.Server.Pool.1.Interface".into(), "Device.IP.Interface.2.".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.1.Chaddr".into(), "02:00:00:00:09:01".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.1.IPv4Address.1.IPAddress".into(), "192.168.1.10".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.1.Option.1.Tag".into(), "12".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.1.Option.1.Value".into(), "70686f6e652d62746d".into());

        values.insert("Device.DHCPv4.Server.Pool.1.Client.2.Chaddr".into(), "02:00:00:00:09:03".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.2.IPv4Address.1.IPAddress".into(), "192.168.1.20".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.2.Option.1.Tag".into(), "12".into());
        values.insert("Device.DHCPv4.Server.Pool.1.Client.2.Option.1.Value".into(), "686f6d65".into());

        let ids = correlate_clients(&values, &arp, &ipv6);
        let phone = ids.get(&[0x02, 0, 0, 0, 9, 1]).unwrap();
        assert_eq!(phone.hostname, "phone-btm");
        assert_eq!(phone.ipv4, "192.168.1.10");
        assert_eq!(phone.ipv6, "fd00::10");

        let mut changed = BTreeMap::new();
        let wifi_active = vec![(
            Mac([0x02, 0, 0, 0, 9, 1]),
            "Device.WiFi.DataElements.Network.Device.1.Radio.1.BSS.1.STA.1".into(),
            "Device.WiFi.SSID.1".into(),
            "Device.IP.Interface.2".into(),
        )];
        let mut excluded = BTreeSet::new();
        excluded.insert([0x24, 0xf5, 0xa2, 0xbf, 0x01, 0x09]);
        let hosts = build_hosts(&wifi_active, &ids, "Device.IP.Interface.2", &excluded, &mut changed);
        assert_eq!(hosts.len(), 2);
        let wh = hosts.iter().find(|h| h.PhysAddress == Mac([0x02, 0, 0, 0, 9, 1])).unwrap();
        assert_eq!(&*wh.InterfaceType, "Wi-Fi");
        assert_eq!(&*wh.HostName, "phone-btm");
        assert!(wh.AssociatedDevice.ends_with("STA.1"));
        let eh = hosts.iter().find(|h| h.PhysAddress == Mac([0x02, 0, 0, 0, 9, 3])).unwrap();
        assert_eq!(&*eh.InterfaceType, "Ethernet");
        assert_eq!(&*eh.HostName, "home");

        values.insert("Device.WiFi.Radio.1.Channel".into(), "36".into());
        values.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "5GHz".into());
        let op = read_current_op_class(&values, "Device.WiFi.Radio.1.").unwrap();
        assert_eq!((op.Class.0, op.Channel.0), (115, 36));
    }

    #[test]
    fn local_al_mac_ignores_ephemeral_bridge_when_ethernet_missing() {
        struct EmptyTx;
        impl Transport for EmptyTx {
            fn sync_ports(&mut self, _: &[(String, u32, [u8; 6])]) {}
            fn send_all(&self, _: &[u8]) {}
            fn recv(&mut self) -> Vec<([u8; 6], Vec<u8>)> {
                Vec::new()
            }
            fn first_mac(&self) -> Option<[u8; 6]> {
                None
            }
        }
        let values = Values::new();
        let tx = EmptyTx;
        let expected = fs::read_to_string("/sys/class/net/eth1/address")
            .ok()
            .and_then(|s| Mac::parse(s.trim()))
            .map(|m| m.0)
            .unwrap_or([0; 6]);
        assert_eq!(local_al_mac(&values, &tx), expected);
    }

    #[test]
    fn discover_ports_excludes_unbridged_management_interface() {
        let mut values = Values::new();
        values.insert("Device.Ethernet.Interface.1.Name".into(), "lo".into());
        values.insert("Device.Ethernet.Interface.2.Name".into(), "eth0".into());
        values.insert("Device.Bridging.Bridge.1.Port.1.LowerLayers".into(), "Device.Ethernet.Interface.1.".into());
        let ports = discover_ports(&values, false);
        assert!(ports.iter().all(|(n, _, _)| n != "eth0"));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_bridge_or_port_prefers_master_bridge() {
        let dir = std::env::temp_dir().join(format!("dot1os-mesh-br-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("eth3")).unwrap();
        fs::create_dir_all(dir.join("eth4")).unwrap();
        std::os::unix::fs::symlink(dir.join("br1"), dir.join("eth3/master")).unwrap();
        assert_eq!(resolve_bridge_or_port(&dir, "eth3"), "br1");
        assert_eq!(resolve_bridge_or_port(&dir, "eth4"), "eth4");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_uplink_eth_up_checks_bridged_ethernet_ports_not_hardcoded_eth1() {
        let mut values = Values::new();
        values.insert("Device.IP.Interface.1.Alias".into(), "internet".into());
        values.insert("Device.IP.Interface.1.LowerLayers".into(), "Device.Ethernet.Interface.2".into());
        values.insert("Device.Ethernet.Interface.1.Name".into(), "lan".into());
        values.insert("Device.Ethernet.Interface.1.Alias".into(), "cpe-LAN".into());
        values.insert("Device.Ethernet.Interface.1.Status".into(), "Up".into());
        values.insert("Device.Ethernet.Interface.2.Name".into(), "wan".into());
        values.insert("Device.Ethernet.Interface.2.Status".into(), "Up".into());
        values.insert("Device.Bridging.Bridge.1.Port.1.ManagementPort".into(), "true".into());
        values.insert("Device.Bridging.Bridge.1.Port.2.Enable".into(), "true".into());
        values.insert(
            "Device.Bridging.Bridge.1.Port.2.LowerLayers".into(),
            "Device.Ethernet.Interface.[Alias==\"cpe-LAN\"]".into(),
        );
        assert!(is_uplink_eth_up(&values));

        values.insert("Device.Ethernet.Interface.1.Status".into(), "Down".into());
        assert!(!is_uplink_eth_up(&values));

        // Matches real Velop references using [Name=="lan"] and [Name=="wan"].
        values.insert("Device.IP.Interface.1.LowerLayers".into(), "Device.Ethernet.Interface.[Name==\"wan\"]".into());
        values.insert(
            "Device.Bridging.Bridge.1.Port.2.LowerLayers".into(),
            "Device.Ethernet.Interface.[Name==\"lan\"]".into(),
        );
        values.insert("Device.Ethernet.Interface.1.Status".into(), "Up".into());
        assert!(is_uplink_eth_up(&values));
        values.insert("Device.Ethernet.Interface.1.Status".into(), "Down".into());
        assert!(!is_uplink_eth_up(&values));
    }

    #[test]
    fn agent_wifi_ops_resolves_alias_ssid_references() {
        let mut values = Values::new();
        values.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "2.4GHz".into());
        values.insert("Device.WiFi.SSID.1.Alias".into(), "main1".into());
        values.insert("Device.WiFi.SSID.1.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.1.SSID".into(), "old".into());
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "true".into());
        values.insert("Device.WiFi.AccessPoint.1.SSIDReference".into(), "Device.WiFi.SSID.[Alias==\"main1\"]".into());
        values.insert("Device.WiFi.DataElements.Network.SSID.1.Alias".into(), "main1".into());
        values.insert("Device.WiFi.DataElements.Network.SSID.1.HaulType".into(), "Fronthaul".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.ModeEnabled".into(), "WPA3-Personal".into());
        let profiles = vec![BssProfile {
            band: Band::Ghz24,
            ssid: "dot1os-cudy".into(),
            auth: AuthMode::Wpa3,
            passphrase: "secret-passphrase".into(),
            map_ext: MAP_EXT_FRONTHAUL_BSS,
        }];
        let ops = build_agent_wifi_ops(&values, &profiles);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.WiFi.SSID.1.SSID" && value == "dot1os-cudy"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.WiFi.AccessPoint.1.Security.SAEPassphrase" && value == "secret-passphrase"
        )));
    }

    #[test]
    fn operating_channel_matches_per_radio_ruid() {
        let agent = [0x24, 0xf5, 0xa2, 0xbf, 0x01, 0x09];
        let ruid_2g = [0x22, 0xf5, 0xa2, 0xbf, 0x01, 0x0a];
        let ruid_5g = [0x2a, 0xf5, 0xa2, 0xbf, 0x01, 0x0b];
        let now = Instant::now();
        let mut engine = MeshEngine::new([0xd4, 0x0d, 0xab, 0xe2, 0x90, 0x66], SavedState::default());
        engine.remote_bss.insert(
            ruid_2g,
            RemoteBssInfo {
                al_mac: agent,
                bssid: ruid_2g,
                ssid: "dot1os-cudy".into(),
                op_class: 115,
                channel: 36,
                channel_util: 0,
                sta_count: 0,
                updated: now,
            },
        );
        engine.remote_bss.insert(
            ruid_5g,
            RemoteBssInfo {
                al_mac: agent,
                bssid: ruid_5g,
                ssid: "dot1os-cudy".into(),
                op_class: 115,
                channel: 36,
                channel_util: 0,
                sta_count: 0,
                updated: now,
            },
        );
        apply_operating_channel(&mut engine, agent, ruid_2g, &[(81, 11)], now);
        apply_operating_channel(&mut engine, agent, ruid_5g, &[(115, 40)], now);
        assert_eq!((engine.remote_bss[&ruid_2g].op_class, engine.remote_bss[&ruid_2g].channel), (81, 11));
        assert_eq!((engine.remote_bss[&ruid_5g].op_class, engine.remote_bss[&ruid_5g].channel), (115, 40));
        assert_eq!(
            lookup_remote_radio_channel(&engine.remote_radio_channels, agent, [0x2e, 0xf5, 0xa2, 0xbf, 0x01, 0x0a]),
            (81, 11)
        );
    }

    #[test]
    fn cached_op_time_refreshes_after_ntp_sync() {
        let mut cache = BTreeMap::new();
        let key = ("Device.1.Radio.1.".into(), 81, 11);
        assert_eq!(cached_op_time(&mut cache, key.clone(), Time(None)), Time(None));
        let synced = Time(Some(1_798_750_000));
        assert_eq!(cached_op_time(&mut cache, key.clone(), synced), synced);
        assert_eq!(cached_op_time(&mut cache, key, Time(Some(1_798_750_099))), synced);
    }

    #[test]
    fn build_agent_network_ops_converts_gateway_to_port_agnostic_extender() {
        let mut values = Values::new();
        values.insert("Device.Bridging.Bridge.1.Enable".into(), "true".into());
        values.insert("Device.Bridging.Bridge.1.Port.1.ManagementPort".into(), "true".into());
        values.insert("Device.Bridging.Bridge.1.Port.1.Alias".into(), "gateway".into());
        values.insert("Device.Bridging.Bridge.1.Port.1.PVID".into(), "1".into());
        values.insert("Device.Bridging.Bridge.1.Port.2.Alias".into(), "lan".into());
        values.insert("Device.Bridging.Bridge.1.Port.2.LowerLayers".into(), "Device.Ethernet.Interface.1".into());
        values.insert("Device.Bridging.Bridge.1.VLAN.1.VLANID".into(), "1".into());
        values.insert("Device.Ethernet.Interface.1.Name".into(), "lan".into());
        values.insert("Device.Ethernet.Interface.2.Name".into(), "wan".into());
        values.insert("Device.Ethernet.Interface.3.Name".into(), "lo".into());
        values.insert("Device.Ethernet.Interface.4.Name".into(), "eth0".into());
        values.insert("Device.IP.Interface.1.Alias".into(), "internet".into());
        values.insert("Device.IP.Interface.1.Enable".into(), "true".into());
        values.insert("Device.IP.Interface.1.LowerLayers".into(), "Device.Ethernet.Interface.2".into());
        values.insert("Device.IP.Interface.2.Alias".into(), "home".into());
        values.insert("Device.IP.Interface.2.Enable".into(), "true".into());
        values.insert("Device.IP.Interface.2.LowerLayers".into(), "Device.Bridging.Bridge.1.Port.1".into());
        values.insert("Device.IP.Interface.2.IPv4Address.1.Enable".into(), "true".into());
        values.insert("Device.DHCPv4.Client.1.Enable".into(), "true".into());
        values.insert("Device.DHCPv4.Client.1.Interface".into(), "Device.IP.Interface.1".into());
        values.insert("Device.DHCPv6.Client.1.Enable".into(), "true".into());
        values.insert("Device.DHCPv6.Client.1.Interface".into(), "Device.IP.Interface.1".into());

        let ops = build_agent_network_ops(&values);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.IP.Interface.1.Enable" && value == "false"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.IP.Interface.2.IPv4Address.1.Enable" && value == "false"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.DHCPv4.Client.1.Interface" && value == "Device.IP.Interface.2"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Set { path, value } if path == "Device.DHCPv6.Client.1.Enable" && value == "false"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Add { table, values, .. }
                if table == "Device.Bridging.Bridge.1.Port."
                    && values.get("Alias").map(String::as_str) == Some("agent-eth2")
                    && values.get("LowerLayers").map(String::as_str) == Some("Device.Ethernet.Interface.2")
                    && values.get("PVID").map(String::as_str) == Some("1")
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::Add { table, values, .. }
                if table == "Device.Bridging.Bridge.1.VLANPort."
                    && values.get("Alias").map(String::as_str) == Some("agent-eth2-vlan")
                    && values.get("VLAN").map(String::as_str) == Some("Device.Bridging.Bridge.1.VLAN.1")
                    && values.get("Port").map(String::as_str)
                        == Some("Device.Bridging.Bridge.1.Port.[Alias==\"agent-eth2\"]")
                    && values.get("Untagged").map(String::as_str) == Some("true")
        )));
        assert!(!ops.iter().any(|op| matches!(
            op,
            Op::Add { values, .. }
                if values.get("Alias").is_some_and(|a| a.contains("eth3") || a.contains("eth4"))
        )));

        // Simulate committed state and verify second pass is idempotent.
        values.insert("Device.IP.Interface.1.Enable".into(), "false".into());
        values.insert("Device.IP.Interface.2.IPv4Address.1.Enable".into(), "false".into());
        values.insert("Device.DHCPv4.Client.1.Interface".into(), "Device.IP.Interface.2".into());
        values.insert("Device.DHCPv6.Client.1.Enable".into(), "false".into());
        values.insert("Device.Bridging.Bridge.1.Port.3.Alias".into(), "agent-eth2".into());
        values.insert("Device.Bridging.Bridge.1.Port.3.LowerLayers".into(), "Device.Ethernet.Interface.2".into());
        assert!(build_agent_network_ops(&values).is_empty());

        // Once IP.Interface.1 is disabled, wan is a valid bridged uplink Ethernet port.
        values.insert("Device.Ethernet.Interface.2.Status".into(), "Up".into());
        values.insert("Device.Ethernet.Interface.1.Status".into(), "Down".into());
        values.insert("Device.Bridging.Bridge.1.Port.3.Enable".into(), "true".into());
        assert!(is_uplink_eth_up(&values));
        assert_eq!(up_bridged_eth_devs(&values), (Some("br1".into()), vec!["wan".into()]));
    }

    #[test]
    fn controller_seen_on_eth_distinguishes_controller_port_from_local_client_port() {
        let dir = std::env::temp_dir().join(format!("dot1os-mesh-fdb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("br1")).unwrap();
        fs::create_dir_all(dir.join("lan/brport")).unwrap();
        fs::create_dir_all(dir.join("bsta1/brport")).unwrap();
        fs::write(dir.join("lan/brport/port_no"), "0x2\n").unwrap();
        fs::write(dir.join("bsta1/brport/port_no"), "0x8\n").unwrap();

        let ctrl_al = [0xd4, 0x0d, 0xab, 0xe2, 0x90, 0x66];
        let laptop_mac = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01];
        let fdb_entry = |mac: [u8; 6], port_no: u16, is_local: u8| {
            let mut b = [0u8; 16];
            b[..6].copy_from_slice(&mac);
            b[6] = (port_no & 0xff) as u8;
            b[7] = is_local;
            b[12] = (port_no >> 8) as u8;
            b
        };
        let up_eth = vec!["lan".to_string()];

        // Controller MAC learned on lan -> true.
        fs::write(dir.join("br1/brforward"), fdb_entry(ctrl_al, 2, 0)).unwrap();
        assert_eq!(controller_seen_on_eth(&dir, "br1", &up_eth, ctrl_al), Some(true));

        // Controller MAC learned on bsta1 while a laptop is on lan -> false.
        let mut both = fdb_entry(ctrl_al, 8, 0).to_vec();
        both.extend_from_slice(&fdb_entry(laptop_mac, 2, 0));
        fs::write(dir.join("br1/brforward"), both).unwrap();
        assert_eq!(controller_seen_on_eth(&dir, "br1", &up_eth, ctrl_al), Some(false));

        // Controller MAC learned on both bsta1 (VLAN 20) and lan (VLAN 10) -> true.
        let mut multi_vlan = fdb_entry(ctrl_al, 8, 0).to_vec();
        multi_vlan.extend_from_slice(&fdb_entry(ctrl_al, 2, 0));
        fs::write(dir.join("br1/brforward"), multi_vlan).unwrap();
        assert_eq!(controller_seen_on_eth(&dir, "br1", &up_eth, ctrl_al), Some(true));

        // Controller MAC absent from FDB -> false.
        fs::write(dir.join("br1/brforward"), fdb_entry(laptop_mac, 2, 0)).unwrap();
        assert_eq!(controller_seen_on_eth(&dir, "br1", &up_eth, ctrl_al), Some(false));

        // Missing brforward -> None (fallback to link-up check).
        let _ = fs::remove_file(dir.join("br1/brforward"));
        assert_eq!(controller_seen_on_eth(&dir, "br1", &up_eth, ctrl_al), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefers_channels_in_use_and_exact_unassoc_ssid_and_media_type() {
        let mut v = Values::new();
        v.insert("Device.WiFi.Radio.1.Channel".into(), "40".into());
        v.insert("Device.WiFi.Radio.1.ChannelsInUse".into(), "48".into());
        v.insert("Device.WiFi.Radio.1.OperatingFrequencyBand".into(), "5GHz".into());
        v.insert("Device.WiFi.Radio.1.CurrentOperatingChannelBandwidth".into(), "80MHz".into());
        let op = read_current_op_class(&v, "Device.WiFi.Radio.1.").unwrap();
        assert_eq!((op.Class.0, op.Channel.0), (128, 48));

        let agent = [0x24, 0xf5, 0xa2, 0xbf, 0x01, 0x09];
        let mut rbss = BTreeMap::new();
        let now = Instant::now();
        rbss.insert(
            [0x02, 0, 0, 0, 2, 1],
            RemoteBssInfo {
                al_mac: agent,
                bssid: [0x02, 0, 0, 0, 2, 1],
                ssid: "Guest".into(),
                op_class: 115,
                channel: 36,
                channel_util: 0,
                sta_count: 0,
                updated: now,
            },
        );
        rbss.insert(
            [0x02, 0, 0, 0, 2, 2],
            RemoteBssInfo {
                al_mac: agent,
                bssid: [0x02, 0, 0, 0, 2, 2],
                ssid: "Main".into(),
                op_class: 115,
                channel: 36,
                channel_util: 0,
                sta_count: 0,
                updated: now,
            },
        );
        assert_eq!(match_unassoc_bss(&rbss, agent, 36, "Main").map(|x| x.0), Some([0x02, 0, 0, 0, 2, 2]));
        assert_eq!(match_unassoc_bss(&rbss, agent, 44, "Main"), None);

        v.insert("Device.WiFi.EndPoint.1.SSIDReference".into(), "Device.WiFi.SSID.4".into());
        v.insert("Device.WiFi.SSID.4.LowerLayers".into(), "Device.WiFi.Radio.3".into());
        v.insert("Device.WiFi.Radio.3.OperatingStandards".into(), "a,n,ac".into());
        assert_eq!(backhaul_wifi_media(&v), (MEDIA_WIFI_5G_AC, "IEEE 802.11ac"));
        assert_eq!(decode_media_type(MEDIA_WIFI_5G_AC), "IEEE 802.11ac");
        assert_eq!(decode_media_type(MEDIA_WIFI_5G_AX), "IEEE 802.11ax");

        let mut excluded = BTreeSet::new();
        excluded.insert([0x24, 0xf5, 0xa2, 0xbf, 0x01, 0x09]);
        assert!(is_mesh_node_mac([0xa2, 0xf5, 0xa2, 0xbf, 0x01, 0x0c], &excluded));
        assert!(!is_mesh_node_mac([0x52, 0x97, 0x19, 0x2a, 0xf4, 0x8f], &excluded));
    }

    #[test]
    fn enrolled_agent_stays_joined_before_wifi_loads_aps() {
        let saved =
            SavedState { enrolled_controller: Some([0xd4, 0x0d, 0xab, 0xe2, 0x90, 0x66]), ..SavedState::default() };
        let mut engine = MeshEngine::new([0; 6], saved);
        let mut values = Values::new();
        values.insert(ROLE_PATH.into(), "Agent".into());
        engine.ensure_mode(&values, [0x24, 0xf5, 0xa2, 0xbf, 0x01, 0x09]);
        assert_eq!(engine.join_state, JoinState::Joined);
        assert_eq!(engine.mesh_state, MeshState::Connected);
        assert_eq!(engine.wps_status, WpsStatus::Configured);
    }

    #[test]
    fn probe_eth_uplinks_sends_only_on_eth_ifindexes() {
        use std::cell::RefCell;

        struct RecordingTx {
            all_calls: RefCell<usize>,
            on_calls: RefCell<Vec<u32>>,
        }
        impl Transport for RecordingTx {
            fn sync_ports(&mut self, _: &[(String, u32, [u8; 6])]) {}
            fn send_all(&self, _: &[u8]) {
                *self.all_calls.borrow_mut() += 1;
            }
            fn send_on(&self, ifindex: u32, _: &[u8]) {
                self.on_calls.borrow_mut().push(ifindex);
            }
            fn recv(&mut self) -> Vec<([u8; 6], Vec<u8>)> {
                Vec::new()
            }
            fn first_mac(&self) -> Option<[u8; 6]> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!("dot1os-mesh-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("eth1")).unwrap();
        fs::create_dir_all(dir.join("eth2")).unwrap();
        fs::write(dir.join("eth1/ifindex"), "11\n").unwrap();
        fs::write(dir.join("eth2/ifindex"), "12\n").unwrap();

        let tx = RecordingTx { all_calls: RefCell::new(0), on_calls: RefCell::new(Vec::new()) };
        let frame = [0u8; 60];
        probe_eth_uplinks(&dir, &["eth1".into(), "eth2".into(), "missing".into()], &frame, &tx);
        assert_eq!(*tx.all_calls.borrow(), 0);
        assert_eq!(*tx.on_calls.borrow(), vec![11, 12]);

        let fallback_tx = RecordingTx { all_calls: RefCell::new(0), on_calls: RefCell::new(Vec::new()) };
        probe_eth_uplinks(&dir, &["missing".into()], &frame, &fallback_tx);
        assert_eq!(*fallback_tx.all_calls.borrow(), 1);
        assert!(fallback_tx.on_calls.borrow().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_ap_for_sta_picks_matching_radio_ap() {
        let mut values = Values::new();
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "true".into());
        values.insert("Device.WiFi.AccessPoint.3.AssociatedDevice.1.Active".into(), "true".into());
        values.insert("Device.WiFi.AccessPoint.3.AssociatedDevice.1.MACAddress".into(), "02:00:00:00:00:aa".into());
        assert_eq!(
            find_ap_for_sta(&values, [0x02, 0x00, 0x00, 0x00, 0x00, 0xaa]).as_deref(),
            Some("Device.WiFi.AccessPoint.3.")
        );
        assert_eq!(find_ap_for_sta(&values, [0x02, 0, 0, 0, 9, 9]), None);
    }

    #[test]
    fn forward_agent_beacon_report_encodes_0x8012_to_controller() {
        use std::cell::RefCell;

        struct CaptureTx(RefCell<Vec<Vec<u8>>>);
        impl Transport for CaptureTx {
            fn sync_ports(&mut self, _: &[(String, u32, [u8; 6])]) {}
            fn send_all(&self, frame: &[u8]) {
                self.0.borrow_mut().push(frame.to_vec());
            }
            fn recv(&mut self) -> Vec<([u8; 6], Vec<u8>)> {
                Vec::new()
            }
            fn first_mac(&self) -> Option<[u8; 6]> {
                None
            }
        }

        let ctrl_al = [0xd4, 0x0d, 0xab, 0xe2, 0x90, 0x66];
        let agent_al = [0x24, 0xf5, 0xa2, 0xbf, 0x01, 0x09];
        let sta_mac = [0x52, 0x97, 0x19, 0x2a, 0xf4, 0x8f];
        let bssid = [0x8a, 0x0c, 0x43, 0x26, 0x60, 0x30];
        let saved = SavedState { enrolled_controller: Some(ctrl_al), ..SavedState::default() };
        let mut engine = MeshEngine::new(agent_al, saved);
        let now = Instant::now();
        engine.pending_beacon_queries.insert(sta_mac, (ctrl_al, 4242, 124, 153, now));

        let mut ev = Values::new();
        ev.insert("MACAddress".into(), Mac(sta_mac).to_string());
        ev.insert("BSSID".into(), Mac(bssid).to_string());
        ev.insert("SignalStrength".into(), "140".into());

        let tx = CaptureTx(RefCell::new(Vec::new()));
        forward_agent_beacon_report(&mut engine, &ev, &tx, now);
        let frames = tx.0.borrow();
        assert_eq!(frames.len(), 1);
        let frag = cmdu::decode_frame(&frames[0]).unwrap();
        let (_, _, decoded) = Reassembler::default().push(frag, now).unwrap();
        assert_eq!(decoded.msg_type, MSG_BEACON_METRICS_RESPONSE);
        assert_eq!(decoded.mid, 4242);
        let tlv = Tlv::decode(&decoded.tlvs[0]);
        match tlv {
            Tlv::BeaconMetricsResponse { sta_mac: s, status, elements } => {
                assert_eq!(s, sta_mac);
                assert_eq!(status, 0);
                assert_eq!(elements.len(), 1);
                assert_eq!(elements[0].len(), 21);
                assert_eq!((elements[0][0], elements[0][1], elements[0][13]), (124, 153, 140));
                assert_eq!(&elements[0][15..21], &bssid);
            }
            other => panic!("unexpected TLV: {other:?}"),
        }
    }
}
