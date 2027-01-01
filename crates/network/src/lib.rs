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
use dot1os_sdk::{Bus, Gather, Next, Object, Picture as Said, Time, Values};
use hardware::{GONE, Hardware, Linux, devices, ours, router6};
use objects::{
    Address, Address6, AddressState, AdminStatus, Bridge, Forward4, Forward6, InterfaceStatus, Named, Network, Origin6,
    PORTS, PPP, Port, Ppp, Prefix6, PrefixState, PrefixTiming, Router, SocketState, Source, State, Termination,
};
use picture::{Drawn, Picture, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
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

/// Remembers each home network's last IPv6 prefix across restarts (RFC 9096, 3.5).
struct PrefixHistory {
    saved: BTreeMap<String, Ipv6Addr>,
    deprecated: BTreeMap<(String, Ipv6Addr), Instant>,
    dirty: bool,
}

impl PrefixHistory {
    fn parse(text: &str) -> PrefixHistory {
        let mut saved = BTreeMap::new();
        for line in text.lines() {
            if let Some((row, addr)) = line.split_once('=')
                && !row.is_empty()
                && let Ok(prefix) = addr.trim().parse::<Ipv6Addr>()
            {
                saved.insert(row.trim().to_string(), prefix);
            }
        }
        PrefixHistory { saved, deprecated: BTreeMap::new(), dirty: false }
    }

    fn encode(&self) -> String {
        self.saved.iter().map(|(row, addr)| format!("{row}={addr}\n")).collect()
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn deprecated(&self) -> &BTreeMap<(String, Ipv6Addr), Instant> {
        &self.deprecated
    }

    /// Compares current child prefixes against saved ones, queuing old prefixes for deprecation.
    /// Returns true if a new deprecated entry was added.
    fn update(&mut self, values: &Values, drawn: &Drawn, now: Instant) -> bool {
        let mut added_gone = false;
        let existing: BTreeSet<String> = Network::all(values).into_iter().map(|(row, _)| row).collect();
        let before = self.saved.len();
        self.saved.retain(|row, _| existing.contains(row));
        if self.saved.len() != before {
            self.dirty = true;
        }
        for prefix in drawn.prefixes.iter().filter(|p| p.from == Source::Child) {
            match self.saved.get(&prefix.network).copied() {
                Some(old) if old == prefix.address => {}
                Some(old) => {
                    self.deprecated.insert((prefix.network.clone(), old), now + GONE);
                    self.saved.insert(prefix.network.clone(), prefix.address);
                    self.dirty = true;
                    added_gone = true;
                }
                None => {
                    self.saved.insert(prefix.network.clone(), prefix.address);
                    self.dirty = true;
                }
            }
            self.deprecated.remove(&(prefix.network.clone(), prefix.address));
        }
        self.deprecated.retain(|_, until| *until > now);
        added_gone
    }
}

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
        "Device.WiFi.DataElements.Network.",
        "Device.DHCPv4.Client.",
        "Device.PPP.",
        "Device.DHCPv6.",
        "Device.RouterAdvertisement.",
        "Device.SoftwareModules.",
        "dhcp.",
        "ppp.",
        "apps.",
    ];
    // If the core goes, so do we. The network stays as it is.
    let mut bus = Bus::<PortChanged>::open(defs(), &watched, || {})?;
    let mut history = PrefixHistory::parse(bus.remembered());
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
            let status = if carrier(name) { InterfaceStatus::Up } else { InterfaceStatus::Down };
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
                said.say(&row, &SocketState { Status: InterfaceStatus::NotPresent, ..SocketState::default() });
            }
        }
        let drawn = draw(&bus.values);
        let now_instant = Instant::now();
        let added_gone = history.update(&bus.values, &drawn, now_instant);
        for ((network_row, old_prefix), until) in history.deprecated() {
            if let Some(device) = drawn.names.get(network_row) {
                hardware.keep_gone(device, *old_prefix, *until);
            }
        }
        if history.take_dirty() {
            bus.remember(history.encode())?;
        }
        // The same picture is made again when a port comes back, and now and then after a fault.
        // Not on every event, because making it causes events.
        let now = (drawn.picture.clone(), there(&drawn.picture));
        // Nothing is made before it is known which row each socket is. A bridge would get its address without its ports,
        // and it cannot be another one later, because others are on it by then.
        let is_ready = made.is_some() || all_known && !sockets.is_empty();
        let mut ran_make = false;
        if is_ready && (made.as_ref() != Some(&now) || count && !faults.is_empty()) {
            faults = hardware.make(&drawn.picture);
            for bridge in drawn.picture.bridges.keys() {
                hardware.sync_bridge_offload(bridge);
            }
            made = Some(now);
            ran_make = true;
        }
        if added_gone && !ran_make {
            hardware.tidy();
        }
        states(&bus.values, &drawn, &faults, &mut said);
        six(&bus.values, &drawn, &history, &kernel, &mut said)?;
        let complaints = drawn.wrong.clone().into_iter().chain(faults.clone()).gather::<BTreeMap<_, _>>();
        for (at, why) in complaints.iter().filter(|(at, why)| complained.get(*at) != Some(*why)) {
            eprintln!("network: {}: {why}", at.trim_end_matches('.'));
        }
        complained = complaints;
        bus.show(said)?;
        if matches!(
            bus.next(COUNT_EVERY.saturating_sub(counted.elapsed()))?,
            Next::Event { path, .. }
                if path.starts_with("Device.WiFi.DataElements.Network.Device.") && path.ends_with(".BackhaulChange!")
        ) {
            for bridge in drawn.picture.bridges.keys() {
                hardware.flush_offload(bridge);
            }
            made = None;
        }
        bus.moment()?;
    }
}

