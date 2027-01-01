//! The firewall manager: what may reach the gateway, what may pass between its networks,
//! and NAT. Everything is dropped unless a rule here takes it.
//!
//! What may pass is in the rows of `Device.Firewall.Policy.`, from one network to another,
//! and what leaves with the address of the gateway in those of `Device.NAT.InterfaceSetting.`.
//! It hears of all that on the bus and reads nothing from the network. Forwarding is off in
//! the kernel until the rules are in place, and the rules stay there if this process dies.

pub mod hardware;
mod nft;
mod qos;

use dot1os_net::{Netlink, number as port_number};
use dot1os_sdk::common::{Enabled, Networks};
use dot1os_sdk::{Bus, Def, Gather, Link, List, Mac, Next, Number, Object, Picture, Text, Values, choice, object};
use hardware::Hardware;
use nft::{Chain, ESTABLISHED, Hook, Match, NEW, RELATED, Rule, Then};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::thread;
use std::time::Duration;

/// The object that says that the rules are in place. A start without them is not a good one.
const FIREWALL: &str = "Device.Firewall.";
const DISASSOCIATED: &str = "Device.WiFi.DataElements.DisassociationEvent.Disassociated!";
const STEERED: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Steered!";
const CLIENT_STEERED: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_ClientSteered!";

fn should_flush_flowtable(event_path: &str) -> bool {
    (event_path.starts_with("Device.WiFi.DataElements.Network.Device.") && event_path.ends_with(".BackhaulChange!"))
        || matches!(event_path, DISASSOCIATED | STEERED | CLIENT_STEERED)
}

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMPV6: u8 = 58;

choice!(Target { Drop, Accept });
mod rule_status {
    #![allow(non_camel_case_types)]
    use dot1os_sdk::choice;
    choice!(RuleStatus { Disabled, Enabled, Inactive, Error_Misconfigured, Error });
}
use rule_status::RuleStatus;
choice!(PortProtocol { TCP, UDP });
object! {
    pub config struct Policy in "Device.Firewall.Policy.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        SourceInterface: Link<Networks> = "",
        DestinationInterface: Link<Networks> = "",
        TargetChain: Target = "Drop",
    }
}
object! {
    pub config struct Nat in "Device.NAT.InterfaceSetting.{i}." by Alias, Interface {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
    }
}
object! {
    /// IPv4 incoming port mapping (DNAT + forward + hairpin NAT).
    pub config struct PortMapping in "Device.NAT.PortMapping.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
        AllInterfaces: bool = "false",
        RemoteHost: Option<Ipv4Addr> = "",
        ExternalPort: Number<0, 65535> = "0",
        ExternalPortEndRange: Number<0, 65535> = "0",
        InternalPort: Number<0, 65535> = "0",
        Protocol: PortProtocol = "TCP",
        InternalClient: Option<Ipv4Addr> = "",
        Description: Text<64> = "",
    }
}
object! {
    /// IPv6 incoming pinhole, optionally tracked by MAC across prefix changes.
    pub config struct Pinhole in "Device.Firewall.Pinhole.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Description: Text<64> = "",
        Interface: Link<Networks> = "",
        SourcePort: Number<-1, 65535> = "-1",
        SourcePortRangeMax: Number<-1, 65535> = "-1",
        DestPort: Number<-1, 65535> = "-1",
        DestPortRangeMax: Number<-1, 65535> = "-1",
        Protocol: List<Number<-1, 255>, 8> = "-1",
        SourcePrefixes: List<Text<43>, 16> = "",
        DestIP: Option<Ipv6Addr> = "",
        DestMACAddress: Option<Mac> = "",
    }
}
object! {
    pub status struct RuleState in "Device.NAT.PortMapping.{i}." | "Device.Firewall.Pinhole.{i}." {
        Status: RuleStatus,
        Reason as "X_ISPX-CO_Reason": Text<64>,
    }
}
object! {
    pub status struct RowState in "Device.Firewall.Policy.{i}." | "Device.NAT.InterfaceSetting.{i}." {
        Status: Enabled,
    }
}
object! {
    pub view struct OwnAddress4 in "Device.IP.Interface.{i}.IPv4Address.{i}." {
        Enable: bool,
        IPAddress: Option<Ipv4Addr>,
        SubnetMask: Option<Ipv4Addr>,
    }
}
object! {
    pub view struct IpIface in "Device.IP.Interface.{i}." {
        Enable: bool,
        LowerLayers: Text<128>,
        Name: Text<16>,
    }
}
object! {
    pub status struct Firewall in "Device.Firewall." { Enable: bool }
}
object! {
    /// A network where the gateway gives out addresses.
    pub view struct Pool in "Device.DHCPv4.Server.Pool.{i}." {
        Enable: bool,
        Interface: Link<Networks>,
    }
}
object! {
    /// The same for IPv6, and networks whose computers make their own addresses.
    pub view struct Served6 in "Device.DHCPv6.Server.Pool.{i}." | "Device.RouterAdvertisement.InterfaceSetting.{i}." {
        Enable: bool,
        Interface: Link<Networks>,
    }
}
object! {
    /// A prefix that a router at home got.
    pub view struct Delegated in "Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Prefix.{i}." { Prefix: Text<43> }
}
object! {
    /// A client of a provider's DHCPv6, whose answers come from somebody we did not write to.
    pub view struct Client6 in "Device.DHCPv6.Client.{i}." {
        Enable: bool,
        Interface: Link<Networks>,
    }
}
object! {
    /// A part of the provider's prefix that a network has.
    pub view struct Prefix in "Device.IP.Interface.{i}.IPv6Prefix.{i}." {
        Prefix: Text<43>,
        PrefixStatus: Text<16>,
        Origin: Text<16>,
    }
}
object! {
    pub view struct Ssh in "ssh." { Listening: bool }
}
object! {
    pub view struct DnsRelay in "Device.DNS.Relay." { Status: Text<16> }
}
object! {
    pub view struct SshService in "Device.SSH." { Enable: bool }
}
object! {
    /// Where the gateway can be logged in to, and from where.
    pub view struct SshServer in "Device.SSH.Server.{i}." {
        Enable: bool,
        Interface: Link<Networks>,
        Port: Number<1, 65535>,
        AllowRootLogin: bool,
        AllowAllIPv4: bool,
        IPv4AllowedSourcePrefix: List<Text<18>, 16>,
        AllowAllIPv6: bool,
        IPv6AllowedSourcePrefix: List<Text<43>, 16>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [
        Policy::defs(),
        Nat::defs(),
        PortMapping::defs(),
        Pinhole::defs(),
        RuleState::defs(),
        RowState::defs(),
        Firewall::defs(),
        qos::defs(),
    ]
    .concat()
}

/// Live kernel state that port mappings and pinholes depend on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Runtime {
    /// IPv4 addresses per Linux port name: `(addr, prefix_len)`.
    pub ipv4: BTreeMap<String, Vec<(Ipv4Addr, u8)>>,
    /// Global IPv6 neighbors per Linux port name: `(port, mac, addr)`.
    pub neighbors6: Vec<(String, [u8; 6], Ipv6Addr)>,
}

impl Runtime {
    fn from_kernel() -> Runtime {
        let mut runtime = Runtime::default();
        let Ok(netlink) = Netlink::open() else { return runtime };
        let mut names = BTreeMap::new();
        if let Ok(entries) = fs::read_dir("/sys/class/net") {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && let Ok(idx) = port_number(name)
                {
                    names.insert(idx, name.to_string());
                }
            }
        }
        if let Ok(addrs) = netlink.addresses() {
            for (idx, ip, prefix) in addrs {
                if let Some(name) = names.get(&idx) {
                    runtime.ipv4.entry(name.clone()).or_default().push((ip, prefix));
                }
            }
        }
        if let Ok(neighbors) = netlink.neighbors6() {
            for (idx, mac, ip) in neighbors {
                if let Some(name) = names.get(&idx) {
                    runtime.neighbors6.push((name.clone(), mac, ip));
                }
            }
        }
        runtime
    }

    fn with_bus_addresses(&self, values: &Values) -> Runtime {
        let mut out = self.clone();
        for (row, addr) in OwnAddress4::all(values).into_iter().filter(|(_, a)| a.Enable) {
            let (Some(ip), Some(mask)) = (addr.IPAddress, addr.SubnetMask) else { continue };
            let Some((iface, _)) = row.split_once("IPv4Address.") else { continue };
            let port = dot1os_sdk::common::Network::read(values, iface).Name.0;
            if port.is_empty() {
                continue;
            }
            let prefix = u32::from(mask).leading_ones() as u8;
            let list = out.ipv4.entry(port).or_default();
            if !list.contains(&(ip, prefix)) {
                list.push((ip, prefix));
            }
        }
        out
    }
}

/// What the rules depend on. All of it is names of ports, as Linux has them.
#[derive(Debug, Clone, Default, PartialEq)]
struct Known {
    /// From, to, and whether it may. In the order of the rows, and the first one counts.
    policies: Vec<(String, String, bool)>,
    nat: BTreeSet<String>,
    /// Where the gateway gives out addresses.
    served: BTreeSet<String>,
    /// Host-side veth ports belonging to sandboxed apps.
    apps: BTreeSet<String>,
    /// Networks with IPv6 at home, and each /64 that somebody there may send from: that of the network, and
    /// those of routers on it.
    served6: BTreeMap<String, BTreeSet<Ipv6Addr>>,
    /// Where a provider's server for DHCPv6 may answer.
    asked6: BTreeSet<String>,
    /// Whether the local DNS relay is listening on home ports.
    dns: bool,
    /// Who may log in: each is a rule. Nothing is not there while the server does not run.
    ssh: Vec<Vec<Match>>,
    /// Incoming NAT rules for IPv4 port mappings.
    prerouting: Vec<Rule>,
    /// Hairpin masquerade rules for IPv4 port mappings reached from home.
    hairpin: Vec<Rule>,
    /// Forward accept rules for IPv4 port mappings and IPv6 pinholes.
    forwards: Vec<Rule>,
    /// QoS classification rules applied to forwarded packets.
    qos_forward: Vec<Rule>,
    /// QoS classification rules applied to router-originated packets.
    qos_output: Vec<Rule>,
    /// Ports with active QoS shaping/queueing, excluded from flowtable offload.
    qos_ports: BTreeSet<String>,
    /// True when any active QoS classification sets `HardwareOffloadEnabled = false`.
    qos_no_offload: bool,
}

