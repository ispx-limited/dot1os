//! The Wi-Fi manager: radios, the names on them, access points and who is connected, any
//! number of each.
//!
//! What a radio can do is asked of the hardware, what it should do is in rows of the data
//! model, and a back end does it, which is hostapd on Linux. An access point is a port. The network manager puts it in a
//! bridge like any other, so nothing here knows of networks or VLANs.

mod hardware;
mod linux;
mod plan;
mod refusals;

use dot1os_bus::rows::{follow, rows};
use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send, template};
use dot1os_net::{Changes, counted, counters};
use hardware::{Hardware, Nothing, Radio, State};
use linux::{Linux, end_old};
use plan::{BOTH, NAMES, OnAir, POINTS, Plan, RADIOS, Values, WPA2, WPA3, draw};
use refusals::{FAILED, Refusals};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Changes that come this close together are made as one.
const TOGETHER: Duration = Duration::from_millis(20);
/// How often the counters, and how well each device is heard, are read.
const COUNT_EVERY: Duration = Duration::from_secs(10);
/// The longest pause before a radio that failed is tried again.
const LONGEST_REST: Duration = Duration::from_secs(60);

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let path = |table: &str, name: &str| format!("{}{name}", template(&format!("{table}1.")));
    let config = |table: &str, name: &str, kind, default: &str| Def::config(&path(table, name), kind, default);
    let status = |table: &str, name: &str, kind| Def::status(&path(table, name), kind);
    let text = |max| Kind::Text { max };
    let list = |max, most| Kind::List { of: Box::new(Kind::Text { max }), most };
    let state = || Kind::choice(&["Up", "Down", "Dormant", "NotPresent", "LowerLayerDown", "Error"]);
    let secret = || Kind::Secret { max: 63 };
    let device = format!("{POINTS}1.AssociatedDevice.");
    let mut defs = vec![
        config(RADIOS, "Alias", Kind::Place, ""),
        config(RADIOS, "Enable", Kind::Bool, "true"),
        config(RADIOS, "RegulatoryDomain", text(3), ""),
        config(RADIOS, "OperatingFrequencyBand", text(8), ""),
        config(RADIOS, "OperatingStandards", list(4, 8), ""),
        config(RADIOS, "OperatingChannelBandwidth", text(16), "Auto"),
        config(RADIOS, "AutoChannelEnable", Kind::Bool, "true"),
        config(RADIOS, "Channel", Kind::Int { min: 0, max: 255 }, "0"),
        status(RADIOS, "Status", state()),
        status(RADIOS, "Name", text(64)),
        status(RADIOS, "SupportedFrequencyBands", list(8, 8)),
        status(RADIOS, "SupportedStandards", list(4, 8)),
        status(RADIOS, "SupportedOperatingChannelBandwidths", list(16, 8)),
        status(RADIOS, "CurrentOperatingChannelBandwidth", text(16)),
        status(RADIOS, "PossibleChannels", list(8, 128)),
        status(RADIOS, "ChannelsInUse", list(8, 128)),
        status(RADIOS, "AutoChannelSupported", Kind::Bool),
        status(RADIOS, "MaxSupportedSSIDs", Kind::Uint),
        status(RADIOS, "MaxSupportedAssociations", Kind::Uint),
        config(NAMES, "Alias", text(64), ""),
        config(NAMES, "Enable", Kind::Bool, "true"),
        config(NAMES, "LowerLayers", Kind::row(&[RADIOS]), ""),
        config(NAMES, "SSID", text(32), ""),
        status(NAMES, "Status", state()),
        status(NAMES, "Name", text(16)),
        status(NAMES, "BSSID", Kind::Mac),
        status(NAMES, "MACAddress", Kind::Mac),
        config(POINTS, "Alias", text(64), ""),
        config(POINTS, "Enable", Kind::Bool, "true"),
        config(POINTS, "SSIDReference", Kind::row(&[NAMES]), ""),
        config(POINTS, "SSIDAdvertisementEnabled", Kind::Bool, "true"),
        config(POINTS, "IsolationEnable", Kind::Bool, "false"),
        config(POINTS, "MaxAllowedAssociations", Kind::Uint, "0"),
        config(POINTS, "Security.ModeEnabled", Kind::choice(&[WPA2, WPA3, BOTH]), BOTH),
        config(POINTS, "Security.KeyPassphrase", secret(), ""),
        config(POINTS, "Security.SAEPassphrase", secret(), ""),
        status(POINTS, "Status", Kind::choice(&["Disabled", "Enabled", "Error_Misconfigured", "Error"])),
        status(POINTS, "Security.ModesSupported", list(32, 8)),
        status(POINTS, "AssociatedDeviceNumberOfEntries", Kind::Uint),
        status(&device, "MACAddress", Kind::Mac),
        status(&device, "Active", Kind::Bool),
        status(&device, "SignalStrength", Kind::Int { min: -200, max: 0 }),
        status(&device, "LastDataDownlinkRate", Kind::Uint),
        status(&device, "LastDataUplinkRate", Kind::Uint),
    ];
    defs.extend(refusals::defs());
    defs.extend(counted().map(|name| status(NAMES, &format!("Stats.{name}"), Kind::Ulong)));
    defs
}