/// What each row has come to.
fn states(values: &Values, drawn: &Drawn, faults: &BTreeMap<String, String>, said: &mut Said) {
    let if_status = |row: &str, on: bool, device: Option<&String>| match device.or(drawn.names.get(row)) {
        _ if !on => InterfaceStatus::Down,
        _ if drawn.wrong.contains_key(row) => InterfaceStatus::Error,
        None => InterfaceStatus::Down,
        Some(device) if faults.contains_key(device) => InterfaceStatus::Error,
        Some(device) if carrier(device) => InterfaceStatus::Up,
        Some(_) => InterfaceStatus::Down,
    };
    let admin_status = |row: &str, on: bool, device: Option<&String>| {
        if !on {
            AdminStatus::Disabled
        } else if drawn.wrong.contains_key(row) || device.is_some_and(|d| faults.contains_key(d)) {
            AdminStatus::Error
        } else {
            AdminStatus::Enabled
        }
    };
    // Linux calls a connection over PPP up also while nobody is at the other end.
    let waits = |row: &str| {
        let ppp = Network::read(values, row).LowerLayers.0.filter(|below| below.starts_with(PPP));
        ppp.is_some_and(|ppp| &*Ppp::read(values, &ppp).Status != "Up")
    };
    let mut named = |row: &str, on| {
        let name = drawn.names.get(row).cloned().unwrap_or_default().into();
        let status = if_status(row, on, None);
        let status = if status == InterfaceStatus::Up && waits(row) { InterfaceStatus::Down } else { status };
        said.say(row, &Named { Status: status, Name: name });
    };
    Termination::all(values).iter().for_each(|(row, one)| named(row, one.Enable));
    Port::all(values).iter().for_each(|(row, one)| named(row, one.Enable));
    Network::all(values).iter().for_each(|(row, one)| named(row, one.Enable));
    for (row, bridge) in Bridge::all(values) {
        said.say(&row, &State { Status: admin_status(&row, bridge.Enable, drawn.names.get(&row)) });
    }
    for (network, _) in Network::all(values) {
        for (row, address) in Address::inside(values, &network) {
            said.say(&row, &State { Status: admin_status(&row, address.Enable, drawn.names.get(&network)) });
        }
    }
}