/// What a row of `Device.SSH.Server.` lets in. One whose network is not there lets in nobody, and does not count for all.
fn logins(values: &Values) -> Vec<Vec<Match>> {
    if !Ssh::read(values, "ssh.").Listening || !SshService::read(values, "Device.SSH.").Enable {
        return Vec::new();
    }
    let mut all = Vec::new();
    for (row, server) in SshServer::all(values).into_iter().filter(|(_, server)| server.Enable && server.AllowRootLogin)
    {
        let is_everywhere = values.get(&format!("{row}Interface")).is_none_or(String::is_empty);
        let port = server.Interface.port(values);
        if port.is_none() && !is_everywhere {
            continue;
        }
        let mut to = port.map(Match::From).into_iter().collect::<Vec<_>>();
        to.extend([Match::Protocol(TCP), Match::Header(2, (server.Port.0 as u16).to_be_bytes().to_vec())]);
        let mut let_in = |family: Match, all_of_it: bool, prefixes: Vec<&str>| {
            if all_of_it {
                all.push([&[family][..], &to].concat());
                return;
            }
            let good = prefixes.into_iter().filter_map(dot1os_net::prefix);
            for (address, length) in good.filter(|(address, _)| address.is_ipv4() == (family == Match::Ipv4)) {
                all.push([&[family.clone(), Match::Sender(address, length)][..], &to].concat());
            }
        };
        let_in(Match::Ipv4, server.AllowAllIPv4, server.IPv4AllowedSourcePrefix.0.iter().map(|one| &*one.0).gather());
        let_in(Match::Ipv6, server.AllowAllIPv6, server.IPv6AllowedSourcePrefix.0.iter().map(|one| &*one.0).gather());
    }
    all
}

fn network6(address: Ipv6Addr, length: u8) -> Ipv6Addr {
    Ipv6Addr::from(u128::from(address) & u128::MAX.checked_shl(128 - u32::from(length)).unwrap_or(0))
}

fn in_subnet_v4(ip: Ipv4Addr, net: Ipv4Addr, prefix: u8) -> bool {
    let mask = u32::MAX.checked_shl(32 - u32::from(prefix.min(32))).unwrap_or(0);
    (u32::from(ip) & mask) == (u32::from(net) & mask)
}

fn is_home_host(ip: Ipv4Addr, gateway: Ipv4Addr, prefix: u8) -> bool {
    if ip == gateway || ip.is_unspecified() || ip.is_broadcast() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    if !in_subnet_v4(ip, gateway, prefix) {
        return false;
    }
    if prefix < 31 {
        let host_mask = !u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
        let host = u32::from(ip) & host_mask;
        if host == 0 || host == host_mask {
            return false;
        }
    }
    true
}

fn find_home_v4<'a>(ip: Ipv4Addr, served: &'a BTreeSet<String>, runtime: &Runtime) -> Option<&'a str> {
    for port in served {
        if let Some(addrs) = runtime.ipv4.get(port)
            && addrs.iter().any(|(gw, prefix)| is_home_host(ip, *gw, *prefix))
        {
            return Some(port.as_str());
        }
    }
    None
}

fn say_rule(picture: &mut Picture, row: &str, status: RuleStatus, reason: &str) {
    picture.say(row, &RuleState { Status: status, Reason: reason.into() });
}

fn compile_port_mappings(values: &Values, runtime: &Runtime, known: &mut Known, picture: &mut Picture) {
    let mut used = Vec::<(Ipv4Addr, u8, Option<Ipv4Addr>, u16, u16)>::new();
    for (row, map) in
        PortMapping::all(values).into_iter().filter(|(row, _)| qos::has_config_row::<PortMapping>(values, row))
    {
        if !map.Enable {
            say_rule(picture, &row, RuleStatus::Disabled, "");
            continue;
        }
        let Some(internal_ip) = map.InternalClient else {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "InternalClient is missing");
            continue;
        };
        let Some(home_port) = find_home_v4(internal_ip, &known.served, runtime)
            .or_else(|| find_home_v4(internal_ip, &known.apps, runtime))
            .map(str::to_string)
        else {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "InternalClient is not in a home subnet");
            continue;
        };
        let ext_lo = map.ExternalPort.0 as u16;
        if ext_lo == 0 {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "ExternalPort must be non-zero");
            continue;
        }
        let end_raw = map.ExternalPortEndRange.0 as u16;
        if end_raw != 0 && end_raw < ext_lo {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "ExternalPortEndRange is below ExternalPort");
            continue;
        }
        let ext_hi = if end_raw == 0 { ext_lo } else { end_raw };
        let is_range = ext_hi > ext_lo;
        let int_raw = map.InternalPort.0 as u16;
        if is_range && int_raw != 0 && int_raw != ext_lo {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "port range cannot remap InternalPort");
            continue;
        }
        let (int_lo, int_hi, remap) =
            if int_raw == 0 || int_raw == ext_lo { (ext_lo, ext_hi, None) } else { (int_raw, int_raw, Some(int_raw)) };
        let wan_ports: Vec<String> = if map.AllInterfaces {
            known.nat.iter().cloned().collect()
        } else if let Some(port) = map.Interface.port(values) {
            vec![port]
        } else {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "Interface does not work");
            continue;
        };
        // Only allow the mapping's configured interface (plus home LAN hairpin when targeting a served home port).
        let mut allowed_in = wan_ports.clone();
        if known.served.contains(&home_port) && !allowed_in.contains(&home_port) {
            allowed_in.push(home_port.clone());
        }
        let mut wan_seen = Vec::new();
        for wan in &wan_ports {
            let Some(addrs) = runtime.ipv4.get(wan) else { continue };
            for (ip, _) in addrs {
                if !ip.is_unspecified() && !ip.is_loopback() && !wan_seen.contains(&(wan.clone(), *ip)) {
                    wan_seen.push((wan.clone(), *ip));
                }
            }
        }
        if wan_seen.is_empty() {
            say_rule(picture, &row, RuleStatus::Inactive, "WAN interface has no IPv4 address");
            continue;
        }
        let proto = if map.Protocol == PortProtocol::UDP { UDP } else { TCP };
        let remote = map.RemoteHost;
        let overlaps = wan_seen.iter().any(|(_, wan_ip)| {
            used.iter().any(|(u_ip, u_proto, u_remote, u_lo, u_hi)| {
                u_ip == wan_ip && *u_proto == proto && *u_remote == remote && ext_lo <= *u_hi && *u_lo <= ext_hi
            })
        });
        if overlaps {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "external port range overlaps another mapping");
            continue;
        }
        for (_, wan_ip) in &wan_seen {
            used.push((*wan_ip, proto, remote, ext_lo, ext_hi));
            for in_port in &allowed_in {
                let mut pre = vec![Match::From(in_port.clone()), Match::Ipv4, Match::Dest(IpAddr::V4(*wan_ip), 32)];
                if let Some(r) = remote {
                    pre.push(Match::Sender(IpAddr::V4(r), 32));
                }
                pre.push(Match::Protocol(proto));
                pre.push(Match::DestPort(ext_lo, ext_hi));
                known.prerouting.push(Rule(pre, Then::Dnat(internal_ip, remap)));
            }
        }
        for in_port in &allowed_in {
            let mut fwd = vec![
                Match::From(in_port.clone()),
                Match::To(home_port.clone()),
                Match::Ipv4,
                Match::Dest(IpAddr::V4(internal_ip), 32),
            ];
            if let Some(r) = remote {
                fwd.push(Match::Sender(IpAddr::V4(r), 32));
            }
            fwd.push(Match::Protocol(proto));
            fwd.push(Match::DestPort(int_lo, int_hi));
            fwd.push(Match::State(NEW));
            known.forwards.push(Rule(fwd, Then::Accept));
        }
        if known.served.contains(&home_port) {
            known.hairpin.push(Rule(
                vec![
                    Match::From(home_port.clone()),
                    Match::To(home_port),
                    Match::Ipv4,
                    Match::Dest(IpAddr::V4(internal_ip), 32),
                    Match::Protocol(proto),
                    Match::DestPort(int_lo, int_hi),
                ],
                Then::Masquerade,
            ));
        }
        say_rule(picture, &row, RuleStatus::Enabled, "");
    }
}

fn parse_port_range(start: i64, max: i64) -> Result<Option<(u16, u16)>, &'static str> {
    if start < 0 {
        return Ok(None);
    }
    let lo = start as u16;
    if max < 0 {
        return Ok(Some((lo, lo)));
    }
    let hi = max as u16;
    if hi < lo {
        return Err("port range maximum is below start");
    }
    Ok(Some((lo, hi)))
}

