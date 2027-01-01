//! IPv6 for the networks at home. The gateway says that it is a router and which prefix each
//! network has (RFC 4861), and the computers make their own addresses out of it (RFC 4862).
//! It tells them DNS servers in the same message (RFC 8106), and over DHCPv6 those who ask there.
//!
//! What it says must never last longer than what the provider gave, and a prefix that is gone is
//! said to be gone, or the home would go on with addresses that nobody answers (RFC 9096).

use crate::clients::{Chance, Clock, Identity};
use crate::leases6::{Leases, Offer};
use crate::packet6::{self, network};
use crate::{Ear, router_socket, socket6};
use dot1os_sdk::common::{Enabled, Network, Networks};
use dot1os_sdk::{Def, Gather, Hex, Link, Number, Object, Picture, Text, Values, object, random};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

/// No address is said to be good for longer than this, so that a mistake does not last (RFC 9096, 4).
pub const PREFERRED: u64 = 2700;
pub const VALID: u64 = 5400;
/// The first ones come soon after each other, and none sooner than this (RFC 4861, 10).
const FIRST: u32 = 3;
const FIRST_EVERY: Duration = Duration::from_secs(16);
const LEAST: Duration = Duration::from_secs(3);
/// More than this many are answered together.
const MOST_ASKING: usize = 16;

const EVERYBODY: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
const SERVERS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 1, 2);

object! {
    /// A network where the gateway says that it is a router for IPv6. It gets a part of the prefix that the
    /// provider gave.
    pub config struct Announced in "Device.RouterAdvertisement.InterfaceSetting.{i}." by Alias, Interface {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
        /// The longest and the shortest time between two of them, in seconds.
        MaxRtrAdvInterval: Number<4, 1800> = "600",
        MinRtrAdvInterval: Number<3, 1350> = "200",
    }
}
object! {
    /// A network where the gateway answers over DHCPv6: who asks for DNS servers, and if it should, who asks
    /// for an address or a prefix.
    pub config struct Served in "Device.DHCPv6.Server.Pool.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
        /// Addresses, besides those that computers make for themselves. Some computers ask for none.
        IANAEnable: bool = "false",
        /// A /64 for each router at home that has networks of its own (RFC 9818).
        IAPDEnable: bool = "true",
    }
}
object! {
    /// Somebody at home who has something of a pool.
    pub status struct Client in "Device.DHCPv6.Server.Pool.{i}.Client.{i}." by SourceAddress {
        SourceAddress: Option<Ipv6Addr>,
        Active: bool,
    }
}
object! {
    pub status struct ClientAddress in "Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Address.{i}." by IPAddress {
        IPAddress: Option<Ipv6Addr>,
    }
}
object! {
    pub status struct ClientPrefix in "Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Prefix.{i}." by Prefix {
        Prefix: Text<43>,
    }
}
object! {
    pub status struct RowState in "Device.RouterAdvertisement.InterfaceSetting.{i}." | "Device.DHCPv6.Server.Pool.{i}." {
        Status: Enabled,
    }
}
object! {
    pub view struct Prefix in "Device.IP.Interface.{i}.IPv6Prefix.{i}." {
        Prefix: Text<43>,
        PrefixStatus: Text<16>,
        Origin: Text<16>,
    }
}
object! {
    pub view struct PrefixTiming in "network.Interface.{i}.IPv6Prefix.{i}." {
        Prefix: Text<43>,
        Excluded: Text<43>,
        PreferredUntil: Option<u64>,
        ValidUntil: Option<u64>,
    }
}
object! {
    /// Standard default IPv6 route published by `network`.
    pub view struct Route6 in "Device.Routing.Router.1.IPv6Forwarding.{i}." {
        DestIPPrefix: Text<43>,
        NextHop: Option<Ipv6Addr>,
    }
}
object! {
    pub view struct Dhcp6Opt in "Device.DHCPv6.Client.{i}.ReceivedOption.{i}." {
        Tag: Number<0, 65535>,
        Value: Hex<255>,
    }
}

