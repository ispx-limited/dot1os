//! The DHCPv6 client (RFC 9915): an address for the gateway, and a prefix that the networks at
//! home get theirs from. As in `client`, it works out what to do and touches nothing.

use crate::clients::{Chance, Clock, Out, Talker};
use crate::packet6::{
    ADVERTISE, Answer, Group, INFORMATION, Lease, Message, REBIND, RELEASE, RENEW, REPLY, REQUEST, SOLICIT, Status,
    read,
};
use dot1os_sdk::common::Networks;
use dot1os_sdk::{
    Def, FaultLog, FaultRecord, Hex, Link, List, Number, Object, Picture, Severity, Text, Values, choice, object,
};
use std::net::{Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

/// Every server and relay on the link.
const SERVERS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 1, 2);
const HOUR: u32 = 3600;
/// Nobody is asked more often than this for what they just gave (RFC 9915, 14.2).
const LEAST: u32 = 10;

choice!(
    /// As TR-181 has them.
    Progress { Init, Soliciting, Requesting, Confirming, Bound, Renewing, Rebinding }
);
object! {
    pub config struct Asked in "Device.DHCPv6.Client.{i}." by Alias, Interface {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
        /// An address for the gateway itself.
        RequestAddresses: bool = "true",
        /// A prefix for the networks at home.
        RequestPrefixes: bool = "true",
        RapidCommit: bool = "false",
    }
}
object! {
    /// An option that the provider wants to be sent.
    pub config struct Sent in "Device.DHCPv6.Client.{i}.SentOption.{i}." by Alias, Tag {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Tag: Number<0, 65535> = "16",
        Value: Hex<255> = "",
    }
}
object! {
    /// What the provider gave (RFC 8415). Raw leases for `network` are published on `dhcp.Client6.{i}.`.
    pub status struct Got in "Device.DHCPv6.Client.{i}." {
        DHCPStatus: Progress,
        DUID: Hex<130>,
        LastError as "X_ISPX-CO_LastError": Text<64>,
        TimeoutCount as "X_ISPX-CO_TimeoutCount": u32,
        PrefixChangeCount as "X_ISPX-CO_PrefixChangeCount": u32,
    }
}
object! {
    /// Standard received DHCPv6 option values (`Tag` 23 DNS, 56 NTP).
    pub status struct ReceivedOption in "Device.DHCPv6.Client.{i}.ReceivedOption.{i}." by Tag {
        Tag: Number<0, 65535>,
        Value: Hex<255>,
    }
}
object! {
    /// Standard DHCPv6 client packet counters.
    pub status struct Client6Stats in "Device.DHCPv6.Client.{i}.Stats." {
        Solicit: u64,
        Advertise: u64,
        Request: u64,
        Confirm: u64,
        Renew: u64,
        Rebind: u64,
        Reply: u64,
        Release: u64,
        DiscardedPackets: u64,
        TransmitFailure: u64,
    }
}
object! {
    /// Internal lease handoff read by `network` (not exposed over USP `Device.`).
    pub status struct InternalLeases in "dhcp.Client6.{i}." {
        Leases: List<Text<160>, 8>,
    }
}

/// The parameters of this client.
pub fn defs() -> Vec<Def> {
    let mut defs = [
        Asked::defs(),
        Sent::defs(),
        Got::defs(),
        ReceivedOption::defs(),
        Client6Stats::defs(),
        InternalLeases::defs(),
    ]
    .concat();
    defs.extend(dot1os_sdk::fault_defs(
        "Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.",
        "Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault!",
    ));
    defs
}

/// A lease and when it ends.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    lease: Lease,
    preferred: Instant,
    valid: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Idle,
    /// Looking for servers.
    Soliciting,
    /// Asking the one that was chosen.
    Requesting,
    Bound,
    Renewing,
    Rebinding,
    /// Asking whether what we have is still good, because the cable was pulled.
    Checking,
    /// Asking for DNS servers and nothing else, and having them.
    Informing,
    Informed,
}

/// How often something is said, and for how long (RFC 9915, 15).
#[derive(Debug, Clone)]
struct Exchange {
    kind: u8,
    id: u32,
    first: f64,
    longest: f64,
    most: Option<u32>,
    until: Option<Instant>,
    began: Instant,
    tries: u32,
    wait: f64,
}

pub struct Client {
    pub asked: Asked,
    pub more: Vec<(u16, Vec<u8>)>,
    pub name: Vec<u8>,
    /// The number of the row, which names what this client has. It stays the same over restarts and
    /// sessions, so that a provider gives the same prefix (RFC 9096, 3.2).
    pub number: u32,
    state: State,
    exchange: Option<Exchange>,
    due: Option<Instant>,
    /// The best offer so far.
    offer: Option<Answer>,
    server: Vec<u8>,
    held: Vec<Held>,
    dns: Vec<Ipv6Addr>,
    ntp: Vec<String>,
    /// When to ask the server for more time, and when to ask any.
    renew: Instant,
    rebind: Instant,
    longest_solicit: u32,
    longest_information: u32,
    /// What went wrong in a row, so that a server that gives nothing is not asked in a storm.
    failures: u32,
    chance: Chance,
    clock: Clock,
    faults: FaultLog,
    last_error: String,
    timeout_count: u32,
    stats: Client6Stats,
    prefix_change_count: u32,
    last_prefixes: Vec<(Ipv6Addr, u8)>,
}

