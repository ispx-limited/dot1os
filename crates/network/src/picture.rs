//! From rows to one picture of the whole network.
//!
//! The rows of the data model stand on each other: an address on an IP interface, that on
//! a VLAN or a bridge, those on ports. This works out what that comes to, and which rows
//! make no sense together. It touches nothing, so it can be tested with any gateway.

use crate::objects::{
    Address, BRIDGES, Bridge as BridgeRow, Device, Lease, Network, PORTS, PPP, Port, Ppp, PppAddress, Termination,
    Vlan, VlanPort,
};
use dot1os_sdk::{Gather, Object, Values};
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

/// Everything that should be there. A back end makes it so, in its own way.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Picture {
    pub bridges: BTreeMap<String, Bridge>,
    /// Ports that carry one VLAN of another one.
    pub vlans: BTreeMap<String, OneVlan>,
    /// What has to be on, besides these: the sockets.
    pub sockets: BTreeSet<String>,
    pub addresses: BTreeMap<String, BTreeSet<(Ipv4Addr, u8)>>,
    /// Connections over PPP. Somebody else makes them, and here they are turned on.
    pub connections: BTreeSet<String>,
    /// The largest packet of a port, where it is not the usual one.
    pub sizes: BTreeMap<String, u32>,
    /// The ways through the providers.
    pub ways: BTreeSet<Way>,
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