/// The parameters for IPv6 at home.
pub fn defs() -> Vec<Def> {
    let rows = [Announced::defs(), Served::defs(), RowState::defs()].concat();
    [rows, Client::defs(), ClientAddress::defs(), ClientPrefix::defs()].concat()
}

/// A prefix, and until when it is good, in seconds since the gateway started.
#[derive(Debug, Clone, PartialEq)]
pub struct Until {
    pub address: Ipv6Addr,
    pub length: u8,
    pub preferred: u64,
    pub valid: u64,
}

/// What a network is told.
#[derive(Debug, Clone, Default, PartialEq)]
struct News {
    mac: Option<[u8; 6]>,
    prefix: Option<Until>,
    /// Prefixes restored as deprecated after a restart (RFC 9096, 3.5).
    deprecated: Vec<Ipv6Addr>,
    /// All of what the provider gave, which is reached through the gateway.
    given: Vec<Until>,
    router: bool,
    dns: Vec<Ipv6Addr>,
    /// Whether there are addresses over DHCPv6, and whether there is more to ask for.
    addresses: bool,
    more: bool,
}

/// Says to one network what there is.
struct Announcer {
    news: News,
    every: (f64, f64),
    /// Prefixes that the network had, and how long it has to be told that they are gone.
    old: Vec<(Ipv6Addr, Instant)>,
    next: Instant,
    last: Option<Instant>,
    /// How many of the first ones are still to come.
    first: u32,
    /// Who asked, and when to answer.
    asked: Vec<(Ipv6Addr, Instant)>,
    chance: Chance,
}

impl Announcer {
    fn new(chance: u32, now: Instant) -> Announcer {
        Announcer {
            news: News::default(),
            every: (200.0, 600.0),
            old: Vec::new(),
            next: now,
            last: None,
            first: FIRST,
            asked: Vec::new(),
            chance: Chance::new(chance),
        }
    }

    /// Something may have changed. If so, everybody hears it at once, and more than once.
    fn follow(&mut self, news: News, now: Instant) {
        let is_new = |old: &Option<Until>, new: &Option<Until>| {
            old.as_ref().map(|old| old.address) != new.as_ref().map(|new| new.address)
        };
        let mut changed = is_new(&self.news.prefix, &news.prefix)
            || (self.news.router, self.news.addresses, self.news.more, &self.news.dns)
                != (news.router, news.addresses, news.more, &news.dns);
        if let Some(gone) = self.news.prefix.take().filter(|_| is_new(&self.news.prefix, &news.prefix)) {
            self.old.push((gone.address, now + Duration::from_secs(VALID)));
        }
        let current = news.prefix.as_ref().map(|prefix| prefix.address);
        for old in &news.deprecated {
            if Some(*old) != current && self.old.iter().all(|(have, _)| have != old) {
                self.old.push((*old, now + Duration::from_secs(VALID)));
                changed = true;
            }
        }
        self.news = news;
        self.old.retain(|(old, _)| Some(*old) != current);
        if changed {
            self.first = FIRST;
            self.soon(now);
        }
    }

    /// The next one for everybody comes as soon as it may.
    fn soon(&mut self, now: Instant) {
        self.next = self.next.min(self.last.map_or(now, |last| now.max(last + LEAST)));
    }

    fn due(&self) -> Instant {
        self.asked.iter().map(|(_, when)| *when).fold(self.next, Instant::min)
    }

    /// Somebody who has just come does not wait for the next one.
    fn asks(&mut self, from: Ipv6Addr, bytes: &[u8], now: Instant) {
        // A question that is cut short, or whose options have no length, is none (RFC 4861, 6.1.1).
        let mut rest = bytes.get(8..).unwrap_or(&[1]);
        let mut says_address = false;
        while let [kind, length, ..] = rest {
            if *length == 0 || rest.len() < 8 * usize::from(*length) {
                return;
            }
            says_address |= *kind == 1;
            rest = &rest[8 * usize::from(*length)..];
        }
        if bytes.first() != Some(&133) || bytes.get(1) != Some(&0) || !rest.is_empty() {
            return;
        }
        let after = Duration::from_secs_f64(0.5 * self.chance.part());
        if from.is_unspecified() {
            if !says_address {
                self.soon(now + after);
            }
        } else if self.asked.iter().any(|(other, _)| *other == from) {
        } else if self.asked.len() < MOST_ASKING {
            self.asked.push((from, now + after));
        } else {
            self.asked.clear();
            self.soon(now + after);
        }
    }