impl Client {
    pub fn new(number: u32, chance: u32, clock: Clock) -> Client {
        let now = Instant::now();
        Client {
            asked: Asked::default(),
            more: Vec::new(),
            name: Vec::new(),
            number,
            state: State::Idle,
            exchange: None,
            due: None,
            offer: None,
            server: Vec::new(),
            held: Vec::new(),
            dns: Vec::new(),
            ntp: Vec::new(),
            renew: now,
            rebind: now,
            longest_solicit: HOUR,
            longest_information: HOUR,
            failures: 0,
            chance: Chance::new(chance),
            clock,
            faults: FaultLog::default(),
            last_error: String::new(),
            timeout_count: 0,
            stats: Client6Stats::default(),
            prefix_change_count: 0,
            last_prefixes: Vec::new(),
        }
    }

    /// Begins to say something. `after` is how long to wait before the first time.
    fn begin(&mut self, state: State, now: Instant, after: Duration) -> Out {
        let (kind, first, longest, most, until) = match state {
            State::Soliciting => (SOLICIT, 1.0, f64::from(self.longest_solicit), None, None),
            State::Requesting => (REQUEST, 1.0, 30.0, Some(10), None),
            State::Renewing => (RENEW, 10.0, 600.0, None, Some(self.rebind)),
            State::Rebinding => (REBIND, 10.0, 600.0, None, self.held.iter().map(|held| held.valid).max()),
            State::Checking => (REBIND, 1.0, 4.0, None, Some(now + Duration::from_secs(10))),
            State::Informing => (INFORMATION, 1.0, f64::from(self.longest_information), None, None),
            State::Idle | State::Bound | State::Informed => {
                (self.state, self.exchange) = (state, None);
                return None;
            }
        };
        self.state = state;
        if state == State::Soliciting {
            self.offer = None;
        }
        let id = self.chance.number() & 0xff_ffff;
        self.exchange =
            Some(Exchange { kind, id, first, longest, most, until, began: now + after, tries: 0, wait: 0.0 });
        self.due = Some(now + after);
        if after.is_zero() { self.speak(now) } else { None }
    }

    /// Looks for servers. The first time after a random moment, and later after one that failed
    /// more slowly.
    fn solicit(&mut self, now: Instant) -> Out {
        let slower = if self.failures == 0 { 0.0 } else { f64::from(1u32 << self.failures.min(8)) };
        let after = slower + self.chance.part();
        if !self.asked.RequestAddresses && !self.asked.RequestPrefixes {
            return self.begin(State::Informing, now, Duration::from_secs_f64(after));
        }
        self.begin(State::Soliciting, now, Duration::from_secs_f64(after))
    }

    /// What to ask for, with what we have of it.
    fn groups(&self, now: Instant) -> Vec<Group> {
        let have = |prefixes: bool| self.held.iter().filter(move |held| held.lease.prefix.is_some() == prefixes);
        let one = |prefixes: bool| {
            let mut leases = match (&self.offer, self.state) {
                // What the server offered.
                (Some(offer), State::Requesting) => {
                    let groups = offer.groups.iter().filter(|group| group.prefixes == prefixes);
                    groups.flat_map(|group| group.leases.clone()).collect::<Vec<_>>()
                }
                _ => have(prefixes).filter(|held| held.valid > now).map(|held| held.lease.clone()).collect(),
            };
            let length = self
                .more
                .iter()
                .find(|(tag, _)| *tag == 26)
                .and_then(|(_, val)| {
                    if val.len() == 1 {
                        Some(val[0])
                    } else if val.len() >= 9 {
                        Some(val[8])
                    } else {
                        None
                    }
                })
                .unwrap_or(56);
            if prefixes && leases.is_empty() && length > 0 && self.state != State::Checking {
                let prefix = Some(length);
                leases.push(Lease { address: Ipv6Addr::UNSPECIFIED, prefix, excluded: None, preferred: 0, valid: 0 });
            }
            for lease in &mut leases {
                // The server decides about them (RFC 9915, 21.4).
                (lease.preferred, lease.valid) = (0, 0);
            }
            Group { prefixes, leases, ..Group::default() }
        };
        let wanted = [(false, self.asked.RequestAddresses), (true, self.asked.RequestPrefixes)];
        wanted.into_iter().filter(|(_, wanted)| *wanted).map(|(prefixes, _)| one(prefixes)).collect()
    }

    fn write(&self, exchange: &Exchange, groups: &[Group], now: Instant) -> Vec<u8> {
        let elapsed = now.saturating_duration_since(exchange.began).as_millis() / 10;
        let to_one = matches!(exchange.kind, REQUEST | RENEW | RELEASE);
        Message {
            kind: exchange.kind,
            id: exchange.id,
            client: &self.name,
            server: to_one.then_some(&self.server[..]),
            number: self.number,
            groups,
            elapsed: elapsed.min(0xffff) as u16,
            rapid: exchange.kind == SOLICIT && self.asked.RapidCommit,
            more: &self.more,
        }
        .write()
    }

