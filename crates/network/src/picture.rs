//! From rows to one picture of the whole network.
//!
//! The rows of the data model stand on each other: an address on an IP interface, that on
//! a VLAN or a bridge, those on ports. This works out what that comes to, and which rows
//! make no sense together. It touches nothing, so it can be tested with any gateway.

use dot1os_bus::rows::{follow, rows};
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

pub const PORTS: &str = "Device.Ethernet.Interface.";
pub const VLANS: &str = "Device.Ethernet.VLANTermination.";
/// Wi-Fi names. Each is a port, for as long as its radio is on the air.
pub const RADIO_NAMES: &str = "Device.WiFi.SSID.";
pub const BRIDGES: &str = "Device.Bridging.Bridge.";
pub const NETWORKS: &str = "Device.IP.Interface.";
pub const CLIENTS: &str = "Device.DHCPv4.Client.";

pub type Values = BTreeMap<String, String>;

/// Everything that should be there. A back end makes it so, in its own way.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Picture {
    pub bridges: BTreeMap<String, Bridge>,
    /// Ports that carry one VLAN of another one.
    pub vlans: BTreeMap<String, OneVlan>,
    /// What has to be on, besides these: the sockets.
    pub sockets: BTreeSet<String>,
    pub addresses: BTreeMap<String, BTreeSet<(Ipv4Addr, u8)>>,
    /// The ways to the providers, the best one first.
    pub ways_out: Vec<WayOut>,
    /// Those that face a provider. Only they may believe a router that announces itself.
    pub outside: BTreeSet<String>,
    pub dns: Vec<Ipv4Addr>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bridge {
    /// Whether it keeps VLANs apart. One without is a plain switch.
    pub knows_vlans: bool,
    /// The VLANs that the gateway itself takes part in.
    pub own: BTreeMap<u16, Untagged>,
    pub ports: BTreeMap<String, BTreeMap<u16, Untagged>>,
}

/// How a port is in a VLAN: whether frames leave it without a tag, and whether frames
/// that come without one belong to it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Untagged {
    pub out: bool,
    pub into: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OneVlan {
    pub on: String,
    pub id: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WayOut {
    pub port: String,
    pub router: Ipv4Addr,
}

/// The picture, and for each row what Linux calls it or what is wrong with it.
#[derive(Debug, Default, PartialEq)]
pub struct Drawn {
    pub picture: Picture,
    pub names: BTreeMap<String, String>,
    pub wrong: BTreeMap<String, String>,
}

pub fn draw(values: &Values) -> Drawn {
    let mut drawing = Drawing { values, drawn: Drawn::default(), used: BTreeMap::new() };
    drawing.bridges();
    drawing.vlans();
    drawing.networks();
    drawing.ways_out();
    drawing.drawn
}

struct Drawing<'a> {
    values: &'a Values,
    drawn: Drawn,
    /// Who has a socket already. It cannot be in two places.
    used: BTreeMap<String, String>,
}