/// A way through a provider.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Way {
    /// How much it is preferred. The first provider in the table has the smallest number.
    pub order: usize,
    pub port: String,
    /// The addresses that are reached this way, which is all of them for a way out.
    pub to: Ipv4Addr,
    pub prefix: u8,
    /// Without one they are on the network itself.
    pub router: Option<Ipv4Addr>,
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
    drawing.connections();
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
    /// The rows of a table that are turned on.
    fn on<T: Object>(&self, is_on: fn(&T) -> bool) -> Vec<(String, T)> {
        T::all(self.values).into_iter().filter(|(_, one)| is_on(one)).collect()
    }

    fn number(row: &str) -> &str {
        row.trim_end_matches('.').rsplit('.').next().unwrap_or_default()
    }

    fn wrong(&mut self, row: &str, why: &str) {
        self.drawn.wrong.insert(row.into(), why.into());
    }

    /// Takes a socket for one row, unless another one has it.
    fn take(&mut self, row: &str, socket: &str) -> Option<String> {
        let name = Device::read(self.values, socket).Name.0;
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
        for (bridge, _) in self.on::<BridgeRow>(|bridge| bridge.Enable) {
            let device = format!("br{}", Drawing::number(&bridge));
            let vlans = Vlan::inside(self.values, &bridge).into_iter().any(|(_, vlan)| vlan.Enable);
            let mut made = Bridge { knows_vlans: vlans, ..Bridge::default() };
            for (row, port) in Port::inside(self.values, &bridge).into_iter().filter(|(_, port)| port.Enable) {
                let name = if port.ManagementPort {
                    device.clone()
                } else {
                    let Some(socket) = &port.LowerLayers.0 else {
                        self.wrong(&row, "it is on nothing");
                        continue;
                    };
                    // A radio that is off is no fault of its port, which waits for it.
                    if !socket.starts_with(PORTS) && Device::read(self.values, socket).Name.is_empty() {
                        continue;
                    }
                    let Some(name) = self.take(&row, socket) else { continue };
                    name
                };
                self.drawn.names.insert(row.clone(), name.clone());
                let own = self.members(&bridge, &row, port.PVID.0 as u16);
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
    fn members(&self, bridge: &str, port: &str, default: u16) -> BTreeMap<u16, Untagged> {
        let member = |(_, member): (String, VlanPort)| {
            let vlan = member.VLAN.0.filter(|_| member.Enable && member.Port.0.as_deref() == Some(port))?;
            // A row that points into another bridge says nothing about this one.
            let id =
                Some(Vlan::read(self.values, &vlan)).filter(|one| one.Enable && vlan.starts_with(bridge))?.VLANID.0;
            Some((id as u16, Untagged { out: member.Untagged, into: i64::from(default) == id }))
        };
        VlanPort::inside(self.values, bridge).into_iter().filter_map(member).gather()
    }

    fn vlans(&mut self) {
        for (vlan, asked) in self.on::<Termination>(|vlan| vlan.Enable) {
            let (Some(below), id) = (asked.LowerLayers.0, asked.VLANID.0 as u16) else {
                self.wrong(&vlan, "it needs a port");
                continue;
            };
            let on = if below.starts_with(BRIDGES) {
                self.gateway_side(&vlan, &below)
            } else {
                // Several VLANs share a socket, and the socket itself may have a network too.
                let name = Device::read(self.values, &below).Name.0;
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

    /// PPP needs its port to be on, and nobody else to have it.
    fn connections(&mut self) {
        for (row, asked) in self.on::<Ppp>(|ppp| ppp.Enable) {
            let Some(below) = asked.LowerLayers.0 else {
                self.wrong(&row, "it is on nothing");
                continue;
            };
            let on =
                if below.starts_with(PORTS) { self.take(&row, &below) } else { self.drawn.names.get(&below).cloned() };
            let Some(on) = on else {
                self.drawn.wrong.entry(row).or_insert_with(|| "what it is on does not work".into());
                continue;
            };
            if asked.MaxMRUSize.is_some_and(|size| size > 1492) {
                // Room for a packet of the usual size and the head of PPPoE (RFC 4638).
                let under = self.drawn.picture.vlans.get(&on).map(|vlan| vlan.on.clone());
                for port in under.into_iter().chain([on]) {
                    self.drawn.picture.sizes.insert(port, 1508);
                }
            }
            if !asked.Name.is_empty() {
                self.drawn.picture.connections.insert(asked.Name.0.clone());
                self.drawn.picture.sizes.extend(asked.LargestSent.map(|size| (asked.Name.0.clone(), size)));
                self.drawn.names.insert(row, asked.Name.0);
            }
        }
    }

    /// The gateway's own end of a bridge. Its other ports are sockets, and carry no network.
    fn gateway_side(&mut self, row: &str, port: &str) -> Option<String> {
        if Port::read(self.values, port).ManagementPort
            && let Some(name) = self.drawn.names.get(port)
        {
            return Some(name.clone());
        }
        self.wrong(row, "only the management port of a bridge can carry a network");
        None
    }

    fn networks(&mut self) {
        let mut taken = BTreeMap::<String, String>::new();
        for (network, asked) in self.on::<Network>(|network| network.Enable) {
            let Some(below) = asked.LowerLayers.0 else {
                self.wrong(&network, "it is on nothing");
                continue;
            };
            let device = if below.starts_with(PORTS) {
                self.take(&network, &below)
            } else if below.starts_with(BRIDGES) {
                self.gateway_side(&network, &below)
            } else if below.starts_with(PPP) && !self.drawn.names.contains_key(&below) {
                // It is made when it can be, and there is nothing wrong until then.
                continue;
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
            for (address, asked) in Address::inside(self.values, &network).into_iter().filter(|(_, one)| one.Enable) {
                match read_address(asked.IPAddress, asked.SubnetMask) {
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
        for (network, _) in Network::all(self.values) {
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

    /// What the providers gave, over DHCP and PPP alike. The order of the networks is the order
    /// of preference.
    fn ways_out(&mut self) {
        let homes = self.drawn.picture.addresses.values().flatten().copied().collect::<Vec<_>>();
        let leases = self.on::<Lease>(|lease| lease.Enable);
        for (order, (network, asked)) in self.on::<Network>(|network| network.Enable).into_iter().enumerate() {
            let Some(device) = self.drawn.names.get(&network).cloned() else { continue };
            if let Some(ppp) = asked.LowerLayers.0.filter(|below| below.starts_with(PPP)) {
                self.drawn.picture.outside.insert(device.clone());
                let got = PppAddress::read(self.values, &format!("{ppp}IPCP."));
                if let Some(address) = got.LocalIPAddress {
                    self.way(order, &device, Ipv4Addr::UNSPECIFIED, 0, None);
                    self.drawn.picture.addresses.entry(device).or_default().insert((address, 32));
                    self.dns(got.DNSServers.0);
                }
                continue;
            }
            for (_, lease) in leases.iter().filter(|(_, lease)| lease.Interface.0.as_ref() == Some(&network)) {
                self.drawn.picture.outside.insert(device.clone());
                let Some(address) = read_address(lease.IPAddress, lease.SubnetMask) else { continue };
                if let Some(router) = lease.IPRouters.0.first() {
                    self.way(order, &device, Ipv4Addr::UNSPECIFIED, 0, Some(*router));
                }
                for (to, prefix, router) in lease.Routes.0.iter().filter_map(|route| read_route(route)) {
                    // No provider may take what goes to the home.
                    let at_home = homes.iter().any(|(own, size)| {
                        let mask = mask(prefix.min(*size));
                        prefix > 0 && own & mask == to & mask
                    });
                    if !at_home {
                        self.way(order, &device, to, prefix, router);
                    }
                }
                self.drawn.picture.addresses.entry(device.clone()).or_default().insert(address);
                self.dns(lease.DNSServers.0.clone());
            }
        }
    }

    fn way(&mut self, order: usize, port: &str, to: Ipv4Addr, prefix: u8, router: Option<Ipv4Addr>) {
        self.drawn.picture.ways.insert(Way { order, port: port.into(), to, prefix, router });
    }

    fn dns(&mut self, servers: Vec<Ipv4Addr>) {
        for server in servers {
            if !self.drawn.picture.dns.contains(&server) {
                self.drawn.picture.dns.push(server);
            }
        }
    }
}

/// `10.0.0.0/8 192.0.2.1`, or without a router.
fn read_route(text: &str) -> Option<(Ipv4Addr, u8, Option<Ipv4Addr>)> {
    let (to, router) = text.split_once(' ').map_or((text, None), |(to, router)| (to, Some(router)));
    let (to, prefix) = to.split_once('/')?;
    let prefix = prefix.parse().ok().filter(|prefix| *prefix <= 32)?;
    Some((to.parse().ok()?, prefix, router.map(str::parse).transpose().ok()?))
}

pub fn mask(prefix: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0))
}

fn read_address(address: Option<Ipv4Addr>, mask: Option<Ipv4Addr>) -> Option<(Ipv4Addr, u8)> {
    let mask = u32::from(mask?);
    let prefix = mask.leading_ones() as u8;
    (mask.leading_ones() + mask.trailing_zeros() == 32 && prefix > 0).then_some((address?, prefix))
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
        DHCPv4.Client.1 Interface=IP.Interface.1 IPAddress=192.0.2.9 SubnetMask=255.255.255.0 IPRouters=192.0.2.1 DNSServers=192.0.2.2
        DHCPv4.Client.2 Interface=IP.Interface.2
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
        let on = |number: u8| names[&format!("Device.IP.Interface.{number}.")].as_str();
        assert_eq!([on(1), on(2), on(3), on(4), on(5)], ["wan.911", "sfp", "br1", "br1.20", "br1.30"]);
        assert_eq!(picture.addresses["wan.911"], [(Ipv4Addr::new(192, 0, 2, 9), 24)].into());
        assert_eq!(picture.addresses["br1.30"], [(Ipv4Addr::new(10, 30, 0, 1), 16)].into());
        let way = Way {
            order: 0,
            port: "wan.911".into(),
            to: Ipv4Addr::UNSPECIFIED,
            prefix: 0,
            router: Some(Ipv4Addr::new(192, 0, 2, 1)),
        };
        assert_eq!(picture.ways, [way].into());
        assert_eq!(picture.outside, ["sfp".to_string(), "wan.911".into()].into());
    }

    #[test]
    fn a_provider_says_what_else_is_reached_through_it() {
        let mut values = gateway(HOME);
        let routes = "10.0.0.0/8 192.0.2.7, 198.51.100.0/24, 192.168.0.0/16 192.0.2.7, 10.99.0.0/33, x";
        values.insert("Device.DHCPv4.Client.1.X_ISPX-CO_Routes".into(), routes.into());
        values.insert("Device.IP.Interface.5.IPv4Address.1.IPAddress".into(), "172.16.0.1".into());
        let shown = |way: &Way| format!("{}/{} {:?}", way.to, way.prefix, way.router.map(|router| router.octets()[3]));
        let ways = draw(&values).picture.ways.iter().map(shown).collect::<Vec<_>>();
        // What would take the home's own addresses is left out.
        assert_eq!(ways, ["0.0.0.0/0 Some(1)", "10.0.0.0/8 Some(7)", "198.51.100.0/24 None"]);
    }

    /// A provider over PPP on a VLAN, one on a socket, and one over DHCP. Each is a network like
    /// the others.
    #[test]
    fn a_connection_over_ppp_is_a_provider_too() {
        let rows = "
            Ethernet.Interface.1 Name=wan
            Ethernet.Interface.2 Name=sfp
            Ethernet.Interface.3 Name=lte
            Ethernet.VLANTermination.1 LowerLayers=Ethernet.Interface.1 VLANID=101
            PPP.Interface.1 LowerLayers=Ethernet.VLANTermination.1 MaxMRUSize=1500 Name=ppp1 X_ISPX-CO_LargestSent=1492
            PPP.Interface.1.IPCP LocalIPAddress=198.51.100.9 DNSServers=198.51.100.1
            PPP.Interface.2 LowerLayers=Ethernet.Interface.2 MaxMRUSize=1492
            IP.Interface.1 LowerLayers=Ethernet.Interface.3
            IP.Interface.2 LowerLayers=PPP.Interface.1
            IP.Interface.3 LowerLayers=PPP.Interface.2
            DHCPv4.Client.1 Interface=IP.Interface.1 IPAddress=192.0.2.9 SubnetMask=255.255.255.0 IPRouters=192.0.2.1";
        let Drawn { picture, names, wrong } = draw(&gateway(rows));
        assert_eq!(wrong, BTreeMap::new(), "one that is not there yet is no fault");
        assert_eq!(names["Device.IP.Interface.2."], "ppp1");
        assert_eq!(picture.sockets, ["lte".to_string(), "sfp".into(), "wan".into()].into());
        assert_eq!(picture.connections, ["ppp1".to_string()].into());
        // Room for full packets on the VLAN and what it is on, and what was agreed on over it.
        let sizes = [("ppp1", 1492), ("wan", 1508), ("wan.101", 1508)];
        assert_eq!(picture.sizes, sizes.map(|(port, size)| (port.to_string(), size)).into());
        assert_eq!(picture.addresses["ppp1"], [(Ipv4Addr::new(198, 51, 100, 9), 32)].into());
        let ways = picture.ways.iter().map(|way| (way.order, way.port.as_str(), way.router.is_some()));
        assert_eq!(ways.collect::<Vec<_>>(), [(0, "lte", true), (1, "ppp1", false)], "in the order of the networks");
        assert_eq!(picture.dns, [Ipv4Addr::new(198, 51, 100, 1)]);
        assert!(picture.outside.contains("ppp1"));
        let twice = draw(&gateway(&format!("{rows}\nIP.Interface.4 LowerLayers=Ethernet.Interface.2")));
        assert!(twice.wrong["Device.IP.Interface.4."].contains("sfp is used by Device.PPP.Interface.2"));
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