    /// Says what this exchange has to say, for the first time or again.
    fn speak(&mut self, now: Instant) -> Out {
        let mut exchange = self.exchange.take()?;
        // One tenth more or less by chance. The first wait for offers is never shorter than it should be, so
        // that every server can answer (18.2.1).
        let mut chance = 0.2 * self.chance.part() - 0.1;
        if exchange.tries == 0 {
            chance = if exchange.kind == SOLICIT { chance.abs() + 0.001 } else { chance };
            exchange.wait = exchange.first * (1.0 + chance);
        } else {
            exchange.wait *= 2.0 + chance;
            if exchange.wait > exchange.longest {
                exchange.wait = exchange.longest * (1.0 + chance);
            }
        }
        exchange.tries += 1;
        match exchange.kind {
            SOLICIT => self.stats.Solicit = self.stats.Solicit.saturating_add(1),
            REQUEST => self.stats.Request = self.stats.Request.saturating_add(1),
            RENEW => self.stats.Renew = self.stats.Renew.saturating_add(1),
            REBIND => self.stats.Rebind = self.stats.Rebind.saturating_add(1),
            _ if self.state == State::Checking => self.stats.Confirm = self.stats.Confirm.saturating_add(1),
            _ => {}
        }
        let next = now + Duration::from_secs_f64(exchange.wait);
        self.due = Some(exchange.until.map_or(next, |until| until.min(next)));
        let groups = if exchange.kind == INFORMATION { Vec::new() } else { self.groups(now) };
        let packet = self.write(&exchange, &groups, now);
        self.exchange = Some(exchange);
        Some((packet, SocketAddr::from((SERVERS, 547))))
    }

    /// Has what the server gave. The rest of what we had stays as it was.
    fn take(&mut self, answer: &Answer, now: Instant) {
        let until = |seconds: u32| now + Duration::from_secs(seconds.into());
        for lease in answer.groups.iter().flat_map(|group| &group.leases) {
            self.held.retain(|held| (held.lease.address, held.lease.prefix) != (lease.address, lease.prefix));
            // One without time is taken back.
            if lease.valid > 0 {
                let (preferred, valid) = (until(lease.preferred), until(lease.valid));
                self.held.push(Held { lease: lease.clone(), preferred, valid });
            } else if let Some(len) = lease.prefix {
                self.faults.record(Severity::Warning, "PrefixRevoked", &format!("{}/{len}", lease.address));
            }
        }
        self.held.sort_by_key(|held| (held.lease.prefix, held.lease.address));
        let current_prefixes: Vec<(Ipv6Addr, u8)> =
            self.held.iter().filter_map(|held| held.lease.prefix.map(|len| (held.lease.address, len))).collect();
        if !current_prefixes.is_empty() {
            if !self.last_prefixes.is_empty() && current_prefixes != self.last_prefixes {
                self.prefix_change_count = self.prefix_change_count.saturating_add(1);
                let (addr, len) = current_prefixes[0];
                self.faults.record(Severity::Info, "PrefixChanged", &format!("{addr}/{len}"));
            }
            self.last_prefixes = current_prefixes;
        }
        self.dns = answer.dns.clone();
        self.ntp = answer.ntp.clone();
        self.server = answer.server.clone();
        // The earliest of all, so that none is late (18.2.4). Without a word it is half of the time, and four
        // fifths (14.2).
        let groups = answer.groups.iter().filter(|group| !group.leases.is_empty());
        let mut times = (u32::MAX, u32::MAX);
        for group in groups {
            let useful = |lease: &&Lease| lease.valid > 0;
            let shortest = group.leases.iter().filter(useful).map(|lease| match lease.preferred {
                0 => lease.valid,
                preferred => preferred,
            });
            let Some(shortest) = shortest.min() else { continue };
            let part = |said: u32, part: f64| if said == 0 { (f64::from(shortest) * part) as u32 } else { said };
            let (renew, rebind) = (part(group.renew, 0.5), part(group.rebind, 0.8));
            times = (times.0.min(renew), times.1.min(rebind));
        }
        let renew = times.0.max(LEAST);
        (self.renew, self.rebind) = (until(renew), until(times.1.max(renew)));
    }

    fn bound(&mut self) -> Out {
        self.last_error.clear();
        (self.state, self.exchange, self.offer, self.failures) = (State::Bound, None, None, 0);
        self.due = Some(self.renew);
        None
    }

    /// What there was is over. A prefix that ended is one that the home may no longer use.
    fn expire(&mut self, now: Instant) {
        for held in self.held.iter().filter(|held| held.valid <= now) {
            if let Some(len) = held.lease.prefix {
                self.last_error = "PrefixExpired".into();
                self.faults.record(Severity::Error, "PrefixExpired", &format!("{}/{len}", held.lease.address));
            }
        }
        self.held.retain(|held| held.valid > now);
    }

    fn advertised(&mut self, answer: Answer, now: Instant) -> Out {
        let has = |answer: &Answer| answer.groups.iter().filter(|group| !group.leases.is_empty()).count();
        if has(&answer) == 0 {
            return None;
        }
        let is_better = |old: &Answer| (answer.preference, has(&answer)) > (old.preference, has(old));
        if self.offer.as_ref().is_none_or(is_better) {
            self.offer = Some(answer);
        }
        // Until the first wait is over there may be a better one, unless this one says that there is not.
        let first = self.exchange.as_ref().is_some_and(|exchange| exchange.tries == 1);
        let best = self.offer.as_ref()?;
        if first && best.preference < 255 {
            return None;
        }
        self.server = best.server.clone();
        self.begin(State::Requesting, now, Duration::ZERO)
    }