impl Drawing<'_> {
    fn get(&self, row: &str, name: &str) -> &str {
        self.values.get(&format!("{row}{name}")).map_or("", String::as_str)
    }

    fn yes(&self, row: &str, name: &str) -> bool {
        matches!(self.get(row, name), "true" | "1")
    }

    /// The rows of a table that are turned on.
    fn on(&self, table: &str) -> Vec<String> {
        rows(self.values, table).into_iter().filter(|row| self.yes(row, "Enable")).collect()
    }

    fn number(row: &str) -> &str {
        row.trim_end_matches('.').rsplit('.').next().unwrap_or_default()
    }

    fn wrong(&mut self, row: &str, why: &str) {
        self.drawn.wrong.insert(row.into(), why.into());
    }

    /// Takes a socket for one row, unless another one has it.
    fn take(&mut self, row: &str, socket: &str) -> Option<String> {
        let name = self.get(socket, "Name").to_string();
        if name.is_empty() {
            self.wrong(row, "the port is not there");
            return None;
        }
        if let Some(other) = self.used.get(&name).filter(|other| *other != row) {
            let why = format!("{name} is used by {}", other.trim_end_matches('.'));
            self.wrong(row, &why);
            return None;
        }
        self.used.insert(name.clone(), row.into());
        self.drawn.picture.sockets.insert(name.clone());
        Some(name)
    }

    fn bridges(&mut self) {
        for bridge in self.on(BRIDGES) {
            let device = format!("br{}", Drawing::number(&bridge));
            let vlans = self.on(&format!("{bridge}VLAN."));
            let mut made = Bridge { knows_vlans: !vlans.is_empty(), ..Bridge::default() };
            for port in self.on(&format!("{bridge}Port.")) {
                let name = if self.yes(&port, "ManagementPort") {
                    device.clone()
                } else {
                    let Some(socket) = follow(self.values, self.get(&port, "LowerLayers")) else {
                        self.wrong(&port, "it is on nothing");
                        continue;
                    };
                    // A radio that is off is no fault of its port, which waits for it.
                    if socket.starts_with(RADIO_NAMES) && self.get(&socket, "Name").is_empty() {
                        continue;
                    }
                    let Some(name) = self.take(&port, &socket) else { continue };
                    name
                };
                self.drawn.names.insert(port.clone(), name.clone());
                let own = self.members(&bridge, &port);
                if name == device {
                    made.own = own;
                } else {
                    made.ports.insert(name, own);
                }
            }
            self.drawn.names.insert(bridge, device.clone());
            self.drawn.picture.bridges.insert(device, made);
        }
    }

    /// The VLANs that a port of a bridge is in.
    fn members(&self, bridge: &str, port: &str) -> BTreeMap<u16, Untagged> {
        let default = self.get(port, "PVID").parse::<u16>().ok();
        let member = |row: String| {
            let at = follow(self.values, self.get(&row, "Port"))?;
            let vlan = follow(self.values, self.get(&row, "VLAN"))?;
            // A row that points into another bridge says nothing about this one.
            if at != port || !vlan.starts_with(bridge) || !self.yes(&vlan, "Enable") {
                return None;
            }
            let id = self.get(&vlan, "VLANID").parse().ok()?;
            Some((id, Untagged { out: self.yes(&row, "Untagged"), into: default == Some(id) }))
        };
        self.on(&format!("{bridge}VLANPort.")).into_iter().filter_map(member).collect()
    }

    fn vlans(&mut self) {
        for vlan in self.on(VLANS) {
            let (below, id) = (follow(self.values, self.get(&vlan, "LowerLayers")), self.get(&vlan, "VLANID").parse());
            let (Some(below), Ok(id)) = (below, id) else {
                self.wrong(&vlan, "it needs a port and a number");
                continue;
            };
            let on = if below.starts_with(BRIDGES) {
                self.gateway_side(&vlan, &below)
            } else {
                // Several VLANs share a socket, and the socket itself may have a network too.
                let name = self.get(&below, "Name").to_string();
                match self.used.get(&name).filter(|other| other.starts_with(BRIDGES)) {
                    _ if name.is_empty() => None,
                    Some(_) => None,
                    None => {
                        self.drawn.picture.sockets.insert(name.clone());
                        Some(name)
                    }
                }
            };
            let Some(on) = on else {
                self.drawn.wrong.entry(vlan).or_insert_with(|| "its port is not there, or is in a bridge".into());
                continue;
            };
            let twice = self.drawn.picture.vlans.values().any(|other| other.on == on && other.id == id);
            if twice {
                self.wrong(&vlan, "this VLAN is there already");
                continue;
            }
            // What it is, is in its name, so that nobody has to ask Linux.
            let device = format!("{on}.{id}");
            if device.len() > 15 {
                self.wrong(&vlan, "the name of its port is too long");
                continue;
            }
            self.drawn.names.insert(vlan, device.clone());
            self.drawn.picture.vlans.insert(device, OneVlan { on, id });
        }
    }

    /// The gateway's own end of a bridge. Its other ports are sockets, and carry no network.
    fn gateway_side(&mut self, row: &str, port: &str) -> Option<String> {
        if self.yes(port, "ManagementPort")
            && let Some(name) = self.drawn.names.get(port)
        {
            return Some(name.clone());
        }
        self.wrong(row, "only the management port of a bridge can carry a network");
        None
    }

    fn networks(&mut self) {
        let mut taken = BTreeMap::<String, String>::new();
        for network in self.on(NETWORKS) {
            let Some(below) = follow(self.values, self.get(&network, "LowerLayers")) else {
                self.wrong(&network, "it is on nothing");
                continue;
            };
            let device = if below.starts_with(PORTS) {
                self.take(&network, &below)
            } else if below.starts_with(BRIDGES) {
                self.gateway_side(&network, &below)
            } else {
                self.drawn.names.get(&below).cloned()
            };
            let Some(device) = device else {
                self.drawn.wrong.entry(network).or_insert_with(|| "what it is on does not work".into());
                continue;
            };
            if let Some(other) = taken.insert(device.clone(), network.clone()) {
                let why = format!("{} is there already", other.trim_end_matches('.'));
                self.wrong(&network, &why);
                continue;
            }
            for address in self.on(&format!("{network}IPv4Address.")) {
                match read_address(self.get(&address, "IPAddress"), self.get(&address, "SubnetMask")) {
                    Some(read) => drop(self.drawn.picture.addresses.entry(device.clone()).or_default().insert(read)),
                    None => self.wrong(&address, "it needs an address and a mask"),
                }
            }
            self.drawn.names.insert(network, device);
        }
        self.overlaps();
    }

    /// Two networks with the same addresses cannot be told apart.
    fn overlaps(&mut self) {
        let mut seen = Vec::<(String, Ipv4Addr, u8)>::new();
        let mut wrong = Vec::new();
        for network in rows(self.values, NETWORKS) {
            let Some(device) = self.drawn.names.get(&network).cloned() else { continue };
            for (address, prefix) in self.drawn.picture.addresses.get(&device).cloned().unwrap_or_default() {
                let same = |(other, there, size): &&(String, Ipv4Addr, u8)| {
                    let mask = mask(prefix.min(*size));
                    *other != device && address & mask == *there & mask
                };
                match seen.iter().find(same) {
                    Some((other, ..)) => wrong.push((network.clone(), device.clone(), address, prefix, other.clone())),
                    None => seen.push((device.clone(), address, prefix)),
                }
            }
        }
        for (network, device, address, prefix, other) in wrong {
            self.wrong(&network, &format!("its addresses are those of {other} as well"));
            self.drawn.picture.addresses.entry(device).or_default().remove(&(address, prefix));
        }
    }

    /// What the DHCP clients brought. The order of the rows is the order of preference.
    fn ways_out(&mut self) {
        for client in self.on(CLIENTS) {
            let network = follow(self.values, self.get(&client, "Interface"));
            let Some(device) = network.and_then(|network| self.drawn.names.get(&network).cloned()) else { continue };
            self.drawn.picture.outside.insert(device.clone());
            if self.get(&client, "DHCPStatus") != "Bound" {
                continue;
            }
            if let Some(read) = read_address(self.get(&client, "IPAddress"), self.get(&client, "SubnetMask")) {
                self.drawn.picture.addresses.entry(device.clone()).or_default().insert(read);
            }
            let router = self.get(&client, "IPRouters").split(',').next().and_then(|router| router.parse().ok());
            if let Some(router) = router {
                self.drawn.picture.ways_out.push(WayOut { port: device, router });
            }
            let dns = self.get(&client, "DNSServers").split(',').filter_map(|server| server.parse().ok());
            let new = dns.filter(|server| !self.drawn.picture.dns.contains(server)).collect::<Vec<_>>();
            self.drawn.picture.dns.extend(new);
        }
    }
}

