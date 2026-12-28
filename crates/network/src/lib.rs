//! The network manager: ports, VLANs, bridges, IP interfaces, addresses and routes, any
//! number of each (decision 0023). It has the right to change the network, so it reads
//! nothing from the network: what it does comes from the rows on the bus.
//!
//! On each change it works out the whole picture again and has it made. That is quick,
//! and there is no other path that could leave something half done.

mod hardware;
mod picture;

use dot1os_bus::rows::rows;
use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send, template};
use dot1os_net::{Changes, Port};
use hardware::{Hardware, Linux, devices, ours};
use picture::{BRIDGES, CLIENTS, Drawn, NETWORKS, PORTS, Picture, RADIO_NAMES, VLANS, Values, draw};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

/// Changes that come this close together are made as one.
const TOGETHER: Duration = Duration::from_millis(20);
/// How often the counters are read.
const COUNT_EVERY: Duration = Duration::from_secs(10);

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let table = |table: &str| template(&format!("{table}1.")).trim_end_matches('.').to_string() + ".";
    let config =
        |of: &str, name: &str, kind, default: &str| Def::config(&format!("{}{name}", table(of)), kind, default);
    let status = |of: &str, name: &str, kind| Def::status(&format!("{}{name}", table(of)), kind);
    let (text, id) = (|max| Kind::Text { max }, || Kind::Int { min: 1, max: 4094 });
    let state = || Kind::choice(&["Up", "Down", "Error", "Disabled"]);
    let (port, member, bridged) =
        (format!("{BRIDGES}1.Port."), format!("{BRIDGES}1.VLANPort."), format!("{BRIDGES}1.VLAN."));
    let address = format!("{NETWORKS}1.IPv4Address.");
    let ports_of_bridges = "Device.Bridging.Bridge.{i}.Port.";
    let mut defs = dot1os_net::defs();
    defs.push(config(PORTS, "Alias", Kind::Place, ""));
    for of in [VLANS, BRIDGES, NETWORKS, &port, &member, &bridged, &address] {
        defs.push(config(of, "Enable", Kind::Bool, "true"));
        defs.push(config(of, "Alias", text(64), ""));
    }
    for of in [VLANS, BRIDGES, NETWORKS, &port, &address] {
        defs.push(status(of, "Status", state()));
    }
    for of in [VLANS, NETWORKS, &port] {
        defs.push(status(of, "Name", text(16)));
    }
    defs.extend([
        config(VLANS, "LowerLayers", Kind::row(&[PORTS, ports_of_bridges]), ""),
        config(VLANS, "VLANID", id(), "1"),
        config(NETWORKS, "LowerLayers", Kind::row(&[PORTS, VLANS, ports_of_bridges]), ""),
        config(&address, "IPAddress", Kind::Ipv4, ""),
        config(&address, "SubnetMask", Kind::Ipv4, ""),
        config(&port, "ManagementPort", Kind::Bool, "false"),
        config(&port, "LowerLayers", Kind::row(&[PORTS, RADIO_NAMES]), ""),
        config(&port, "PVID", id(), "1"),
        config(&bridged, "Name", text(64), ""),
        config(&bridged, "VLANID", id(), "1"),
        config(&member, "VLAN", Kind::row(&["Device.Bridging.Bridge.{i}.VLAN."]), ""),
        config(&member, "Port", Kind::row(&[ports_of_bridges]), ""),
        config(&member, "Untagged", Kind::Bool, "false"),
    ]);
    defs
}

