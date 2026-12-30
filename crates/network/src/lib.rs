//! The network manager: ports, VLANs, bridges, IP interfaces, addresses and routes, any
//! number of each (decision 0023). It has the right to change the network, so it reads
//! nothing from the network: what it does comes from the rows on the bus.
//!
//! On each change it works out the whole picture again and has it made. That is quick,
//! and there is no other path that could leave something half done.

mod hardware;
mod objects;
mod picture;

use dot1os_net::{Changes, Netlink, Stats, carrier};
use dot1os_sdk::{Bus, Gather, Object, Picture as Said, Values};
use hardware::{Hardware, Linux, devices, ours, router6};
use objects::{
    Address, Address6, AddressState, Bridge, Named, Network, Origin6, PORTS, PPP, Port, Ppp, Prefix6, Router6,
    SocketState, State, Status, Termination,
};
use picture::{Drawn, Picture, draw};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

pub use objects::defs;

/// How often the counters are read.
const COUNT_EVERY: Duration = Duration::from_secs(10);

/// A port of Linux changed.
#[derive(PartialEq)]
struct PortChanged;

/// The name that Linux has for each socket, and where it is. `lan2` is before `lan10`, and
/// those that no model knows get their numbers in this order.
type Sockets = BTreeMap<(String, u32), (String, String)>;

pub fn run() -> io::Result<()> {
    let changes = Changes::open()?;
    let mut hardware = Linux::open()?;
    let mut sockets = Sockets::new();
    find(&mut sockets);
    // A cable needs up to three seconds until something goes through it, and nothing has to be known for that.
    hardware.wake(sockets.values().map(|(name, _)| name.as_str()));
    let watched = [
        "Device.Ethernet.",
        "Device.Bridging.",
        "Device.IP.",
        "Device.WiFi.SSID.",
        "Device.DHCPv4.Client.",
        "Device.PPP.",
        "Device.DHCPv6.",
        "Device.RouterAdvertisement.",
        "Device.SoftwareModules.",
    ];
    // If the core goes, so do we. The network stays as it is.
    let mut bus = Bus::<PortChanged>::open(defs(), &watched, || {})?;
    let tell = bus.teller();
    thread::spawn(move || while changes.wait().is_ok() && tell(PortChanged) {});

    let kernel = Netlink::open()?;
    // Linux answers for each of its addresses on every port. With a home on one side and a
    // provider on the other, each should hear of its own only.
    fs::write("/proc/sys/net/ipv4/conf/all/arp_ignore", "1")?;
    let mut counts = BTreeMap::<String, Stats>::new();
    let mut complained = BTreeMap::new();
    let mut faults = BTreeMap::new();
    let mut made = None;
    let mut counted = Instant::now();
    loop {
        let mut said = Said::default();
        find(&mut sockets);
        let count = counted.elapsed() >= COUNT_EVERY;
        if count {
            counted = Instant::now();
            hardware.tidy();
        }
        let mut all_known = true;
        for (name, place) in sockets.values() {
            let Some(row) = bus.find(PORTS, place)? else {
                all_known = false;
                continue;
            };
            let status = if carrier(name) { Status::Up } else { Status::Down };
            let mac = dot1os_net::read(name, "address").into();
            let state = SocketState { Name: name.as_str().into(), Status: status, MACAddress: mac };
            // Others that stand on it are drawn at once, and not when the core has repeated it.
            said.say(&row, &state);
            bus.values.insert(format!("{row}Name"), name.clone());
            if count || !counts.contains_key(name) {
                counts.insert(name.clone(), Stats::of(name));
            }
            said.say(&format!("{row}Stats."), &counts[name]);
        }
        // The model may know of a socket that is not there.
        for (row, _) in objects::Socket::all(&bus.values).into_iter().filter(|_| all_known) {
            if said.get(&format!("{row}Status")).is_none() {
                said.say(&row, &SocketState { Status: Status::NotPresent, ..SocketState::default() });
            }
        }
        let drawn = draw(&bus.values);
        // The same picture is made again when a port comes back, and now and then after a fault.
        // Not on every event, because making it causes events.
        let now = (drawn.picture.clone(), there(&drawn.picture));
        // Nothing is made before it is known which row each socket is. A bridge would get its address without its ports,
        // and it cannot be another one later, because others are on it by then.
        let is_ready = made.is_some() || all_known && !sockets.is_empty();
        if is_ready && (made.as_ref() != Some(&now) || count && !faults.is_empty()) {
            faults = hardware.make(&drawn.picture);
            made = Some(now);
        }
        states(&bus.values, &drawn, &faults, &mut said);
        six(&bus.values, &drawn, &kernel, &mut said)?;
        let complaints = drawn.wrong.clone().into_iter().chain(faults.clone()).gather::<BTreeMap<_, _>>();
        for (at, why) in complaints.iter().filter(|(at, why)| complained.get(*at) != Some(*why)) {
            eprintln!("network: {}: {why}", at.trim_end_matches('.'));
        }
        complained = complaints;
        bus.show(said)?;
        bus.next(COUNT_EVERY.saturating_sub(counted.elapsed()))?;
        bus.moment()?;
    }
}

