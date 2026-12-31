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
    Agent, AgentAction, AuthMode, BackhaulHealth, BackhaulPath, Band, BssProfile, Controller, ControllerAction,
    ControllerConfig, DEFAULT_ETH_DEBOUNCE, EthernetDebounce, LinkMetricEntry, MAP_EXT_BACKHAUL_BSS,
    MAP_EXT_FRONTHAUL_BSS, MAX_ETH_MTU, MSG_BACKHAUL_STEERING_REQUEST, MSG_LINK_METRIC_RESPONSE,
    MSG_MULTI_AP_POLICY_CONFIG_REQUEST, MULTICAST_1905, MidCache, OnboardingEvent, RadioInfo, Reassembler,
    TopologySteerer, classify_backhaul_health, cmdu, generate_backhaul_passphrase, generate_backhaul_ssid,
    should_enter_agent, tlv::Tlv,
};
use dot1os_sdk::{Bus, Mac, Next, Number, Object, Picture, Time, Values, Wrong};
use objects::{
    AGENT_ONBOARD, BACKHAUL_CHANGE, BackhaulChanged, BackhaulState, BackhaulStats, Bss, ControllerOpMode, Fault,
    JoinState, MeshState, NETWORK, NODES, NetConfig, NetState, NodeRadio, NodeState, NodeWpsConfig, NodeWpsState,
    ONBOARD_FAULT, Onboarded, Past, ROLE_PATH, Role, STEERED, Station, WpsStatus,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::thread;
use std::time::{Duration, Instant};
use transport::{LinuxTransport, Transport};

const WATCHED: &[&str] = &[
    "Device.WiFi.",
    "Device.Ethernet.Interface.",
    "Device.IP.Interface.",
    "Device.Bridging.",
    "Device.DHCPv4.Client.",
    "Device.DeviceInfo.",
];
const POLL_EVERY: Duration = Duration::from_millis(100);
const HISTORY_PER_STA: usize = 16;
const HISTORY_MAX_STA: usize = 256;
const CONFIRM_FOR: Duration = Duration::from_secs(5);
const FAULT_FOR: Duration = Duration::from_secs(10);
const METRIC_INTERVAL: Duration = Duration::from_secs(10);
const MEDIA_ETH_GBE: u16 = 0x0001;
const MEDIA_WIFI_5G: u16 = 0x0107;

struct StaEntry {
    mac: Mac,
    row: u32,
    seq: u32,
    entries: VecDeque<(u32, Past)>,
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
                self.devices.push(StaEntry { mac, row: self.last, seq: 0, entries: VecDeque::new() });
                self.devices.len() - 1
            }
        };
        &mut self.devices[pos]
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
        let entry = self.entry_mut(mac);
        entry.seq += 1;
        entry.entries.push_back((entry.seq, past));
        if entry.entries.len() > HISTORY_PER_STA {
            entry.entries.pop_front();
        }
    }

    fn show(&mut self, picture: &mut Picture, bss_row: &str, connected: &[Mac]) {
        for &mac in connected {
            let entry = self.entry_mut(mac);
            let sta_row = format!("{bss_row}STA.{}.", entry.row);
            picture.say(&sta_row, &Station { MACAddress: mac });
            for (n, past) in &entry.entries {
                picture.say(&format!("{sta_row}MultiAPSTA.SteeringHistory.{n}."), past);
            }
        }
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
    backhaul_health: BackhaulHealth,
    last_metric_sent: Option<Instant>,
    last_policy_sent: Option<(u16, String)>,
    agent_backhaul: BTreeMap<[u8; 6], AgentBackhaulInfo>,
    mid: u16,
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
            backhaul_health: BackhaulHealth::Connected,
            last_metric_sent: None,
            last_policy_sent: None,
            agent_backhaul: BTreeMap::new(),
            mid: 1000,
        }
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
                if self.saved.enrolled_controller.is_some() && !profiles.is_empty() {
                    agent.mark_configured(true);
                    self.last_profiles = profiles;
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
    let mut commit_id = 1u64;
    let mut last_ports = Vec::<(String, u32, [u8; 6])>::new();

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

        // Controller pushes 802.1Q traffic separation policy to enrolled agents when configured.
        if engine.effective_role == Role::Controller {
            let cfg = NetConfig::read(&bus.values, NETWORK);
            let policy_key = (cfg.PrimaryVLANID.0 as u16, cfg.TrafficSeparation.0.clone());
            if !engine.saved.enrolled_agents.is_empty()
                && (policy_key.0 > 0 || !policy_key.1.is_empty())
                && engine.last_policy_sent.as_ref() != Some(&policy_key)
            {
                let ssid_vlans = parse_traffic_separation(&policy_key.1);
                let mid = engine.next_mid();
                let mut tlvs = Vec::new();
                if policy_key.0 > 0 {
                    tlvs.push(Tlv::Default8021QSettings { primary_vlan_id: policy_key.0, default_pcp: 0 }.encode());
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
        }

        // Agent runs Ethernet debounce (loop prevention) and sends periodic Link Metric reports.
        if engine.effective_role == Role::Agent {
            let eth_up = is_uplink_eth_up(&bus.values);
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
                let media = match new_path {
                    BackhaulPath::Ethernet => "IEEE 802.3ab",
                    BackhaulPath::Wireless => "IEEE 802.11ax",
                    BackhaulPath::Down => "",
                };
                bus.event(
                    BACKHAUL_CHANGE,
                    &BackhaulChanged {
                        ID: Mac(engine.al_mac),
                        BackhaulMACAddress: Mac(engine.saved.enrolled_controller.unwrap_or([0; 6]))
                            .to_string()
                            .as_str()
                            .into(),
                        BackhaulMediaType: media.into(),
                    },
                )?;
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
                let media_code =
                    if engine.eth_debounce.active() == BackhaulPath::Ethernet { MEDIA_ETH_GBE } else { MEDIA_WIFI_5G };
                let mid = engine.next_mid();
                let msg = cmdu::Cmdu::new(
                    MSG_LINK_METRIC_RESPONSE,
                    mid,
                    false,
                    vec![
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
                if !radio_rows.contains_key(&place)
                    && let Some(row) = bus.find(&format!("{local_row}Radio."), &place)?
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
            publish(&mut bus, &mut engine, &local_row, &radio_rows, &agent_rows, now)?;
        }

        match bus.next(POLL_EVERY)? {
            Next::Check(id, wanted) => bus.answer(id, check(&wanted))?,
            Next::Run(id, path, args) => {
                if path.ends_with(".InitiateWPSPBC()") {
                    let result = if let Some(ctrl) = &mut engine.controller {
                        let acts = ctrl.open_wps(Instant::now());
                        apply_controller_actions(&mut engine, acts, &mut tx, &mut bus, &mut agent_rows)?;
                        Ok(Picture::default())
                    } else if let Some(agent) = &mut engine.agent {
                        agent.request_reconfig();
                        engine.wps_status = WpsStatus::InProgress;
                        engine.join_state = JoinState::Waiting;
                        Ok(Picture::default())
                    } else {
                        Err("mesh role not active".into())
                    };
                    bus.ran(id, result)?;
                } else if path.ends_with(".SteerWiFiBackhaul()") {
                    let result = handle_steer_backhaul(&mut engine, &path, &args, &agent_rows, &mut tx, &mut bus);
                    bus.ran(id, result)?;
                } else {
                    bus.ran(id, Err("unknown mesh command".into()))?;
                }
            }
            Next::Event { path, values } if path == STEERED => engine.history.push(&values),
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
            } else if let Some(agent) = &mut engine.agent {
                agent.request_reconfig();
                engine.wps_status = WpsStatus::InProgress;
                engine.join_state = JoinState::Waiting;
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
                OnboardingEvent::Accepted { al_mac, via_allowlist, already_enrolled } => {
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
                    bus.event(
                        AGENT_ONBOARD,
                        &Onboarded {
                            ID: Mac(al_mac),
                            Role: "Agent".into(),
                            ViaAllowlist: via_allowlist,
                            AlreadyEnrolled: already_enrolled,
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
                        let media = if entry.media_type == MEDIA_ETH_GBE { "IEEE 802.3ab" } else { "IEEE 802.11ax" };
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
                            bus.event(
                                BACKHAUL_CHANGE,
                                &BackhaulChanged {
                                    ID: Mac(agent),
                                    BackhaulMACAddress: Mac(neighbor_al).to_string().as_str().into(),
                                    BackhaulMediaType: media.into(),
                                },
                            )?;
                        }
                    }
                }
                OnboardingEvent::Configured { .. }
                | OnboardingEvent::TrafficPolicy { .. }
                | OnboardingEvent::BackhaulSteerRequested { .. }
                | OnboardingEvent::BackhaulSteerResult { .. }
                | OnboardingEvent::OperatingChannel { .. } => {}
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
                let mut ops = build_agent_wifi_ops(&bus.values, if fh.is_empty() { &profiles } else { &fh });
                ops.extend(build_agent_backhaul_ops(&bus.values, &profiles));
                if !ops.is_empty() {
                    bus.commit_local(commit_id, ops)?;
                    commit_id += 1;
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
                    bus.commit_local(
                        commit_id,
                        vec![Op::Set {
                            path: "Device.WiFi.EndPoint.1.X_ISPX-CO_TargetBSSID".into(),
                            value: Mac(target_bssid).to_string(),
                        }],
                    )?;
                    commit_id += 1;
                }
            }
            AgentAction::Event(_) => {}
        }
    }
    Ok(commit_id)
}

fn publish(
    bus: &mut Bus<button::ButtonEvent>,
    engine: &mut MeshEngine,
    local_row: &str,
    radio_rows: &BTreeMap<String, String>,
    agent_rows: &BTreeMap<[u8; 6], String>,
    _now: Instant,
) -> io::Result<()> {
    let mut pic = Picture::default();
    let op_mode = if engine.effective_role == Role::Agent {
        ControllerOpMode::SupportedNotEnabled
    } else {
        ControllerOpMode::Running
    };
    let (maker, model, serial) = read_identity(&bus.values);
    let version = bus.values.get("Device.DeviceInfo.SoftwareVersion").map(String::as_str).unwrap_or("");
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

    // Mirror local radio, BSS, STA, and steering history rows under Device.1.
    for (place, rrow) in radio_rows {
        let rmac = radio_mac(&bus.values, place).unwrap_or(engine.al_mac);
        pic.say(rrow, &objects::NodeRadioId { ID: base64(&rmac).as_str().into() });
        let radio_row = find_radio_row(&bus.values, place);
        let Some(radio_row) = radio_row else { continue };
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
            let stas = read_associated_stas(&bus.values, &srow);
            engine.history.show(&mut pic, &bss_row, &stas);
        }
    }

    // Publish local backhaul telemetry on Agent nodes (TR-181 2.22.0 non-deleted paths only).
    if engine.effective_role == Role::Agent {
        let path = engine.eth_debounce.active();
        let (rcpi, phy_rate, peer_mac) = read_agent_uplink_metrics(&bus.values, path);
        let media = match path {
            BackhaulPath::Ethernet => "IEEE 802.3ab",
            BackhaulPath::Wireless => "IEEE 802.11ax",
            BackhaulPath::Down => "",
        };
        let al = engine.saved.enrolled_controller.unwrap_or([0; 6]);
        let bmac = peer_mac.unwrap_or(al);
        pic.say(
            &format!("{local_row}MultiAPDevice.Backhaul."),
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

    // Publish enrolled remote EasyMesh agents as Device.{2+}.
    for (&mac, row) in agent_rows {
        pic.say(row, &objects::NodeId { ID: Mac(mac).to_string().as_str().into() });
        pic.say(
            row,
            &NodeState {
                ControllerOperationMode: ControllerOpMode::SupportedNotEnabled,
                Manufacturer: "".into(),
                ManufacturerModel: "".into(),
                SerialNumber: "".into(),
                SoftwareVersion: "".into(),
                MeshState: MeshState::Connected,
                JoinState: JoinState::Joined,
            },
        );
        pic.say(&format!("{row}WPS."), &NodeWpsState { Status: WpsStatus::Configured });
        if let Some(info) = engine.agent_backhaul.get(&mac) {
            pic.say(
                &format!("{row}MultiAPDevice.Backhaul."),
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
    }
    bus.show(pic)
}

fn discover_ports(values: &Values, include_wan: bool) -> Vec<(String, u32, [u8; 6])> {
    let wan_eth = if include_wan {
        None
    } else {
        row_prefixes(values, "Device.IP.Interface.").into_iter().find_map(|row| {
            let alias = values.get(&format!("{row}Alias"))?;
            if alias == "internet" { values.get(&format!("{row}LowerLayers")).cloned() } else { None }
        })
    };
    let mut ports = Vec::new();
    for row in row_prefixes(values, "Device.Ethernet.Interface.") {
        if let Some(ref wan) = wan_eth
            && wan.trim_end_matches('.') == row.trim_end_matches('.')
        {
            continue;
        }
        let Some(name) = values.get(&format!("{row}Name")).filter(|n| !n.is_empty()) else { continue };
        let mac = values
            .get(&format!("{row}MACAddress"))
            .and_then(|s| Mac::parse(s))
            .map(|m| m.0)
            .filter(|m| *m != [0; 6])
            .or_else(|| {
                fs::read_to_string(format!("/sys/class/net/{name}/address"))
                    .ok()
                    .and_then(|s| Mac::parse(s.trim()))
                    .map(|m| m.0)
            })
            .unwrap_or([0; 6]);
        let ifindex = fs::read_to_string(format!("/sys/class/net/{name}/ifindex"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if ifindex > 0 {
            ports.push((name.clone(), ifindex, mac));
        }
    }
    // Also bind 0x893a on active 4-address WDS backhaul STA interfaces and WDS AP child links.
    if let Ok(entries) = fs::read_dir("/sys/class/net") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("bsta") || name.contains(".sta")) {
                continue;
            }
            if ports.iter().any(|(n, _, _)| n == &name) {
                continue;
            }
            let ifindex = fs::read_to_string(entry.path().join("ifindex"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let mac = fs::read_to_string(entry.path().join("address"))
                .ok()
                .and_then(|s| Mac::parse(s.trim()))
                .map(|m| m.0)
                .unwrap_or([0; 6]);
            if ifindex > 0 {
                ports.push((name, ifindex, mac));
            }
        }
    }
    ports
}

fn local_al_mac(values: &Values, tx: &dyn Transport) -> [u8; 6] {
    for row in row_prefixes(values, "Device.Ethernet.Interface.") {
        if let Some(mac) = values.get(&format!("{row}MACAddress")).and_then(|s| Mac::parse(s))
            && mac.0 != [0; 6]
        {
            return mac.0;
        }
    }
    if let Some(mac) = tx.first_mac()
        && mac != [0; 6]
    {
        return mac;
    }
    for name in ["eth1", "br1"] {
        if let Ok(text) = fs::read_to_string(format!("/sys/class/net/{name}/address"))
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
    let dev_prefix = path.strip_suffix("SteerWiFiBackhaul()").unwrap_or("");
    let Some((&agent_mac, _)) = agent_rows.iter().find(|(_, row)| row.as_str() == dev_prefix) else {
        return Err("unknown mesh agent".into());
    };
    let mid = engine.next_mid();
    let msg = cmdu::Cmdu::new(
        MSG_BACKHAUL_STEERING_REQUEST,
        mid,
        false,
        vec![
            Tlv::BackhaulSteeringRequest { sta_mac: agent_mac, target_bssid: target.0, op_class: 115, channel: 36 }
                .encode(),
        ],
    );
    for frame in msg.encode_frames(engine.al_mac, agent_mac, MAX_ETH_MTU) {
        tx.send_all(&frame);
    }
    let _ = bus.event(
        BACKHAUL_CHANGE,
        &BackhaulChanged {
            ID: Mac(agent_mac),
            BackhaulMACAddress: target.to_string().as_str().into(),
            BackhaulMediaType: "IEEE 802.11ax".into(),
        },
    );
    Ok(Picture::default())
}

fn parse_traffic_separation(spec: &str) -> Vec<(String, u16)> {
    let mut out = Vec::new();
    for item in spec.split(',') {
        let Some((ssid, vid)) = item.trim().split_once(':') else { continue };
        let Ok(vid) = vid.trim().parse::<u16>() else { continue };
        if !ssid.trim().is_empty() && (1..=4094).contains(&vid) {
            out.push((ssid.trim().to_string(), vid));
        }
    }
    out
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

fn is_uplink_eth_up(values: &Values) -> bool {
    for row in row_prefixes(values, "Device.Ethernet.Interface.") {
        if values.get(&format!("{row}Name")).is_some_and(|n| n == "eth1") {
            return values.get(&format!("{row}Status")).is_some_and(|s| s == "Up");
        }
    }
    false
}

fn read_agent_uplink_metrics(values: &Values, path: BackhaulPath) -> (u8, u32, Option<[u8; 6]>) {
    match path {
        BackhaulPath::Ethernet => (255, 1000, None),
        BackhaulPath::Down => (255, 0, None),
        BackhaulPath::Wireless => {
            let bssid = values.get("Device.WiFi.EndPoint.1.BSSID").and_then(|s| Mac::parse(s)).map(|m| m.0);
            let dbm = values.get("Device.WiFi.EndPoint.1.SignalStrength").and_then(|s| s.parse::<i32>().ok());
            let rcpi = dbm.map(|d| ((d + 110) * 2).clamp(0, 220) as u8).unwrap_or(255);
            let rate_kbps = values
                .get("Device.WiFi.EndPoint.1.LastDataDownlinkRate")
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
    row_prefixes(values, "Device.WiFi.AccessPoint.")
        .into_iter()
        .find(|ap| {
            values
                .get(&format!("{ap}SSIDReference"))
                .is_some_and(|r| r.trim_end_matches('.') == ssid_row.trim_end_matches('.'))
        })
        .and_then(|ap| values.get(&format!("{ap}X_ISPX-CO_MultiAP")))
        .and_then(|v| v.parse::<u8>().ok())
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
                values
                    .get(&format!("{s}LowerLayers"))
                    .is_some_and(|l| l.trim_end_matches('.') == row.trim_end_matches('.'))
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
    let target = aps
        .iter()
        .find(|ap| values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "1"))
        .or_else(|| aps.iter().find(|ap| values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "3")));
    let Some(ap) = target else { return Vec::new() };
    let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference")) else { return Vec::new() };
    let ssid_row = format!("{}.", ssid_ref.trim_end_matches('.'));
    let mut ops = Vec::new();
    let is_dedicated = values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "1");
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
        if values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "1") {
            continue;
        }
        let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference")) else { continue };
        let ssid_row = format!("{}.", ssid_ref.trim_end_matches('.'));
        let Some(ssid) = values.get(&format!("{ssid_row}SSID")).filter(|s| !s.is_empty()) else { continue };
        let Some(radio_ref) = values.get(&format!("{ssid_row}LowerLayers")) else { continue };
        let radio_row = format!("{}.", radio_ref.trim_end_matches('.'));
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
            if values.get(&format!("{ap}X_ISPX-CO_MultiAP")).is_some_and(|v| v == "1") {
                return false;
            }
            let Some(ssid_ref) = values.get(&format!("{ap}SSIDReference")) else { return false };
            let ssid_row = format!("{}.", ssid_ref.trim_end_matches('.'));
            let Some(radio_ref) = values.get(&format!("{ssid_row}LowerLayers")) else { return false };
            let radio_row = format!("{}.", radio_ref.trim_end_matches('.'));
            values.get(&format!("{radio_row}OperatingFrequencyBand")).is_some_and(|b| b == profile.band.as_name())
        });
        let Some(ap) = matching_ap else { continue };
        used_aps.insert(ap.clone());
        let ssid_row = format!("{}.", values[&format!("{ap}SSIDReference")].trim_end_matches('.'));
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
            values
                .get(&format!("{s}LowerLayers"))
                .is_some_and(|l| l.trim_end_matches('.') == radio_row.trim_end_matches('.'))
        })
        .and_then(|s| values.get(&format!("{s}BSSID")).and_then(|m| Mac::parse(m)))
        .map(|m| m.0)
}

fn read_ssids_on_radio(values: &Values, radio_row: &str) -> Vec<(String, String, Mac, String)> {
    let mut out = Vec::new();
    for srow in row_prefixes(values, "Device.WiFi.SSID.") {
        if !values
            .get(&format!("{srow}LowerLayers"))
            .is_some_and(|l| l.trim_end_matches('.') == radio_row.trim_end_matches('.'))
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

fn read_associated_stas(values: &Values, ssid_row: &str) -> Vec<Mac> {
    let mut out = Vec::new();
    let ap_row = row_prefixes(values, "Device.WiFi.AccessPoint.").into_iter().find(|ap| {
        values
            .get(&format!("{ap}SSIDReference"))
            .is_some_and(|r| r.trim_end_matches('.') == ssid_row.trim_end_matches('.'))
    });
    let Some(ap_row) = ap_row else { return out };
    for sta_row in row_prefixes(values, &format!("{ap_row}AssociatedDevice.")) {
        if values.get(&format!("{sta_row}Active")).is_some_and(|a| a == "true")
            && let Some(mac) = values.get(&format!("{sta_row}MACAddress")).and_then(|s| Mac::parse(s))
        {
            out.push(mac);
        }
    }
    out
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
    fn parses_traffic_separation_and_ignores_invalid_entries() {
        let parsed = parse_traffic_separation("Main:10, Guest:20, bad, Zero:0, TooHigh:4095, :30, Open:abc");
        assert_eq!(parsed, vec![("Main".to_string(), 10), ("Guest".to_string(), 20)]);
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
        for (i, multi_ap) in [(1, "1"), (2, "2"), (3, "0")] {
            values.insert(format!("Device.WiFi.SSID.{i}.LowerLayers"), "Device.WiFi.Radio.1".into());
            values.insert(format!("Device.WiFi.SSID.{i}.Enable"), "true".into());
            values.insert(format!("Device.WiFi.SSID.{i}.SSID"), format!("Old{i}"));
            values.insert(format!("Device.WiFi.AccessPoint.{i}.Enable"), "true".into());
            values.insert(format!("Device.WiFi.AccessPoint.{i}.SSIDReference"), format!("Device.WiFi.SSID.{i}"));
            values.insert(format!("Device.WiFi.AccessPoint.{i}.X_ISPX-CO_MultiAP"), multi_ap.into());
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
        values.insert("Device.WiFi.SSID.1.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.1.SSID".into(), "Main".into());
        values.insert("Device.WiFi.AccessPoint.1.Enable".into(), "true".into());
        values.insert("Device.WiFi.AccessPoint.1.SSIDReference".into(), "Device.WiFi.SSID.1".into());
        values.insert("Device.WiFi.AccessPoint.1.X_ISPX-CO_MultiAP".into(), "2".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.ModeEnabled".into(), "WPA3-Personal".into());
        values.insert("Device.WiFi.AccessPoint.1.Security.SAEPassphrase".into(), "main-pass".into());

        values.insert("Device.WiFi.SSID.2.LowerLayers".into(), "Device.WiFi.Radio.1".into());
        values.insert("Device.WiFi.SSID.2.Enable".into(), "false".into());
        values.insert("Device.WiFi.SSID.2.SSID".into(), "Placeholder".into());
        values.insert("Device.WiFi.AccessPoint.2.Enable".into(), "false".into());
        values.insert("Device.WiFi.AccessPoint.2.SSIDReference".into(), "Device.WiFi.SSID.2".into());
        values.insert("Device.WiFi.AccessPoint.2.X_ISPX-CO_MultiAP".into(), "1".into());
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
        w.insert("Device.WiFi.EndPoint.1.BSSID".into(), "02:aa:bb:cc:dd:ee".into());
        w.insert("Device.WiFi.EndPoint.1.SignalStrength".into(), "-65".into());
        w.insert("Device.WiFi.EndPoint.1.LastDataDownlinkRate".into(), "866700".into());
        assert_eq!(
            read_agent_uplink_metrics(&w, BackhaulPath::Wireless),
            (90, 866, Some([0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]))
        );

        w.insert("Device.WiFi.EndPoint.1.SignalStrength".into(), "-130".into());
        assert_eq!(read_agent_uplink_metrics(&w, BackhaulPath::Wireless).0, 0);
        w.insert("Device.WiFi.EndPoint.1.SignalStrength".into(), "10".into());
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
}