enum Event {
    Bus(Hear),
    /// Something about a port changed.
    Port,
}

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (events, inbox) = channel();
    let heard = events.clone();
    let changes = Changes::open()?;
    thread::spawn(move || {
        while receive::<Hear>(&mut reader).is_ok_and(|hear| heard.send(Event::Bus(hear)).is_ok()) {}
        // If the core goes, so do we. The network stays as it is.
        std::process::exit(0);
    });
    thread::spawn(move || while changes.wait().is_ok() && events.send(Event::Port).is_ok() {});
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    let ours = ["Device.Ethernet.", "Device.Bridging.", "Device.IP.", RADIO_NAMES, CLIENTS];
    send(&mut bus, &Say::Watch { prefixes: ours.map(String::from).into() })?;

    let mut hardware = Linux::open()?;
    // Linux answers for each of its addresses on every port. With a home on one side and a
    // provider on the other, each should hear of its own only.
    fs::write("/proc/sys/net/ipv4/conf/all/arp_ignore", "1")?;
    let mut ports = Ports::default();
    let mut values = Values::new();
    let mut said = Values::new();
    let mut made = None;
    let mut counted = Instant::now();
    let mut told = false;
    loop {
        let wait = COUNT_EVERY.saturating_sub(counted.elapsed());
        let mut event = inbox.recv_timeout(wait);
        while let Ok(one) = event {
            match one {
                Event::Bus(Hear::Changed { values: new }) => {
                    told = true;
                    for (path, value) in new {
                        match value {
                            Some(value) => values.insert(path, value),
                            None => values.remove(&path),
                        };
                    }
                }
                Event::Bus(Hear::Place { place, row }) => drop(ports.places.insert(place, row)),
                _ => {}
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
        for place in ports.new_places() {
            send(&mut bus, &Say::Found { table: PORTS.into(), place })?;
        }
        let mut news = ports.news(count);
        // A socket that is not there. Those that are have been found by the first count.
        for row in rows(&values, PORTS).into_iter().filter(|row| !ports.places.values().any(|known| known == row)) {
            let status = format!("{row}Status");
            if count && !values.contains_key(&status) {
                news.insert(status, "NotPresent".into());
            }
        }
        values.extend(news.clone());
        let mut out = news;
        if told {
            let drawn = draw(&values);
            // The same picture is made again when a port comes back, and now and then after a fault.
            // Not on every event, because making it causes events.
            let now = (drawn.picture.clone(), there(&drawn.picture));
            if made.as_ref() != Some(&now) || count && !ports.faults.is_empty() {
                ports.faults = hardware.make(&drawn.picture);
                made = Some(now);
            }
            let state = state(&values, &drawn, &ports.faults);
            state.iter().filter(|(path, value)| said.get(*path) != Some(value)).for_each(|(path, value)| {
                if value == "Error" {
                    let row = path.trim_end_matches("Status");
                    let why = drawn.wrong.get(row).or_else(|| ports.faults.get(drawn.names.get(row)?));
                    eprintln!("network: {}: {}", row.trim_end_matches('.'), why.map_or("", String::as_str));
                }
                out.insert(path.clone(), value.clone());
            });
            let gone = said.keys().filter(|path| !state.contains_key(*path)).cloned().collect::<Vec<_>>();
            if !gone.is_empty() {
                send(&mut bus, &Say::Withdraw { prefixes: gone })?;
            }
            said = state;
        }
        if !out.is_empty() {
            send(&mut bus, &Say::Publish { values: out })?;
        }
    }
}

/// What each row has come to.
fn state(values: &Values, drawn: &Drawn, faults: &BTreeMap<String, String>) -> Values {
    let mut out = Values::new();
    let mut say = |row: &str, named: bool, device: Option<&String>| {
        let on = values.get(&format!("{row}Enable")).is_some_and(|on| on == "true" || on == "1");
        let status = match device.or(drawn.names.get(row)) {
            _ if !on => "Disabled",
            _ if drawn.wrong.contains_key(row) => "Error",
            None => "Down",
            Some(device) if faults.contains_key(device) => "Error",
            Some(device) if carrier(device) => "Up",
            Some(_) => "Down",
        };
        out.insert(format!("{row}Status"), status.into());
        if named {
            out.insert(format!("{row}Name"), drawn.names.get(row).cloned().unwrap_or_default());
        }
    };
    for row in rows(values, VLANS) {
        say(&row, true, None);
    }
    for bridge in rows(values, BRIDGES) {
        say(&bridge, false, None);
        for port in rows(values, &format!("{bridge}Port.")) {
            say(&port, true, None);
        }
    }
    for network in rows(values, NETWORKS) {
        say(&network, true, None);
        for address in rows(values, &format!("{network}IPv4Address.")) {
            say(&address, false, drawn.names.get(&network));
        }
    }
    out
}

/// The numbers that Linux has for the ports in the picture. One that went and came back has
/// another one, and has to be set up again.
fn there(picture: &Picture) -> Vec<Option<u32>> {
    picture.sockets.iter().map(|socket| dot1os_net::number(socket).ok()).collect()
}

fn carrier(device: &str) -> bool {
    fs::read_to_string(format!("/sys/class/net/{device}/carrier")).is_ok_and(|text| text.trim() == "1")
}

/// The sockets that are here: the name that Linux has for each, and where it is.
pub fn sockets() -> Vec<(String, String)> {
    let mut found = Ports::default();
    found.new_places();
    let mut all = found.asked.into_iter().collect::<Vec<_>>();
    all.sort_by(|a, b| a.1.cmp(&b.1));
    all
}

/// The sockets of the router, each with a row that it keeps.
#[derive(Default)]
struct Ports {
    /// By the name that Linux has for it.
    rows: BTreeMap<String, Port>,
    /// Where each one is, and the row that the core gave to that place.
    asked: BTreeMap<String, String>,
    places: BTreeMap<String, String>,
    faults: BTreeMap<String, String>,
}

impl Ports {
    /// The places of sockets that have come since the last time.
    fn new_places(&mut self) -> Vec<String> {
        let mut found = devices().into_iter().filter(|device| is_socket(device)).collect::<Vec<_>>();
        // `lan2` before `lan10`. Those that no model knows get their numbers in this order.
        found.sort_by_key(|name| {
            let letters = name.trim_end_matches(|letter: char| letter.is_ascii_digit());
            (letters.to_string(), name[letters.len()..].parse::<u32>().unwrap_or(0))
        });
        let mut new = Vec::new();
        for name in found.into_iter().filter(|name| !self.asked.contains_key(name)).collect::<Vec<_>>() {
            let mut place = dot1os_net::place(&name);
            // A device that does not tell its ports apart.
            if self.asked.values().any(|other| *other == place) {
                place = format!("{place}-{name}");
            }
            new.push(place.clone());
            self.asked.insert(name, place);
        }
        new
    }

    fn news(&mut self, count: bool) -> Values {
        for (name, place) in &self.asked {
            if let Some(row) = self.places.get(place) {
                self.rows.entry(name.clone()).or_insert_with(|| Port::new(name, row));
            }
        }
        self.rows.values_mut().flat_map(|port| port.news(count)).collect()
    }
}

/// Whether a cable goes in it. Linux also has ports that stand on others, radios, and the
/// inner side of a switch chip, which is not a socket.
fn is_socket(device: &str) -> bool {
    let folder = format!("/sys/class/net/{device}");
    let there = |name: &str| fs::exists(format!("{folder}/{name}")).unwrap_or(false);
    let real = fs::canonicalize(&folder).is_ok_and(|path| !path.to_string_lossy().contains("/virtual/"));
    let ethernet = fs::read_to_string(format!("{folder}/type")).is_ok_and(|kind| kind.trim() == "1");
    real && ethernet && !ours(device) && !there("phy80211") && !there("dsa")
}