/// What each row has come to.
fn states(values: &Values, drawn: &Drawn, faults: &BTreeMap<String, String>, said: &mut Said) {
    let status = |row: &str, on: bool, device: Option<&String>| match device.or(drawn.names.get(row)) {
        _ if !on => Status::Disabled,
        _ if drawn.wrong.contains_key(row) => Status::Error,
        None => Status::Down,
        Some(device) if faults.contains_key(device) => Status::Error,
        Some(device) if carrier(device) => Status::Up,
        Some(_) => Status::Down,
    };
    // Linux calls a connection over PPP up also while nobody is at the other end.
    let waits = |row: &str| {
        let ppp = Network::read(values, row).LowerLayers.0.filter(|below| below.starts_with(PPP));
        ppp.is_some_and(|ppp| &*Ppp::read(values, &ppp).Status != "Up")
    };
    let mut named = |row: &str, on| {
        let name = drawn.names.get(row).cloned().unwrap_or_default().into();
        let status = status(row, on, None);
        let status = if status == Status::Up && waits(row) { Status::Down } else { status };
        said.say(row, &Named { Status: status, Name: name });
    };
    Termination::all(values).iter().for_each(|(row, one)| named(row, one.Enable));
    Port::all(values).iter().for_each(|(row, one)| named(row, one.Enable));
    Network::all(values).iter().for_each(|(row, one)| named(row, one.Enable));
    for (row, bridge) in Bridge::all(values) {
        said.say(&row, &State { Status: status(&row, bridge.Enable, None) });
    }
    for (network, _) in Network::all(values) {
        for (row, address) in Address::inside(values, &network) {
            said.say(&row, &State { Status: status(&row, address.Enable, drawn.names.get(&network)) });
        }
    }
}

/// What there is of IPv6 on each network. Some of it comes from routers, and Linux takes it by itself.
fn six(values: &Values, drawn: &Drawn, kernel: &Netlink, said: &mut Said) -> io::Result<()> {
    let there = kernel.addresses6()?;
    let routes = fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    for (network, _) in Network::all(values) {
        let device = drawn.names.get(&network);
        said.say(&network, &Router6 { Router: device.and_then(|device| router6(&routes, device)) });
        let Some(number) = device.and_then(|device| dot1os_net::number(device).ok()) else { continue };
        for one in there.iter().filter(|one| one.port == number) {
            let state = match one {
                one if one.is_taken => AddressState::Duplicate,
                one if one.is_new => AddressState::Tentative,
                one if one.is_old => AddressState::Deprecated,
                _ => AddressState::Preferred,
            };
            let origin = match one {
                one if one.address.is_unicast_link_local() => Origin6::WellKnown,
                one if !one.is_ours => Origin6::AutoConfigured,
                one if one.prefix == 128 => Origin6::DHCPv6,
                _ => Origin6::Static,
            };
            let address = Address6 { IPAddress: Some(one.address), IPAddressStatus: state, Origin: origin };
            said.say_in(&format!("{network}IPv6Address."), &address);
        }
    }
    for prefix in &drawn.prefixes {
        let shown = Prefix6 {
            Prefix: format!("{}/{}", prefix.address, prefix.length).into(),
            Origin: prefix.from,
            Excluded: prefix.kept.map(|(address, length)| format!("{address}/{length}")).unwrap_or_default().into(),
            PreferredUntil: Some(prefix.preferred),
            ValidUntil: Some(prefix.valid),
        };
        said.say_in(&format!("{}IPv6Prefix.", prefix.network), &shown);
    }
    Ok(())
}

/// The numbers that Linux has for the ports in the picture. One that went and came back has
/// another one, and has to be set up again.
fn there(picture: &Picture) -> Vec<Option<u32>> {
    picture.sockets.iter().map(|socket| dot1os_net::number(socket).ok()).collect()
}

/// The sockets that are here: the name that Linux has for each, and where it is.
pub fn sockets() -> Vec<(String, String)> {
    let mut found = Sockets::new();
    find(&mut found);
    let mut all = found.into_values().collect::<Vec<_>>();
    all.sort_by(|a, b| a.1.cmp(&b.1));
    all
}

/// Adds the sockets that have come since the last time.
fn find(sockets: &mut Sockets) {
    for name in devices().into_iter().filter(|device| is_socket(device)) {
        let letters = name.trim_end_matches(|letter: char| letter.is_ascii_digit());
        let key = (letters.to_string(), name[letters.len()..].parse().unwrap_or(0));
        if sockets.contains_key(&key) {
            continue;
        }
        let mut place = dot1os_net::place(&name);
        // A device that does not tell its ports apart.
        if sockets.values().any(|(_, other)| *other == place) {
            place = format!("{place}-{name}");
        }
        sockets.insert(key, (name, place));
    }
}

/// Whether a cable goes in it, a real one or not. Linux also has ports that stand on others, radios,
/// and the inner side of a switch chip, which is not a socket.
fn is_socket(device: &str) -> bool {
    let folder = format!("/sys/class/net/{device}");
    let there = |name: &str| fs::exists(format!("{folder}/{name}")).unwrap_or(false);
    let ethernet = fs::read_to_string(format!("{folder}/type")).is_ok_and(|kind| kind.trim() == "1");
    let is_app = device.strip_prefix("app").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    ethernet && !ours(device) && !is_app && !["bridge", "phy80211", "dsa", "tun_flags"].into_iter().any(there)
}