/// What there is of IPv6 on each network. Some of it comes from routers, and Linux takes it by itself.
fn six(values: &Values, drawn: &Drawn, history: &PrefixHistory, kernel: &Netlink, said: &mut Said) -> io::Result<()> {
    let there = kernel.addresses6()?;
    let routes = fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    said.say("Device.Routing.Router.1.", &Router { Enable: true, Status: AdminStatus::Enabled, Alias: "main".into() });
    for way in &drawn.picture.ways {
        let iface = drawn
            .names
            .iter()
            .find(|(row, name)| row.starts_with("Device.IP.Interface.") && **name == way.port)
            .map(|(row, _)| row.trim_end_matches('.'))
            .unwrap_or("");
        let mask_addr = if way.prefix == 0 {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::from(u32::MAX << (32 - u32::from(way.prefix)))
        };
        let origin = if way.router.is_some() { "DHCPv4" } else { "IPCP" };
        said.say_in(
            "Device.Routing.Router.1.IPv4Forwarding.",
            &Forward4 {
                Enable: true,
                Status: AdminStatus::Enabled,
                DestIPAddress: Some(way.to),
                DestSubnetMask: Some(mask_addr),
                GatewayIPAddress: way.router,
                Interface: iface.into(),
                Origin: origin.into(),
            },
        );
    }
    for (network, _) in Network::all(values) {
        let device = drawn.names.get(&network);
        if let Some(hop) = device.and_then(|device| router6(&routes, device)) {
            said.say_in(
                "Device.Routing.Router.1.IPv6Forwarding.",
                &Forward6 {
                    Enable: true,
                    Status: AdminStatus::Enabled,
                    DestIPPrefix: "::/0".into(),
                    NextHop: Some(hop),
                    Interface: network.trim_end_matches('.').into(),
                    Origin: "RA".into(),
                },
            );
        }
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
    let mut active_children = BTreeSet::new();
    let now_wall = Time::now().0.unwrap_or(0);
    let now_up =
        fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split('.').next()?.parse::<u64>().ok()).unwrap_or(0);
    let lifetime = |until: u64| Time(Some(now_wall.saturating_add(until.saturating_sub(now_up))));
    for prefix in &drawn.prefixes {
        if prefix.from == Source::Child {
            active_children.insert((prefix.network.clone(), prefix.address));
        }
        let prefix_str = format!("{}/{}", prefix.address, prefix.length);
        let shown = Prefix6 {
            Prefix: prefix_str.as_str().into(),
            PrefixStatus: PrefixState::Preferred,
            Origin: prefix.from,
            PreferredLifetime: lifetime(prefix.preferred),
            ValidLifetime: lifetime(prefix.valid),
        };
        said.say_in(&format!("{}IPv6Prefix.", prefix.network), &shown);
        if let Some(num) = prefix.network.strip_prefix("Device.IP.Interface.").and_then(|s| s.split('.').next()) {
            said.say_in(
                &format!("network.Interface.{num}.IPv6Prefix."),
                &PrefixTiming {
                    Prefix: prefix_str.as_str().into(),
                    Excluded: prefix.kept.map(|(a, l)| format!("{a}/{l}")).unwrap_or_default().into(),
                    PreferredUntil: Some(prefix.preferred),
                    ValidUntil: Some(prefix.valid),
                },
            );
        }
    }
    for (network_row, old_prefix) in history.deprecated().keys() {
        if active_children.contains(&(network_row.clone(), *old_prefix)) {
            continue;
        }
        let prefix_str = format!("{old_prefix}/64");
        let shown = Prefix6 {
            Prefix: prefix_str.as_str().into(),
            PrefixStatus: PrefixState::Deprecated,
            Origin: Source::Child,
            PreferredLifetime: Time(Some(now_wall)),
            ValidLifetime: Time(Some(now_wall)),
        };
        said.say_in(&format!("{network_row}IPv6Prefix."), &shown);
        if let Some(num) = network_row.strip_prefix("Device.IP.Interface.").and_then(|s| s.split('.').next()) {
            said.say_in(
                &format!("network.Interface.{num}.IPv6Prefix."),
                &PrefixTiming {
                    Prefix: prefix_str.as_str().into(),
                    Excluded: "".into(),
                    PreferredUntil: Some(0),
                    ValidUntil: Some(0),
                },
            );
        }
    }
    Ok(())
}