/// The radios that are here: where each is, and its bands.
pub fn radios() -> Vec<(String, Vec<String>)> {
    let found = Linux::open(Arc::new(|| {})).and_then(|mut linux| linux.look());
    let mut found = found.map(|(radios, _)| radios).unwrap_or_default();
    found.sort_by(|a, b| a.place.cmp(&b.place));
    found.into_iter().map(|radio| (radio.place.clone(), radio.names())).collect()
}

enum Event {
    Bus(Hear),
    /// A port came, went or changed, and with it perhaps a radio.
    Port,
    /// A radio has something new to say.
    Radio,
}

pub fn run() -> io::Result<()> {
    let bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (events, inbox) = channel();
    end_old();
    let heard = events.clone();
    thread::spawn(move || {
        while receive::<Hear>(&mut reader).is_ok_and(|hear| heard.send(Event::Bus(hear)).is_ok()) {}
        // If the core goes, so do we, and hostapd with us.
        end_old();
        std::process::exit(0);
    });
    let (changes, port) = (Changes::open()?, events.clone());
    thread::spawn(move || while changes.wait().is_ok() && port.send(Event::Port).is_ok() {});
    let wake = Mutex::new(events);
    let wake = move || drop(wake.lock().map(|events| events.send(Event::Radio)));
    // A kernel that knows no radios has none.
    let hardware = Linux::open(Arc::new(wake)).map(|linux| Box::new(linux) as Box<dyn Hardware>);
    let mut wifi = Wifi::new(bus, hardware.unwrap_or(Box::new(Nothing)));
    send(&mut wifi.bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    send(&mut wifi.bus, &Say::Watch { prefixes: vec!["Device.WiFi.".into()] })?;
    wifi.serve(&inbox)
}

/// A radio that failed is left alone for a while.
struct Rest {
    /// What it was asked. Something else is tried at once.
    asked: Option<OnAir>,
    until: Instant,
    times: u32,
    why: String,
}

struct Wifi {
    bus: UnixStream,
    hardware: Box<dyn Hardware>,
    values: Values,
    radios: Vec<Radio>,
    /// The row of each radio, by its place, as the core has said.
    rows: BTreeMap<String, String>,
    asked: BTreeSet<String>,
    /// Whose rules are in force.
    country: String,
    /// Of each radio, by its place.
    states: BTreeMap<String, State>,
    resting: BTreeMap<String, Rest>,
    said: Values,
    /// The paths of the data model that are configuration.
    asked_for: BTreeSet<String>,
    complained: BTreeMap<String, String>,
    devices: Devices,
    refusals: Refusals,
    counts: Values,
}

impl Wifi {
    fn new(bus: UnixStream, hardware: Box<dyn Hardware>) -> Wifi {
        Wifi {
            bus,
            hardware,
            values: Values::new(),
            radios: Vec::new(),
            rows: BTreeMap::new(),
            asked: BTreeSet::new(),
            country: String::new(),
            states: BTreeMap::new(),
            resting: BTreeMap::new(),
            said: Values::new(),
            asked_for: defs().into_iter().filter(|def| def.writable).map(|def| def.path).collect(),
            complained: BTreeMap::new(),
            devices: Devices::default(),
            refusals: Refusals::default(),
            counts: Values::new(),
        }
    }

    fn serve(&mut self, inbox: &Receiver<Event>) -> io::Result<()> {
        let mut counted = Instant::now();
        let mut told = false;
        self.look();
        loop {
            let retry =
                self.resting.values().filter_map(|rest| rest.until.checked_duration_since(Instant::now())).min();
            let wait = COUNT_EVERY.saturating_sub(counted.elapsed());
            let mut event = inbox.recv_timeout(retry.map_or(wait, |retry| retry.min(wait)));
            let mut look = false;
            while let Ok(one) = event {
                match one {
                    Event::Bus(Hear::Changed { values }) => {
                        told = true;
                        self.changed(values);
                    }
                    Event::Bus(Hear::Check { id, values }) => {
                        let wrong = self.check(&values);
                        send(&mut self.bus, &Say::Checked { id, wrong })?;
                    }
                    Event::Bus(Hear::Place { place, row }) => {
                        self.rows.insert(place, row);
                        self.know();
                    }
                    Event::Bus(_) => {}
                    Event::Port => look = true,
                    Event::Radio => {}
                }
                event = inbox.recv_timeout(TOGETHER);
            }
            if matches!(event, Err(RecvTimeoutError::Disconnected)) {
                return Ok(());
            }
            let count = counted.elapsed() >= COUNT_EVERY;
            if count {
                counted = Instant::now();
            }
            if look || count {
                self.look();
            }
            if told {
                self.find()?;
                let plan = self.make();
                self.publish(&plan, count)?;
            }
        }
    }

    fn changed(&mut self, values: BTreeMap<String, Option<String>>) {
        for (path, value) in values {
            // Others now see what was asked for, until they are told again what is in use. Status is
            // only an echo of what was said here, and has to be known when it is to be taken away.
            if self.asked_for.contains(&template(&path)) {
                self.said.remove(&path);
            }
            match value {
                Some(value) => self.values.insert(path, value),
                None => self.values.remove(&path),
            };
        }
    }

    /// Asks which radios there are, and what they may do now.
    fn look(&mut self) {
        match self.hardware.look() {
            Ok(found) => (self.radios, self.country) = found,
            Err(error) => eprintln!("wifi: cannot ask about the radios: {error}"),
        }
        // Those that are new together get their numbers in this order, unless the model has others.
        self.radios.sort_by(|a, b| a.place.cmp(&b.place));
        self.know();
    }

    /// Gives each radio its row.
    fn know(&mut self) {
        for radio in &mut self.radios {
            radio.row = self.rows.get(&radio.place).cloned().unwrap_or_default();
        }
    }

    /// Asks for the row of each radio that is new.
    fn find(&mut self) -> io::Result<()> {
        for radio in self.radios.iter().filter(|radio| !self.asked.contains(&radio.place)) {
            send(&mut self.bus, &Say::Found { table: RADIOS.into(), place: radio.place.clone() })?;
        }
        self.asked.extend(self.radios.iter().map(|radio| radio.place.clone()));
        Ok(())
    }

    /// Whether a change can be. If not, which field is wrong, and why.
    fn check(&self, changes: &BTreeMap<String, Option<String>>) -> Option<(String, String)> {
        let mut values = self.values.clone();
        for (path, value) in changes {
            match value {
                Some(value) => values.insert(path.clone(), value.clone()),
                None => values.remove(path),
            };
        }
        for path in changes.iter().filter(|(_, value)| value.is_some()).map(|(path, _)| path) {
            let Some(row) = path.strip_suffix("Channel").filter(|row| row.starts_with(RADIOS)) else { continue };
            let chosen = values.get(&format!("{row}AutoChannelEnable")).is_some_and(|on| on == "true" || on == "1");
            if chosen && self.values.get(path) != values.get(path) {
                let why = "the radio chooses its channel. Set AutoChannelEnable to false in the same request";
                return Some((path.clone(), why.into()));
            }
        }
        let before = draw(&self.values, &self.radios, &self.country).wrong;
        let after = draw(&values, &self.radios, &self.country).wrong;
        let new = after.into_iter().find(|(path, wrong)| wrong.never && before.get(path) != Some(wrong));
        new.map(|(path, wrong)| (path, wrong.why))
    }

    /// Has the radios do what the rows say.
    fn make(&mut self) -> Plan {
        let mut plan = draw(&self.values, &self.radios, &self.country);
        if let Some(country) = plan.radios.values().next().map(|air| air.country.clone())
            && country != self.country
        {
            let set = self.hardware.set_country(&country);
            self.look();
            plan = draw(&self.values, &self.radios, &self.country);
            if let Err(error) = set {
                eprintln!("wifi: the rules of {country} are not in force, so the radios stay off: {error}");
                plan.radios.clear();
            }
        }
        let places = plan.radios.iter().filter(|(_, air)| !air.networks.is_empty());
        let mut wanted = places
            .map(|(row, air)| (self.place(row).unwrap_or_default().to_string(), air.clone()))
            .collect::<BTreeMap<_, _>>();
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
        self.hardware.make(&wanted);
        self.states = self.hardware.states();
        plan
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

    /// Says what is different from the last time.
    fn publish(&mut self, plan: &Plan, count: bool) -> io::Result<()> {
        let mut now = Values::new();
        let mut complaints = BTreeMap::new();
        for row in rows(&self.values, RADIOS) {
            self.radio(&row, plan, &mut now, &mut complaints);
        }
        for row in rows(&self.values, NAMES) {
            self.name(&row, plan, &mut now, count);
        }
        for row in rows(&self.values, POINTS) {
            self.point(&row, plan, &mut now);
        }
        for refused in self.hardware.refused() {
            let mut networks = plan.radios.values().flat_map(|air| &air.networks);
            let Some(network) = networks.find(|network| network.device == refused.network) else { continue };
            if let Some(values) = self.refusals.add(&network.mac, &refused, Instant::now(), SystemTime::now()) {
                send(&mut self.bus, &Say::Event { path: FAILED.into(), values })?;
            }
        }
        now.extend(self.refusals.rows());
        complaints.extend(
            plan.wrong.iter().filter(|(_, wrong)| wrong.never).map(|(at, wrong)| (at.clone(), wrong.why.clone())),
        );
        for (at, why) in complaints.iter().filter(|(at, why)| self.complained.get(*at) != Some(why)) {
            eprintln!("wifi: {}: {why}", at.trim_end_matches('.'));
        }
        self.complained = complaints;
        let gone = self.said.keys().filter(|path| !now.contains_key(*path)).cloned().collect::<Vec<_>>();
        let new = now.iter().filter(|(path, value)| self.said.get(*path) != Some(value));
        let new = new.map(|(path, value)| (path.clone(), value.clone())).collect::<Values>();
        if !gone.is_empty() {
            send(&mut self.bus, &Say::Withdraw { prefixes: gone })?;
        }
        if !new.is_empty() {
            send(&mut self.bus, &Say::Publish { values: new })?;
        }
        self.said = now;
        Ok(())
    }

    fn get(&self, row: &str, name: &str) -> &str {
        self.values.get(&format!("{row}{name}")).map_or("", String::as_str)
    }

    fn yes(&self, row: &str, name: &str) -> bool {
        matches!(self.get(row, name), "true" | "1")
    }

    fn radio(&self, row: &str, plan: &Plan, now: &mut Values, complaints: &mut BTreeMap<String, String>) {
        let hardware = self.radios.iter().find(|radio| radio.row == row);
        let mut say = |name: &str, value: String| drop(now.insert(format!("{row}{name}"), value));
        let Some(radio) = hardware else {
            return say("Status", "NotPresent".into());
        };
        let state = self.state(row);
        let failed = if let Some(State::Failed(why)) = &state { Some(why) } else { None };
        if let Some(why) = failed {
            complaints.insert(row.into(), why.clone());
        }
        let status = match (plan.wrong_with(row), &state) {
            _ if !self.yes(row, "Enable") => "Down",
            (Some(wrong), _) if wrong.never => "Error",
            _ if failed.is_some() => "Error",
            // It waits for somebody to say something, or for a minute without radar.
            (Some(_), _) | (_, Some(State::Listening)) => "Dormant",
            (_, Some(State::Up(_))) => "Up",
            _ => "Down",
        };
        say("Status", status.into());
        say("Name", radio.name.clone());
        say("SupportedFrequencyBands", radio.names().join(","));
        say("AutoChannelSupported", "true".into());
        say("MaxSupportedSSIDs", radio.most.to_string());
        if let Some(most) = radio.most_stations {
            say("MaxSupportedAssociations", most.to_string());
        }
        let air = plan.radios.get(row);
        let asked = self.get(row, "OperatingFrequencyBand");
        let named = || radio.bands.iter().find(|band| band.name == asked).or(radio.bands.first());
        let Some(band) = air.map(|air| &air.band).or_else(named) else { return };
        say("SupportedStandards", band.standards.join(","));
        let widths = band.widths.iter().map(|width| shown(*width));
        say("SupportedOperatingChannelBandwidths", widths.collect::<Vec<_>>().join(","));
        let allowed = band.channels.iter().filter(|channel| channel.allowed).map(|channel| channel.number.to_string());
        say("PossibleChannels", allowed.collect::<Vec<_>>().join(","));
        let Some(air) = air else { return };
        say("OperatingFrequencyBand", band.name.clone());
        say("OperatingStandards", air.standards.join(","));
        if let Some(State::Up(Some((channel, width)))) = state {
            say("Channel", channel.to_string());
            say("ChannelsInUse", channel.to_string());
            say("CurrentOperatingChannelBandwidth", shown(width));
        }
    }

    /// What a name is on the air, if it is.
    fn on_air(&self, name: &str, plan: &Plan) -> Option<plan::Network> {
        let radio = follow(&self.values, self.get(name, "LowerLayers"))?;
        let network = plan.radios.get(&radio)?.networks.iter().find(|network| network.row == name)?;
        matches!(self.state(&radio)?, State::Up(_)).then(|| network.clone())
    }

    fn name(&mut self, row: &str, plan: &Plan, now: &mut Values, count: bool) {
        let network = self.on_air(row, plan);
        let status = match &network {
            _ if !self.yes(row, "Enable") => "Down",
            Some(_) => "Up",
            None if plan.wrong_with(row).is_some_and(|wrong| wrong.never) => "Error",
            None if plan.wrong_with(row).is_some() => "Down",
            None => "LowerLayerDown",
        };
        let mut say = |name: &str, value: String| drop(now.insert(format!("{row}{name}"), value));
        say("Status", status.into());
        let mac = network.as_ref().map(|network| network.mac.map(|byte| format!("{byte:02x}")).join(":"));
        say("BSSID", mac.clone().unwrap_or_default());
        say("MACAddress", mac.unwrap_or_default());
        say("Name", network.as_ref().map(|network| network.device.clone()).unwrap_or_default());
        let Some(network) = network else { return };
        let first = format!("{row}Stats.BytesSent");
        if count || !self.counts.contains_key(&first) {
            let new = counters(&network.device).map(|(name, value)| (format!("{row}Stats.{name}"), value));
            self.counts.extend(new.collect::<Vec<_>>());
        }
        let stats = self.counts.iter().filter(|(path, _)| path.starts_with(row));
        now.extend(stats.map(|(path, value)| (path.clone(), value.clone())));
    }

    fn point(&mut self, row: &str, plan: &Plan, now: &mut Values) {
        let name = follow(&self.values, self.get(row, "SSIDReference")).unwrap_or_default();
        let radio = follow(&self.values, self.get(&name, "LowerLayers")).unwrap_or_default();
        let network = self.on_air(&name, plan);
        let wrong = plan.wrong_with(row).or_else(|| plan.wrong_with(&name).filter(|_| !name.is_empty()));
        let status = match &network {
            _ if !self.yes(row, "Enable") => "Disabled",
            Some(_) => "Enabled",
            None if wrong.is_some() => "Error_Misconfigured",
            None if matches!(self.state(&radio), Some(State::Failed(_))) => "Error",
            None => "Disabled",
        };
        let only_newest = plan.radios.get(&radio).is_some_and(|air| air.band.only_wpa3);
        let modes: &[&str] = if only_newest { &[WPA3, BOTH] } else { &[WPA2, WPA3, BOTH] };
        let mut say = |name: &str, value: String| drop(now.insert(format!("{row}{name}"), value));
        say("Status", status.into());
        say("Security.ModesSupported", modes.join(","));
        let there = network.map(|network| self.hardware.stations(&network.device)).unwrap_or_default();
        say("AssociatedDeviceNumberOfEntries", there.len().to_string());
        let numbers = self.devices.numbers(row, there.iter().map(|station| station.mac.clone()).collect());
        for station in there {
            let mut say = |name: &str, value: String| {
                now.insert(format!("{row}AssociatedDevice.{}.{name}", numbers[&station.mac]), value);
            };
            say("MACAddress", station.mac.clone());
            say("Active", "true".into());
            if let Some(signal) = station.signal {
                say("SignalStrength", signal.min(0).to_string());
            }
            for (name, rate) in [("LastDataDownlinkRate", station.down), ("LastDataUplinkRate", station.up)] {
                if let Some(rate) = rate {
                    say(name, rate.to_string());
                }
            }
        }
    }
}

fn rest(resting: &mut BTreeMap<String, Rest>, at: &str, why: String) {
    let times = resting.get(at).map_or(0, |rest| rest.times);
    let pause = Duration::from_secs(2).saturating_mul(1 << times.min(5)).min(LONGEST_REST);
    resting.insert(at.into(), Rest { asked: None, until: Instant::now() + pause, times: times + 1, why });
}

/// A width as TR-181 has it. The widest one comes in two places.
fn shown(width: u32) -> String {
    if width == 320 { "320MHz-1".into() } else { format!("{width}MHz") }
}

/// The rows of connected devices. One keeps its number for as long as it stays.
#[derive(Default)]
struct Devices {
    rows: BTreeMap<String, (u32, BTreeMap<String, u32>)>,
}

impl Devices {
    fn numbers(&mut self, point: &str, there: BTreeSet<String>) -> BTreeMap<String, u32> {
        let (last, known) = self.rows.entry(point.into()).or_default();
        known.retain(|mac, _| there.contains(mac));
        for mac in there {
            known.entry(mac).or_insert_with(|| {
                *last += 1;
                *last
            });
        }
        known.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardware::{Band, Channel, Refused, Station};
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
        refused: Vec<Refused>,
    }

    struct Shared(Rc<RefCell<Chip>>);

    impl Hardware for Shared {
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

        fn stations(&mut self, network: &str) -> Vec<Station> {
            let one = Station { mac: "02:00:00:00:00:09".into(), signal: Some(-50), down: None, up: None };
            if network == "wifi7" && !self.0.borrow().left { vec![one] } else { Vec::new() }
        }

        fn refused(&mut self) -> Vec<Refused> {
            std::mem::take(&mut self.0.borrow_mut().refused)
        }
    }

    fn radio(place: &str, bands: &[(&str, &[u32])]) -> Radio {
        let band = |(name, channels): &(&str, &[u32])| Band {
            name: name.to_string(),
            channels: channels.iter().map(|number| Channel { number: *number, allowed: true, radar: false }).collect(),
            standards: vec!["n".into(), "ax".into()],
            widths: vec![20, 40, 80],
            overlapping: name.starts_with('2'),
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
    fn odd() -> (Wifi, Rc<RefCell<Chip>>, UnixStream) {
        let radios = vec![
            radio("c", &[("5GHz", HIGH)]),
            radio("b", &[("5GHz", LOW)]),
            radio("a", &[("2.4GHz", &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]), ("5GHz", LOW), ("6GHz", &[1, 5, 9, 13])]),
        ];
        let chip = Rc::new(RefCell::new(Chip { radios, ..Chip::default() }));
        let (bus, core) = UnixStream::pair().unwrap();
        let mut wifi = Wifi::new(bus, Box::new(Shared(chip.clone())));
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
        rows.iter().for_each(|row| put(&mut wifi, row));
        let places = [("b", 2), ("a", 5), ("c", 9)];
        wifi.rows = places.map(|(place, row)| (place.into(), format!("{RADIOS}{row}."))).into();
        wifi.look();
        (wifi, chip, core)
    }

    fn put(wifi: &mut Wifi, line: &str) {
        for (path, value) in fields(line) {
            wifi.values.insert(path, value);
        }
    }

    /// A row as `table.number name=value name=value`, with what a new one has beside it.
    fn fields(line: &str) -> Vec<(String, String)> {
        let (row, given) = line.split_once(' ').unwrap();
        let mut all = vec![("Enable", "true")];
        match row.split('.').next() {
            Some("Radio") => all.extend([("RegulatoryDomain", "GB"), ("OperatingChannelBandwidth", "Auto")]),
            Some("AccessPoint") => {
                all.extend([("Security.ModeEnabled", BOTH), ("Security.KeyPassphrase", "correct horse")]);
            }
            _ => {}
        }
        all.extend(given.split(' ').filter_map(|field| field.split_once('=')));
        let value = |name: &str, value: &str| match name {
            "LowerLayers" | "SSIDReference" => format!("Device.WiFi.{value}"),
            _ => value.to_string(),
        };
        all.into_iter().map(|(name, text)| (format!("Device.WiFi.{row}.{name}"), value(name, text))).collect()
    }

    fn change(line: &str) -> BTreeMap<String, Option<String>> {
        let given = line.split(' ').skip(1).filter_map(|field| field.split_once('=')).map(|(name, _)| name);
        let given = given.collect::<Vec<_>>();
        let named = |path: &String| given.iter().any(|name| path.ends_with(&format!(".{name}")));
        fields(line).into_iter().filter(|(path, _)| named(path)).map(|(path, value)| (path, Some(value))).collect()
    }

    /// The numbers of the rows mean nothing, and a chip without hostapd does as well.
    #[test]
    fn radios_with_odd_numbers_run_on_a_chip_of_another_kind() {
        let (mut wifi, chip, _core) = odd();
        let plan = wifi.make();
        wifi.publish(&plan, true).unwrap();
        let on = chip.borrow().does.clone();
        let short =
            |place: &str| (on[place].band.name.as_str(), on[place].channel, on[place].networks[0].device.as_str());
        assert_eq!(short("b"), ("5GHz", Some(36), "wifi3"));
        assert_eq!(short("a"), ("6GHz", Some(5), "wifi7"));
        assert_eq!(short("c"), ("5GHz", None, "wifi8"));
        assert!(on["b"].networks[0].wpa2.is_some() && on["a"].networks[0].wpa2.is_none(), "6 GHz has WPA3 only");
        let said = |path: &str| wifi.said[&format!("Device.WiFi.{path}")].as_str();
        assert_eq!([said("Radio.2.Status"), said("Radio.5.Status"), said("Radio.9.Status")], ["Up"; 3]);
        assert_eq!(said("Radio.9.Channel"), "100", "the one that was chosen");
        assert_eq!(
            (said("Radio.2.PossibleChannels"), said("Radio.5.SupportedFrequencyBands")),
            ("36,40,44,48,52,56,60,64", "2.4GHz,5GHz,6GHz")
        );
        assert_eq!((said("SSID.7.Name"), said("AccessPoint.4.AssociatedDevice.1.SignalStrength")), ("wifi7", "-50"));
        assert!(!wifi.said.keys().any(|path| ["Radio.1.", "Radio.3."].iter().any(|row| path.contains(row))));
    }

    /// The core tells the manager its own status again, and it still knows what to take away.
    #[test]
    fn nothing_is_left_of_a_device_that_left() {
        let (mut wifi, chip, mut core) = odd();
        let plan = wifi.make();
        wifi.publish(&plan, true).unwrap();
        let echo = wifi.said.iter().map(|(path, value)| (path.clone(), Some(value.clone())));
        let echo = echo.filter(|(path, _)| path.contains("AssociatedDevice.")).collect();
        wifi.changed(echo);
        chip.borrow_mut().left = true;
        let plan = wifi.make();
        wifi.publish(&plan, true).unwrap();
        drop(wifi);
        let mut gone = Vec::new();
        while let Ok(say) = receive::<Say>(&mut core) {
            if let Say::Withdraw { prefixes } = say {
                gone.extend(prefixes);
            }
        }
        for field in ["MACAddress", "Active", "SignalStrength"] {
            let path = format!("Device.WiFi.AccessPoint.4.AssociatedDevice.1.{field}");
            assert!(gone.contains(&path), "{field} stays: {gone:?}");
        }
    }

    /// Whoever cannot join is told of as it happens, and can be read about afterwards.
    #[test]
    fn a_controller_learns_who_could_not_join() {
        let (mut wifi, chip, mut core) = odd();
        let who = |last: u8, status| Refused {
            network: "wifi7".into(),
            mac: format!("02:00:00:00:00:{last:02x}"),
            status,
            reason: 0,
        };
        chip.borrow_mut().refused = vec![who(1, 15), who(1, 15), who(2, 17)];
        let plan = wifi.make();
        wifi.publish(&plan, true).unwrap();
        let row = |row: u32, name: &str| wifi.said.get(&format!("{}{row}.{name}", refusals::REFUSED)).cloned();
        assert_eq!(row(1, "MACAddress").as_deref(), Some("02:00:00:00:00:01"));
        assert_eq!((row(1, "StatusCode").as_deref(), row(2, "StatusCode").as_deref()), (Some("15"), Some("17")));
        assert_eq!(row(1, "BSSID"), wifi.said.get("Device.WiFi.SSID.7.BSSID").cloned());
        assert_eq!(row(3, "MACAddress"), None, "the same thing twice in a moment is one");
        drop(wifi);
        let mut events = 0;
        while let Ok(say) = receive::<Say>(&mut core) {
            events += u32::from(matches!(say, Say::Event { path, .. } if path == FAILED));
        }
        assert_eq!(events, 2);
    }

    #[test]
    fn what_a_radio_cannot_do_is_refused_with_the_reason() {
        let (mut wifi, _chip, _core) = odd();
        wifi.make();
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
            let (path, said) = wifi.check(&change(line)).unwrap_or_else(|| panic!("{line} was taken"));
            assert!(path.ends_with(field) && said.contains(why), "{line}: {path}: {said}");
        }
        for line in [
            "Radio.2 Channel=44",
            "Radio.9 AutoChannelEnable=false Channel=104",
            "Radio.5 OperatingFrequencyBand=2.4GHz",
        ] {
            assert_eq!(wifi.check(&change(line)), None, "{line}");
        }
    }

    /// The chip says no to a second network. That radio rests, and the others go on.
    #[test]
    fn a_radio_that_fails_leaves_the_others_on() {
        let (mut wifi, chip, _core) = odd();
        put(&mut wifi, "SSID.12 SSID=Guest LowerLayers=Radio.2");
        put(&mut wifi, "AccessPoint.12 SSIDReference=SSID.12");
        for _ in 0..3 {
            let plan = wifi.make();
            wifi.publish(&plan, false).unwrap();
        }
        assert_eq!(chip.borrow().does.keys().collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(wifi.said["Device.WiFi.Radio.2.Status"], "Error");
        assert_eq!(wifi.said["Device.WiFi.Radio.5.Status"], "Up");
        assert_eq!(wifi.resting["b"].times, 1, "it was tried once");
        wifi.values.insert("Device.WiFi.AccessPoint.12.Enable".into(), "false".into());
        wifi.make();
        assert!(chip.borrow().does.contains_key("b"), "something else is tried at once");
    }

    #[test]
    fn a_radio_that_is_gone_or_has_no_country_is_off() {
        let (mut wifi, chip, _core) = odd();
        chip.borrow_mut().radios.retain(|radio| radio.place != "c");
        (2..=9).for_each(|row| drop(wifi.values.remove(&format!("Device.WiFi.Radio.{row}.RegulatoryDomain"))));
        wifi.look();
        let plan = wifi.make();
        wifi.publish(&plan, false).unwrap();
        assert!(chip.borrow().does.is_empty());
        let status = |row: u32| wifi.said[&format!("Device.WiFi.Radio.{row}.Status")].as_str();
        assert_eq!([status(2), status(5), status(9)], ["Dormant", "Dormant", "NotPresent"]);
    }
}