fn compile_pinholes(values: &Values, runtime: &Runtime, known: &mut Known, picture: &mut Picture) {
    for (row, pin) in Pinhole::all(values).into_iter().filter(|(row, _)| qos::has_config_row::<Pinhole>(values, row)) {
        if !pin.Enable {
            say_rule(picture, &row, RuleStatus::Disabled, "");
            continue;
        }
        let src_port = match parse_port_range(pin.SourcePort.0, pin.SourcePortRangeMax.0) {
            Ok(p) => p,
            Err(why) => {
                say_rule(picture, &row, RuleStatus::Error_Misconfigured, why);
                continue;
            }
        };
        let dst_port = match parse_port_range(pin.DestPort.0, pin.DestPortRangeMax.0) {
            Ok(p) => p,
            Err(why) => {
                say_rule(picture, &row, RuleStatus::Error_Misconfigured, why);
                continue;
            }
        };
        let has_ports = src_port.is_some() || dst_port.is_some();
        let mut protos = Vec::<Option<u8>>::new();
        let mut bad_proto = None;
        for p in &pin.Protocol.0 {
            if p.0 < 0 {
                if has_ports {
                    bad_proto = Some("ports require TCP or UDP protocol");
                    break;
                }
                protos.push(None);
            } else {
                let num = p.0 as u8;
                if has_ports && num != TCP && num != UDP {
                    bad_proto = Some("ports require TCP or UDP protocol");
                    break;
                }
                if !protos.contains(&Some(num)) {
                    protos.push(Some(num));
                }
            }
        }
        if protos.is_empty() {
            if has_ports {
                bad_proto = Some("ports require TCP or UDP protocol");
            } else {
                protos.push(None);
            }
        }
        if let Some(why) = bad_proto {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, why);
            continue;
        }
        let wan_port = if pin.Interface.0.is_some() {
            match pin.Interface.port(values) {
                Some(port) => Some(port),
                None => {
                    say_rule(picture, &row, RuleStatus::Error_Misconfigured, "Interface does not work");
                    continue;
                }
            }
        } else {
            None
        };
        let mut src_prefixes = Vec::<Option<(Ipv6Addr, u8)>>::new();
        let mut bad_prefix = false;
        for raw in &pin.SourcePrefixes.0 {
            match dot1os_net::prefix(&raw.0) {
                Some((IpAddr::V6(addr), len)) => src_prefixes.push(Some((addr, len))),
                _ => {
                    bad_prefix = true;
                    break;
                }
            }
        }
        if bad_prefix {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "SourcePrefixes contains an invalid IPv6 prefix");
            continue;
        }
        if src_prefixes.is_empty() {
            src_prefixes.push(None);
        }
        let mut targets = Vec::<(String, Ipv6Addr)>::new();
        if let Some(mac) = pin.DestMACAddress {
            for (port, n_mac, ip) in &runtime.neighbors6 {
                if *n_mac == mac.0
                    && let Some(prefixes) = known.served6.get(port)
                    && prefixes.contains(&network6(*ip, 64))
                {
                    targets.push((port.clone(), *ip));
                }
            }
            targets.sort();
            targets.dedup();
            if targets.is_empty() {
                say_rule(picture, &row, RuleStatus::Inactive, "device has no active IPv6 address yet");
                continue;
            }
        } else if let Some(ip) = pin.DestIP {
            let prefix = network6(ip, 64);
            if let Some((port, _)) = known.served6.iter().find(|(_, prefixes)| prefixes.contains(&prefix)) {
                targets.push((port.clone(), ip));
            } else {
                say_rule(picture, &row, RuleStatus::Inactive, "destination is not in an active home prefix");
                continue;
            }
        } else {
            say_rule(picture, &row, RuleStatus::Error_Misconfigured, "DestMACAddress or DestIP is required");
            continue;
        }
        for (home_port, dst_ip) in targets {
            for proto in &protos {
                for src in &src_prefixes {
                    let mut matches = Vec::new();
                    if let Some(wan) = &wan_port {
                        matches.push(Match::From(wan.clone()));
                    }
                    matches.push(Match::To(home_port.clone()));
                    matches.push(Match::Ipv6);
                    if let Some((src_ip, len)) = src {
                        matches.push(Match::Sender(IpAddr::V6(*src_ip), *len));
                    }
                    matches.push(Match::Dest(IpAddr::V6(dst_ip), 128));
                    if let Some(p) = proto {
                        matches.push(Match::Protocol(*p));
                    }
                    if let Some((lo, hi)) = src_port {
                        matches.push(Match::SourcePort(lo, hi));
                    }
                    if let Some((lo, hi)) = dst_port {
                        matches.push(Match::DestPort(lo, hi));
                    }
                    matches.push(Match::State(NEW));
                    known.forwards.push(Rule(matches, Then::Accept));
                }
            }
        }
        say_rule(picture, &row, RuleStatus::Enabled, "");
    }
}

/// Reads the rows, and says of each one what came of it.
fn read(values: &Values, runtime: &Runtime) -> (Known, Picture) {
    let dns = &*DnsRelay::read(values, "Device.DNS.Relay.").Status == "Enabled";
    let mut known = Known { dns, ssh: logins(values), ..Known::default() };
    let mut picture = Picture::default();
    picture.say(FIREWALL, &Firewall { Enable: true });
    let mut say = |row: &str, asked, works| picture.say(row, &RowState { Status: Enabled::of(asked, works) });
    for (row, policy) in Policy::all(values).into_iter().filter(|(row, _)| qos::has_config_row::<Policy>(values, row)) {
        let ends = policy.SourceInterface.port(values).zip(policy.DestinationInterface.port(values));
        say(&row, policy.Enable, ends.is_some());
        if let Some((from, to)) = ends.filter(|_| policy.Enable) {
            known.policies.push((from, to, policy.TargetChain == Target::Accept));
        }
    }
    for (row, nat) in Nat::all(values).into_iter().filter(|(row, _)| qos::has_config_row::<Nat>(values, row)) {
        let port = nat.Interface.port(values);
        say(&row, nat.Enable, port.is_some());
        known.nat.extend(port.filter(|_| nat.Enable));
    }
    let served = Pool::all(values).into_iter().filter(|(_, pool)| pool.Enable);
    known.served = served.filter_map(|(_, pool)| pool.Interface.port(values)).gather();
    known.apps = IpIface::all(values)
        .into_iter()
        .filter(|(_, iface)| {
            iface.Enable
                && iface.LowerLayers.0.starts_with("Device.SoftwareModules.ExecutionUnit.")
                && !iface.Name.is_empty()
        })
        .map(|(_, iface)| iface.Name.0)
        .gather();
    for (row, one) in Served6::all(values).into_iter().filter(|(_, one)| one.Enable) {
        let (Some(port), Some(network)) = (one.Interface.port(values), &one.Interface.0) else { continue };
        let child = Prefix::inside(values, network)
            .into_iter()
            .find(|(_, prefix)| &*prefix.Origin == "Child" && &*prefix.PrefixStatus != "Deprecated");
        let prefix: Option<Ipv6Addr> = child.and_then(|(_, prefix)| prefix.Prefix.split_once('/')?.0.parse().ok());
        let behind = Delegated::all(values).into_iter().filter(|(prefix, _)| prefix.starts_with(&row));
        let behind = behind.filter_map(|(_, one)| one.Prefix.split_once('/')?.0.parse().ok());
        known.served6.entry(port).or_default().extend(behind.chain(prefix));
    }
    let asked = Client6::all(values).into_iter().filter(|(_, client)| client.Enable);
    known.asked6 = asked.filter_map(|(_, client)| client.Interface.port(values)).gather();
    let merged = runtime.with_bus_addresses(values);
    compile_port_mappings(values, &merged, &mut known, &mut picture);
    compile_pinholes(values, &merged, &mut known, &mut picture);
    (known, picture)
}

impl Known {
    #[cfg(test)]
    fn short_in(&self, net: &Path) -> Vec<String> {
        short_in(&self.policies, net)
    }
}

/// Leaf network devices that packets pass between for the nftables flowtable.
/// Bridges and VLANs are expanded through sysfs `lower_*` links down to Ethernet
/// or DSA user ports so both ingress directions match `nft_dev_forward_path()`.
fn short_in(policies: &[(String, String, bool)], net: &Path) -> Vec<String> {
    let open = policies.iter().filter(|(.., may)| *may);
    // A port that is not there would spoil the whole set.
    let policy_ports = open
        .flat_map(|(from, to, _)| [from.clone(), to.clone()])
        .filter(|port| net.join(port).exists())
        .gather::<BTreeSet<_>>();
    if policy_ports.len() < 2 {
        return Vec::new();
    }
    let mut leaves = BTreeSet::new();
    for port in policy_ports {
        resolve_flow_port(net, &port, &mut BTreeSet::new(), &mut leaves);
    }
    leaves.into_iter().collect()
}

fn resolve_flow_port(net: &Path, port: &str, seen: &mut BTreeSet<String>, out: &mut BTreeSet<String>) {
    if !seen.insert(port.to_string()) {
        return;
    }
    let dir = net.join(port);
    if !dir.exists() {
        return;
    }
    let lowers = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.strip_prefix("lower_").map(str::to_string))
        .collect::<Vec<_>>();
    // Stop at DSA user ports rather than descending into their shared conduit.
    if lowers.is_empty() || lowers.iter().any(|child| net.join(child).join("dsa").exists()) {
        out.insert(port.to_string());
        return;
    }
    for child in lowers {
        resolve_flow_port(net, &child, seen, out);
    }
}

#[derive(Default)]
struct State {
    made: (Known, Vec<String>),
    forwards: bool,
    applied_qdiscs: BTreeMap<String, qos::InterfaceQdisc>,
    failed_qdiscs: BTreeSet<String>,
    has_enabled_stats: bool,
}

fn reconcile<H: Hardware>(values: &Values, hardware: &mut H, state: &mut State) -> io::Result<Picture> {
    let runtime = hardware.runtime();
    let (mut known, mut picture) = read(values, &runtime);
    let plan = qos::compile(values, &known.nat);

    // Sync root qdiscs per port without crashing firewall policy enforcement if a qdisc fails.
    let removed: Vec<String> = state.applied_qdiscs.keys().filter(|p| !plan.qdiscs.contains_key(*p)).cloned().collect();
    for port in removed {
        if hardware.clear_qdisc(&port).is_ok() {
            state.applied_qdiscs.remove(&port);
            state.failed_qdiscs.remove(&port);
        } else {
            state.failed_qdiscs.insert(port);
        }
    }
    for (port, spec) in &plan.qdiscs {
        if state.applied_qdiscs.get(port) != Some(spec) || state.failed_qdiscs.contains(port) {
            match hardware.apply_qdisc(port, &spec.to_spec()) {
                Ok(_) => {
                    state.applied_qdiscs.insert(port.clone(), spec.clone());
                    state.failed_qdiscs.remove(port);
                }
                Err(_) => {
                    state.failed_qdiscs.insert(port.clone());
                }
            }
        }
    }

    known.qos_forward = plan.qos_forward.clone();
    known.qos_output = plan.qos_output.clone();
    known.qos_ports = plan.qdiscs.keys().filter(|p| !state.failed_qdiscs.contains(*p)).cloned().collect();
    known.qos_no_offload = plan.has_no_offload_class;

    let short = if known.qos_ports.is_empty() {
        hardware.flow_ports(&known.policies)
    } else {
        let mut excluded = BTreeSet::new();
        for port in &known.qos_ports {
            excluded.insert(port.clone());
            for leaf in hardware.expand_port(port) {
                excluded.insert(leaf);
            }
        }
        let unshaped_policies: Vec<_> = known
            .policies
            .iter()
            .filter(|(from, to, _)| {
                let from_hit =
                    excluded.contains(from) || hardware.expand_port(from).iter().any(|l| excluded.contains(l));
                let to_hit = excluded.contains(to) || hardware.expand_port(to).iter().any(|l| excluded.contains(l));
                !from_hit && !to_hit
            })
            .cloned()
            .collect();
        hardware.flow_ports(&unshaped_policies)
    };

    if (&known, &short) != (&state.made.0, &state.made.1) {
        hardware.replace(&short, &rules(&known, short.len() > 1))?;
        state.made = (known, short);
    }
    if !state.forwards && (!state.made.1.is_empty() || !state.made.0.forwards.is_empty()) {
        hardware.enable_forwarding()?;
        state.forwards = true;
    }

    state.has_enabled_stats = plan.has_enabled_stats;
    let stats =
        if plan.has_enabled_stats || !plan.queue_ports.is_empty() { hardware.qdisc_stats() } else { BTreeMap::new() };
    qos::publish(values, &plan, &state.failed_qdiscs, &stats, &mut picture);
    Ok(picture)
}