    /// Whom to tell now.
    fn time(&mut self, now: Instant) -> Vec<Ipv6Addr> {
        self.old.retain(|(_, until)| *until > now);
        let mut to = Vec::new();
        if self.next <= now {
            to.push(EVERYBODY);
            // That is an answer to all who asked.
            self.asked.clear();
            self.last = Some(now);
            let (least, most) = self.every;
            let mut wait = Duration::from_secs_f64(least + (most - least) * self.chance.part());
            if self.first > 1 {
                self.first -= 1;
                wait = wait.min(FIRST_EVERY);
            }
            self.next = now + wait;
        }
        self.asked.retain(|(who, when)| {
            let waits = *when > now;
            if !waits {
                to.push(*who);
            }
            waits
        });
        to
    }

    /// The message (RFC 4861, 4.2). `seconds` is how long the gateway has been on.
    fn write(&self, seconds: u64) -> Vec<u8> {
        let left = |until: u64, most: u64| until.saturating_sub(seconds).min(most) as u32;
        let news = &self.news;
        let good = news.prefix.as_ref().filter(|prefix| prefix.valid > seconds);
        // Without a prefix or a way out nobody should send to us (RFC 7084, G-4 and L-4).
        let router = if news.router && good.is_some() { PREFERRED as u16 } else { 0 };
        let more = if news.more { 0x40 } else { 0 } | if news.addresses { 0x80 } else { 0 };
        let mut out = vec![134, 0, 0, 0, 64, more];
        out.extend(router.to_be_bytes());
        out.extend([0; 8]);
        if let Some(mac) = news.mac {
            out.extend([1, 1]);
            out.extend(mac);
        }
        let mut prefix = |address: Ipv6Addr, preferred: u32, valid: u32| {
            // It is on the link, and for making addresses of.
            out.extend([3, 4, 64, 0xc0]);
            out.extend(valid.to_be_bytes());
            out.extend(preferred.to_be_bytes());
            out.extend([0; 4]);
            out.extend(address.octets());
        };
        if let Some(good) = good {
            prefix(good.address, left(good.preferred, PREFERRED), left(good.valid, VALID));
        }
        for (old, _) in &self.old {
            prefix(*old, 0, 0);
        }
        // Also for whoever has another router for the rest of the world (RFC 4191).
        for given in news.given.iter().filter(|given| given.valid > seconds && given.length <= 64) {
            out.extend([24, 2, given.length, 0]);
            out.extend(left(given.valid, VALID).to_be_bytes());
            out.extend(&given.address.octets()[..8]);
        }
        if let Some(good) = good.filter(|_| !news.dns.is_empty()) {
            out.extend([25, 1 + 2 * news.dns.len() as u8, 0, 0]);
            out.extend(left(good.valid, VALID).to_be_bytes());
            out.extend(news.dns.iter().flat_map(Ipv6Addr::octets));
        }
        out
    }
}

/// A message from home: on which row, from whom, and what.
#[derive(PartialEq)]
pub struct Heard {
    row: String,
    from: SocketAddr,
    bytes: Vec<u8>,
}

struct Announcing {
    ear: Ear,
    announcer: Announcer,
}

pub struct Home {
    clock: Clock,
    since: Instant,
    announcing: BTreeMap<String, Announcing>,
    serving: BTreeMap<String, Ear>,
    state: BTreeMap<String, Enabled>,
    identity: Identity,
    offers: BTreeMap<String, Offer>,
    leases: Leases,
    /// The leases as they are in the file.
    written: String,
    learned_dns: Vec<Ipv6Addr>,
    home_prefixes: Vec<(Ipv6Addr, u8)>,
}

/// In memory. It is there as long as the gateway is on.
const LEASES: &str = "/run/managers/dhcp-server/leases6";

