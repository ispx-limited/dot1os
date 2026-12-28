//! The firewall manager: what may reach the gateway, what may pass through it, and
//! NAT. Everything is dropped unless a rule here takes it.
//!
//! It hears of the ports on the bus and reads nothing from the network. Forwarding is
//! off in the kernel until the rules are in place, and the rules stay in the kernel
//! if this process dies.

mod nft;

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use nft::{Chain, ESTABLISHED, Hook, Match, NEW, RELATED, Rule, Then};
use std::collections::BTreeMap;
use std::fs;
use std::io;

const WAN: &str = "Device.Ethernet.Interface.1.Name";
/// The network of the home: its port, and the radios.
const HOME: &str = "Device.IP.Interface.2.Name";
const SSH: &str = "ssh.Listening";
/// Says that computers in the home can reach the provider.
pub const NAT: &str = "Device.NAT.InterfaceSetting.1.Status";

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMPV6: u8 = 58;

/// Says that the rules are in place. A start without them is not a good one.
pub const READY: &str = "Device.Firewall.Enable";

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    vec![Def::status(READY, Kind::Bool), Def::status("Device.NAT.InterfaceSetting.{i}.Status", Kind::Text { max: 16 })]
}

/// What the rules depend on.
#[derive(Debug, Clone, Default, PartialEq)]
struct Known {
    wan: Option<String>,
    lan: Option<String>,
    ssh: bool,
}

impl Known {
    /// The ports that packets go between.
    fn short(&self) -> Vec<String> {
        self.wan.iter().zip(&self.lan).flat_map(|(wan, lan)| [wan.clone(), lan.clone()]).collect()
    }
}

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    let mut known = Known::default();
    // Closed first, and then opened as the ports appear.
    nft::replace(&[], &rules(&known))?;
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    send(&mut bus, &Say::Watch { prefixes: vec![WAN.into(), HOME.into(), SSH.into()] })?;
    send(&mut bus, &Say::Publish { values: [(READY.to_string(), "true".to_string())].into() })?;
    let mut values = BTreeMap::new();
    let mut forwards = false;
    loop {
        if let Hear::Changed { values: new } = receive(&mut bus)? {
            values.extend(new);
        }
        let get = |path: &str| values.get(path).cloned().flatten();
        let now = Known { wan: get(WAN), lan: get(HOME), ssh: get(SSH).as_deref() == Some("true") };
        if now != known {
            nft::replace(&now.short(), &rules(&now))?;
            known = now;
        }
        if !forwards && known.wan.is_some() && known.lan.is_some() {
            fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
            forwards = true;
            send(&mut bus, &Say::Publish { values: [(NAT.to_string(), "Enabled".to_string())].into() })?;
        }
    }
}

fn rules(known: &Known) -> Vec<Chain> {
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
    let mut chains = Vec::new();
    let mut forward = Vec::new();
    if !known.short().is_empty() {
        // Before the rule that ends it for these packets.
        forward.push(Rule(vec![Match::State(ESTABLISHED)], Then::Shorten));
    }
    forward.push(answers);
    if let Some(lan) = &known.lan {
        input.push(accept(&[Match::From(lan.clone()), Match::Protocol(UDP), to_port(67)]));
    }
    if let (Some(wan), Some(lan)) = (&known.wan, &known.lan) {
        let out = [Match::From(lan.clone()), Match::To(wan.clone()), Match::Ipv4, Match::State(NEW)];
        forward.push(accept(&out));
        let nat = Rule(vec![Match::To(wan.clone()), Match::Ipv4], Then::Masquerade);
        chains.push(Chain { hook: Hook::Leaving, rules: vec![nat] });
    }
    chains.push(Chain { hook: Hook::Input, rules: input });
    chains.push(Chain { hook: Hook::Forward, rules: forward });
    chains
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(wan: &str, lan: Option<&str>) -> Known {
        Known { wan: Some(wan.into()), lan: lan.map(String::from), ssh: false }
    }

    /// What may start something, on this hook.
    fn openings(known: &Known, hook: Hook) -> Vec<Rule> {
        let answers = Match::State(ESTABLISHED | RELATED);
        let chains = rules(known).into_iter().filter(|chain| chain.hook == hook);
        chains
            .flat_map(|chain| chain.rules)
            .filter(|rule| rule.1 != Then::Shorten && rule.0 != [answers.clone()])
            .collect()
    }

    #[test]
    fn only_the_home_can_start_something_through_the_gateway() {
        assert_eq!(openings(&Known::default(), Hook::Forward), []);
        assert_eq!(openings(&known("eth0", None), Hook::Forward), []);
        let open = openings(&known("eth0", Some("eth1")), Hook::Forward);
        assert_eq!(open.len(), 1);
        assert!(open[0].0.contains(&Match::From("eth1".into())) && open[0].0.contains(&Match::To("eth0".into())));
    }

    #[test]
    fn only_what_was_let_through_takes_the_short_way() {
        let first = |known: &Known| {
            let chain = rules(known).into_iter().find(|chain| chain.hook == Hook::Forward).unwrap();
            chain.rules.into_iter().next().unwrap()
        };
        let known = known("eth0", Some("eth1"));
        assert_eq!(first(&known), Rule(vec![Match::State(ESTABLISHED)], Then::Shorten));
        assert_eq!(known.short(), ["eth0", "eth1"]);
        assert_eq!(first(&Known::default()).1, Then::Accept);
    }

    #[test]
    fn ssh_is_open_only_while_it_runs() {
        let ssh = Match::Header(2, vec![0, 22]);
        let open = |known: &Known| openings(known, Hook::Input).iter().any(|rule| rule.0.contains(&ssh));
        let mut known = known("eth0", Some("eth1"));
        assert!(!open(&known));
        known.ssh = true;
        assert!(open(&known));
    }
}
