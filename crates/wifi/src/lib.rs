//! The Wi-Fi manager: radios, the names on them, access points and who is connected, any
//! number of each.
//!
//! What a radio can do is asked of the hardware, what it should do is in rows of the data
//! model, and a back end does it, which is hostapd on Linux. An access point is a port. The network manager puts it in a
//! bridge like any other, so nothing here knows of networks or VLANs.

mod associations;
mod hardware;
mod history;
mod linux;
mod neighbours;
mod objects;
mod plan;
mod refusals;
mod steer;

use associations::{ASSOCIATED, BEACON_REPORT, DISASSOCIATED};
use dot1os_net::{Changes, Stats};
use dot1os_sdk::{Bus, Gather, List, Mac, Next, Number, Object, Picture, Values};
use hardware::{Hardware, Nothing, Radio, State};
use history::{History, STEERED};
use linux::{Linux, end_old};
#[cfg(fuzzing)]
pub use linux::{fuzz_beacon, fuzz_joins};
use neighbours::{Heard, Neighbour};
use objects::{
    Mode, Name, NameState, Point, PointState, PointStatus, RADIOS, RadioInUse, RadioState, SecurityState, Status,
};
use plan::{Network, OnAir, Plan, draw};
use refusals::{FAILED, Refusals};
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use steer::{LOOK, Place, Policy, Steering};

pub use linux::{HOSTAPD, WPA_SUPPLICANT};
pub use objects::defs;

/// How often the counters, and how well each device is heard, are read.
const COUNT_EVERY: Duration = Duration::from_secs(10);
/// The longest pause before a radio that failed is tried again.
const LONGEST_REST: Duration = Duration::from_secs(60);

/// The radios that are here: where each is, and its bands.
pub fn radios() -> Vec<(String, Vec<String>)> {
    let Ok(linux) = Linux::open(Arc::new(|| {})) else { return Vec::new() };
    let mut wifi = Wifi::new(Box::new(linux));
    wifi.look();
    wifi.radios.into_iter().map(|radio| (radio.place.clone(), radio.names())).collect()
}

#[derive(PartialEq)]
enum Event {
    /// A port came, went or changed, and with it perhaps a radio.
    Port,
    /// A radio has something new to say.
    Radio,
}

pub fn run() -> io::Result<()> {
    end_old();
    // If the core goes, so do we, and hostapd with us.
    let mut bus = Bus::<Event>::open(defs(), &["Device.WiFi."], end_old)?;
    let (changes, tell) = (Changes::open()?, bus.teller());
    thread::spawn(move || while changes.wait().is_ok() && tell(Event::Port) {});
    let wake = Mutex::new(bus.teller());
    let wake = move || drop(wake.lock().map(|tell| tell(Event::Radio)));
    // A kernel that knows no radios has none.
    let hardware = Linux::open(Arc::new(wake)).map(|linux| Box::new(linux) as Box<dyn Hardware>);
    let mut wifi = Wifi::new(hardware.unwrap_or(Box::new(Nothing)));
    let mut counted = Instant::now();
    // Whether to look at the radios again, and whether anything but who is connected is different.
    let (mut look, mut all) = (true, true);
    loop {
        let count = counted.elapsed() >= COUNT_EVERY;
        if count {
            counted = Instant::now();
        }
        if look || count {
            wifi.look();
        }
        let news = wifi.hardware.news();
        if let Some(result) = wifi.nearby(news.heard) {
            wifi.around.ids.drain(..).try_for_each(|id| bus.ran(id, result.answer()))?;
        }
        news.refused.iter().for_each(|refused| wifi.steering.could_not_join(refused.mac, Instant::now()));
        for (port, mac) in &news.joined {
            if let Some(bssid) = wifi.network(port).map(|n| Mac(n.mac)) {
                let (op_class, channel) = wifi.port_channel(port);
                wifi.record_sta_join(port, *mac);
                bus.event(ASSOCIATED, &associations::associated(bssid, *mac, op_class, channel))?;
            }
        }
        for (port, mac, reason) in &news.left {
            if let Some(bssid) = wifi.network(port).map(|n| Mac(n.mac)) {
                let (op_class, channel) = wifi.port_channel(port);
                let (rcpi, dl_rate, ul_rate, conn_secs) = wifi.take_sta_snap(port, *mac);
                bus.event(
                    DISASSOCIATED,
                    &associations::disassociated(
                        bssid, *mac, *reason, op_class, channel, rcpi, dl_rate, ul_rate, conn_secs,
                    ),
                )?;
            }
        }
        for (sta, bssid, rcpi, raw) in &news.beacons {
            bus.event(BEACON_REPORT, &associations::beacon_report(*sta, *bssid, *rcpi, raw))?;
        }
        let failures = news.refused.iter().filter_map(|refused| wifi.refused(refused)).collect::<Vec<_>>();
        failures.iter().try_for_each(|failure| bus.event(FAILED, failure))?;
        // Whoever is on the way may have arrived.
        let arrived = !news.moved.is_empty() && wifi.steering.due().is_some();
        if all || look || count || news.radios || !failures.is_empty() || wifi.is_rested() {
            for radio in &mut wifi.radios {
                radio.row = bus.find(RADIOS, &radio.place)?.unwrap_or_default();
            }
            wifi.find_nodes(&mut bus)?;
            wifi.make(&bus.values);
            let picture = wifi.picture(&bus.values, count);
            bus.show(picture)?;
        } else {
            // One device joined or left, and it is the only one that is looked at.
            for (port, who) in news.moved {
                wifi.device(&mut bus, &port, who)?;
            }
        }
        let changed = wifi.steer(&bus.values, Instant::now(), arrived);
        for record in std::mem::take(&mut wifi.steering.ended) {
            bus.event_with(STEERED, wifi.history.add(&record, uptime()))?;
        }
        // What came of it is shown at once.
        let wait = if changed { Duration::ZERO } else { COUNT_EVERY.saturating_sub(counted.elapsed()) };
        let wait = wait.min(wifi.until_steering());
        (look, all) = (false, changed);
        let mut events = Vec::new();
        match bus.next(wifi.rest().map_or(wait, |rest| rest.min(wait)))? {
            Next::Changed => all = true,
            Next::Check(id, wanted) => {
                let wrong = wifi.check(&bus.values, &wanted);
                bus.answer(id, wrong)?;
                continue;
            }
            Next::Own(event) => events.push(event),
            Next::Run(id, path, args) => {
                if path == objects::LOOK_AROUND {
                    wifi.around.ids.push(id);
                    if wifi.around.waiting.is_empty() {
                        wifi.around.waiting = wifi.hardware.listen();
                    }
                    // With no radio on, there is nothing to wait for.
                    if let Some(result) = wifi.nearby(Vec::new()) {
                        wifi.around.ids.drain(..).try_for_each(|id| bus.ran(id, result.answer()))?;
                    }
                } else {
                    let (result, changed) = run_ap_command(&mut wifi, &bus.values, &path, &args);
                    if changed {
                        all = true;
                    }
                    bus.ran(id, result)?;
                }
                if !all {
                    continue;
                }
            }
            Next::Quiet | Next::Log { .. } | Next::Event { .. } => {}
        }
        let (changed, more) = bus.moment()?;
        all |= changed;
        look = events.into_iter().chain(more).any(|event| event == Event::Port);
    }
}