impl Home {
    pub fn new() -> Home {
        Home {
            clock: Clock::read(),
            since: Instant::now(),
            announcing: BTreeMap::new(),
            serving: BTreeMap::new(),
            state: BTreeMap::new(),
            identity: Identity::new(Instant::now()),
            offers: BTreeMap::new(),
            leases: Leases::read(&std::fs::read_to_string(LEASES).unwrap_or_default()),
            written: String::new(),
            learned_dns: Vec::new(),
            home_prefixes: Vec::new(),
        }
    }

    pub fn due(&self) -> Option<Instant> {
        self.announcing.values().map(|one| one.announcer.due()).min()
    }

    pub fn v6_ports(&self) -> BTreeSet<String> {
        self.serving
            .values()
            .map(|e| e.port.clone())
            .chain(self.announcing.values().map(|a| a.ear.port.clone()))
            .collect()
    }

    pub fn learned_dns(&self) -> &[Ipv6Addr] {
        &self.learned_dns
    }

    pub fn home_prefixes(&self) -> &[(Ipv6Addr, u8)] {
        &self.home_prefixes
    }

    /// Makes everything as the rows say.
    pub fn follow(
        &mut self,
        values: &Values,
        dns_relay: bool,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
    ) {
        let dns_lists: Vec<Vec<Ipv6Addr>> = Dhcp6Opt::all(values)
            .into_iter()
            .filter(|(_, opt)| opt.Tag.0 == 23)
            .map(|(_, opt)| opt.Value.0.as_chunks::<16>().0.iter().map(|&octets| Ipv6Addr::from(octets)).collect())
            .collect();
        self.learned_dns = dns_lists.iter().flatten().copied().collect();
        let upstream_dns = dns_lists.into_iter().find(|dns| !dns.is_empty()).unwrap_or_default();
        let home_dns = |own: Option<&Until>| {
            if dns_relay && let Some(prefix) = own {
                vec![Ipv6Addr::from(u128::from(prefix.address) | 1)]
            } else {
                upstream_dns.clone()
            }
        };
        self.state.clear();
        let hear = |row: &String| {
            let (row, tell) = (row.clone(), tell.clone());
            move |bytes, from| tell(Heard { row: row.clone(), from, bytes })
        };
        let port = |interface: &Link<Networks>| {
            let network = interface.0.as_deref().map(|network| Network::read(values, network))?;
            (&*network.Status == "Up" && !network.Name.is_empty()).then_some(network.Name.0)
        };

        let timings = PrefixTiming::all(values);
        let prefixes = Prefix::all(values).into_iter().filter_map(|(row, prefix)| {
            let (address, length) = prefix.Prefix.split_once('/')?;
            let (address, length) = (address.parse().ok()?, length.parse().ok()?);
            let iface_num = row.strip_prefix("Device.IP.Interface.")?.split('.').next()?;
            let net_prefix = format!("network.Interface.{iface_num}.IPv6Prefix.");
            let timing = timings
                .iter()
                .find(|(trow, t)| trow.starts_with(&net_prefix) && t.Prefix == prefix.Prefix)
                .map(|(_, t)| t)?;
            let until = Until { address, length, preferred: timing.PreferredUntil?, valid: timing.ValidUntil? };
            Some((row, prefix.Origin.0, prefix.PrefixStatus.0, until, timing.Excluded.0.clone()))
        });
        let prefixes = prefixes.collect::<Vec<_>>();
        let of = |origin: &str, above: &str| {
            let found = prefixes.iter().filter(move |(row, from, state, ..)| {
                from == origin && state != "Deprecated" && row.starts_with(above)
            });
            found.map(|(_, _, _, until, _)| until.clone()).collect::<Vec<_>>()
        };
        let deprecated_of = |above: &str| {
            prefixes
                .iter()
                .filter(move |(row, from, state, ..)| {
                    from == "Child" && state == "Deprecated" && row.starts_with(above)
                })
                .map(|(_, _, _, until, _)| until.address)
                .collect::<Vec<_>>()
        };
        self.home_prefixes = of("Child", "").into_iter().map(|u| (u.address, u.length)).collect();

        self.offers.clear();
        let mut serving = BTreeMap::new();
        for (row, served) in Served::all(values) {
            let own = of("Child", served.Interface.0.as_deref().unwrap_or("-")).pop();
            // The prefix that this network has its part of.
            let given = own.as_ref().and_then(|own| {
                let around = |given: &Until| network(own.address, given.length) == given.address;
                of("PrefixDelegation", "").into_iter().find(around)
            });
            let kept = prefixes.iter().filter_map(|(.., kept)| kept.split_once('/')?.0.parse().ok());
            let taken = of("Child", "").into_iter().map(|child| child.address);
            let taken = taken.chain(kept.map(|kept| network(kept, 64))).gather::<BTreeSet<_>>();
            let dns_for = home_dns(own.as_ref());
            let offer = Offer {
                own,
                addresses: served.IANAEnable,
                given: given.filter(|_| served.IAPDEnable),
                taken,
                dns: dns_for,
            };
            self.offers.insert(row.clone(), offer);
            let port = port(&served.Interface).filter(|_| served.Enable);
            if let Some(port) = &port {
                let kept = self.serving.remove(&row).filter(|ear| ear.port == *port);
                let open = || Ear::on(port, socket6(port, 547, Some(SERVERS))?, hear(&row));
                match kept.map_or_else(open, Ok) {
                    Ok(ear) => drop(serving.insert(row.clone(), ear)),
                    Err(error) => eprintln!("dhcp-server: {port}: {error}"),
                }
            }
            self.state.insert(row.clone(), Enabled::of(served.Enable, serving.contains_key(&row)));
        }
        self.serving = serving;

        let router = Route6::all(values).iter().any(|(_, r)| &*r.DestIPPrefix == "::/0" && r.NextHop.is_some());
        let now = Instant::now();
        let mut announcing = BTreeMap::new();
        for (row, asked) in Announced::all(values) {
            let network = asked.Interface.0.clone().unwrap_or_default();
            if let Some(port) = port(&asked.Interface).filter(|_| asked.Enable) {
                let kept = self.announcing.remove(&row).filter(|one| one.ear.port == port);
                let open = || {
                    let ear = Ear::on(&port, router_socket(&port)?, hear(&row))?;
                    Ok::<_, io::Error>(Announcing { ear, announcer: Announcer::new(random()?, now) })
                };
                match kept.map_or_else(open, Ok) {
                    Ok(mut one) => {
                        let most = asked.MaxRtrAdvInterval.0 as f64;
                        // Not more than three quarters of the longest (RFC 4861, 6.2.1).
                        one.announcer.every = ((asked.MinRtrAdvInterval.0 as f64).min(0.75 * most), most);
                        let more = Served::all(values)
                            .iter()
                            .any(|(row, served)| served.Interface == asked.Interface && self.serving.contains_key(row));
                        let address = std::fs::read_to_string(format!("/sys/class/net/{port}/address"));
                        let prefix = of("Child", &network).pop();
                        let dns_for = home_dns(prefix.as_ref());
                        let news = News {
                            mac: dot1os_sdk::Mac::parse(&address.unwrap_or_default()).map(|mac| mac.0),
                            prefix,
                            deprecated: deprecated_of(&network),
                            given: of("PrefixDelegation", ""),
                            router,
                            dns: dns_for,
                            addresses: Served::all(values).iter().any(|(_, served)| {
                                served.Enable && served.IANAEnable && served.Interface == asked.Interface
                            }),
                            more,
                        };
                        one.announcer.follow(news, now);
                        announcing.insert(row.clone(), one);
                    }
                    Err(error) => eprintln!("dhcp-server: {port}: {error}"),
                }
            }
            self.state.insert(row.clone(), Enabled::of(asked.Enable, announcing.contains_key(&row)));
        }
        // The rest is over, and says so while it can (RFC 4861, 6.2.5).
        for one in std::mem::replace(&mut self.announcing, announcing).values_mut() {
            one.announcer.follow(News { mac: one.announcer.news.mac, ..News::default() }, now);
            one.send(EVERYBODY, &self.clock, now);
        }
    }