    fn replied(&mut self, answer: Answer, now: Instant) -> Out {
        if answer.status == Status::Failed {
            self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1);
            self.last_error = "ServerRefused".into();
            self.faults.record(Severity::Error, "ServerRefused", "DHCPv6 reply failed");
            // It is asked again as if it had said nothing.
            return None;
        }
        match self.state {
            State::Informing => {
                (self.dns, self.ntp) = (answer.dns, answer.ntp);
                self.begin(State::Informed, now, Duration::ZERO);
                // A day, and ten minutes at least (21.23).
                let seconds = answer.refresh.unwrap_or(86400).max(600);
                self.due = Some(now + Duration::from_secs(seconds.into()));
                None
            }
            State::Soliciting | State::Requesting => {
                let useful = answer.groups.iter().flat_map(|group| &group.leases).any(|lease| lease.valid > 0);
                if !useful || answer.status != Status::Success {
                    self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1);
                    self.last_error = "NoLease".into();
                    self.faults.record(Severity::Error, "NoLease", "no usable DHCPv6 lease");
                    self.failures += 1;
                    return self.solicit(now);
                }
                // What an earlier server gave ends with it.
                self.held.clear();
                self.take(&answer, now);
                self.bound()
            }
            State::Renewing | State::Rebinding | State::Checking => {
                if answer.status == Status::NotOnLink {
                    self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1);
                    self.last_error = "NotOnLink".into();
                    self.faults.record(Severity::Warning, "NotOnLink", "server reported NotOnLink");
                    self.held.clear();
                    return self.solicit(now);
                }
                let forgotten = answer.groups.iter().any(|group| group.status == Status::NoBinding);
                if forgotten {
                    self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1);
                    self.last_error = "NoBinding".into();
                    self.faults.record(Severity::Warning, "NoBinding", "server lost binding");
                }
                let group = |prefixes: bool| answer.groups.iter().find(|group| group.prefixes == prefixes);
                let all = self.held.iter().all(|held| group(held.lease.prefix.is_some()).is_some());
                let nothing = answer.groups.iter().all(|group| group.leases.is_empty());
                if nothing && !forgotten {
                    return None;
                }
                if !nothing {
                    self.take(&answer, now);
                }
                if forgotten {
                    // It takes them again when it is asked for them (18.2.10.1).
                    self.server = answer.server;
                    self.offer = None;
                    return self.begin(State::Requesting, now, Duration::ZERO);
                }
                if self.held.is_empty() {
                    return self.solicit(now);
                }
                // About some of it the server said nothing, so it is asked again at the usual time.
                if all { self.bound() } else { None }
            }
            State::Idle | State::Bound | State::Informed => None,
        }
    }

    /// Lets go of everything, because nobody wants it any more.
    fn release(&mut self, now: Instant) -> Out {
        let had = std::mem::take(&mut self.held).into_iter().map(|held| held.lease).collect::<Vec<_>>();
        let state = std::mem::replace(&mut self.state, State::Idle);
        self.due = None;
        if had.is_empty() || self.server.is_empty() || state == State::Idle {
            return None;
        }
        let group = |prefixes: bool| Group {
            prefixes,
            leases: had.iter().filter(|lease| lease.prefix.is_some() == prefixes).cloned().collect(),
            ..Group::default()
        };
        let groups = [group(false), group(true)].into_iter().filter(|group| !group.leases.is_empty());
        let id = self.chance.number() & 0xff_ffff;
        let exchange = Exchange {
            kind: RELEASE,
            id,
            first: 1.0,
            longest: 0.0,
            most: None,
            until: None,
            began: now,
            tries: 0,
            wait: 0.0,
        };
        self.stats.Release = self.stats.Release.saturating_add(1);
        Some((self.write(&exchange, &groups.collect::<Vec<_>>(), now), SocketAddr::from((SERVERS, 547))))
    }
}

impl Talker for Client {
    fn configure(&mut self, values: &Values, row: &str, identity: Option<[u8; 6]>) {
        self.asked = Asked::read(values, row);
        // The same name as in DHCP for IPv4 (RFC 4361): made of a hardware address (RFC 9915, 11.4).
        self.name = identity.map(|mac| [&[0, 3, 0, 1][..], &mac].concat()).unwrap_or_default();
        let sent = Sent::inside(values, row).into_iter().filter(|(_, sent)| sent.Enable);
        self.more = sent.map(|(_, sent)| (sent.Tag.0 as u16, sent.Value.0)).collect();
    }

    fn port(&mut self, up: Option<[u8; 6]>, now: Instant) -> Out {
        match (up.is_some() && !self.name.is_empty(), self.state) {
            (false, State::Idle) => None,
            (false, _) => {
                // What we have is ours until it ends. The home keeps its addresses while a cable is out.
                (self.state, self.exchange) = (State::Idle, None);
                self.due = self.held.iter().map(|held| held.valid).min();
                None
            }
            (true, State::Idle) => {
                self.expire(now);
                if self.held.is_empty() { self.solicit(now) } else { self.begin(State::Checking, now, Duration::ZERO) }
            }
            (true, _) => None,
        }
    }