pub fn run() -> io::Result<()> {
    let mut hardware = hardware::Linux;
    // Closed first, and then opened as the networks appear.
    hardware.replace(&[], &rules(&Known::default(), false))?;
    let watched = [
        FIREWALL,
        "Device.NAT.",
        "Device.QoS.",
        "Device.Ethernet.",
        "Device.PPP.",
        "Device.IP.",
        "Device.DHCPv4.Server.Pool.",
        "Device.DHCPv6.",
        "Device.RouterAdvertisement.",
        "Device.DNS.",
        "ssh.Listening",
        "Device.SSH.",
        "Device.WiFi.DataElements.",
    ];
    let mut bus = Bus::<()>::open(defs(), &watched, || {})?;
    let tell = bus.teller();
    if let Ok(changes) = dot1os_net::Changes::firewall() {
        thread::spawn(move || {
            while changes.wait().is_ok() {
                if !tell(()) {
                    return;
                }
            }
        });
    }
    bus.say(FIREWALL, &Firewall { Enable: true })?;
    let mut state = State::default();
    loop {
        let wait = if state.has_enabled_stats { Duration::from_secs(2) } else { Duration::from_secs(30) };
        match bus.next(wait)? {
            Next::Check(id, wanted) => {
                bus.answer(id, qos::check(&wanted).into_iter().next())?;
                continue;
            }
            Next::Run(..) => continue,
            Next::Event { path, .. } if should_flush_flowtable(&path) => {
                // Flush stale PPE/WED flowtable entries immediately on roam, steer, or backhaul change.
                state.made.1.clear();
                state.made.0 = Known::default();
            }
            _ => {}
        }
        let picture = reconcile(&bus.values, &mut hardware, &mut state)?;
        bus.show(picture)?;
    }
}