    pub fn heard(&mut self, heard: Heard, values: &Values) {
        let Heard { row, from, bytes } = heard;
        if let (Some(one), SocketAddr::V6(from)) = (self.announcing.get_mut(&row), from) {
            one.announcer.asks(*from.ip(), &bytes, Instant::now());
        } else if let (Some(ear), SocketAddr::V6(mut to)) = (self.serving.get(&row), from)
            && let Some(mac) = self.identity.get(values, Instant::now())
            && let name = [&[0, 3, 0, 1][..], &mac].concat()
            && let Some(question) = packet6::read_question(&bytes)
            && let Some(offer) = self.offers.get(&row)
            && let now = self.clock.seconds(Instant::now())
            && let Some(answer) = self.leases.answer(&row, offer, &name, &question, *to.ip(), now)
        {
            // Always to this port, wherever the question came from (RFC 9915, 7.2).
            to.set_port(546);
            if let Err(error) = ear.socket.send_to(&answer, to) {
                eprintln!("dhcp-server: {}: cannot send: {error}", ear.port);
            }
        }
    }

    pub fn time(&mut self, now: Instant) {
        // At first it is not known yet what there is to give.
        if self.offers.values().any(|offer| offer.own.is_some())
            || self.clock.seconds(now) > self.clock.seconds(self.since) + 60
        {
            self.leases.tidy(&self.offers, self.clock.seconds(now));
        }
        let text = self.leases.write();
        if text != self.written {
            let new = format!("{LEASES}.new");
            if let Err(error) = std::fs::write(&new, &text).and_then(|()| std::fs::rename(&new, LEASES)) {
                eprintln!("dhcp-server: {LEASES}: {error}");
            }
            self.written = text;
        }
        for one in self.announcing.values_mut() {
            for to in one.announcer.time(now) {
                one.send(to, &self.clock, now);
            }
        }
    }