    fn heard(&mut self, bytes: &[u8], now: Instant) -> Out {
        let exchange = self.exchange.as_ref().filter(|exchange| exchange.tries > 0)?;
        let kind = exchange.kind;
        let Some(answer) = read(bytes, exchange.id, &self.name, self.number) else {
            self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1);
            return None;
        };
        match answer.kind {
            ADVERTISE => self.stats.Advertise = self.stats.Advertise.saturating_add(1),
            REPLY => self.stats.Reply = self.stats.Reply.saturating_add(1),
            _ => {}
        }
        // Also of an answer that is of no other use (18.2.9).
        self.longest_solicit = answer.longest_solicit.unwrap_or(self.longest_solicit);
        self.longest_information = answer.longest_information.unwrap_or(self.longest_information);
        if let Some(exchange) = self.exchange.as_mut().filter(|exchange| exchange.kind == SOLICIT) {
            exchange.longest = f64::from(self.longest_solicit);
        }
        match (kind, answer.kind) {
            (SOLICIT, ADVERTISE) => self.advertised(answer, now),
            (SOLICIT, REPLY) if !answer.rapid || !self.asked.RapidCommit => None,
            (_, REPLY) => self.replied(answer, now),
            _ => None,
        }
    }

    fn time(&mut self, now: Instant) -> Out {
        self.expire(now);
        let over = self.exchange.as_ref().is_some_and(|exchange| {
            exchange.until.is_some_and(|until| now >= until) || exchange.most.is_some_and(|most| exchange.tries >= most)
        });
        match self.state {
            State::Idle => {
                self.due = self.held.iter().map(|held| held.valid).min();
                None
            }
            State::Soliciting if self.offer.is_some() => {
                self.server = self.offer.as_ref()?.server.clone();
                self.begin(State::Requesting, now, Duration::ZERO)
            }
            State::Soliciting if self.exchange.as_ref().is_some_and(|e| e.tries == 4) => {
                self.timeout_count = self.timeout_count.saturating_add(1);
                self.last_error = "SolicitTimeout".into();
                self.faults.record(Severity::Error, "SolicitTimeout", "no DHCPv6 advertise");
                self.speak(now)
            }
            State::Bound if now >= self.rebind => self.begin(State::Rebinding, now, Duration::ZERO),
            State::Bound => self.begin(State::Renewing, now, Duration::ZERO),
            State::Renewing if over => {
                self.timeout_count = self.timeout_count.saturating_add(1);
                self.last_error = "RenewTimeout".into();
                self.faults.record(Severity::Warning, "RenewTimeout", "DHCPv6 renew timed out");
                self.begin(State::Rebinding, now, Duration::ZERO)
            }
            State::Informed => self.begin(State::Informing, now, Duration::ZERO),
            State::Rebinding if over || self.held.is_empty() => {
                if over {
                    self.timeout_count = self.timeout_count.saturating_add(1);
                    self.last_error = "RebindTimeout".into();
                    self.faults.record(Severity::Error, "RebindTimeout", "DHCPv6 rebind timed out");
                }
                self.solicit(now)
            }
            // Nobody says that it is still good. It is kept, and a server is looked for all the same: a provider that
            // forgot us with the last session never answers for it.
            State::Checking if over => {
                self.timeout_count = self.timeout_count.saturating_add(1);
                self.last_error = "ConfirmTimeout".into();
                self.faults.record(Severity::Warning, "ConfirmTimeout", "DHCPv6 confirm timed out");
                self.solicit(now)
            }
            State::Requesting if over => {
                self.timeout_count = self.timeout_count.saturating_add(1);
                self.last_error = "RequestTimeout".into();
                self.faults.record(Severity::Error, "RequestTimeout", "DHCPv6 request timed out");
                self.failures += 1;
                self.solicit(now)
            }
            _ => self.speak(now),
        }
    }

    fn due(&self) -> Option<Instant> {
        // An address or a prefix can end while something else is going on.
        self.due.into_iter().chain(self.held.iter().map(|held| held.valid)).min()
    }

    fn give_back(&mut self, now: Instant) -> Out {
        self.release(now)
    }

    fn say(&self, row: &str, _: Instant, said: &mut Picture) {
        let shown = |held: &Held| {
            let length = held.lease.prefix.unwrap_or(128);
            let (preferred, valid) = (self.clock.seconds(held.preferred), self.clock.seconds(held.valid));
            let kept = held.lease.excluded.map(|(address, length)| format!(" {address}/{length}")).unwrap_or_default();
            format!("{}/{length} {preferred} {valid}{kept}", held.lease.address)
        };
        let progress = match self.state {
            State::Idle => Progress::Init,
            State::Soliciting | State::Informing => Progress::Soliciting,
            State::Requesting => Progress::Requesting,
            State::Checking => Progress::Confirming,
            State::Bound | State::Informed => Progress::Bound,
            State::Renewing => Progress::Renewing,
            State::Rebinding => Progress::Rebinding,
        };
        said.say(
            row,
            &Got {
                DHCPStatus: progress,
                DUID: Hex(self.name.clone()),
                LastError: self.last_error.as_str().into(),
                TimeoutCount: self.timeout_count,
                PrefixChangeCount: self.prefix_change_count,
            },
        );
        said.say(&format!("{row}Stats."), &self.stats);
        said.say(
            &format!("dhcp.Client6.{}.", self.number),
            &InternalLeases { Leases: self.held.iter().map(shown).collect() },
        );
        if !self.dns.is_empty() {
            let bytes: Vec<u8> = self.dns.iter().flat_map(|ip| ip.octets()).collect();
            said.say_in(&format!("{row}ReceivedOption."), &ReceivedOption { Tag: Number(23), Value: Hex(bytes) });
        }
        if !self.ntp.is_empty() {
            let bytes = encode_ntp6_option(&self.ntp);
            if !bytes.is_empty() {
                said.say_in(&format!("{row}ReceivedOption."), &ReceivedOption { Tag: Number(56), Value: Hex(bytes) });
            }
        }
        self.faults.show(&format!("{row}X_ISPX-CO_Fault."), said);
    }

    fn take_events(&mut self) -> Vec<FaultRecord> {
        self.faults.drain_events()
    }
}