pub fn mask(prefix: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0))
}

fn read_address(address: &str, mask: &str) -> Option<(Ipv4Addr, u8)> {
    let mask = u32::from(mask.parse::<Ipv4Addr>().ok()?);
    let prefix = mask.leading_ones() as u8;
    (mask.leading_ones() + mask.trailing_zeros() == 32 && prefix > 0).then_some((address.parse().ok()?, prefix))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Rows as `table number name=value name=value`, on by default.
    pub fn gateway(text: &str) -> Values {
        let mut values = Values::new();
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let (row, fields) = line.split_once(' ').unwrap_or((line, ""));
            let mut put = |name: &str, value: &str| values.insert(format!("Device.{row}.{name}"), value.into());
            put("Enable", "true");
            for (name, value) in fields.split_whitespace().filter_map(|field| field.split_once('=')) {
                let value = if ["LowerLayers", "Interface", "Port", "VLAN"].contains(&name) {
                    format!("Device.{value}")
                } else {
                    value.into()
                };
                put(name, &value);
            }
        }
        values
    }

    /// Two providers, one of them on a VLAN, and three networks at home over two sockets:
    /// one without a tag, one with tag 20 on both, and one with tag 30 on the second.
    pub const HOME: &str = "
        Ethernet.Interface.1 Name=lan1
        Ethernet.Interface.2 Name=lan2
        Ethernet.Interface.3 Name=wan
        Ethernet.Interface.4 Name=sfp
        Bridging.Bridge.1
        Bridging.Bridge.1.Port.1 ManagementPort=true PVID=1
        Bridging.Bridge.1.Port.2 LowerLayers=Ethernet.Interface.1 PVID=1
        Bridging.Bridge.1.Port.3 LowerLayers=Ethernet.Interface.2 PVID=1
        Bridging.Bridge.1.VLAN.1 VLANID=1
        Bridging.Bridge.1.VLAN.2 VLANID=20
        Bridging.Bridge.1.VLAN.3 VLANID=30
        Bridging.Bridge.1.VLANPort.1 VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.1 Untagged=true
        Bridging.Bridge.1.VLANPort.2 VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.2 Untagged=true
        Bridging.Bridge.1.VLANPort.3 VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.3 Untagged=true
        Bridging.Bridge.1.VLANPort.4 VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.1
        Bridging.Bridge.1.VLANPort.5 VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.2
        Bridging.Bridge.1.VLANPort.6 VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.3
        Bridging.Bridge.1.VLANPort.7 VLAN=Bridging.Bridge.1.VLAN.3 Port=Bridging.Bridge.1.Port.1
        Bridging.Bridge.1.VLANPort.8 VLAN=Bridging.Bridge.1.VLAN.3 Port=Bridging.Bridge.1.Port.3
        Ethernet.VLANTermination.1 LowerLayers=Ethernet.Interface.3 VLANID=911
        Ethernet.VLANTermination.2 LowerLayers=Bridging.Bridge.1.Port.1 VLANID=20
        Ethernet.VLANTermination.3 LowerLayers=Bridging.Bridge.1.Port.1 VLANID=30
        IP.Interface.1 LowerLayers=Ethernet.VLANTermination.1
        IP.Interface.2 LowerLayers=Ethernet.Interface.4
        IP.Interface.3 LowerLayers=Bridging.Bridge.1.Port.1
        IP.Interface.3.IPv4Address.1 IPAddress=192.168.1.1 SubnetMask=255.255.255.0
        IP.Interface.4 LowerLayers=Ethernet.VLANTermination.2
        IP.Interface.4.IPv4Address.1 IPAddress=192.168.20.1 SubnetMask=255.255.255.0
        IP.Interface.5 LowerLayers=Ethernet.VLANTermination.3
        IP.Interface.5.IPv4Address.1 IPAddress=10.30.0.1 SubnetMask=255.255.0.0
        DHCPv4.Client.1 Interface=IP.Interface.1 DHCPStatus=Bound IPAddress=192.0.2.9 SubnetMask=255.255.255.0 IPRouters=192.0.2.1 DNSServers=192.0.2.2
        DHCPv4.Client.2 Interface=IP.Interface.2 DHCPStatus=Selecting
    ";

    #[test]
    fn several_of_everything_become_one_picture() {
        let Drawn { picture, names, wrong } = draw(&gateway(HOME));
        assert_eq!(wrong, BTreeMap::new());
        let bridge = &picture.bridges["br1"];
        let (plain, tagged) = (Untagged { out: true, into: true }, Untagged::default());
        assert!(bridge.knows_vlans);
        assert_eq!(bridge.own, [(1, plain), (20, tagged), (30, tagged)].into());
        assert_eq!(bridge.ports["lan1"], [(1, plain), (20, tagged)].into());
        assert_eq!(bridge.ports["lan2"], [(1, plain), (20, tagged), (30, tagged)].into());
        assert_eq!(picture.vlans["wan.911"], OneVlan { on: "wan".into(), id: 911 });
        assert_eq!(picture.vlans["br1.20"], OneVlan { on: "br1".into(), id: 20 });
        assert_eq!(picture.sockets.iter().map(String::as_str).collect::<Vec<_>>(), ["lan1", "lan2", "sfp", "wan"]);
        let on = |number: u8| names[&format!("{NETWORKS}{number}.")].as_str();
        assert_eq!([on(1), on(2), on(3), on(4), on(5)], ["wan.911", "sfp", "br1", "br1.20", "br1.30"]);
        assert_eq!(picture.addresses["wan.911"], [(Ipv4Addr::new(192, 0, 2, 9), 24)].into());
        assert_eq!(picture.addresses["br1.30"], [(Ipv4Addr::new(10, 30, 0, 1), 16)].into());
        assert_eq!(picture.ways_out, [WayOut { port: "wan.911".into(), router: Ipv4Addr::new(192, 0, 2, 1) }]);
        assert_eq!(picture.outside, ["sfp".to_string(), "wan.911".into()].into());
    }

    /// What is wrong with one row does not take the others with it.
    #[test]
    fn a_row_that_makes_no_sense_is_left_out_and_said() {
        let good = draw(&gateway(HOME)).picture;
        for (more, row, why) in [
            ("IP.Interface.9 LowerLayers=Ethernet.Interface.1", "IP.Interface.9.", "lan1 is used by"),
            ("IP.Interface.9 LowerLayers=Bridging.Bridge.1.Port.2", "IP.Interface.9.", "only the management port"),
            ("IP.Interface.9 LowerLayers=Bridging.Bridge.1.Port.1", "IP.Interface.9.", "is there already"),
            ("IP.Interface.9 LowerLayers=Ethernet.Interface.8", "IP.Interface.9.", "on nothing"),
            (
                "Ethernet.VLANTermination.9 LowerLayers=Ethernet.Interface.3 VLANID=911",
                "Ethernet.VLANTermination.9.",
                "already",
            ),
            (
                "Ethernet.VLANTermination.9 LowerLayers=Ethernet.Interface.1 VLANID=5",
                "Ethernet.VLANTermination.9.",
                "in a bridge",
            ),
            (
                "IP.Interface.3.IPv4Address.2 IPAddress=192.168.9.1 SubnetMask=255.0.255.0",
                "IP.Interface.3.IPv4Address.2.",
                "a mask",
            ),
        ] {
            let drawn = draw(&gateway(&format!("{HOME}\n{more}")));
            assert!(drawn.wrong[&format!("Device.{row}")].contains(why), "{more}: {:?}", drawn.wrong);
            assert_eq!(drawn.wrong.len(), 1, "{more}");
            assert_eq!(drawn.picture, good, "{more}");
        }
        let twice = "Ethernet.Interface.5 Name=lan5\nIP.Interface.9 LowerLayers=Ethernet.Interface.5\n
                     IP.Interface.9.IPv4Address.1 IPAddress=192.168.0.1 SubnetMask=255.255.0.0";
        let drawn = draw(&gateway(&format!("{HOME}\n{twice}")));
        assert!(drawn.wrong["Device.IP.Interface.9."].contains("br1 as well"), "{:?}", drawn.wrong);
        assert!(drawn.picture.addresses["lan5"].is_empty());
    }

    /// Main and guests over the same two radios, and one of the radios is off.
    #[test]
    fn wifi_names_are_ports_of_a_bridge() {
        let radios = "
            WiFi.SSID.1 Name=wifi1
            WiFi.SSID.2 Name=wifi2
            WiFi.SSID.3 Name=
            Bridging.Bridge.1.Port.4 LowerLayers=WiFi.SSID.1 PVID=1
            Bridging.Bridge.1.Port.5 LowerLayers=WiFi.SSID.2 PVID=20
            Bridging.Bridge.1.Port.6 LowerLayers=WiFi.SSID.3 PVID=20
            Bridging.Bridge.1.VLANPort.9 VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.4 Untagged=true
            Bridging.Bridge.1.VLANPort.10 VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.5 Untagged=true";
        let drawn = draw(&gateway(&format!("{HOME}{radios}")));
        assert_eq!(drawn.wrong, BTreeMap::new());
        let (bridge, plain) = (&drawn.picture.bridges["br1"], Untagged { out: true, into: true });
        assert_eq!(bridge.ports["wifi1"], [(1, plain)].into());
        assert_eq!(bridge.ports["wifi2"], [(20, plain)].into());
        assert_eq!(bridge.ports.len(), 4, "the one that is off waits");
        let twice = "Bridging.Bridge.1.Port.7 LowerLayers=WiFi.SSID.1";
        assert_eq!(draw(&gateway(&format!("{HOME}{radios}\n{twice}"))).wrong.len(), 1);
    }

    #[test]
    fn a_plain_home_is_a_plain_switch() {
        let drawn = draw(&gateway(
            "Ethernet.Interface.1 Name=eth1
             Bridging.Bridge.1
             Bridging.Bridge.1.Port.1 ManagementPort=true
             Bridging.Bridge.1.Port.2 LowerLayers=Ethernet.Interface.1
             IP.Interface.1 LowerLayers=Bridging.Bridge.1.Port.1",
        ));
        let bridge = &drawn.picture.bridges["br1"];
        assert!(!bridge.knows_vlans && bridge.own.is_empty() && bridge.ports["eth1"].is_empty());
        assert!(drawn.wrong.is_empty());
        assert_eq!(draw(&Values::new()), Drawn::default());
    }
}