    pub fn say(&self, said: &mut Picture) {
        self.state.iter().for_each(|(row, state)| said.say(row, &RowState { Status: *state }));
        for one in &self.leases.all {
            let row = format!("{}Client.{}.", one.pool, one.client_row);
            said.say(&row, &Client { SourceAddress: Some(one.from), Active: true });
            if one.is_prefix {
                let prefix = format!("{}/64", one.address).into();
                said.say(&format!("{row}IPv6Prefix.{}.", one.row), &ClientPrefix { Prefix: prefix });
            } else {
                said.say(&format!("{row}IPv6Address.{}.", one.row), &ClientAddress { IPAddress: Some(one.address) });
            }
        }
    }
}

impl Announcing {
    fn send(&self, to: Ipv6Addr, clock: &Clock, now: Instant) {
        let message = self.announcer.write(clock.seconds(now));
        if let Err(error) = self.ear.socket.send_to(&message, (to, 0))
            // The port has no address for a second after it came up. The next one is not far.
            && error.kind() != io::ErrorKind::AddrNotAvailable
        {
            eprintln!("dhcp-server: {}: cannot send: {error}", self.ear.port);
        }
    }
}

#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    let mut announcer = Announcer::new(1, Instant::now());
    announcer.asks("fe80::1".parse().unwrap(), bytes, Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn until(text: &str, preferred: u64, valid: u64) -> Until {
        let (address, length) = text.split_once('/').unwrap();
        Until { address: address.parse().unwrap(), length: length.parse().unwrap(), preferred, valid }
    }

    fn news(prefix: &str) -> News {
        News {
            mac: Some([2, 0xd1, 5, 0, 0, 1]),
            prefix: Some(until(prefix, 10_000, 20_000)),
            deprecated: Vec::new(),
            given: vec![until("2001:db8:1::/56", 10_000, 20_000)],
            router: true,
            addresses: false,
            dns: vec!["2001:db8::53".parse().unwrap()],
            more: true,
        }
    }

    /// The options of a message: the kind, and what is in it.
    fn options(message: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut rest = &message[16..];
        let mut all = Vec::new();
        while !rest.is_empty() {
            let length = 8 * usize::from(rest[1]);
            all.push((rest[0], rest[2..length].to_vec()));
            rest = &rest[length..];
        }
        all
    }

    /// The prefixes in a message, with how long each is valid and preferred.
    fn prefixes(message: &[u8]) -> Vec<(String, u32, u32)> {
        let number = |bytes: &[u8]| u32::from_be_bytes(bytes.try_into().unwrap());
        let one = |(_, data): (u8, Vec<u8>)| {
            assert_eq!(data[..2], [64, 0xc0]);
            let address = Ipv6Addr::from(<[u8; 16]>::try_from(&data[14..30]).unwrap());
            (address.to_string(), number(&data[2..6]), number(&data[6..10]))
        };
        options(message).into_iter().filter(|(kind, _)| *kind == 3).map(one).collect()
    }

    const NEW: &str = "2001:db8:1:3::/64";

    #[test]
    fn it_never_promises_more_than_the_provider_did() {
        let now = Instant::now();
        let mut announcer = Announcer::new(5, now);
        announcer.follow(news(NEW), now);
        let message = announcer.write(100);
        assert_eq!((message[0], message[5], &message[6..8]), (134, 0x40, &2700u16.to_be_bytes()[..]));
        assert_eq!(options(&message).iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [1, 3, 24, 25]);
        // RFC 9096, 3.4: not longer than 90 and 45 minutes, and less when less is left.
        for (at, valid, preferred) in [(100, 5400, 2700), (9000, 5400, 1000), (10_500, 5400, 0), (19_000, 1000, 0)] {
            assert_eq!(prefixes(&announcer.write(at)), [("2001:db8:1:3::".to_string(), valid, preferred)]);
        }
        let over = announcer.write(20_000);
        assert_eq!((&over[6..8], options(&over).len()), (&[0, 0][..], 1), "nobody should send to us any more");
        // RFC 7084, G-5: the way out is gone, and the addresses are not.
        announcer.follow(News { router: false, ..news(NEW) }, now);
        assert_eq!((&announcer.write(100)[6..8], prefixes(&announcer.write(100)).len()), (&[0, 0][..], 1));
    }

    /// RFC 9096, 3.5. A home that is not told goes on with addresses that nobody answers.
    #[test]
    fn a_prefix_that_is_gone_is_said_to_be_gone() {
        let start = Instant::now();
        let mut announcer = Announcer::new(5, start);
        announcer.follow(news(NEW), start);
        assert_eq!(announcer.time(start), [EVERYBODY]);
        let now = start + Duration::from_secs(1000);
        while announcer.due() < now {
            announcer.time(announcer.due());
        }
        announcer.follow(news("2001:db8:2:3::/64"), now);
        assert!(announcer.due() <= now + LEAST, "at once");
        let both = [("2001:db8:2:3::".to_string(), 5400, 2700), ("2001:db8:1:3::".into(), 0, 0)];
        assert_eq!(prefixes(&announcer.write(1000)), both);
        // Three times soon, because one can get lost, and then for as long as anybody could still use it.
        let first = [0, 1, 2].map(|_| {
            let due = announcer.due();
            announcer.time(due);
            due
        });
        assert!(first[2] <= now + LEAST + 2 * FIRST_EVERY);
        announcer.time(now + Duration::from_secs(VALID - 1));
        assert_eq!(prefixes(&announcer.write(6000)).len(), 2);
        announcer.time(now + Duration::from_secs(VALID));
        assert_eq!(prefixes(&announcer.write(6000)).len(), 1);
        // It can come back, and is not gone then.
        announcer.follow(news(NEW), now);
        announcer.follow(news("2001:db8:2:3::/64"), now);
        assert_eq!(prefixes(&announcer.write(1000)), both);
    }

    #[test]
    fn it_is_said_now_and_then_and_to_whoever_asks() {
        let start = Instant::now();
        let mut announcer = Announcer::new(5, start);
        announcer.follow(news(NEW), start);
        let mut waits = Vec::new();
        for _ in 0..9 {
            let due = announcer.due();
            assert_eq!(announcer.time(due), [EVERYBODY]);
            waits.push((announcer.due() - due).as_secs());
        }
        assert_eq!(waits[..2], [16, 16]);
        assert!(waits[2..].iter().all(|wait| (200..=600).contains(wait)) && waits[3] != waits[4], "{waits:?}");

        let now = announcer.last.unwrap() + Duration::from_secs(20);
        let phone: Ipv6Addr = "fe80::7".parse().unwrap();
        let question = [133, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 0, 0, 0, 0, 7];
        for bad in [&question[..7], &question[..12], &[133, 1, 0, 0, 0, 0, 0, 0], &[133, 0, 0, 0, 0, 0, 0, 0, 1, 0]] {
            announcer.asks(phone, bad, now);
            assert!(announcer.asked.is_empty());
        }
        announcer.asks(phone, &question, now);
        announcer.asks(phone, &question, now);
        assert!(announcer.due() <= now + Duration::from_millis(500));
        assert_eq!(announcer.time(announcer.due()), [phone], "once, and only it");
        // A whole house comes back at once: they are told together.
        for number in 0..=MOST_ASKING as u16 {
            announcer.asks(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, number + 1), &question, now);
        }
        assert_eq!(announcer.time(announcer.due()), [EVERYBODY]);
    }

    #[test]
    fn advertises_gateway_dns_when_relay_is_on() {
        let mut values = Values::new();
        values.insert("Device.DHCPv6.Client.1.ReceivedOption.1.Tag".into(), "23".into());
        values
            .insert("Device.DHCPv6.Client.1.ReceivedOption.1.Value".into(), "20010db8008000000000000000000080".into());
        values.insert("Device.IP.Interface.3.Status".into(), "Up".into());
        values.insert("Device.IP.Interface.3.Name".into(), "lo".into());
        values.insert("Device.IP.Interface.3.IPv6Prefix.1.Prefix".into(), "2001:db8:1:3::/64".into());
        values.insert("Device.IP.Interface.3.IPv6Prefix.1.Origin".into(), "Child".into());
        values.insert("network.Interface.3.IPv6Prefix.1.Prefix".into(), "2001:db8:1:3::/64".into());
        values.insert("network.Interface.3.IPv6Prefix.1.PreferredUntil".into(), "1000".into());
        values.insert("network.Interface.3.IPv6Prefix.1.ValidUntil".into(), "2000".into());
        values.insert("Device.DHCPv6.Server.Pool.1.Enable".into(), "false".into());
        values.insert("Device.DHCPv6.Server.Pool.1.Interface".into(), "Device.IP.Interface.3".into());
        let mut home = Home::new();
        home.follow(&values, true, &|_| true);
        assert_eq!(home.offers["Device.DHCPv6.Server.Pool.1."].dns, ["2001:db8:1:3::1".parse::<Ipv6Addr>().unwrap()]);
        home.follow(&values, false, &|_| true);
        assert_eq!(home.offers["Device.DHCPv6.Server.Pool.1."].dns, ["2001:db8:80::80".parse::<Ipv6Addr>().unwrap()]);
    }

    #[test]
    fn fresh_announcer_deprecates_restored_old_prefixes_immediately() {
        let now = Instant::now();
        let mut one = Announcer::new(1, now);
        one.follow(News { deprecated: vec!["2001:db8:1:2::".parse().unwrap()], ..news("2001:db8:2:2::/64") }, now);
        assert!(one.due() <= now, "must announce immediately after reboot with deprecated prefix");
        let both = [("2001:db8:2:2::".to_string(), 5400, 2700), ("2001:db8:1:2::".into(), 0, 0)];
        assert_eq!(prefixes(&one.write(1000)), both);

        let mut two = Announcer::new(2, now);
        two.follow(News { deprecated: vec!["2001:db8:1:3::".parse().unwrap()], ..news("2001:db8:2:3::/64") }, now);
        let both2 = [("2001:db8:2:3::".to_string(), 5400, 2700), ("2001:db8:1:3::".into(), 0, 0)];
        assert_eq!(prefixes(&two.write(1000)), both2);
    }
}
