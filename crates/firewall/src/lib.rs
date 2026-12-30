//! The firewall manager: what may reach the gateway, what may pass between its networks,
//! and NAT. Everything is dropped unless a rule here takes it.
//!
//! What may pass is in the rows of `Device.Firewall.Policy.`, from one network to another,
//! and what leaves with the address of the gateway in those of `Device.NAT.InterfaceSetting.`.
//! It hears of all that on the bus and reads nothing from the network. Forwarding is off in
//! the kernel until the rules are in place, and the rules stay there if this process dies.

mod nft;

use dot1os_sdk::common::{Enabled, Networks};
use dot1os_sdk::{Bus, Def, Gather, Link, List, Next, Number, Object, Picture, Text, Values, choice, object};
use nft::{Chain, ESTABLISHED, Hook, Match, NEW, RELATED, Rule, Then};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::Ipv6Addr;
use std::time::Duration;

/// The object that says that the rules are in place. A start without them is not a good one.
const FIREWALL: &str = "Device.Firewall.";

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMPV6: u8 = 58;

choice!(Target { Drop, Accept });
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
    pub status struct RowState in "Device.Firewall.Policy.{i}." | "Device.NAT.InterfaceSetting.{i}." {
        Status: Enabled,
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
    [Policy::defs(), Nat::defs(), RowState::defs(), Firewall::defs()].concat()
}

/// What the rules depend on. All of it is names of ports, as Linux has them.
#[derive(Debug, Clone, Default, PartialEq)]
struct Known {
    /// From, to, and whether it may. In the order of the rows, and the first one counts.
    policies: Vec<(String, String, bool)>,
    nat: BTreeSet<String>,
    /// Where the gateway gives out addresses.
    served: BTreeSet<String>,
    /// Networks with IPv6 at home, and each /64 that somebody there may send from: that of the network, and
    /// those of routers on it.
    served6: BTreeMap<String, BTreeSet<Ipv6Addr>>,
    /// Where a provider's server for DHCPv6 may answer.
    asked6: BTreeSet<String>,
    /// Whether the local DNS relay is listening on home ports.
    dns: bool,
    /// Who may log in: each is a rule. Nothing is not there while the server does not run.
    ssh: Vec<Vec<Match>>,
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

/// Reads the rows, and says of each one what came of it.
fn read(values: &Values) -> (Known, Picture) {
    let dns = &*DnsRelay::read(values, "Device.DNS.Relay.").Status == "Enabled";
    let mut known = Known { dns, ssh: logins(values), ..Known::default() };
    let mut picture = Picture::default();
    picture.say(FIREWALL, &Firewall { Enable: true });
    let mut say = |row: &str, asked, works| picture.say(row, &RowState { Status: Enabled::of(asked, works) });
    for (row, policy) in Policy::all(values) {
        let ends = policy.SourceInterface.port(values).zip(policy.DestinationInterface.port(values));
        say(&row, policy.Enable, ends.is_some());
        if let Some((from, to)) = ends.filter(|_| policy.Enable) {
            known.policies.push((from, to, policy.TargetChain == Target::Accept));
        }
    }
    for (row, nat) in Nat::all(values) {
        let port = nat.Interface.port(values);
        say(&row, nat.Enable, port.is_some());
        known.nat.extend(port.filter(|_| nat.Enable));
    }
    let served = Pool::all(values).into_iter().filter(|(_, pool)| pool.Enable);
    known.served = served.filter_map(|(_, pool)| pool.Interface.port(values)).gather();
    for (row, one) in Served6::all(values).into_iter().filter(|(_, one)| one.Enable) {
        let (Some(port), Some(network)) = (one.Interface.port(values), &one.Interface.0) else { continue };
        let child = Prefix::inside(values, network).into_iter().find(|(_, prefix)| &*prefix.Origin == "Child");
        let prefix: Option<Ipv6Addr> = child.and_then(|(_, prefix)| prefix.Prefix.split_once('/')?.0.parse().ok());
        let behind = Delegated::all(values).into_iter().filter(|(prefix, _)| prefix.starts_with(&row));
        let behind = behind.filter_map(|(_, one)| one.Prefix.split_once('/')?.0.parse().ok());
        known.served6.entry(port).or_default().extend(behind.chain(prefix));
    }
    let asked = Client6::all(values).into_iter().filter(|(_, client)| client.Enable);
    known.asked6 = asked.filter_map(|(_, client)| client.Interface.port(values)).gather();
    (known, picture)
}

impl Known {
    /// The ports that packets go between.
    fn short(&self) -> Vec<String> {
        let open = self.policies.iter().filter(|(.., may)| *may);
        let ports = open.flat_map(|(from, to, _)| [from.clone(), to.clone()]).gather::<BTreeSet<_>>();
        // A port that is not there would spoil the whole set.
        ports.into_iter().filter(|port| fs::exists(format!("/sys/class/net/{port}")).unwrap_or(false)).collect()
    }
}

pub fn run() -> io::Result<()> {
    // Closed first, and then opened as the networks appear.
    nft::replace(&[], &rules(&Known::default(), false))?;
    let watched = [
        FIREWALL,
        "Device.NAT.",
        "Device.IP.",
        "Device.DHCPv4.Server.Pool.",
        "Device.DHCPv6.",
        "Device.RouterAdvertisement.",
        "Device.DNS.",
        "ssh.Listening",
        "Device.SSH.",
    ];
    let mut bus = Bus::<()>::open(defs(), &watched, || {})?;
    bus.say(FIREWALL, &Firewall { Enable: true })?;
    let mut made = (Known::default(), Vec::new());
    let mut forwards = false;
    loop {
        if bus.next(Duration::from_secs(3600))? != Next::Changed {
            continue;
        }
        let (known, picture) = read(&bus.values);
        let short = known.short();
        if (&known, &short) != (&made.0, &made.1) {
            nft::replace(&short, &rules(&known, short.len() > 1))?;
            made = (known, short);
        }
        if !forwards && !made.1.is_empty() {
            fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
            fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1")?;
            forwards = true;
        }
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
        // Before the rule that ends it for these packets.
        forward.push(Rule(vec![Match::State(ESTABLISHED)], Then::Shorten));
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
    vec![
        Chain { hook: Hook::Own, rules: vec![Rule(no_address, Then::Unaddressed)] },
        Chain { hook: Hook::Leaving, rules: known.nat.iter().map(nat).collect() },
        Chain { hook: Hook::Input, rules: input },
        Chain { hook: Hook::Forward, rules: forward },
    ]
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
        let (known, state) = read(&values());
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
        let (known, state) = read(&values);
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
        let known = read(&values).0;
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
        let shown = |values: &Values| read(values).0.ssh;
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
            rules(&read(values).0, false).into_iter().find(|chain| chain.hook == Hook::Input).unwrap()
        };
        let ssh = Match::Header(2, vec![0, 22]);
        assert_eq!(input(&values).rules.iter().filter(|rule| rule.0.contains(&ssh)).count(), 2);
    }

    #[test]
    fn only_what_was_let_through_takes_the_short_way() {
        let first = |shorten| {
            let chains = rules(&read(&values()).0, shorten);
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
            rules(&read(values).0, false)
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
}
