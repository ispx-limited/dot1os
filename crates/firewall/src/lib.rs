//! The firewall manager: what may reach the gateway, what may pass between its networks,
//! and NAT. Everything is dropped unless a rule here takes it.
//!
//! What may pass is in the rows of `Device.Firewall.Policy.`, from one network to another,
//! and what leaves with the address of the gateway in those of `Device.NAT.InterfaceSetting.`.
//! It hears of all that on the bus and reads nothing from the network. Forwarding is off in
//! the kernel until the rules are in place, and the rules stay there if this process dies.

mod nft;

use dot1os_bus::rows::{follow, rows};
use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use nft::{Chain, ESTABLISHED, Hook, Match, NEW, RELATED, Rule, Then};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;

const POLICIES: &str = "Device.Firewall.Policy.";
const NAT: &str = "Device.NAT.InterfaceSetting.";
const POOLS: &str = "Device.DHCPv4.Server.Pool.";
const SSH: &str = "ssh.Listening";
/// Says that the rules are in place. A start without them is not a good one.
pub const READY: &str = "Device.Firewall.Enable";

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMPV6: u8 = 58;

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let network = || Kind::row(&["Device.IP.Interface."]);
    let state = || Kind::choice(&["Enabled", "Disabled", "Error"]);
    let config =
        |table: &str, name: &str, kind, default: &str| Def::config(&format!("{table}{{i}}.{name}"), kind, default);
    let mut defs = vec![Def::status(READY, Kind::Bool)];
    for table in [POLICIES, NAT] {
        defs.push(config(table, "Enable", Kind::Bool, "true"));
        defs.push(config(table, "Alias", Kind::Text { max: 64 }, ""));
        defs.push(Def::status(&format!("{table}{{i}}.Status"), state()));
    }
    defs.extend([
        config(POLICIES, "SourceInterface", network(), ""),
        config(POLICIES, "DestinationInterface", network(), ""),
        config(POLICIES, "TargetChain", Kind::choice(&["Accept", "Drop"]), "Drop"),
        config(NAT, "Interface", network(), ""),
    ]);
    defs
}

type Values = BTreeMap<String, String>;

/// What the rules depend on. All of it is names of ports, as Linux has them.
#[derive(Debug, Clone, Default, PartialEq)]
struct Known {
    /// From, to, and whether it may. In the order of the rows, and the first one counts.
    policies: Vec<(String, String, bool)>,
    nat: BTreeSet<String>,
    /// Where the gateway gives out addresses.
    served: BTreeSet<String>,
    ssh: bool,
}

/// Reads the rows, and says of each one what came of it.
fn read(values: &Values) -> (Known, Values) {
    let get = |row: &str, name: &str| values.get(&format!("{row}{name}")).map_or("", String::as_str);
    let on = |row: &str| matches!(get(row, "Enable"), "true" | "1");
    let port = |row: &str, name: &str| {
        let network = follow(values, get(row, name))?;
        Some(get(&network, "Name").to_string()).filter(|port| !port.is_empty())
    };
    let mut known = Known { ssh: get(SSH, "") == "true", ..Known::default() };
    let mut state = Values::new();
    let mut say = |row: &str, good: bool| {
        let status = if !on(row) {
            "Disabled"
        } else if good {
            "Enabled"
        } else {
            "Error"
        };
        state.insert(format!("{row}Status"), status.into());
    };
    for row in rows(values, POLICIES) {
        let ends = port(&row, "SourceInterface").zip(port(&row, "DestinationInterface"));
        say(&row, ends.is_some());
        if let Some((from, to)) = ends.filter(|_| on(&row)) {
            known.policies.push((from, to, get(&row, "TargetChain") == "Accept"));
        }
    }
    for row in rows(values, NAT) {
        let port = port(&row, "Interface");
        say(&row, port.is_some());
        known.nat.extend(port.filter(|_| on(&row)));
    }
    let served = rows(values, POOLS).into_iter().filter(|row| on(row)).filter_map(|row| port(&row, "Interface"));
    known.served = served.collect();
    (known, state)
}