/// Dispatches internal `wifi.*()` commands and standard `Device.WiFi.AccessPoint.{i}.WPS.InitiateWPSPBC()`.
/// Returns `(result, reconcile_now)`.
fn run_ap_command(wifi: &mut Wifi, values: &Values, path: &str, args: &Values) -> (Result<Picture, String>, bool) {
    let ap_port = |wifi: &Wifi, ap_row: &str| -> Result<String, String> {
        let ap_row = if ap_row.ends_with('.') { ap_row.to_string() } else { format!("{ap_row}.") };
        if let Some(net) = wifi.plan.radios.values().flat_map(|air| &air.networks).find(|n| n.point == ap_row) {
            return Ok(net.device.clone());
        }
        let ssid_ref = values
            .get(&format!("{ap_row}SSIDReference"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "access point has no SSIDReference".to_string())?;
        let ssid_row = format!("{}.", ssid_ref.trim_end_matches('.'));
        values
            .get(&format!("{ssid_row}Name"))
            .filter(|s| !s.is_empty())
            .cloned()
            .ok_or_else(|| "access point interface is not up".to_string())
    };
    let to_device_ap = |suffix_row: &str| -> String {
        let n = suffix_row.strip_prefix("wifi.AccessPoint.").unwrap_or(suffix_row);
        format!("Device.WiFi.AccessPoint.{n}")
    };
    let to_device_ep = |suffix_row: &str| -> String {
        let n = suffix_row.strip_prefix("wifi.EndPoint.").unwrap_or(suffix_row);
        let n = if n.ends_with('.') { n.to_string() } else { format!("{n}.") };
        format!("Device.WiFi.EndPoint.{n}")
    };
    let mac_arg = |key: &str| -> Result<Mac, String> {
        args.get(key).and_then(|s| Mac::parse(s)).ok_or_else(|| format!("missing or invalid {key}"))
    };

    if let Some(ap_row) = path.starts_with("wifi.AccessPoint.").then(|| path.strip_suffix("Steer()")).flatten() {
        let res = (|| {
            let port = ap_port(wifi, &to_device_ap(ap_row))?;
            let sta = mac_arg("MACAddress")?;
            let target = mac_arg("TargetBSSID")?;
            let op_class: u8 = args.get("OperatingClass").and_then(|s| s.parse().ok()).unwrap_or(115);
            let channel: u8 = args.get("Channel").and_then(|s| s.parse().ok()).unwrap_or(0);
            let imminent = args.get("DisassocImminent").is_some_and(|s| s == "true");
            let timer: u16 = args.get("DisassocTimer").and_then(|s| s.parse().ok()).unwrap_or(0);
            let phy_type: Option<u8> = args.get("PhyType").and_then(|s| s.parse().ok());
            let (_, cmd) = linux::conf::btm_req(&port, sta, target, op_class, channel, imminent, timer, phy_type);
            wifi.hardware.exec_ap_cmd(&port, &cmd).map_err(|e| e.to_string())?;
            Ok(Picture::default())
        })();
        (res, false)
    } else if let Some(ap_row) =
        path.starts_with("wifi.AccessPoint.").then(|| path.strip_suffix("AssocControl()")).flatten()
    {
        let res = (|| {
            let port = ap_port(wifi, &to_device_ap(ap_row))?;
            let sta = mac_arg("MACAddress")?;
            let block = args.get("Block").is_some_and(|s| s == "true");
            if block {
                wifi.hardware.exec_ap_cmd(&port, &format!("DENY_ACL ADD_MAC {sta}")).map_err(|e| e.to_string())?;
                wifi.hardware.exec_ap_cmd(&port, &format!("DEAUTHENTICATE {sta} tx=0")).map_err(|e| e.to_string())?;
            } else {
                wifi.hardware.exec_ap_cmd(&port, &format!("DENY_ACL DEL_MAC {sta}")).map_err(|e| e.to_string())?;
            }
            Ok(Picture::default())
        })();
        (res, false)
    } else if let Some(ap_row) =
        path.starts_with("wifi.AccessPoint.").then(|| path.strip_suffix("ReqBeacon()")).flatten()
    {
        let res = (|| {
            let port = ap_port(wifi, &to_device_ap(ap_row))?;
            let sta = mac_arg("MACAddress")?;
            let op_class: u8 = args.get("OperatingClass").and_then(|s| s.parse().ok()).unwrap_or(0);
            let channel: u8 = args.get("Channel").and_then(|s| s.parse().ok()).unwrap_or(0);
            let ssid = args.get("SSID").map(String::as_str).unwrap_or("");
            let (_, cmd) = linux::conf::req_beacon(&port, sta, op_class, channel, ssid);
            wifi.hardware.exec_ap_cmd(&port, &cmd).map_err(|e| e.to_string())?;
            Ok(Picture::default())
        })();
        (res, false)
    } else if let Some(ap_row) =
        path.starts_with("Device.WiFi.AccessPoint.").then(|| path.strip_suffix("WPS.InitiateWPSPBC()")).flatten()
    {
        let res = (|| {
            let port = ap_port(wifi, ap_row)?;
            wifi.hardware.exec_ap_cmd(&port, "WPS_PBC").map_err(|e| e.to_string())?;
            let mut pic = Picture::default();
            pic.say("", &objects::WpsOut { Status: "Success".into() });
            Ok(pic)
        })();
        (res, false)
    } else if let Some(ep_row) = path.starts_with("wifi.EndPoint.").then(|| path.strip_suffix("WpsPbc()")).flatten() {
        let ep_row = to_device_ep(ep_row);
        let res = wifi
            .hardware
            .exec_ep_cmd(&ep_row, "WPS_PBC multi_ap=1")
            .map(|()| Picture::default())
            .map_err(|e| e.to_string());
        (res, false)
    } else if let Some(ep_row) = path.starts_with("wifi.EndPoint.").then(|| path.strip_suffix("Steer()")).flatten() {
        let ep_row = to_device_ep(ep_row);
        match mac_arg("TargetBSSID") {
            Ok(target) => {
                if let Some((_, existing)) = wifi.ep_target_bssid.iter_mut().find(|(r, _)| r == &ep_row) {
                    *existing = target;
                } else {
                    wifi.ep_target_bssid.push((ep_row, target));
                }
                (Ok(Picture::default()), true)
            }
            Err(e) => (Err(e), false),
        }
    } else {
        (Err("unknown wifi command".into()), false)
    }
}

/// The table of those who are connected to an access point.
fn devices(point: &str) -> String {
    format!("{point}AssociatedDevice.")
}

/// A radio that failed is left alone for a while.
struct Rest {
    /// What it was asked. Something else is tried at once.
    asked: Option<OnAir>,
    until: Instant,
    times: u32,
    why: String,
}

/// Those who asked who is nearby, and what is known so far.
#[derive(Default)]
struct Around {
    ids: Vec<u64>,
    /// The radios that still listen.
    waiting: Vec<String>,
    /// With the row of the radio that heard each.
    heard: Vec<(String, Neighbour)>,
    wrong: Vec<String>,
    /// Whether any of them could listen.
    worked: bool,
}

/// How many of them are told, the loudest first.
const NEARBY: usize = 128;

impl Around {
    fn answer(&self) -> Result<Picture, String> {
        if !self.worked {
            return Err(if self.wrong.is_empty() { "no radio is on".into() } else { self.wrong.join(", ") });
        }
        let mut picture = Picture::default();
        picture.say("", &objects::Nearby { Status: objects::Ended::Complete });
        for (index, (radio, one)) in self.heard.iter().take(NEARBY).enumerate() {
            let row = objects::Neighbour {
                Radio: radio.trim_end_matches('.').into(),
                SSID: one.name.as_str().into(),
                BSSID: one.mac,
                Mode: "Infrastructure".into(),
                Channel: one.channel,
                SignalStrength: Number(one.signal.into()),
                SecurityModeEnabled: one.security.into(),
                OperatingFrequencyBand: one.band.as_str().into(),
                OperatingStandards: one.standards.iter().copied().collect(),
                OperatingChannelBandwidth: one.width.map(|width| shown(width).as_str().into()),
                BeaconPeriod: one.beacons,
            };
            picture.say(&format!("Result.{}.", index + 1), &row);
        }
        Ok(picture)
    }
}

#[derive(Default, Clone, Copy)]
struct StaSnap {
    signal_dbm: Option<i64>,
    dl_rate: u32,
    ul_rate: u32,
    joined_uptime: u32,
}

const MAX_STA_SNAPS: usize = 256;

struct Wifi {
    hardware: Box<dyn Hardware>,
    radios: Vec<Radio>,
    /// Whose rules are in force.
    country: String,
    /// What the rows came to the last time.
    plan: Plan,
    /// Of each radio, by its place.
    states: BTreeMap<String, State>,
    resting: BTreeMap<String, Rest>,
    complained: BTreeMap<String, String>,
    refusals: Refusals,
    counts: BTreeMap<String, Stats>,
    last_channel: BTreeMap<String, u32>,
    channel_changes: BTreeMap<String, u32>,
    radio_metrics: BTreeMap<String, hardware::RadioMetrics>,
    last_sta: Vec<(String, Mac, StaSnap)>,
    around: Around,
    steering: Steering,
    history: History,
    steered: Option<Instant>,
    /// The row of this gateway among several, and of each radio in it, by its place.
    node: String,
    node_radios: BTreeMap<String, String>,
    ep_target_bssid: Vec<(String, Mac)>,
}

impl Wifi {
    fn new(hardware: Box<dyn Hardware>) -> Wifi {
        Wifi {
            hardware,
            radios: Vec::new(),
            country: String::new(),
            plan: Plan::default(),
            states: BTreeMap::new(),
            resting: BTreeMap::new(),
            complained: BTreeMap::new(),
            refusals: Refusals::default(),
            counts: BTreeMap::new(),
            last_channel: BTreeMap::new(),
            channel_changes: BTreeMap::new(),
            radio_metrics: BTreeMap::new(),
            last_sta: Vec::new(),
            around: Around::default(),
            steering: Steering::default(),
            history: History::default(),
            steered: None,
            node: String::new(),
            node_radios: BTreeMap::new(),
            ep_target_bssid: Vec::new(),
        }
    }

    /// Finds the rows with what a provider wants of each radio (owned by `mesh`).
    fn find_nodes(&mut self, bus: &mut Bus<Event>) -> io::Result<()> {
        self.node.clear();
        self.node_radios.clear();
        for (key, value) in &bus.values {
            if let Some(rest) = key.strip_prefix(objects::NODES)
                && let Some((num, field)) = rest.split_once('.')
                && field == "ID"
                && !value.is_empty()
                && num == "1"
            {
                self.node = format!("{}{num}.", objects::NODES);
            }
        }
        if !self.node.is_empty() {
            let prefix = format!("{}Radio.", self.node);
            for (key, value) in &bus.values {
                if let Some(rest) = key.strip_prefix(&prefix)
                    && let Some((num, field)) = rest.split_once('.')
                    && field == "ID"
                    && let Some(radio) = self.radios.iter().find(|r| base64(r.mac) == *value || r.place == *value)
                {
                    self.node_radios.insert(radio.place.clone(), format!("{prefix}{num}."));
                }
            }
        }
        Ok(())
    }

    /// Every name that is on the air, and where.
    fn places(&self, values: &Values) -> Vec<Place> {
        let deferred = mesh_steering_active(values);
        let mut places = Vec::new();
        for radio in &self.radios {
            let Some(air) = self.plan.radios.get(&radio.row) else { continue };
            let Some(State::Up(Some((channel, _)))) = self.states.get(&radio.place) else { continue };
            let wanted = self.node_radios.get(&radio.place).map(|row| objects::NodeRadio::read(values, row));
            let wanted = wanted.unwrap_or_else(objects::NodeRadio::first);
            let policy = if deferred {
                Policy::Never
            } else {
                match wanted.SteeringPolicy.0 {
                    0 => Policy::Never,
                    1 => Policy::Force,
                    _ => Policy::Ask,
                }
            };
            places.extend(air.networks.iter().map(|network| Place {
                network: network.clone(),
                band: air.band.name.clone(),
                frequency: air.band.frequency,
                channel: *channel,
                only_wpa3: air.band.only_wpa3,
                policy,
                weak: wanted.RCPISteeringThreshold.0 as i32 / 2 - 110,
            }));
        }
        places
    }

    /// Has devices go to the radio where they belong, now and then. Says whether something came
    /// of it.
    fn steer(&mut self, values: &Values, now: Instant, at_once: bool) -> bool {
        let due = at_once || self.steering.due().is_some_and(|due| due <= now);
        if !due && self.steered.is_some_and(|last| now.duration_since(last) < LOOK) {
            return false;
        }
        self.steered = Some(now);
        let places = self.places(values);
        let mut found = Vec::new();
        for place in &places {
            let port = &place.network.device;
            let devices = self.hardware.devices(port).into_iter();
            let heard =
                devices.filter_map(|device| Some((port.clone(), device.MACAddress, device.SignalStrength?.0 as i32)));
            found.extend(heard);
        }
        let before = self.steering.counts.clone();
        let acts = self.steering.look(now, &places, &found, self.hardware.about());
        acts.iter().for_each(|act| self.hardware.steer(act));
        self.steering.counts != before
    }

    fn until_steering(&self) -> Duration {
        let look = self.steered.map_or(Duration::ZERO, |last| LOOK.saturating_sub(last.elapsed()));
        let due = self.steering.due().map(|due| due.saturating_duration_since(Instant::now()));
        due.map_or(look, |due| due.min(look))
    }

    /// Takes in what radios heard. Once all of them are done, and somebody asked, it is what to
    /// tell them.
    fn nearby(&mut self, heard: Vec<(String, Result<Heard, String>)>) -> Option<Around> {
        for (place, heard) in heard {
            self.around.waiting.retain(|waiting| *waiting != place);
            let row = self.radios.iter().find(|radio| radio.place == place).map(|radio| radio.row.clone());
            match heard {
                Ok(heard) => {
                    self.around.worked = true;
                    let ours = self.plan.radios.values().flat_map(|air| &air.networks).map(|network| Mac(network.mac));
                    let ours = ours.collect::<Vec<_>>();
                    let others = heard.neighbours.into_iter().filter(|one| !ours.contains(&one.mac));
                    self.around.heard.extend(others.map(|one| (row.clone().unwrap_or_default(), one)));
                }
                Err(why) => self.around.wrong.push(format!("{place}: {why}")),
            }
        }
        if self.around.ids.is_empty() || !self.around.waiting.is_empty() {
            return None;
        }
        let ids = std::mem::take(&mut self.around.ids);
        let mut done = std::mem::take(&mut self.around);
        self.around.ids = ids;
        done.heard.sort_by_key(|(_, one)| -one.signal);
        Some(done)
    }

    /// Asks which radios there are, and what they may do now.
    fn look(&mut self) {
        match self.hardware.look() {
            Ok((mut found, country)) => {
                // Each keeps the row that it had.
                for radio in &mut found {
                    let known = self.radios.iter().find(|known| known.place == radio.place);
                    radio.row = known.map(|known| known.row.clone()).unwrap_or_default();
                }
                (self.radios, self.country) = (found, country);
            }
            Err(error) => eprintln!("wifi: cannot ask about the radios: {error}"),
        }
        // Those that are new together get their numbers in this order, unless the model has others.
        self.radios.sort_by(|a, b| a.place.cmp(&b.place));
    }

    /// How long until a radio that failed is tried again.
    fn rest(&self) -> Option<Duration> {
        self.resting.values().filter_map(|rest| rest.until.checked_duration_since(Instant::now())).min()
    }

    /// Whether one of them has rested long enough.
    fn is_rested(&self) -> bool {
        self.resting.iter().any(|(at, rest)| rest.until <= Instant::now() && !self.states.contains_key(at))
    }

    /// The network that has this port.
    fn network(&self, port: &str) -> Option<&Network> {
        self.plan.radios.values().flat_map(|air| &air.networks).find(|network| network.device == port)
    }

    fn port_channel(&self, port: &str) -> (u8, u8) {
        let Some((radio_row, _)) =
            self.plan.radios.iter().find(|(_, air)| air.networks.iter().any(|n| n.device == port))
        else {
            return (0, 0);
        };
        let ch = match self.place(radio_row).and_then(|p| self.states.get(p)) {
            Some(State::Up(Some((c, _)))) => (*c).min(255) as u8,
            _ => 0,
        };
        let op = match ch {
            1..=13 => 81,
            14 => 82,
            36..=48 => 115,
            52..=64 => 118,
            100..=144 => 121,
            149..=165 => 125,
            _ => 0,
        };
        (op, ch)
    }

    fn record_sta_join(&mut self, port: &str, mac: Mac) {
        if let Some((_, _, snap)) = self.last_sta.iter_mut().find(|(p, m, _)| p == port && *m == mac) {
            snap.joined_uptime = uptime();
            return;
        }
        if self.last_sta.len() >= MAX_STA_SNAPS {
            self.last_sta.remove(0);
        }
        self.last_sta.push((port.to_string(), mac, StaSnap { joined_uptime: uptime(), ..StaSnap::default() }));
    }

    fn record_sta_sample(&mut self, port: &str, dev: &objects::Device) {
        let mac = dev.MACAddress;
        if let Some((_, _, snap)) = self.last_sta.iter_mut().find(|(p, m, _)| p == port && *m == mac) {
            snap.signal_dbm = dev.SignalStrength.map(|s| s.0);
            snap.dl_rate = dev.LastDataDownlinkRate.unwrap_or(snap.dl_rate);
            snap.ul_rate = dev.LastDataUplinkRate.unwrap_or(snap.ul_rate);
            return;
        }
        if self.last_sta.len() >= MAX_STA_SNAPS {
            self.last_sta.remove(0);
        }
        self.last_sta.push((
            port.to_string(),
            mac,
            StaSnap {
                signal_dbm: dev.SignalStrength.map(|s| s.0),
                dl_rate: dev.LastDataDownlinkRate.unwrap_or(0),
                ul_rate: dev.LastDataUplinkRate.unwrap_or(0),
                joined_uptime: uptime(),
            },
        ));
    }

    fn take_sta_snap(&mut self, port: &str, mac: Mac) -> (u8, u32, u32, u32) {
        let Some(idx) = self.last_sta.iter().position(|(p, m, _)| p == port && *m == mac) else {
            return (255, 0, 0, 0);
        };
        let (_, _, snap) = self.last_sta.swap_remove(idx);
        let rcpi = match snap.signal_dbm {
            Some(dbm) => ((dbm + 110) * 2).clamp(0, 220) as u8,
            None => 255,
        };
        let conn = if snap.joined_uptime > 0 { uptime().saturating_sub(snap.joined_uptime) } else { 0 };
        (rcpi, snap.dl_rate, snap.ul_rate, conn)
    }

    /// Says whether one device is connected, and how.
    fn device(&mut self, bus: &mut Bus<Event>, port: &str, who: Mac) -> io::Result<()> {
        let Some(network) = self.network(port) else { return Ok(()) };
        let table = devices(&network.point);
        match self.hardware.device(port, who) {
            Some(device) => {
                self.record_sta_sample(port, &device);
                bus.say_in(&table, &device)
            }
            None => bus.gone_from(&table, &who.to_string()),
        }
    }

    /// Whether a change can be. If not, which field is wrong, and why.
    fn check(&self, values: &Values, wanted: &Values) -> Option<(String, String)> {
        let before = objects::Radio::all(values).into_iter().gather::<BTreeMap<_, _>>();
        for (row, radio) in objects::Radio::all(wanted).into_iter().filter(|(_, radio)| radio.AutoChannelEnable) {
            if before.get(&row).is_some_and(|before| before.Channel != radio.Channel) {
                let why = "the radio chooses its channel. Set AutoChannelEnable to false in the same request";
                return Some((format!("{row}Channel"), why.into()));
            }
        }
        let before = draw(values, &self.radios, &self.country).wrong;
        let after = draw(wanted, &self.radios, &self.country).wrong;
        let new = after.into_iter().find(|(path, wrong)| wrong.never && before.get(path) != Some(wrong));
        new.map(|(path, wrong)| (path, wrong.why))
    }

    /// Notes who could not join, and returns what to tell of it.
    fn refused(&mut self, refused: &hardware::Refused) -> Option<refusals::Failure> {
        let mac = Mac(self.network(&refused.network)?.mac);
        self.refusals.add(mac, refused, Instant::now())
    }

    /// Has the radios do what the rows say.
    fn make(&mut self, values: &Values) {
        let mut plan = draw(values, &self.radios, &self.country);
        if let Some(country) = plan.radios.values().next().map(|air| air.country.clone())
            && country != self.country
        {
            let set = self.hardware.set_country(&country);
            self.look();
            plan = draw(values, &self.radios, &self.country);
            if let Err(error) = set {
                eprintln!("wifi: the rules of {country} are not in force, so the radios stay off: {error}");
                plan.radios.clear();
            }
        }
        let places = plan.radios.iter().filter(|(_, air)| !air.networks.is_empty());
        let mut wanted = places
            .map(|(row, air)| (self.place(row).unwrap_or_default().to_string(), air.clone()))
            .gather::<BTreeMap<_, _>>();
        // What failed is off for a while, longer each time, and then it is tried again.
        for (at, state) in self.hardware.states() {
            match state {
                State::Failed(why) if wanted.contains_key(&at) => rest(&mut self.resting, &at, why),
                State::Up(_) => drop(self.resting.remove(&at)),
                _ => {}
            }
        }
        self.resting
            .retain(|at, rest| wanted.get(at).is_some_and(|air| rest.asked.get_or_insert_with(|| air.clone()) == air));
        wanted.retain(|at, _| self.resting.get(at).is_none_or(|rest| rest.until <= Instant::now()));
        let mut endpoints = BTreeMap::new();
        for (row, ep) in &plan.endpoints {
            if let Some(place) = self.place(&ep.radio_row) {
                let mut ep = ep.clone();
                ep.target_bssid = self.ep_target_bssid.iter().find(|(r, _)| r == row).map(|(_, m)| *m);
                // Carry radio place in `radio_row` so Linux backend matches `Found::place` without row numbers.
                ep.radio_row = place.to_string();
                endpoints.insert(row.clone(), ep);
            }
        }
        self.hardware.make_endpoints(&endpoints);
        self.hardware.make(&wanted);
        self.states = self.hardware.states();
        self.plan = plan;
    }

    fn place(&self, row: &str) -> Option<&str> {
        self.radios.iter().find(|radio| radio.row == row).map(|radio| radio.place.as_str())
    }

    /// How the radio of this row is doing, if it is meant to be on.
    fn state(&self, row: &str) -> Option<State> {
        let at = self.place(row)?;
        let resting = || self.resting.get(at).map(|rest| State::Failed(rest.why.clone()));
        self.states.get(at).cloned().or_else(resting)
    }

    /// How everything is.
    fn picture(&mut self, values: &Values, count: bool) -> Picture {
        let mut picture = Picture::default();
        let ep_live = self.hardware.endpoint_states();
        let wrong = self.plan.wrong.iter().filter(|(_, wrong)| wrong.never);
        let mut complaints = wrong.map(|(at, wrong)| (at.clone(), wrong.why.clone())).gather::<BTreeMap<_, _>>();
        for (row, asked) in objects::Radio::all(values) {
            if let Some(State::Failed(why)) = self.state(&row) {
                complaints.insert(row.clone(), why);
            }
            self.radio(&row, &asked, &ep_live, &mut picture);
        }
        let ep_ssids: Vec<String> =
            objects::EndPoint::all(values).into_iter().filter_map(|(_, ep)| ep.SSIDReference.0).collect();
        for (row, asked) in Name::all(values) {
            let live = ep_live.iter().find(|l| l.ssid_row == row);
            let is_ep = ep_ssids.iter().any(|s| s == &row);
            self.name(&row, &asked, is_ep, live, &mut picture, count);
        }
        let radio_rows: Vec<(String, objects::Radio)> = objects::Radio::all(values);
        for (row, _) in &radio_rows {
            let Some(radio) = self.radios.iter().find(|r| r.row == *row) else { continue };
            let state = self.state(row);
            let on = if let Some(State::Up(on)) = state { on } else { None };
            let ep_ch = ep_live.iter().find(|l| l.radio_place == radio.place).and_then(|l| l.channel);
            if let Some(ch) = on.map(|(c, _)| c).or(ep_ch)
                && let Some(prev) = self.last_channel.insert(row.clone(), ch)
                && prev != ch
            {
                *self.channel_changes.entry(row.clone()).or_insert(0) += 1;
            }
            if count || !self.radio_metrics.contains_key(row) {
                let metrics = self.hardware.radio_stats(&radio.place);
                self.radio_metrics.insert(row.clone(), metrics);
            }
            let mut sum = Stats::default();
            let mut any = false;
            let add_opt = |acc: &mut Option<u64>, val: Option<u64>| {
                if let Some(v) = val {
                    *acc = Some(acc.unwrap_or(0).saturating_add(v));
                }
            };
            for (ssid_row, ssid) in Name::all(values) {
                if ssid.LowerLayers.0.as_deref() == Some(row.as_str())
                    && let Some(st) = self.counts.get(&ssid_row)
                {
                    any = true;
                    add_opt(&mut sum.BytesSent, st.BytesSent);
                    add_opt(&mut sum.BytesReceived, st.BytesReceived);
                    add_opt(&mut sum.PacketsSent, st.PacketsSent);
                    add_opt(&mut sum.PacketsReceived, st.PacketsReceived);
                    add_opt(&mut sum.ErrorsSent, st.ErrorsSent);
                    add_opt(&mut sum.ErrorsReceived, st.ErrorsReceived);
                    add_opt(&mut sum.DiscardPacketsSent, st.DiscardPacketsSent);
                    add_opt(&mut sum.DiscardPacketsReceived, st.DiscardPacketsReceived);
                }
            }
            let m = self.radio_metrics.get(row).copied().unwrap_or_default();
            if any {
                picture.say(&format!("{row}Stats."), &sum);
            }
            picture.say(
                &format!("{row}Stats."),
                &objects::RadioStats {
                    Noise: m.noise.map(|n| Number(i64::from(n))),
                    FCSErrorCount: m.fcs_errors,
                    PLCPErrorCount: m.plcp_errors,
                    TotalChannelChangeCount: self.channel_changes.get(row).copied().unwrap_or(0),
                },
            );
        }
        for (row, asked) in Point::all(values) {
            self.point(&row, &asked, values, &mut picture);
        }
        for (row, asked) in objects::EndPoint::all(values) {
            if let Some(live) = ep_live.iter().find(|l| l.row == row) {
                picture.say(&row, &live.state);
                picture.say(&format!("{row}Stats."), &live.stats);
            } else {
                let (status, conn_status) = if asked.Enable {
                    if self.plan.wrong_with(&row).is_some() {
                        (objects::EndPointStatus::Misconfigured, objects::EndPointConnStatus::Misconfigured)
                    } else {
                        (objects::EndPointStatus::Enabled, objects::EndPointConnStatus::Disconnected)
                    }
                } else {
                    (objects::EndPointStatus::Disabled, objects::EndPointConnStatus::Disabled)
                };
                picture.say(&row, &objects::EndPointState { Status: status, ConnectionStatus: conn_status });
            }
        }
        self.nodes(values, &mut picture);
        for (at, why) in complaints.iter().filter(|(at, why)| self.complained.get(*at) != Some(why)) {
            eprintln!("wifi: {}: {why}", at.trim_end_matches('.'));
        }
        self.complained = complaints;
        picture
    }

    fn radio(&self, row: &str, asked: &objects::Radio, ep_live: &[hardware::EndPointLive], picture: &mut Picture) {
        let Some(radio) = self.radios.iter().find(|radio| radio.row == row) else {
            return picture.say(row, &RadioState { Status: Status::NotPresent, ..RadioState::default() });
        };
        let state = self.state(row);
        let status = match (self.plan.wrong_with(row), &state) {
            _ if !asked.Enable => Status::Down,
            (Some(wrong), _) if wrong.never => Status::Error,
            (_, Some(State::Failed(_))) => Status::Error,
            // It waits for somebody to say something, or for a minute without radar.
            (Some(_), _) | (_, Some(State::Listening)) => Status::Dormant,
            (_, Some(State::Up(_))) => Status::Up,
            _ => Status::Down,
        };
        let air = self.plan.radios.get(row);
        let named =
            || radio.bands.iter().find(|band| band.name == *asked.OperatingFrequencyBand).or(radio.bands.first());
        let band = air.map(|air| &air.band).or_else(named).cloned().unwrap_or_default();
        let on = if let Some(State::Up(on)) = state { on } else { None };
        let ep_ch = ep_live.iter().find(|l| l.radio_place == radio.place).and_then(|l| l.channel);
        let ch_in_use: Option<u32> = on.map(|(c, _)| c).or(ep_ch);
        let allowed = band.channels.iter().filter(|channel| channel.allowed);
        picture.say(
            row,
            &RadioState {
                Status: status,
                Name: radio.name.as_str().into(),
                SupportedFrequencyBands: radio.names().into_iter().collect(),
                SupportedStandards: band.standards.iter().map(String::as_str).collect(),
                SupportedOperatingChannelBandwidths: band.widths.iter().map(|width| shown(*width)).collect(),
                CurrentOperatingChannelBandwidth: on.map(|(_, width)| shown(width)).unwrap_or_default().into(),
                PossibleChannels: allowed.map(|channel| channel.number.to_string()).collect(),
                ChannelsInUse: ch_in_use.iter().map(|channel| channel.to_string()).collect(),
                AutoChannelSupported: true,
                MaxSupportedSSIDs: radio.most as u32,
                MaxSupportedAssociations: radio.most_stations,
            },
        );
        if let Some(air) = air {
            picture.say(
                row,
                &RadioInUse {
                    OperatingFrequencyBand: air.band.name.as_str().into(),
                    OperatingStandards: air.standards.iter().map(String::as_str).collect(),
                    Channel: ch_in_use.map(|channel| Number(channel.into())),
                },
            );
        } else if let Some(ch) = ch_in_use {
            picture.say(
                row,
                &RadioInUse {
                    OperatingFrequencyBand: band.name.as_str().into(),
                    OperatingStandards: band.standards.iter().map(String::as_str).collect(),
                    Channel: Some(Number(ch.into())),
                },
            );
        }
    }

    /// What came of the moves.
    fn moves(&self) -> objects::Moves {
        let counts = &self.steering.counts;
        objects::Moves {
            BTMAttempts: counts.asked,
            BTMSuccesses: counts.followed,
            BTMFailures: counts.stayed,
            BlacklistAttempts: counts.forced,
            BlacklistSuccesses: counts.gave_in,
            BlacklistFailures: counts.came_back,
        }
    }

    /// Publishes network-wide steering counts; `mesh` owns `DataElements.Network.Device.`.
    fn nodes(&mut self, _values: &Values, picture: &mut Picture) {
        picture.say(objects::MOVES, &self.moves());
    }

    /// What a name is on the air, if it is.
    fn on_air(&self, name: &str, asked: &Name) -> Option<&Network> {
        let radio = asked.LowerLayers.0.as_ref()?;
        let network = self.plan.radios.get(radio)?.networks.iter().find(|network| network.row == name)?;
        matches!(self.state(radio)?, State::Up(_)).then_some(network)
    }

    fn name(
        &mut self,
        row: &str,
        asked: &Name,
        is_ep: bool,
        ep_live: Option<&hardware::EndPointLive>,
        picture: &mut Picture,
        count: bool,
    ) {
        if is_ep {
            let (status, name, bssid, mac, dev) = match ep_live {
                Some(live) => {
                    let up = live.state.ConnectionStatus == objects::EndPointConnStatus::Connected;
                    (
                        if up { Status::Up } else { Status::Down },
                        live.device.as_str().into(),
                        live.bssid,
                        Some(live.mac),
                        Some(live.device.as_str()),
                    )
                }
                None => (if asked.Enable { Status::LowerLayerDown } else { Status::Down }, "".into(), None, None, None),
            };
            picture.say(row, &NameState { Status: status, Name: name, Upstream: true, BSSID: bssid, MACAddress: mac });
            if let Some(device) = dev {
                if count || !self.counts.contains_key(row) {
                    self.counts.insert(row.into(), Stats::of(device));
                }
                picture.say(&format!("{row}Stats."), &self.counts[row]);
            }
            return;
        }
        let network = self.on_air(row, asked);
        let status = match (&network, self.plan.wrong_with(row)) {
            _ if !asked.Enable => Status::Down,
            (Some(_), _) => Status::Up,
            (None, Some(wrong)) if wrong.never => Status::Error,
            (None, Some(_)) => Status::Down,
            (None, None) => Status::LowerLayerDown,
        };
        let mac = network.map(|network| Mac(network.mac));
        let device = network.map(|network| network.device.clone());
        let name = device.clone().unwrap_or_default().into();
        picture.say(row, &NameState { Status: status, Name: name, Upstream: false, BSSID: mac, MACAddress: mac });
        if let Some(device) = device {
            if count || !self.counts.contains_key(row) {
                self.counts.insert(row.into(), Stats::of(&device));
            }
            picture.say(&format!("{row}Stats."), &self.counts[row]);
        }
    }

    fn point(&mut self, row: &str, asked: &Point, values: &Values, picture: &mut Picture) {
        let name = asked.SSIDReference.0.as_deref().map(|name| (name, Name::read(values, name)));
        let radio = name.as_ref().and_then(|(_, asked)| asked.LowerLayers.0.as_deref()).unwrap_or_default();
        let port =
            name.as_ref().and_then(|(name, asked)| self.on_air(name, asked)).map(|network| network.device.clone());
        let wrong = |row| self.plan.wrong_with(row).is_some();
        let status = match &port {
            _ if !asked.Enable => PointStatus::Disabled,
            Some(_) => PointStatus::Enabled,
            None if wrong(row) || name.as_ref().is_some_and(|(name, _)| wrong(name)) => PointStatus::Misconfigured,
            None if matches!(self.state(radio), Some(State::Failed(_))) => PointStatus::Error,
            None => PointStatus::Disabled,
        };
        let only_newest = self.plan.radios.get(radio).is_some_and(|air| air.band.only_wpa3);
        let modes = [Mode::Wpa2, Mode::Wpa3, Mode::Both].into_iter().filter(|mode| !only_newest || *mode != Mode::Wpa2);
        picture.say(row, &PointState { Status: status });
        picture.say(&format!("{row}Security."), &SecurityState { ModesSupported: List(modes.collect()) });
        for device in port.as_deref().map(|p| self.hardware.devices(p)).unwrap_or_default() {
            if let Some(p) = port.as_deref() {
                self.record_sta_sample(p, &device);
            }
            picture.say_in(&devices(row), &device);
        }
    }
}

fn rest(resting: &mut BTreeMap<String, Rest>, at: &str, why: String) {
    let times = resting.get(at).map_or(0, |rest| rest.times);
    let pause = Duration::from_secs(2).saturating_mul(1 << times.min(5)).min(LONGEST_REST);
    resting.insert(at.into(), Rest { asked: None, until: Instant::now() + pause, times: times + 1, why });
}

/// A width as TR-181 has it. The widest one comes in two places.
/// How long the gateway has been on, in seconds.
fn uptime() -> u32 {
    let text = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
    text.split('.').next().and_then(|seconds| seconds.parse().ok()).unwrap_or(0)
}

/// An address as text for a field that holds bytes.
fn base64(mac: [u8; 6]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let three = |part: &[u8; 3]| {
        let all = u32::from_be_bytes([0, part[0], part[1], part[2]]);
        [18, 12, 6, 0].map(|at| char::from(LETTERS[(all >> at & 63) as usize]))
    };
    mac.as_chunks::<3>().0.iter().flat_map(three).collect()
}

fn shown(width: u32) -> String {
    if width == 320 { "320MHz-1".into() } else { format!("{width}MHz") }
}

/// Returns `true` when Multi-AP mesh steering owns client placement (Agent role or
/// Controller with at least one enrolled peer Agent), so local band steering yields.
fn mesh_steering_active(values: &Values) -> bool {
    if values.get("Device.WiFi.DataElements.Network.X_ISPX-CO_Role").is_some_and(|r| r == "Agent") {
        return true;
    }
    let mut devices = std::collections::BTreeSet::new();
    for (key, value) in values {
        if let Some(rest) = key.strip_prefix(objects::NODES)
            && let Some((num, field)) = rest.split_once('.')
            && field == "ID"
            && !value.is_empty()
        {
            devices.insert(num);
            if devices.len() >= 2 {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardware::{Band, Channel, News, Refused};
    use objects::Device;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// A maker's chip that knows nothing of hostapd. It has room for one network on each
    /// radio less than it says, and is told what is on the air by nobody.
    #[derive(Default)]
    struct Chip {
        radios: Vec<Radio>,
        country: String,
        does: BTreeMap<String, OnAir>,
        /// Whether the one device that there is has left.
        left: bool,
    }

    struct Shared(Rc<RefCell<Chip>>);

    impl steer::About for Shared {}

    impl Hardware for Shared {
        fn about(&mut self) -> &mut dyn steer::About {
            self
        }

        fn look(&mut self) -> io::Result<(Vec<Radio>, String)> {
            let chip = self.0.borrow();
            Ok((chip.radios.clone(), chip.country.clone()))
        }

        fn set_country(&mut self, country: &str) -> io::Result<()> {
            self.0.borrow_mut().country = country.into();
            Ok(())
        }

        fn make(&mut self, wanted: &BTreeMap<String, OnAir>) {
            self.0.borrow_mut().does = wanted.clone();
        }

        fn states(&mut self) -> BTreeMap<String, State> {
            let state = |air: &OnAir| match air.networks.len() {
                0 | 1 => State::Up(Some((air.channel.unwrap_or(100), air.width))),
                _ => State::Failed("this chip has room for one".into()),
            };
            self.0.borrow().does.iter().map(|(place, air)| (place.clone(), state(air))).collect()
        }

        fn devices(&mut self, network: &str) -> Vec<Device> {
            let one =
                Device { MACAddress: PHONE, Active: true, SignalStrength: Some(Number(-50)), ..Device::default() };
            if network == "wifi7" && !self.0.borrow().left { vec![one] } else { Vec::new() }
        }

        fn device(&mut self, network: &str, who: Mac) -> Option<Device> {
            self.devices(network).into_iter().find(|device| device.MACAddress == who)
        }

        fn news(&mut self) -> News {
            News::default()
        }

        fn radio_stats(&mut self, place: &str) -> hardware::RadioMetrics {
            match place {
                "b" => hardware::RadioMetrics { noise: Some(-89), fcs_errors: Some(12), plcp_errors: Some(3) },
                "a" => hardware::RadioMetrics { noise: Some(-94), fcs_errors: Some(4), plcp_errors: None },
                _ => hardware::RadioMetrics::default(),
            }
        }
    }

    const PHONE: Mac = Mac([2, 0, 0, 0, 0, 9]);

    fn radio(place: &str, bands: &[(&str, &[u32])]) -> Radio {
        let band = |(name, channels): &(&str, &[u32])| Band {
            name: name.to_string(),
            channels: channels.iter().map(|number| Channel { number: *number, allowed: true, radar: false }).collect(),
            standards: vec!["n".into(), "ax".into()],
            widths: vec![20, 40, 80],
            overlapping: name.starts_with('2'),
            frequency: 0,
            only_wpa3: name.starts_with('6'),
        };
        Radio {
            row: String::new(),
            place: place.into(),
            name: place.into(),
            mac: [2, 0, 0, 0, 1, 0],
            bands: bands.iter().map(band).collect(),
            most: 4,
            most_stations: None,
        }
    }

    const LOW: &[u32] = &[36, 40, 44, 48, 52, 56, 60, 64];
    const HIGH: &[u32] = &[100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144];

    /// Radios at 2, 5 and 9 with nothing between them. Two share a band and none of its
    /// channels, and the first one can be in three bands.
    fn odd() -> (Wifi, Rc<RefCell<Chip>>, Values) {
        let radios = vec![
            radio("c", &[("5GHz", HIGH)]),
            radio("b", &[("5GHz", LOW)]),
            radio("a", &[("2.4GHz", &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]), ("5GHz", LOW), ("6GHz", &[1, 5, 9, 13])]),
        ];
        let chip = Rc::new(RefCell::new(Chip { radios, ..Chip::default() }));
        let mut wifi = Wifi::new(Box::new(Shared(chip.clone())));
        let rows = [
            "Radio.2 AutoChannelEnable=false Channel=36",
            "Radio.5 OperatingFrequencyBand=6GHz AutoChannelEnable=false Channel=5",
            "Radio.9 AutoChannelEnable=true",
            "SSID.3 SSID=Main LowerLayers=Radio.2",
            "SSID.7 SSID=Main LowerLayers=Radio.5",
            "SSID.8 SSID=Main LowerLayers=Radio.9",
            "AccessPoint.1 SSIDReference=SSID.3",
            "AccessPoint.4 SSIDReference=SSID.7",
            "AccessPoint.6 SSIDReference=SSID.8",
        ];
        let mut values = Values::new();
        rows.iter().for_each(|row| values.extend(fields(row)));
        look(&mut wifi);
        (wifi, chip, values)
    }

    /// Asks the chip, and gives each radio the row that the core would.
    fn look(wifi: &mut Wifi) {
        wifi.look();
        for radio in &mut wifi.radios {
            radio.row = format!(
                "{RADIOS}{}.",
                if radio.place == "b" {
                    2
                } else if radio.place == "a" {
                    5
                } else {
                    9
                }
            );
        }
    }

    /// A row as `table.number name=value name=value`, with a password for each access point.
    fn fields(line: &str) -> Vec<(String, String)> {
        let (row, given) = line.split_once(' ').unwrap();
        let mut all = match row.split('.').next() {
            Some("Radio") => vec![("RegulatoryDomain", "GB")],
            Some("AccessPoint") => vec![("Security.KeyPassphrase", "correct horse")],
            _ => Vec::new(),
        };
        all.extend(given.split(' ').filter_map(|field| field.split_once('=')));
        let value = |name: &str, value: &str| match name {
            "LowerLayers" | "SSIDReference" => format!("Device.WiFi.{value}"),
            _ => value.to_string(),
        };
        all.into_iter().map(|(name, text)| (format!("Device.WiFi.{row}.{name}"), value(name, text))).collect()
    }

    /// What there would be after this change.
    fn change(values: &Values, line: &str) -> Values {
        let mut values = values.clone();
        values.extend(fields(line).into_iter().filter(|(path, _)| {
            let given =
                |field: &str| field.split_once('=').is_some_and(|(name, _)| path.ends_with(&format!(".{name}")));
            line.split(' ').any(given)
        }));
        values
    }

    fn turn(wifi: &mut Wifi, values: &Values) -> Picture {
        wifi.make(values);
        wifi.picture(values, true)
    }

    /// The numbers of the rows mean nothing, and a chip without hostapd does as well.
    #[test]
    fn radios_with_odd_numbers_run_on_a_chip_of_another_kind() {
        let (mut wifi, chip, values) = odd();
        let picture = turn(&mut wifi, &values);
        let on = chip.borrow().does.clone();
        let short =
            |place: &str| (on[place].band.name.as_str(), on[place].channel, on[place].networks[0].device.as_str());
        assert_eq!(short("b"), ("5GHz", Some(36), "wifi3"));
        assert_eq!(short("a"), ("6GHz", Some(5), "wifi7"));
        assert_eq!(short("c"), ("5GHz", None, "wifi8"));
        assert!(on["b"].networks[0].wpa2.is_some() && on["a"].networks[0].wpa2.is_none(), "6 GHz has WPA3 only");
        let said = |path: &str| picture.get(&format!("Device.WiFi.{path}")).unwrap_or_default();
        assert_eq!([said("Radio.2.Status"), said("Radio.5.Status"), said("Radio.9.Status")], ["Up"; 3]);
        assert_eq!(said("Radio.9.Channel"), "100", "the one that was chosen");
        assert_eq!(said("Radio.2.PossibleChannels"), "36,40,44,48,52,56,60,64");
        assert_eq!(said("Radio.5.SupportedFrequencyBands"), "2.4GHz,5GHz,6GHz");
        assert_eq!(
            (said("SSID.7.Name"), said("AccessPoint.4.Security.ModesSupported")),
            ("wifi7", "WPA3-Personal,WPA3-Personal-Transition")
        );
        assert_eq!(said("Radio.1.Status"), "", "nobody asked for that one");
    }

    /// The core is told of a device that joins, moves and leaves, and of nothing else.
    #[test]
    fn a_device_that_joins_and_leaves_is_told_of_alone() {
        use dot1os_bus::{Say, receive};
        let (mut wifi, chip, values) = odd();
        let (ours, mut core) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut bus = Bus::<Event>::on(ours, defs(), &[], || {}).unwrap();
        bus.show(turn(&mut wifi, &values)).unwrap();
        wifi.device(&mut bus, "wifi7", PHONE).unwrap();
        chip.borrow_mut().left = true;
        wifi.device(&mut bus, "wifi7", PHONE).unwrap();
        wifi.device(&mut bus, "nothing", PHONE).unwrap();
        chip.borrow_mut().left = false;
        wifi.device(&mut bus, "wifi7", PHONE).unwrap();
        let mut heard = || match receive::<Say>(&mut core).unwrap() {
            Say::Publish { values } => values.into_keys().collect::<Vec<_>>(),
            Say::Withdraw { prefixes } => prefixes.into_iter().map(|path| format!("-{path}")).collect(),
            _ => Vec::new(),
        };
        assert_eq!((heard().len(), heard().len()), (0, 0), "what it answers for and what it watches");
        assert!(heard().contains(&"Device.WiFi.AccessPoint.4.AssociatedDevice.1.MACAddress".to_string()));
        let row = |sign: &str, number: u32| {
            ["Active", "MACAddress", "SignalStrength"]
                .map(|name| format!("{sign}Device.WiFi.AccessPoint.4.AssociatedDevice.{number}.{name}"))
        };
        assert_eq!(heard(), row("-", 1), "it was known already, so the next thing is that it left");
        assert_eq!(heard(), row("", 2));
    }

    #[test]
    fn what_a_radio_cannot_do_is_refused_with_the_reason() {
        let (mut wifi, _chip, values) = odd();
        wifi.make(&values);
        for (line, field, why) in [
            ("Radio.2 Channel=100", "Channel", "no channel 100"),
            ("Radio.2 OperatingFrequencyBand=6GHz", "OperatingFrequencyBand", "5GHz and not 6GHz"),
            ("Radio.2 OperatingChannelBandwidth=160MHz", "OperatingChannelBandwidth", "not possible"),
            ("Radio.2 OperatingStandards=n,be", "OperatingStandards", "not be"),
            ("Radio.2 RegulatoryDomain=DE", "RegulatoryDomain", "one country"),
            ("Radio.9 Channel=104", "Channel", "AutoChannelEnable"),
            ("AccessPoint.4 Security.ModeEnabled=WPA2-Personal", "ModeEnabled", "WPA3 only"),
            ("AccessPoint.1 Security.KeyPassphrase=short", "KeyPassphrase", "8 to 63"),
            ("AccessPoint.1 SSIDReference=SSID.7", "SSIDReference", "there already"),
        ] {
            let wrong = wifi.check(&values, &change(&values, line));
            let (path, said) = wrong.unwrap_or_else(|| panic!("{line} was taken"));
            assert!(path.ends_with(field) && said.contains(why), "{line}: {path}: {said}");
        }
        for line in [
            "Radio.2 Channel=44",
            "Radio.9 AutoChannelEnable=false Channel=104",
            "Radio.5 OperatingFrequencyBand=2.4GHz",
        ] {
            assert_eq!(wifi.check(&values, &change(&values, line)), None, "{line}");
        }
    }

    /// The chip says no to a second network. That radio rests, and the others go on.
    #[test]
    fn a_radio_that_fails_leaves_the_others_on() {
        let (mut wifi, chip, mut values) = odd();
        values.extend(fields("SSID.12 SSID=Guest LowerLayers=Radio.2"));
        values.extend(fields("AccessPoint.12 SSIDReference=SSID.12"));
        let mut picture = Picture::default();
        for _ in 0..3 {
            picture = turn(&mut wifi, &values);
        }
        assert_eq!(chip.borrow().does.keys().collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(picture.get("Device.WiFi.Radio.2.Status"), Some("Error"));
        assert_eq!(picture.get("Device.WiFi.Radio.5.Status"), Some("Up"));
        assert_eq!(wifi.resting["b"].times, 1, "it was tried once");
        assert!(wifi.rest().is_some() && !wifi.is_rested());
        values.insert("Device.WiFi.AccessPoint.12.Enable".into(), "false".into());
        wifi.make(&values);
        assert!(chip.borrow().does.contains_key("b"), "something else is tried at once");
    }

    #[test]
    fn a_radio_that_is_gone_or_has_no_country_is_off() {
        let (mut wifi, chip, mut values) = odd();
        chip.borrow_mut().radios.retain(|radio| radio.place != "c");
        values.retain(|path, _| !path.ends_with("RegulatoryDomain"));
        look(&mut wifi);
        let picture = turn(&mut wifi, &values);
        assert!(chip.borrow().does.is_empty());
        let status = |row: u32| picture.get(&format!("Device.WiFi.Radio.{row}.Status")).unwrap();
        assert_eq!([status(2), status(5), status(9)], ["Dormant", "Dormant", "NotPresent"]);
    }

    /// The same trouble twice in a moment is emitted only once on `FailedConnection!`.
    #[test]
    fn whoever_could_not_join_is_noted() {
        let (mut wifi, _chip, values) = odd();
        wifi.make(&values);
        let who = |network: &str, status| Refused { network: network.into(), mac: PHONE, status, reason: 0 };
        let told = [who("wifi7", 15), who("wifi7", 15), who("wifi7", 17), who("nothing", 15)];
        let told = told.iter().filter_map(|one| wifi.refused(one)).collect::<Vec<_>>();
        assert_eq!(told.iter().map(|one| one.StatusCode).collect::<Vec<_>>(), [15, 17]);
        assert_eq!(told[0].BSSID.0, wifi.network("wifi7").unwrap().mac);
    }

    #[test]
    fn mesh_steering_active_defers_local_band_steering_on_agent_or_enrolled_peer() {
        let (mut wifi, _chip, mut values) = odd();
        wifi.make(&values);
        values.insert("Device.WiFi.DataElements.Network.X_ISPX-CO_Role".into(), "Controller".into());
        values.insert("Device.WiFi.DataElements.Network.Device.1.ID".into(), "02:00:00:00:00:01".into());
        assert!(!mesh_steering_active(&values));
        assert!(wifi.places(&values).iter().any(|p| p.policy == Policy::Force));

        // Enrolling an Agent defers local band steering to mesh.
        values.insert("Device.WiFi.DataElements.Network.Device.2.ID".into(), "02:00:00:00:00:02".into());
        assert!(mesh_steering_active(&values));
        assert!(wifi.places(&values).iter().all(|p| p.policy == Policy::Never));

        // Agent role defers even when only Device.1 is present locally.
        values.remove("Device.WiFi.DataElements.Network.Device.2.ID");
        values.insert("Device.WiFi.DataElements.Network.X_ISPX-CO_Role".into(), "Agent".into());
        assert!(mesh_steering_active(&values));
        assert!(wifi.places(&values).iter().all(|p| p.policy == Policy::Never));
    }

    #[test]
    fn radio_stats_tracks_metrics_and_channel_changes_across_radios() {
        let (mut wifi, _chip, mut values) = odd();
        let pic = turn(&mut wifi, &values);
        assert_eq!(pic.get("Device.WiFi.Radio.2.Stats.Noise"), Some("-89"));
        assert_eq!(pic.get("Device.WiFi.Radio.2.Stats.FCSErrorCount"), Some("12"));
        assert_eq!(pic.get("Device.WiFi.Radio.2.Stats.PLCPErrorCount"), Some("3"));
        assert_eq!(pic.get("Device.WiFi.Radio.2.Stats.TotalChannelChangeCount"), Some("0"));
        assert_eq!(pic.get("Device.WiFi.Radio.5.Stats.Noise"), Some("-94"));
        assert_eq!(pic.get("Device.WiFi.Radio.5.Stats.FCSErrorCount"), Some("4"));
        assert_eq!(pic.get("Device.WiFi.Radio.5.Stats.TotalChannelChangeCount"), Some("0"));

        values.insert("Device.WiFi.Radio.2.Channel".into(), "44".into());
        let pic2 = turn(&mut wifi, &values);
        assert_eq!(pic2.get("Device.WiFi.Radio.2.Stats.TotalChannelChangeCount"), Some("1"));
        assert_eq!(pic2.get("Device.WiFi.Radio.5.Stats.TotalChannelChangeCount"), Some("0"));
    }
}