fn rules(known: &Known, shorten: bool) -> Vec<Chain> {
    let accept = |matches: &[Match]| Rule(matches.to_vec(), Then::Accept);
    let to_port = |port: u16| Match::Header(2, port.to_be_bytes().to_vec());
    let kind = |protocol, kind| [Match::Protocol(protocol), Match::Header(0, vec![kind])];
    let answers = accept(&[Match::State(ESTABLISHED | RELATED)]);

    let mut input = vec![
        answers.clone(),
        accept(&[Match::From("lo".into())]),
        // An offer of an address, which can come from a server we did not write to. The
        // client's socket is tied to its port.
        accept(&[Match::Protocol(UDP), Match::Header(0, vec![0, 67, 0, 68])]),
        accept(&kind(ICMP, 8)),
        accept(&kind(ICMPV6, 128)),
        // How IPv6 finds routers and neighbours.
        accept(&kind(ICMPV6, 134)),
        accept(&kind(ICMPV6, 135)),
        accept(&kind(ICMPV6, 136)),
    ];
    input.extend(known.ssh.iter().map(|who| accept(who)));
    for port in &known.served {
        input.push(accept(&[Match::From(port.clone()), Match::Protocol(UDP), to_port(67)]));
        if known.dns {
            input.push(accept(&[Match::From(port.clone()), Match::Ipv4, Match::Protocol(UDP), to_port(53)]));
            input.push(accept(&[Match::From(port.clone()), Match::Ipv4, Match::Protocol(TCP), to_port(53)]));
        }
    }
    if known.dns {
        for port in &known.apps {
            input.push(accept(&[Match::From(port.clone()), Match::Ipv4, Match::Protocol(UDP), to_port(53)]));
            input.push(accept(&[Match::From(port.clone()), Match::Ipv4, Match::Protocol(TCP), to_port(53)]));
        }
    }

    for port in &known.asked6 {
        // From any port of theirs. Only ours is fixed (RFC 9915, 7.2).
        input.push(accept(&[Match::From(port.clone()), Match::Ipv6, Match::Protocol(UDP), to_port(546)]));
    }
    for port in known.served6.keys() {
        let from = [Match::From(port.clone()), Match::Ipv6];
        input.push(accept(&[&from[..], &[Match::Protocol(UDP), to_port(547)]].concat()));
        if known.dns {
            input.push(accept(&[&from[..], &[Match::Protocol(UDP), to_port(53)]].concat()));
            input.push(accept(&[&from[..], &[Match::Protocol(TCP), to_port(53)]].concat()));
        }
        // Somebody asks for a router.
        input.push(accept(&[&from[..], &kind(ICMPV6, 133), &[Match::FromTheLink]].concat()));
    }

    let mut forward = Vec::new();
    // Before anything else, because a connection from an address that the provider took back is one that was
    // let through.
    for (port, prefixes) in &known.served6 {
        let wrong = prefixes.iter().copied().map(Match::NotFrom);
        forward
            .push(Rule([Match::From(port.clone()), Match::Ipv6].into_iter().chain(wrong).collect(), Then::WrongSender));
    }
    if shorten {
        // Before the rule that ends it for these packets. Skip flows marked with NO_OFFLOAD_MARK.
        let mut matches = vec![Match::State(ESTABLISHED)];
        if known.qos_no_offload {
            matches.push(Match::CtMarkZero(qos::NO_OFFLOAD_MARK));
        }
        forward.push(Rule(matches, Then::Shorten));
    }
    // Both ways, because what comes back has to fit too.
    forward.push(Rule(vec![Match::Protocol(TCP), Match::TcpBegins], Then::Fit));
    forward.push(answers);
    // A computer reaches the network of a router beside it through the gateway, which is its way out (RFC 9818,
    // LPD-5). They are on one network already.
    for port in known.served6.keys() {
        let same = [Match::From(port.clone()), Match::To(port.clone()), Match::Ipv6, Match::State(NEW)];
        forward.push(accept(&same));
    }
    forward.extend(known.forwards.iter().cloned());
    for (from, to, may) in &known.policies {
        let new = [Match::From(from.clone()), Match::To(to.clone()), Match::State(NEW)];
        forward.push(Rule(new.into(), if *may { Then::Accept } else { Then::Drop }));
    }
    // A DHCP client without an address of its own, which it would say 12 bytes into its message.
    // It has to send from 0.0.0.0 (RFC 2131, 4.1), and Linux gives it the address of another
    // port. Two such clients would also be one connection to NAT, which drops the second one.
    let no_address = vec![
        Match::Ipv4,
        Match::Protocol(UDP),
        Match::Header(0, vec![0, 68, 0, 67]),
        Match::Header(8 + 12, vec![0; 4]),
    ];
    let nat = |port: &String| Rule(vec![Match::To(port.clone()), Match::Ipv4], Then::Masquerade);
    let mut leaving = known.nat.iter().map(nat).collect::<Vec<_>>();
    leaving.extend(known.hairpin.iter().cloned());
    let mut chains = vec![
        Chain { hook: Hook::Own, rules: vec![Rule(no_address, Then::Unaddressed)] },
        Chain { hook: Hook::Prerouting, rules: known.prerouting.clone() },
        Chain { hook: Hook::Leaving, rules: leaving },
        Chain { hook: Hook::Input, rules: input },
        Chain { hook: Hook::Forward, rules: forward },
    ];
    if !known.qos_forward.is_empty() {
        chains.push(Chain { hook: Hook::QosForward, rules: known.qos_forward.clone() });
    }
    if !known.qos_output.is_empty() {
        chains.push(Chain { hook: Hook::QosOutput, rules: known.qos_output.clone() });
    }
    chains
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two providers, a main network and one for guests.
    fn values() -> Values {
        let mut values = Values::new();
        let mut put = |path: &str, value: &str| values.insert(format!("Device.{path}"), value.into());
        for (row, name) in [(1, "wan"), (2, "sfp"), (3, "br1"), (4, "vlan2")] {
            put(&format!("IP.Interface.{row}.Name"), name);
        }
        for (row, from, to, chain) in
            [(1, 3, 1, "Accept"), (2, 3, 2, "Accept"), (3, 4, 1, "Accept"), (4, 3, 4, "Accept"), (5, 4, 3, "Drop")]
        {
            put(&format!("Firewall.Policy.{row}.Enable"), "true");
            put(&format!("Firewall.Policy.{row}.SourceInterface"), &format!("Device.IP.Interface.{from}"));
            put(&format!("Firewall.Policy.{row}.DestinationInterface"), &format!("Device.IP.Interface.{to}"));
            put(&format!("Firewall.Policy.{row}.TargetChain"), chain);
        }
        for (row, of) in [(1, 1), (2, 2)] {
            put(&format!("NAT.InterfaceSetting.{row}.Enable"), "true");
            put(&format!("NAT.InterfaceSetting.{row}.Interface"), &format!("Device.IP.Interface.{of}"));
        }
        for (row, of) in [(1, 3), (2, 4)] {
            put(&format!("DHCPv4.Server.Pool.{row}.Enable"), "true");
            put(&format!("DHCPv4.Server.Pool.{row}.Interface"), &format!("Device.IP.Interface.{of}"));
        }
        values
    }

    /// What may start something from one port to another.
    fn may(known: &Known, from: &str, to: &str) -> bool {
        let chains = rules(known, false);
        let forward = &chains.iter().find(|chain| chain.hook == Hook::Forward).unwrap().rules;
        let about = |rule: &&Rule| rule.0.contains(&Match::From(from.into())) && rule.0.contains(&Match::To(to.into()));
        forward.iter().find(about).is_some_and(|rule| rule.1 == Then::Accept)
    }

    #[test]
    fn networks_reach_each_other_only_where_a_row_says_so() {
        let (known, state) = read(&values(), &Runtime::default());
        assert_eq!(state.get("Device.Firewall.Policy.5.Status"), Some("Enabled"));
        assert_eq!(state.get("Device.NAT.InterfaceSetting.2.Status"), Some("Enabled"));
        for (from, to, wanted) in [
            ("br1", "wan", true),
            ("br1", "sfp", true),
            ("br1", "vlan2", true),
            ("vlan2", "wan", true),
            ("vlan2", "sfp", false),
            ("vlan2", "br1", false),
            ("wan", "br1", false),
            ("wan", "vlan2", false),
            ("wan", "sfp", false),
        ] {
            assert_eq!(may(&known, from, to), wanted, "{from} to {to}");
        }
        assert_eq!(known.nat, ["sfp".to_string(), "wan".into()].into());
        assert_eq!(known.served, ["br1".to_string(), "vlan2".into()].into());
        assert!(
            rules(&Known::default(), false).iter().all(|chain| chain.hook != Hook::Forward || chain.rules.len() == 2)
        );
    }

    #[test]
    fn a_row_that_points_at_nothing_opens_nothing() {
        let mut values = values();
        values.remove("Device.IP.Interface.1.Name");
        values.insert("Device.Firewall.Policy.2.Enable".into(), "false".into());
        let (known, state) = read(&values, &Runtime::default());
        assert_eq!(state.get("Device.Firewall.Policy.1.Status"), Some("Error"));
        assert_eq!(state.get("Device.Firewall.Policy.2.Status"), Some("Disabled"));
        assert_eq!(state.get("Device.NAT.InterfaceSetting.1.Status"), Some("Error"));
        assert_eq!(known.policies.iter().filter(|(.., may)| *may).count(), 1);
    }

    #[test]
    fn ipv6_leaves_only_from_the_prefix_of_the_provider() {
        let mut values = values();
        let mut put = |path: &str, value: &str| values.insert(format!("Device.{path}"), value.into());
        for (row, of) in [(1, 3), (2, 4)] {
            put(&format!("RouterAdvertisement.InterfaceSetting.{row}.Enable"), "true");
            put(&format!("RouterAdvertisement.InterfaceSetting.{row}.Interface"), &format!("Device.IP.Interface.{of}"));
        }
        put("DHCPv6.Client.1.Enable", "true");
        put("DHCPv6.Client.1.Interface", "Device.IP.Interface.1");
        put("IP.Interface.3.IPv6Prefix.1.Prefix", "2001:db8:1:3::/64");
        put("IP.Interface.3.IPv6Prefix.1.Origin", "Child");
        put("DHCPv6.Server.Pool.1.Enable", "true");
        put("DHCPv6.Server.Pool.1.Interface", "Device.IP.Interface.3");
        put("DHCPv6.Server.Pool.1.Client.1.IPv6Prefix.1.Prefix", "2001:db8:1:ff::/64");
        let known = read(&values, &Runtime::default()).0;
        let prefix: Ipv6Addr = "2001:db8:1:3::".parse().unwrap();
        let router: Ipv6Addr = "2001:db8:1:ff::".parse().unwrap();
        let both = [("br1".to_string(), [prefix, router].into()), ("vlan2".into(), BTreeSet::new())];
        assert_eq!(known.served6, both.into());
        assert_eq!(known.asked6, ["wan".to_string()].into());
        let forward = rules(&known, true).pop().unwrap().rules;
        let from = |port: &str| vec![Match::From(port.into()), Match::Ipv6];
        assert_eq!(
            forward[0],
            Rule([from("br1"), vec![Match::NotFrom(prefix), Match::NotFrom(router)]].concat(), Then::WrongSender)
        );
        assert_eq!(forward[1], Rule(from("vlan2"), Then::WrongSender), "it has no addresses now");
        assert_eq!(forward[2].1, Then::Shorten);
    }

    /// Who may log in, by the network that they are in and the version of IP.
    #[test]
    fn a_login_is_only_where_a_row_says_so() {
        let mut values = values();
        let mut put = |path: &str, value: &str| values.insert(path.into(), value.into());
        put("ssh.Listening", "true");
        put("Device.SSH.Enable", "true");
        let mut row = |row: u32, fields: &[(&str, &str)]| {
            let all = [("Enable", "true"), ("AllowRootLogin", "true"), ("Port", "22")];
            for (name, value) in all.iter().chain(fields) {
                put(&format!("Device.SSH.Server.{row}.{name}"), value);
            }
        };
        row(1, &[("Interface", "Device.IP.Interface.3"), ("AllowAllIPv4", "true"), ("AllowAllIPv6", "true")]);
        let shown = |values: &Values| read(values, &Runtime::default()).0.ssh;
        let to = |port: u16| [Match::Protocol(TCP), Match::Header(2, port.to_be_bytes().to_vec())];
        let home = |family| [&[family, Match::From("br1".into())][..], &to(22)].concat();
        assert_eq!(shown(&values), [home(Match::Ipv4), home(Match::Ipv6)], "at home, and nowhere else");

        // From some addresses of the provider, to another port.
        let mut row = |row: u32, fields: &[(&str, &str)]| {
            for (name, value) in fields {
                values.insert(format!("Device.SSH.Server.{row}.{name}"), value.to_string());
            }
        };
        let mut second = vec![
            ("Enable", "true"),
            ("AllowRootLogin", "true"),
            ("Port", "2222"),
            ("Interface", "Device.IP.Interface.1"),
        ];
        second.push(("IPv4AllowedSourcePrefix", "192.0.2.0/24,nonsense,2001:db8::/32"));
        row(2, &second);
        let office = [Match::Ipv4, Match::Sender("192.0.2.0".parse().unwrap(), 24), Match::From("wan".into())];
        assert_eq!(shown(&values)[2..], [[&office[..], &to(2222)].concat()]);

        // A network that is gone is not all networks, and without an address nobody comes in.
        for (name, value, left) in [
            ("Interface", "Device.IP.Interface.9", 2),
            ("Interface", "Device.IP.Interface.1", 3),
            ("IPv4AllowedSourcePrefix", "", 2),
            ("AllowAllIPv4", "true", 3),
            ("AllowRootLogin", "false", 2),
        ] {
            values.insert(format!("Device.SSH.Server.2.{name}"), value.into());
            assert_eq!(shown(&values).len(), left, "{name} {value}");
        }
        for (path, value) in [("ssh.Listening", "false"), ("Device.SSH.Enable", "false")] {
            let mut values = values.clone();
            values.insert(path.into(), value.into());
            assert!(shown(&values).is_empty(), "{path}");
        }
        let input = |values: &Values| {
            rules(&read(values, &Runtime::default()).0, false)
                .into_iter()
                .find(|chain| chain.hook == Hook::Input)
                .unwrap()
        };
        let ssh = Match::Header(2, vec![0, 22]);
        assert_eq!(input(&values).rules.iter().filter(|rule| rule.0.contains(&ssh)).count(), 2);
    }

    #[test]
    fn only_what_was_let_through_takes_the_short_way() {
        let first = |shorten| {
            let chains = rules(&read(&values(), &Runtime::default()).0, shorten);
            chains.into_iter().find(|chain| chain.hook == Hook::Forward).unwrap().rules.remove(0)
        };
        assert_eq!(first(true), Rule(vec![Match::State(ESTABLISHED)], Then::Shorten));
        assert_eq!(first(false).1, Then::Fit);
    }

    #[test]
    fn dns_is_open_only_on_home_networks_when_enabled() {
        let mut values = values();
        for (row, of) in [(1, 3), (2, 4)] {
            values.insert(format!("Device.RouterAdvertisement.InterfaceSetting.{row}.Enable"), "true".into());
            values.insert(
                format!("Device.RouterAdvertisement.InterfaceSetting.{row}.Interface"),
                format!("Device.IP.Interface.{of}"),
            );
        }
        let dns_rules = |values: &Values| {
            rules(&read(values, &Runtime::default()).0, false)
                .into_iter()
                .find(|chain| chain.hook == Hook::Input)
                .unwrap()
                .rules
                .into_iter()
                .filter(|rule| rule.0.contains(&Match::Header(2, 53u16.to_be_bytes().to_vec())))
                .collect::<Vec<_>>()
        };
        assert!(dns_rules(&values).is_empty(), "closed until relay is enabled");
        values.insert("Device.DNS.Relay.Status".into(), "Enabled".into());
        let open = dns_rules(&values);
        assert_eq!(open.len(), 8, "udp+tcp over ipv4+ipv6 on both home networks");
        assert!(open.iter().all(|rule| !rule.0.contains(&Match::From("wan".into()))));
        assert!(open.iter().all(|rule| !rule.0.contains(&Match::From("sfp".into()))));
    }

    fn runtime_with_wan_and_home() -> Runtime {
        let mut rt = Runtime::default();
        rt.ipv4.insert("wan".into(), vec![("203.0.113.9".parse().unwrap(), 24)]);
        rt.ipv4.insert("sfp".into(), vec![("198.51.100.9".parse().unwrap(), 24)]);
        rt.ipv4.insert("br1".into(), vec![("192.168.1.1".parse().unwrap(), 24)]);
        rt.ipv4.insert("vlan2".into(), vec![("10.20.0.1".parse().unwrap(), 22)]);
        rt
    }

    #[test]
    fn port_mapping_handles_remap_range_all_interfaces_hairpin_and_errors() {
        let mut values = values();
        let mut put = |path: &str, value: &str| values.insert(format!("Device.{path}"), value.into());
        // Row 1: single port remap 8080 -> 80 on wan with RemoteHost.
        put("NAT.PortMapping.1.Enable", "true");
        put("NAT.PortMapping.1.Interface", "Device.IP.Interface.1");
        put("NAT.PortMapping.1.RemoteHost", "198.51.100.50");
        put("NAT.PortMapping.1.ExternalPort", "8080");
        put("NAT.PortMapping.1.InternalPort", "80");
        put("NAT.PortMapping.1.Protocol", "TCP");
        put("NAT.PortMapping.1.InternalClient", "192.168.1.50");
        // Row 2: range 8090..=8095 across AllInterfaces (wan + sfp) to vlan2.
        put("NAT.PortMapping.2.Enable", "true");
        put("NAT.PortMapping.2.AllInterfaces", "true");
        put("NAT.PortMapping.2.ExternalPort", "8090");
        put("NAT.PortMapping.2.ExternalPortEndRange", "8095");
        put("NAT.PortMapping.2.InternalPort", "0");
        put("NAT.PortMapping.2.Protocol", "UDP");
        put("NAT.PortMapping.2.InternalClient", "10.20.1.25");
        // Row 3: overlapping port on wan TCP 8080 with same RemoteHost -> Error_Misconfigured.
        put("NAT.PortMapping.3.Enable", "true");
        put("NAT.PortMapping.3.Interface", "Device.IP.Interface.1");
        put("NAT.PortMapping.3.RemoteHost", "198.51.100.50");
        put("NAT.PortMapping.3.ExternalPort", "8080");
        put("NAT.PortMapping.3.InternalPort", "8081");
        put("NAT.PortMapping.3.Protocol", "TCP");
        put("NAT.PortMapping.3.InternalClient", "192.168.1.50");
        // Row 4: range remap -> Error_Misconfigured.
        put("NAT.PortMapping.4.Enable", "true");
        put("NAT.PortMapping.4.Interface", "Device.IP.Interface.1");
        put("NAT.PortMapping.4.ExternalPort", "9000");
        put("NAT.PortMapping.4.ExternalPortEndRange", "9002");
        put("NAT.PortMapping.4.InternalPort", "9100");
        put("NAT.PortMapping.4.InternalClient", "192.168.1.50");
        // Row 5: client outside home subnet -> Error_Misconfigured.
        put("NAT.PortMapping.5.Enable", "true");
        put("NAT.PortMapping.5.Interface", "Device.IP.Interface.1");
        put("NAT.PortMapping.5.ExternalPort", "9010");
        put("NAT.PortMapping.5.InternalClient", "172.16.0.5");

        let (known, state) = read(&values, &runtime_with_wan_and_home());
        assert_eq!(state.get("Device.NAT.PortMapping.1.Status"), Some("Enabled"));
        assert_eq!(state.get("Device.NAT.PortMapping.2.Status"), Some("Enabled"));
        assert_eq!(state.get("Device.NAT.PortMapping.3.Status"), Some("Error_Misconfigured"));
        assert_eq!(state.get("Device.NAT.PortMapping.4.Status"), Some("Error_Misconfigured"));
        assert_eq!(state.get("Device.NAT.PortMapping.5.Status"), Some("Error_Misconfigured"));
        // Row 1: wan + hairpin br1 (2 DNAT, 2 forward); Row 2: (wan + sfp) x (wan + sfp + vlan2) (6 DNAT, 3 forward).
        assert_eq!(known.prerouting.len(), 8);
        assert_eq!(known.prerouting[0].1, Then::Dnat("192.168.1.50".parse().unwrap(), Some(80)));
        assert_eq!(known.prerouting[2].1, Then::Dnat("10.20.1.25".parse().unwrap(), None));
        assert_eq!(known.hairpin.len(), 2);
        assert_eq!(known.hairpin[0].1, Then::Masquerade);
        assert_eq!(known.forwards.len(), 5);

        // Missing WAN IP reports Inactive.
        let mut no_wan = runtime_with_wan_and_home();
        no_wan.ipv4.remove("wan");
        let (_, state) = read(&values, &no_wan);
        assert_eq!(state.get("Device.NAT.PortMapping.1.Status"), Some("Inactive"));
    }

    #[test]
    fn ipv6_pinhole_tracks_mac_across_prefix_rotation() {
        let mut values = values();
        let mut put = |path: &str, value: &str| values.insert(format!("Device.{path}"), value.into());
        for (row, of) in [(1, 3), (2, 4)] {
            put(&format!("RouterAdvertisement.InterfaceSetting.{row}.Enable"), "true");
            put(&format!("RouterAdvertisement.InterfaceSetting.{row}.Interface"), &format!("Device.IP.Interface.{of}"));
        }
        put("IP.Interface.3.IPv6Prefix.1.Prefix", "2001:db8:1:3::/64");
        put("IP.Interface.3.IPv6Prefix.1.Origin", "Child");
        put("IP.Interface.4.IPv6Prefix.1.Prefix", "2001:db8:1:4::/64");
        put("IP.Interface.4.IPv6Prefix.1.Origin", "Child");
        let mac: [u8; 6] = [0x02, 0xd1, 0x05, 0x00, 0x00, 0x98];
        put("Firewall.Pinhole.1.Enable", "true");
        put("Firewall.Pinhole.1.Interface", "Device.IP.Interface.1");
        put("Firewall.Pinhole.1.DestMACAddress", "02:d1:05:00:00:98");
        put("Firewall.Pinhole.1.DestPort", "8080");
        put("Firewall.Pinhole.1.DestPortRangeMax", "8082");
        put("Firewall.Pinhole.1.Protocol", "6");
        put("Firewall.Pinhole.1.SourcePrefixes", "2001:db8:99::/48");
        // Second pinhole on second home network via static DestIP.
        put("Firewall.Pinhole.2.Enable", "true");
        put("Firewall.Pinhole.2.DestIP", "2001:db8:1:4::55");
        put("Firewall.Pinhole.2.DestPort", "443");
        put("Firewall.Pinhole.2.Protocol", "6");

        let old_ip: Ipv6Addr = "2001:db8:1:3::98".parse().unwrap();
        let new_ip: Ipv6Addr = "2001:db8:2:3::98".parse().unwrap();
        let mut rt = Runtime::default();
        rt.neighbors6.push(("br1".into(), mac, old_ip));
        let (known, state) = read(&values, &rt);
        assert_eq!(state.get("Device.Firewall.Pinhole.1.Status"), Some("Enabled"));
        assert_eq!(state.get("Device.Firewall.Pinhole.2.Status"), Some("Enabled"));
        assert_eq!(known.forwards.len(), 2);
        assert!(known.forwards[0].0.contains(&Match::Dest(IpAddr::V6(old_ip), 128)));
        assert!(known.forwards[0].0.contains(&Match::DestPort(8080, 8082)));

        // Rotate prefix while stale neighbor entry still exists: old address closes immediately.
        values.insert("Device.IP.Interface.3.IPv6Prefix.1.PrefixStatus".into(), "Deprecated".into());
        values.insert("Device.IP.Interface.3.IPv6Prefix.2.Prefix".into(), "2001:db8:2:3::/64".into());
        values.insert("Device.IP.Interface.3.IPv6Prefix.2.PrefixStatus".into(), "Preferred".into());
        values.insert("Device.IP.Interface.3.IPv6Prefix.2.Origin".into(), "Child".into());
        let (known, state) = read(&values, &rt);
        assert_eq!(state.get("Device.Firewall.Pinhole.1.Status"), Some("Inactive"));
        assert!(known.forwards.iter().all(|r| !r.0.contains(&Match::Dest(IpAddr::V6(old_ip), 128))));
        assert!(
            known
                .served6
                .get("br1")
                .is_some_and(|p| p.iter().any(|ip| *ip == "2001:db8:2:3::".parse::<Ipv6Addr>().unwrap())
                    && !p.iter().any(|ip| *ip == "2001:db8:1:3::".parse::<Ipv6Addr>().unwrap()))
        );

        // Once the host gets its new address, the pinhole opens for the new address only.
        rt.neighbors6.push(("br1".into(), mac, new_ip));
        let (known, state) = read(&values, &rt);
        assert_eq!(state.get("Device.Firewall.Pinhole.1.Status"), Some("Enabled"));
        assert!(known.forwards.iter().any(|r| r.0.contains(&Match::Dest(IpAddr::V6(new_ip), 128))));
        assert!(known.forwards.iter().all(|r| !r.0.contains(&Match::Dest(IpAddr::V6(old_ip), 128))));
    }

    #[test]
    fn apps_get_dns_and_home_port_mapping_but_stay_isolated() {
        let mut values = values();
        values.insert("Device.DNS.Relay.Status".into(), "Enabled".into());
        for (idx, name) in [(5, "app1"), (6, "app2")] {
            values.insert(format!("Device.IP.Interface.{idx}.Enable"), "true".into());
            values.insert(
                format!("Device.IP.Interface.{idx}.LowerLayers"),
                format!("Device.SoftwareModules.ExecutionUnit.{}", idx - 4),
            );
            values.insert(format!("Device.IP.Interface.{idx}.Name"), name.into());
        }
        values.insert("Device.NAT.PortMapping.1.Enable".into(), "true".into());
        values.insert("Device.NAT.PortMapping.1.Interface".into(), "Device.IP.Interface.3".into());
        values.insert("Device.NAT.PortMapping.1.ExternalPort".into(), "8080".into());
        values.insert("Device.NAT.PortMapping.1.InternalPort".into(), "8080".into());
        values.insert("Device.NAT.PortMapping.1.Protocol".into(), "TCP".into());
        values.insert("Device.NAT.PortMapping.1.InternalClient".into(), "172.30.0.6".into());

        let mut rt = runtime_with_wan_and_home();
        rt.ipv4.insert("app1".into(), vec![("172.30.0.5".parse().unwrap(), 30)]);
        rt.ipv4.insert("app2".into(), vec![("172.30.0.9".parse().unwrap(), 30)]);

        let (known, state) = read(&values, &rt);
        assert_eq!(state.get("Device.NAT.PortMapping.1.Status"), Some("Enabled"));
        assert_eq!(known.apps, ["app1".to_string(), "app2".into()].into());
        let chains = rules(&known, false);
        let input = &chains.iter().find(|c| c.hook == Hook::Input).unwrap().rules;
        let forward = &chains.iter().find(|c| c.hook == Hook::Forward).unwrap().rules;
        for app in ["app1", "app2"] {
            assert!(input.iter().any(|r| r.0.contains(&Match::From(app.into()))
                && r.0.contains(&Match::Header(2, 53u16.to_be_bytes().to_vec()))));
        }
        assert!(known.prerouting.iter().any(|r| r.1 == Then::Dnat("172.30.0.6".parse().unwrap(), None)
            && r.0.contains(&Match::From("br1".into()))
            && r.0.contains(&Match::Dest(IpAddr::V4("192.168.1.1".parse().unwrap()), 32))));
        // Every forward rule to an app must explicitly match its configured source interface (no unconstrained From).
        for r in forward
            .iter()
            .filter(|r| r.0.contains(&Match::To("app1".into())) || r.0.contains(&Match::To("app2".into())))
        {
            assert!(r.0.contains(&Match::From("br1".into())), "unexpected forward rule to app: {r:?}");
        }
        assert!(!forward.iter().any(|r| r.0.contains(&Match::From("app1".into()))
            && r.0.contains(&Match::To("app2".into()))
            && r.1 == Then::Accept));
        assert!(known.hairpin.is_empty(), "apps do not need hairpin masquerade");
    }

    struct TempSysfs(std::path::PathBuf);

    impl TempSysfs {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dot1os-fw-sysfs-{}-{label}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn dev(&self, name: &str, lowers: &[&str], is_dsa_conduit: bool) {
            let dev = self.0.join(name);
            fs::create_dir_all(&dev).unwrap();
            if is_dsa_conduit {
                fs::create_dir_all(dev.join("dsa")).unwrap();
            }
            for lower in lowers {
                fs::create_dir_all(dev.join(format!("lower_{lower}"))).unwrap();
            }
        }
    }

    impl Drop for TempSysfs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn known_with_policies(pairs: &[(&str, &str, bool)]) -> Known {
        let mut known = Known::default();
        for &(from, to, may) in pairs {
            known.policies.push((from.into(), to.into(), may));
        }
        known
    }

    #[test]
    fn flowtable_expands_bridge_over_dsa_ports_and_stops_at_conduit() {
        let sys = TempSysfs::new("dsa");
        sys.dev("eth0", &[], true);
        sys.dev("eth1", &[], false);
        for lan in ["lan1", "lan2", "lan3", "lan4"] {
            sys.dev(lan, &["eth0"], false);
        }
        sys.dev("br1", &["lan1", "lan2", "lan3", "lan4"], false);

        let known = known_with_policies(&[("br1", "eth1", true)]);
        assert_eq!(known.short_in(&sys.0), vec!["eth1", "lan1", "lan2", "lan3", "lan4"]);
    }

    #[test]
    fn flowtable_expands_nested_vlans_across_multiple_bridges_and_wans() {
        let sys = TempSysfs::new("vlans");
        sys.dev("eth0", &[], true);
        sys.dev("eth1", &[], false);
        sys.dev("sfp0", &[], false);
        sys.dev("wlan0", &[], false);
        sys.dev("lan1", &["eth0"], false);
        sys.dev("lan2", &["eth0"], false);
        sys.dev("br1", &["lan1", "wlan0"], false);
        sys.dev("br2", &["lan2"], false);
        sys.dev("br1.10", &["br1"], false);
        sys.dev("eth1.100", &["eth1"], false);

        let known =
            known_with_policies(&[("br1.10", "eth1.100", true), ("br2", "sfp0", true), ("br2", "eth1.100", false)]);
        assert_eq!(known.short_in(&sys.0), vec!["eth1", "lan1", "lan2", "sfp0", "wlan0"]);
    }

    #[test]
    fn flowtable_keeps_plain_ethernet_and_drops_single_sided_policy() {
        let sys = TempSysfs::new("plain");
        sys.dev("eth0", &[], false);
        sys.dev("eth1", &[], false);
        assert_eq!(known_with_policies(&[("eth0", "eth1", true)]).short_in(&sys.0), vec!["eth0", "eth1"]);

        sys.dev("br1", &["eth0"], false);
        assert!(known_with_policies(&[("br1", "missing0", true)]).short_in(&sys.0).is_empty());
    }

    #[test]
    fn simulated_backend_applies_multi_network_rules_offload_and_handles_errors() {
        let mut values = Values::new();
        let mut put = |path: &str, value: &str| values.insert(format!("Device.{path}"), value.into());
        // Two WANs and two LANs with policies, NAT, DHCPv4/v6, port mapping, and IPv6 pinhole.
        for (i, name) in [(1, "wan1"), (2, "wan2"), (3, "br1"), (4, "br2")] {
            put(&format!("IP.Interface.{i}.Enable"), "true");
            put(&format!("IP.Interface.{i}.Status"), "Up");
            put(&format!("IP.Interface.{i}.Name"), name);
        }
        put("IP.Interface.3.IPv4Address.1.Enable", "true");
        put("IP.Interface.3.IPv4Address.1.IPAddress", "192.168.1.1");
        put("IP.Interface.3.IPv4Address.1.SubnetMask", "255.255.255.0");
        put("IP.Interface.4.IPv4Address.1.Enable", "true");
        put("IP.Interface.4.IPv4Address.1.IPAddress", "192.168.2.1");
        put("IP.Interface.4.IPv4Address.1.SubnetMask", "255.255.255.0");
        put("IP.Interface.3.IPv6Prefix.1.Prefix", "2001:db8:1:3::/64");
        put("IP.Interface.3.IPv6Prefix.1.PrefixStatus", "Preferred");
        put("IP.Interface.3.IPv6Prefix.1.Origin", "Child");
        put("DHCPv4.Server.Pool.1.Enable", "true");
        put("DHCPv4.Server.Pool.1.Interface", "Device.IP.Interface.3");
        put("RouterAdvertisement.InterfaceSetting.1.Enable", "true");
        put("RouterAdvertisement.InterfaceSetting.1.Interface", "Device.IP.Interface.3");
        put("NAT.InterfaceSetting.1.Enable", "true");
        put("NAT.InterfaceSetting.1.Interface", "Device.IP.Interface.1");
        put("NAT.InterfaceSetting.2.Enable", "true");
        put("NAT.InterfaceSetting.2.Interface", "Device.IP.Interface.2");
        put("Firewall.Policy.1.Enable", "true");
        put("Firewall.Policy.1.SourceInterface", "Device.IP.Interface.3");
        put("Firewall.Policy.1.DestinationInterface", "Device.IP.Interface.1");
        put("Firewall.Policy.1.TargetChain", "Accept");
        put("Firewall.Policy.2.Enable", "true");
        put("Firewall.Policy.2.SourceInterface", "Device.IP.Interface.4");
        put("Firewall.Policy.2.DestinationInterface", "Device.IP.Interface.2");
        put("Firewall.Policy.2.TargetChain", "Accept");
        put("NAT.PortMapping.1.Enable", "true");
        put("NAT.PortMapping.1.Interface", "Device.IP.Interface.1");
        put("NAT.PortMapping.1.Protocol", "TCP");
        put("NAT.PortMapping.1.ExternalPort", "8080");
        put("NAT.PortMapping.1.InternalPort", "80");
        put("NAT.PortMapping.1.InternalClient", "192.168.1.50");
        put("Firewall.Pinhole.1.Enable", "true");
        put("Firewall.Pinhole.1.Interface", "Device.IP.Interface.1");
        put("Firewall.Pinhole.1.DestIP", "2001:db8:1:3::50");
        put("Firewall.Pinhole.1.DestPort", "443");
        put("Firewall.Pinhole.1.Protocol", "6");

        let mut hw = hardware::Simulated::new(true);
        hw.leaves.insert("br1".into(), vec!["lan1".into(), "wlan0".into()]);
        hw.leaves.insert("br2".into(), vec!["lan2".into()]);
        hw.runtime.ipv4.insert("wan1".into(), vec![("203.0.113.10".parse().unwrap(), 24)]);

        let mut state = State::default();
        // Error during replace leaves forwarding off and state unchanged.
        hw.fail_replace = Some(io::ErrorKind::PermissionDenied);
        assert_eq!(reconcile(&values, &mut hw, &mut state).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!hw.forwarding_enabled);
        assert!(!state.forwards);
        assert!(hw.applied.is_empty());

        // Clearing replace failure applies rules with HW offload, but forwarding failure still retries.
        hw.fail_replace = None;
        hw.fail_forwarding = Some(io::ErrorKind::ReadOnlyFilesystem);
        let err = reconcile(&values, &mut hw, &mut state).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ReadOnlyFilesystem);
        assert_eq!(hw.applied.len(), 1);
        assert_eq!(hw.applied[0].0, vec!["lan1", "lan2", "wan1", "wan2", "wlan0"]);
        assert_eq!(hw.applied[0].2, hardware::Offload::Hardware);
        assert!(!state.forwards);

        // Next tick retries enable_forwarding without redundantly replacing identical rules.
        hw.fail_forwarding = None;
        let pic = reconcile(&values, &mut hw, &mut state).unwrap();
        assert_eq!(pic.get("Device.NAT.PortMapping.1.Status"), Some("Enabled"));
        assert_eq!(pic.get("Device.Firewall.Pinhole.1.Status"), Some("Enabled"));
        assert_eq!(hw.applied.len(), 1);
        assert!(hw.forwarding_enabled);
        assert!(state.forwards);

        // Software offload fallback when hardware offload is unsupported.
        let mut sw_hw = hardware::Simulated::new(false);
        let mut sw_state = State::default();
        reconcile(&values, &mut sw_hw, &mut sw_state).unwrap();
        assert_eq!(sw_hw.applied[0].2, hardware::Offload::Software);

        // Empty policies result in Offload::None and keep forwarding off.
        let mut empty_hw = hardware::Simulated::new(true);
        let mut empty_state = State::default();
        empty_hw.replace(&[], &rules(&Known::default(), false)).unwrap();
        assert_eq!(empty_hw.applied[0].2, hardware::Offload::None);
        reconcile(&Values::new(), &mut empty_hw, &mut empty_state).unwrap();
        assert!(!empty_hw.forwarding_enabled);

        // An app port mapping enables forwarding even when no WAN firewall policy is active.
        let mut app_values = Values::new();
        app_values.insert("Device.IP.Interface.2.Enable".into(), "true".into());
        app_values.insert("Device.IP.Interface.2.Status".into(), "Up".into());
        app_values.insert("Device.IP.Interface.2.Name".into(), "br1".into());
        app_values.insert("Device.IP.Interface.7.Enable".into(), "true".into());
        app_values.insert("Device.IP.Interface.7.Status".into(), "Up".into());
        app_values.insert("Device.IP.Interface.7.Name".into(), "app1".into());
        app_values.insert("Device.IP.Interface.7.LowerLayers".into(), "Device.SoftwareModules.ExecutionUnit.4".into());
        app_values.insert("Device.NAT.PortMapping.1.Enable".into(), "true".into());
        app_values.insert("Device.NAT.PortMapping.1.Interface".into(), "Device.IP.Interface.2".into());
        app_values.insert("Device.NAT.PortMapping.1.Protocol".into(), "TCP".into());
        app_values.insert("Device.NAT.PortMapping.1.ExternalPort".into(), "8443".into());
        app_values.insert("Device.NAT.PortMapping.1.InternalPort".into(), "8443".into());
        app_values.insert("Device.NAT.PortMapping.1.InternalClient".into(), "172.30.0.6".into());
        let mut app_hw = hardware::Simulated::new(false);
        app_hw.runtime.ipv4.insert("br1".into(), vec![("192.168.1.10".parse().unwrap(), 24)]);
        app_hw.runtime.ipv4.insert("app1".into(), vec![("172.30.0.5".parse().unwrap(), 30)]);
        let mut app_state = State::default();
        let app_pic = reconcile(&app_values, &mut app_hw, &mut app_state).unwrap();
        assert_eq!(app_pic.get("Device.NAT.PortMapping.1.Status"), Some("Enabled"));
        assert!(app_hw.forwarding_enabled);
        assert!(app_state.forwards);
    }

    #[test]
    fn flow_ports_include_wds_and_bsta_leaf_devices() {
        let dir = std::env::temp_dir().join(format!("dot1os-fw-wds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("br1/lower_wifi2")).unwrap();
        fs::create_dir_all(dir.join("br1/lower_wifi2.sta1")).unwrap();
        fs::create_dir_all(dir.join("br1/lower_bsta1")).unwrap();
        fs::create_dir_all(dir.join("eth1")).unwrap();
        fs::create_dir_all(dir.join("wifi2")).unwrap();
        fs::create_dir_all(dir.join("wifi2.sta1")).unwrap();
        fs::create_dir_all(dir.join("bsta1")).unwrap();
        let leaves = short_in(&[("br1".into(), "eth1".into(), true)], &dir);
        assert_eq!(leaves, vec!["bsta1", "eth1", "wifi2", "wifi2.sta1"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flushes_flowtable_on_backhaul_roam_and_steer_events() {
        assert!(should_flush_flowtable("Device.WiFi.DataElements.Network.Device.1.BackhaulChange!"));
        assert!(should_flush_flowtable(DISASSOCIATED));
        assert!(should_flush_flowtable(STEERED));
        assert!(should_flush_flowtable(CLIENT_STEERED));
        assert!(!should_flush_flowtable("Device.WiFi.DataElements.AssociationEvent.Associated!"));
    }

    #[test]
    fn qos_bypasses_flowtable_on_shaped_ports_restores_on_disable_and_survives_qdisc_error() {
        let mut v = Values::new();
        for (row, name) in [(1, "wan1"), (2, "wan2"), (3, "br1"), (4, "br2")] {
            v.insert(format!("Device.IP.Interface.{row}.Name"), name.into());
        }
        for (row, from, to) in [(1, 3, 1), (2, 4, 2)] {
            v.insert(format!("Device.Firewall.Policy.{row}.Enable"), "true".into());
            v.insert(format!("Device.Firewall.Policy.{row}.SourceInterface"), format!("Device.IP.Interface.{from}"));
            v.insert(format!("Device.Firewall.Policy.{row}.DestinationInterface"), format!("Device.IP.Interface.{to}"));
            v.insert(format!("Device.Firewall.Policy.{row}.TargetChain"), "Accept".into());
        }
        // Shape br1 (expands to lan1, wlan0) and wan1. Unshaped pair (br2 -> lan2, wan2) keeps offload.
        v.insert("Device.QoS.Shaper.1.Enable".into(), "true".into());
        v.insert("Device.QoS.Shaper.1.Alias".into(), "br1-s".into());
        v.insert("Device.QoS.Shaper.1.Interface".into(), "Device.IP.Interface.3".into());
        v.insert("Device.QoS.Shaper.1.ShapingRate".into(), "50000000".into());

        v.insert("Device.QoS.Shaper.2.Enable".into(), "true".into());
        v.insert("Device.QoS.Shaper.2.Alias".into(), "wan1-s".into());
        v.insert("Device.QoS.Shaper.2.Interface".into(), "Device.IP.Interface.1".into());
        v.insert("Device.QoS.Shaper.2.ShapingRate".into(), "20000000".into());

        v.insert("Device.QoS.Classification.1.Enable".into(), "true".into());
        v.insert("Device.QoS.Classification.1.Alias".into(), "no-offload".into());
        v.insert("Device.QoS.Classification.1.AllInterfaces".into(), "true".into());
        v.insert("Device.QoS.Classification.1.Protocol".into(), "17".into());
        v.insert("Device.QoS.Classification.1.DestPort".into(), "5060".into());
        v.insert("Device.QoS.Classification.1.HardwareOffloadEnabled".into(), "false".into());

        let mut hw = hardware::Simulated::new(true);
        hw.leaves.insert("br1".into(), vec!["lan1".into(), "wlan0".into()]);
        hw.leaves.insert("br2".into(), vec!["lan2".into()]);
        let mut state = State::default();

        let pic = reconcile(&v, &mut hw, &mut state).unwrap();
        assert_eq!(pic.get("Device.QoS.Shaper.1.Status"), Some("Enabled"));
        assert_eq!(pic.get("Device.QoS.Shaper.2.Status"), Some("Enabled"));
        assert_eq!(hw.applied.last().unwrap().0, vec!["lan2", "wan2"]);
        let chains = &hw.applied.last().unwrap().1;
        assert!(chains.iter().any(|c| c.hook == Hook::QosForward));
        assert!(chains.iter().any(|c| c.hook == Hook::QosOutput));
        let fwd = &chains.iter().find(|c| c.hook == Hook::Forward).unwrap().rules;
        assert!(fwd.iter().any(|r| r.1 == Then::Shorten && r.0.contains(&Match::CtMarkZero(qos::NO_OFFLOAD_MARK))));

        // Single-WAN shaping must disable the flowtable even when the LAN bridge has 6 leaf ports.
        let mut single_v = Values::new();
        single_v.insert("Device.IP.Interface.1.Name".into(), "wan".into());
        single_v.insert("Device.IP.Interface.2.Name".into(), "br1".into());
        single_v.insert("Device.Firewall.Policy.1.Enable".into(), "true".into());
        single_v.insert("Device.Firewall.Policy.1.SourceInterface".into(), "Device.IP.Interface.2".into());
        single_v.insert("Device.Firewall.Policy.1.DestinationInterface".into(), "Device.IP.Interface.1".into());
        single_v.insert("Device.Firewall.Policy.1.TargetChain".into(), "Accept".into());
        single_v.insert("Device.QoS.Shaper.1.Enable".into(), "true".into());
        single_v.insert("Device.QoS.Shaper.1.Alias".into(), "wan-only".into());
        single_v.insert("Device.QoS.Shaper.1.Interface".into(), "Device.IP.Interface.1".into());
        single_v.insert("Device.QoS.Shaper.1.ShapingRate".into(), "50000000".into());
        let mut single_hw = hardware::Simulated::new(true);
        single_hw.leaves.insert(
            "br1".into(),
            vec!["lan1".into(), "lan2".into(), "lan3".into(), "lan4".into(), "wifi1".into(), "wifi2".into()],
        );
        let mut single_state = State::default();
        reconcile(&single_v, &mut single_hw, &mut single_state).unwrap();
        assert!(single_hw.applied.last().unwrap().0.is_empty());
        assert_eq!(single_hw.applied.last().unwrap().2, hardware::Offload::None);

        // Disable both shapers -> qdiscs cleared and full flowtable restored.
        v.insert("Device.QoS.Shaper.1.Enable".into(), "false".into());
        v.insert("Device.QoS.Shaper.2.Enable".into(), "false".into());
        let pic = reconcile(&v, &mut hw, &mut state).unwrap();
        assert_eq!(pic.get("Device.QoS.Shaper.1.Status"), Some("Disabled"));
        assert_eq!(pic.get("Device.QoS.Shaper.2.Status"), Some("Disabled"));
        assert!(hw.qdiscs.is_empty());
        assert_eq!(hw.applied.last().unwrap().0, vec!["lan1", "lan2", "wan1", "wan2", "wlan0"]);

        // Re-enable with CAKE unsupported -> falls back to TBF cleanly.
        hw.cake_supported = false;
        v.insert("Device.QoS.Shaper.2.Enable".into(), "true".into());
        let pic = reconcile(&v, &mut hw, &mut state).unwrap();
        assert_eq!(pic.get("Device.QoS.Shaper.2.Status"), Some("Enabled"));
        assert!(matches!(hw.qdiscs.get("wan1"), Some(dot1os_net::QdiscSpec::Tbf { rate_bps: 20_000_000, .. })));

        // Re-enable shaper 1 while qdisc fails -> firewall still succeeds and marks Status = Error.
        hw.fail_qdisc = Some(io::ErrorKind::NotFound);
        v.insert("Device.QoS.Shaper.1.Enable".into(), "true".into());
        let pic = reconcile(&v, &mut hw, &mut state).unwrap();
        assert_eq!(pic.get("Device.QoS.Shaper.1.Status"), Some("Error"));
        assert_eq!(pic.get("Device.QoS.Shaper.2.Status"), Some("Enabled"));
    }

    #[test]
    fn ignores_deleted_firewall_and_nat_status_only_ghost_rows() {
        let mut values = Values::new();
        values.insert("Device.NAT.PortMapping.1.Status".into(), "Error_Misconfigured".into());
        values.insert("Device.NAT.PortMapping.1.X_ISPX-CO_Reason".into(), "InternalClient is missing".into());
        values.insert("Device.Firewall.Pinhole.1.Status".into(), "Error_Misconfigured".into());
        values
            .insert("Device.Firewall.Pinhole.1.X_ISPX-CO_Reason".into(), "DestMACAddress or DestIP is required".into());
        values.insert("Device.Firewall.Policy.1.Status".into(), "Disabled".into());
        values.insert("Device.NAT.InterfaceSetting.1.Status".into(), "Disabled".into());

        let (known, pic) = read(&values, &Runtime::default());
        assert!(known.policies.is_empty());
        assert!(known.nat.is_empty());
        assert!(known.prerouting.is_empty());
        assert!(known.hairpin.is_empty());
        assert!(known.forwards.is_empty());
        assert_eq!(pic.get("Device.NAT.PortMapping.1.Status"), None);
        assert_eq!(pic.get("Device.NAT.PortMapping.1.X_ISPX-CO_Reason"), None);
        assert_eq!(pic.get("Device.Firewall.Pinhole.1.Status"), None);
        assert_eq!(pic.get("Device.Firewall.Pinhole.1.X_ISPX-CO_Reason"), None);
        assert_eq!(pic.get("Device.Firewall.Policy.1.Status"), None);
        assert_eq!(pic.get("Device.NAT.InterfaceSetting.1.Status"), None);
    }
}