fn encode_ntp6_option(servers: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in servers {
        if let Ok(ip) = s.parse::<Ipv6Addr>() {
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&16u16.to_be_bytes());
            out.extend_from_slice(&ip.octets());
        } else {
            let mut wire = Vec::new();
            for label in s.trim_end_matches('.').split('.') {
                if label.is_empty() || label.len() > 63 {
                    wire.clear();
                    break;
                }
                wire.push(label.len() as u8);
                wire.extend_from_slice(label.as_bytes());
            }
            if !wire.is_empty() {
                wire.push(0);
                if out.len() + 4 + wire.len() <= 255 {
                    out.extend_from_slice(&3u16.to_be_bytes());
                    out.extend_from_slice(&(wire.len() as u16).to_be_bytes());
                    out.extend_from_slice(&wire);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet6::options;
    use crate::packet6::tests::{US, answer, lease};

    fn at(now: Instant, seconds: f64) -> Instant {
        now + Duration::from_secs_f64(seconds)
    }

    /// What a message says: its kind, whether it names the server, and what is in its groups.
    fn said(out: &Out) -> Option<(u8, bool, Vec<String>)> {
        let (bytes, to) = out.as_ref()?;
        assert_eq!(*to, "[ff02::1:2]:547".parse().unwrap(), "everything goes to everybody (RFC 9915, 14)");
        let all = options(&bytes[4..]).unwrap();
        assert_eq!(all[0].1, US);
        let mut leases = Vec::new();
        for (code, value) in &all {
            let inside = if [3, 25].contains(code) { options(&value[12..]) } else { None };
            for (inner, value) in inside.unwrap_or_default() {
                let bytes = |from: usize| Ipv6Addr::from(<[u8; 16]>::try_from(&value[from..from + 16]).unwrap());
                leases.push(if inner == 5 { bytes(0).to_string() } else { format!("{}/{}", bytes(9), value[8]) });
            }
        }
        Some((bytes[0], all.iter().any(|(code, _)| *code == 2), leases))
    }

    fn group(prefixes: bool, times: (u32, u32), leases: &[Lease]) -> Group {
        Group { prefixes, renew: times.0, rebind: times.1, leases: leases.to_vec(), ..Group::default() }
    }

    const ADDRESS: &str = "2001:db8:f::9";
    const PREFIX: &str = "2001:db8:1::/56";

    /// An address and a prefix that are preferred for 4000 s and valid for 8000 s.
    fn both(times: (u32, u32)) -> [Group; 2] {
        [group(false, times, &[lease(ADDRESS, 4000, 8000)]), group(true, times, &[lease(PREFIX, 4000, 8000)])]
    }

    impl Client {
        fn hears(&mut self, kind: u8, groups: &[Group], more: &[(u16, &[u8])], now: Instant) -> Out {
            let id = self.exchange.as_ref().map_or(0, |exchange| exchange.id);
            self.heard(&answer(kind, id, groups, more), now)
        }

        /// Goes to when it has something to do.
        fn waits(&mut self, now: &mut Instant) -> (f64, Out) {
            let due = self.due().unwrap();
            let took = due.saturating_duration_since(*now).as_secs_f64();
            *now = due;
            (took, self.time(due))
        }

        fn has(&self) -> Vec<String> {
            let shown = |held: &Held| format!("{}/{}", held.lease.address, held.lease.prefix.unwrap_or(128));
            self.held.iter().map(shown).collect()
        }
    }

    fn client() -> Client {
        let mut client = Client::new(1, 5, Clock::read());
        let values = Values::from([("Device.DHCPv6.Client.1.Enable".to_string(), "true".to_string())]);
        client.configure(&values, "Device.DHCPv6.Client.1.", Some([2, 0xd1, 5, 0, 0, 1]));
        client
    }

    fn bound(now: &mut Instant, times: (u32, u32)) -> Client {
        let mut client = client();
        assert_eq!(client.port(Some([0; 6]), *now), None, "not all at once after a power cut");
        let (took, out) = client.waits(now);
        assert!(took <= 1.0);
        assert_eq!(said(&out), Some((SOLICIT, false, vec!["::/56".into()])));
        assert_eq!(client.hears(ADVERTISE, &both(times), &[], *now), None, "there may be a better one");
        let (took, out) = client.waits(now);
        assert!((1.0..=1.1).contains(&took), "{took}");
        assert_eq!(said(&out), Some((REQUEST, true, vec![ADDRESS.into(), PREFIX.into()])));
        client.hears(REPLY, &both(times), &[(23, &[0x20; 16])], *now);
        assert_eq!((client.state, client.has().len(), client.dns.len()), (State::Bound, 2, 1));
        client
    }

    #[test]
    fn it_gets_an_address_and_a_prefix_and_keeps_them() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        // The server left the times to us: half of the time that they are preferred, and four fifths.
        let start = now;
        let (took, out) = client.waits(&mut now);
        assert_eq!((took, said(&out)), (2000.0, Some((RENEW, true, vec![ADDRESS.into(), PREFIX.into()]))));
        let waits = [10.0, 20.0, 40.0].map(|wait| {
            let (took, out) = client.waits(&mut now);
            assert!((wait * 0.8..=wait * 1.2).contains(&took), "{took} for {wait}");
            assert_eq!(said(&out).unwrap().0, RENEW);
        });
        assert_eq!(waits.len(), 3);
        while client.state == State::Renewing {
            client.waits(&mut now);
        }
        assert_eq!((now - start).as_secs(), 3200);
        assert_eq!(client.has().len(), 2, "any server is asked, and it is still ours");
        client.hears(REPLY, &both((100, 200)), &[], now);
        assert_eq!(client.waits(&mut now).0, 100.0);
    }

    #[test]
    fn a_prefix_that_ended_is_no_longer_used() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        let start = now;
        while !client.held.is_empty() {
            client.waits(&mut now);
        }
        assert_eq!(((now - start).as_secs(), client.state), (8000, State::Soliciting));
    }

    /// RFC 9915, 18.2.9.
    #[test]
    fn the_best_server_is_chosen() {
        let mut now = Instant::now();
        let mut client = client();
        client.port(Some([0; 6]), now);
        client.waits(&mut now);
        let other = |last: &str| [group(true, (0, 0), &[lease(last, 10, 20)])];
        client.hears(ADVERTISE, &[group(true, (0, 0), &[])], &[(82, &[0, 0, 1, 0])], now);
        assert_eq!((client.offer.is_none(), client.longest_solicit), (true, 256), "nothing in it but how long to wait");
        client.hears(ADVERTISE, &other("2001:db8:a::/56"), &[(7, &[3])], now);
        client.hears(ADVERTISE, &both((0, 0)), &[(7, &[2])], now);
        assert_eq!(client.offer.as_ref().unwrap().preference, 3);
        let out = client.hears(ADVERTISE, &other("2001:db8:b::/56"), &[(7, &[255])], now);
        assert_eq!(said(&out), Some((REQUEST, true, vec!["2001:db8:b::/56".into()])), "at once");
        // It is not kept, ten times, and then somebody else may answer.
        for _ in 1..10 {
            assert_eq!(said(&client.waits(&mut now).1).unwrap().0, REQUEST);
        }
        client.waits(&mut now);
        assert_eq!(client.state, State::Soliciting);
        assert!(client.waits(&mut now).0 >= 2.0, "not in a storm");
        // Once the first wait is over, any answer will do.
        assert_eq!(said(&client.waits(&mut now).1).unwrap().0, SOLICIT);
        assert_eq!(said(&client.hears(ADVERTISE, &both((0, 0)), &[], now)).unwrap().0, REQUEST);
    }

    /// Up to an hour, and with chance in it.
    #[test]
    fn servers_that_are_away_are_asked_less_and_less() {
        let mut now = Instant::now();
        let mut client = client();
        client.port(Some([0; 6]), now);
        client.waits(&mut now);
        let waits = (0..15).map(|_| client.waits(&mut now).0).collect::<Vec<_>>();
        assert!(waits.windows(2).take(9).all(|two| (1.8..=2.2).contains(&(two[1] / two[0]))), "{waits:?}");
        assert!(waits[13..].iter().all(|wait| (3240.0..=3960.0).contains(wait)) && waits[13] != waits[14]);
    }

    /// RFC 9915, 18.2.10.1.
    #[test]
    fn a_server_that_forgot_us_is_asked_again() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        client.waits(&mut now);
        let forgotten = |prefixes| Group { prefixes, status: Status::NoBinding, ..Group::default() };
        let out = client.hears(REPLY, &[forgotten(false), forgotten(true)], &[], now);
        assert_eq!(said(&out), Some((REQUEST, true, vec![ADDRESS.into(), PREFIX.into()])));
        assert_eq!(client.has().len(), 2);
        let new = [group(true, (0, 0), &[lease("2001:db8:2::/56", 4000, 8000)])];
        client.hears(REPLY, &new, &[], now);
        assert_eq!(client.has(), ["2001:db8:2::/56"]);
    }

    /// The provider moves everybody to another prefix: the old one gets no more time, and is taken back.
    #[test]
    fn a_provider_can_change_the_prefix() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        client.waits(&mut now);
        let new = [
            group(false, (0, 0), &[lease(ADDRESS, 4000, 8000)]),
            group(true, (0, 0), &[lease(PREFIX, 0, 0), lease("2001:db8:2::/56", 4000, 8000)]),
        ];
        client.hears(REPLY, &new, &[], now);
        assert_eq!(client.has(), ["2001:db8:f::9/128", "2001:db8:2::/56"]);
        // One that is only no longer preferred stays until it ends.
        client.waits(&mut now);
        let old = [new[0].clone(), group(true, (0, 0), &[lease("2001:db8:2::/56", 0, 500)])];
        client.hears(REPLY, &old, &[], now);
        assert_eq!((client.has().len(), client.renew - now), (2, Duration::from_secs(250)));
    }

    /// RFC 9915, 18.2.12: with a prefix it is asked whether all is still good.
    #[test]
    fn a_cable_that_was_pulled_changes_nothing_by_itself() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        client.port(None, now);
        assert_eq!(client.has().len(), 2, "the home keeps its addresses");
        now = at(now, 60.0);
        let out = client.port(Some([0; 6]), now);
        assert_eq!(said(&out), Some((REBIND, false, vec![ADDRESS.into(), PREFIX.into()])));
        client.hears(REPLY, &both((0, 0)), &[], now);
        assert_eq!(client.state, State::Bound);
        // Nobody knows it: after ten seconds a new one is looked for, and the old one kept until then.
        client.port(None, now);
        client.port(Some([0; 6]), now);
        let start = now;
        while client.state == State::Checking {
            client.waits(&mut now);
        }
        assert_eq!(((now - start).as_secs(), client.state, client.has().len()), (10, State::Soliciting, 2));
        let (_, out) = client.waits(&mut now);
        assert_eq!(said(&out).unwrap().2, [ADDRESS, PREFIX], "and what it had is what it would like");
        client.waits(&mut now);
        client.hears(ADVERTISE, &[group(true, (0, 0), &[lease("2001:db8:9::/56", 10, 20)])], &[], now);
        client.hears(REPLY, &[group(true, (0, 0), &[lease("2001:db8:9::/56", 10, 20)])], &[], now);
        assert_eq!(client.has(), ["2001:db8:9::/56"]);
    }

    /// RFC 7084, WPD-6: a prefix without an address is good, and the address is asked for again later.
    #[test]
    fn a_prefix_alone_will_do() {
        let mut now = Instant::now();
        let mut client = client();
        client.port(Some([0; 6]), now);
        client.waits(&mut now);
        let none = Group { status: Status::Failed, ..Group::default() };
        let some = [none, group(true, (0, 0), &[lease(PREFIX, 4000, 8000)])];
        client.hears(ADVERTISE, &some, &[], now);
        client.waits(&mut now);
        client.hears(REPLY, &some, &[], now);
        assert_eq!((client.state, client.has()), (State::Bound, vec![PREFIX.to_string()]));
        let (packet, _) = client.waits(&mut now).1.unwrap();
        assert!(options(&packet[4..]).unwrap().iter().any(|(code, _)| *code == 3));
    }

    #[test]
    fn a_quick_answer_only_when_it_was_asked_for() {
        let mut now = Instant::now();
        for rapid in [false, true] {
            let mut client = client();
            client.asked.RapidCommit = rapid;
            client.port(Some([0; 6]), now);
            client.waits(&mut now);
            client.hears(REPLY, &both((0, 0)), &[], now);
            assert_eq!(client.state, State::Soliciting, "it has to say that it is one");
            client.hears(REPLY, &both((0, 0)), &[(14, &[])], now);
            assert_eq!(client.state == State::Bound, rapid);
        }
    }

    #[test]
    fn servers_alone_can_be_asked_for() {
        let mut now = Instant::now();
        let mut client = client();
        (client.asked.RequestAddresses, client.asked.RequestPrefixes) = (false, false);
        client.port(Some([0; 6]), now);
        assert_eq!(said(&client.waits(&mut now).1), Some((INFORMATION, false, vec![])));
        client.hears(REPLY, &[], &[(23, &[0x20; 16]), (32, &[0, 0, 0, 5])], now);
        assert_eq!((client.dns.len(), client.waits(&mut now).0), (1, 600.0), "not sooner than in ten minutes");
    }

    #[test]
    fn what_nobody_wants_any_more_is_given_back() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        assert_eq!(said(&client.give_back(now)), Some((RELEASE, true, vec![ADDRESS.into(), PREFIX.into()])));
        assert_eq!((client.give_back(now), client.due()), (None, None));
    }

    #[test]
    fn dhcp6_records_prefix_change_expiry_refusal_and_timeout_faults() {
        let mut now = Instant::now();
        let mut client = bound(&mut now, (0, 0));
        // Prefix changes on renew reply.
        let moved = [
            group(false, (0, 0), &[lease(ADDRESS, 4000, 8000)]),
            group(true, (0, 0), &[lease("2001:db8:2::/56", 4000, 8000)]),
        ];
        client.waits(&mut now);
        client.hears(REPLY, &moved, &[], now);
        assert_eq!(client.prefix_change_count, 1);
        assert!(client.faults.entries().any(|f| f.Code.0 == "PrefixChanged"));

        // Server NoBinding refusal.
        client.waits(&mut now);
        let no_binding = [Group { prefixes: true, status: Status::NoBinding, ..Group::default() }];
        client.hears(REPLY, &no_binding, &[], now);
        assert_eq!(client.stats.DiscardedPackets, 1);
        assert_eq!(client.last_error, "NoBinding");

        // Request timeout collapses across retries.
        let mut timed_out = client_with_soliciting(&mut now);
        timed_out.state = State::Requesting;
        timed_out.exchange.as_mut().unwrap().most = Some(1);
        timed_out.exchange.as_mut().unwrap().tries = 1;
        timed_out.time(now);
        assert_eq!(timed_out.timeout_count, 1);
        assert_eq!(timed_out.last_error, "RequestTimeout");

        // Prefix expiry records PrefixExpired.
        let later = at(now, 9000.0);
        client.expire(later);
        assert!(client.faults.entries().any(|f| f.Code.0 == "PrefixExpired"));
    }

    fn client_with_soliciting(now: &mut Instant) -> Client {
        let mut c = client();
        c.port(Some([0; 6]), *now);
        c.waits(now);
        c
    }
}