impl Known {
    /// The ports that packets go between.
    fn short(&self) -> Vec<String> {
        let open = self.policies.iter().filter(|(.., may)| *may);
        let ports = open.flat_map(|(from, to, _)| [from.clone(), to.clone()]).collect::<BTreeSet<_>>();
        // A port that is not there would spoil the whole set.
        ports.into_iter().filter(|port| fs::exists(format!("/sys/class/net/{port}")).unwrap_or(false)).collect()
    }
}

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    // Closed first, and then opened as the networks appear.
    nft::replace(&[], &rules(&Known::default(), false))?;
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    let watched = ["Device.Firewall.", "Device.NAT.", "Device.IP.", POOLS, SSH];
    send(&mut bus, &Say::Watch { prefixes: watched.map(String::from).into() })?;
    send(&mut bus, &Say::Publish { values: [(READY.to_string(), "true".to_string())].into() })?;
    let mut values = Values::new();
    let mut made = (Known::default(), Vec::new());
    let mut said = Values::new();
    let mut forwards = false;
    loop {
        if let Hear::Changed { values: new } = receive(&mut bus)? {
            for (path, value) in new {
                match value {
                    Some(value) => values.insert(path, value),
                    None => values.remove(&path),
                };
            }
        }
        let (known, state) = read(&values);
        let short = known.short();
        if (&known, &short) != (&made.0, &made.1) {
            nft::replace(&short, &rules(&known, short.len() > 1))?;
            made = (known, short);
        }
        if !forwards && !made.1.is_empty() {
            fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
            forwards = true;
        }
        let new = state.iter().filter(|(path, value)| said.get(*path) != Some(value));
        let new = new.map(|(path, value)| (path.clone(), value.clone())).collect::<Values>();
        let gone = said.keys().filter(|path| !state.contains_key(*path)).cloned().collect::<Vec<_>>();
        if !gone.is_empty() {
            send(&mut bus, &Say::Withdraw { prefixes: gone })?;
        }
        if !new.is_empty() {
            send(&mut bus, &Say::Publish { values: new })?;
        }
        said = state;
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
    if known.ssh {
        input.push(accept(&[Match::Protocol(TCP), to_port(22)]));
    }
    for port in &known.served {
        input.push(accept(&[Match::From(port.clone()), Match::Protocol(UDP), to_port(67)]));
    }

    let mut forward = Vec::new();
    if shorten {
        // Before the rule that ends it for these packets.
        forward.push(Rule(vec![Match::State(ESTABLISHED)], Then::Shorten));
    }
    forward.push(answers);
    for (from, to, may) in &known.policies {
        let new = [Match::From(from.clone()), Match::To(to.clone()), Match::Ipv4, Match::State(NEW)];
        forward.push(Rule(new.into(), if *may { Then::Accept } else { Then::Drop }));
    }
    let nat = |port: &String| Rule(vec![Match::To(port.clone()), Match::Ipv4], Then::Masquerade);
    vec![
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
        assert!(state.values().all(|status| status == "Enabled"));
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
            rules(&Known::default(), false).iter().all(|chain| chain.hook != Hook::Forward || chain.rules.len() == 1)
        );
    }

    #[test]
    fn a_row_that_points_at_nothing_opens_nothing() {
        let mut values = values();
        values.remove("Device.IP.Interface.1.Name");
        values.insert("Device.Firewall.Policy.2.Enable".into(), "false".into());
        let (known, state) = read(&values);
        assert_eq!(state["Device.Firewall.Policy.1.Status"], "Error");
        assert_eq!(state["Device.Firewall.Policy.2.Status"], "Disabled");
        assert_eq!(state["Device.NAT.InterfaceSetting.1.Status"], "Error");
        assert_eq!(known.policies.iter().filter(|(.., may)| *may).count(), 1);
    }

    #[test]
    fn ssh_is_open_only_while_it_runs() {
        let ssh = Match::Header(2, vec![0, 22]);
        let open = |known: &Known| {
            let chains = rules(known, false);
            chains
                .iter()
                .filter(|chain| chain.hook == Hook::Input)
                .any(|chain| chain.rules.iter().any(|rule| rule.0.contains(&ssh)))
        };
        let mut known = read(&values()).0;
        assert!(!open(&known));
        known.ssh = true;
        assert!(open(&known));
    }

    #[test]
    fn only_what_was_let_through_takes_the_short_way() {
        let first = |shorten| {
            let chains = rules(&read(&values()).0, shorten);
            chains.into_iter().find(|chain| chain.hook == Hook::Forward).unwrap().rules.remove(0)
        };
        assert_eq!(first(true), Rule(vec![Match::State(ESTABLISHED)], Then::Shorten));
        assert_eq!(first(false).1, Then::Accept);
    }
}