/// The numbers that Linux has for the ports in the picture. One that went and came back has
/// another one, and has to be set up again.
fn there(picture: &Picture) -> Vec<Option<u32>> {
    let mut ids: Vec<Option<u32>> = picture.sockets.iter().map(|socket| dot1os_net::number(socket).ok()).collect();
    for socket in &picture.sockets {
        for wds in hardware::wds_children(std::path::Path::new("/sys/class/net"), socket) {
            ids.push(dot1os_net::number(&wds).ok());
        }
    }
    ids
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

#[cfg(test)]
mod tests {
    use super::*;

    fn values_with(networks: &[&str]) -> Values {
        let mut values = Values::new();
        for net in networks {
            values.insert(format!("{net}Enable"), "true".into());
        }
        values
    }

    fn drawn_with(children: &[(&str, &str)]) -> Drawn {
        let mut drawn = Drawn::default();
        for (net, addr) in children {
            drawn.prefixes.push(picture::Prefix {
                network: (*net).into(),
                address: addr.parse().unwrap(),
                length: 64,
                from: Source::Child,
                kept: None,
                preferred: 1000,
                valid: 2000,
            });
        }
        drawn
    }

    #[test]
    fn prefix_history_handles_restart_renewal_and_daily_changes() {
        let nets = ["Device.IP.Interface.2.", "Device.IP.Interface.3."];
        let values = values_with(&nets);
        let t0 = Instant::now();

        // First boot records prefixes for both home networks in one write.
        let mut h = PrefixHistory::parse("");
        assert!(!h.update(&values, &drawn_with(&[(nets[0], "2001:db8:1:2::"), (nets[1], "2001:db8:1:3::")]), t0));
        assert!(h.take_dirty());
        let saved = h.encode();
        assert_eq!(PrefixHistory::parse(&saved).encode(), saved);

        // Restart with the same prefixes: zero writes, zero deprecated.
        let mut h = PrefixHistory::parse(&saved);
        assert!(!h.update(&values, &drawn_with(&[]), t0));
        assert!(!h.take_dirty(), "empty prefixes during boot must not wipe saved state");
        assert!(!h.update(&values, &drawn_with(&[(nets[0], "2001:db8:1:2::"), (nets[1], "2001:db8:1:3::")]), t0));
        assert!(!h.take_dirty());
        assert!(h.deprecated().is_empty());

        // Restart with new prefixes: one write, both old prefixes deprecated for GONE seconds.
        let mut h = PrefixHistory::parse(&saved);
        assert!(h.update(&values, &drawn_with(&[(nets[0], "2001:db8:2:2::"), (nets[1], "2001:db8:2:3::")]), t0));
        assert!(h.take_dirty());
        assert_eq!(h.deprecated().len(), 2);
        assert_eq!(h.deprecated().get(&(nets[0].into(), "2001:db8:1:2::".parse().unwrap())), Some(&(t0 + GONE)));
        assert_eq!(h.deprecated().get(&(nets[1].into(), "2001:db8:1:3::".parse().unwrap())), Some(&(t0 + GONE)));

        // Renewing the same prefix triggers zero writes; changing daily triggers one write per change.
        let mut writes = 0usize;
        for day in 3..=5 {
            let addr = format!("2001:db8:{day}:2::");
            h.update(&values, &drawn_with(&[(nets[0], &addr)]), t0 + Duration::from_secs(day * 86_400));
            if h.take_dirty() {
                writes += 1;
            }
            h.update(&values, &drawn_with(&[(nets[0], &addr)]), t0 + Duration::from_secs(day * 86_400 + 3600));
            if h.take_dirty() {
                writes += 1;
            }
        }
        assert_eq!(writes, 3);

        // Deleted interface is pruned from saved state.
        let one_net = values_with(&[nets[0]]);
        h.update(&one_net, &drawn_with(&[(nets[0], "2001:db8:5:2::")]), t0 + Duration::from_secs(6 * 86_400));
        assert!(h.take_dirty());
        assert!(!h.encode().contains(nets[1]));
    }
}
