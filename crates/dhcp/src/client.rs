//! The DHCP client for IPv4 (RFC 2131).

use crate::clients::{Chance, Out, Talker};
use crate::packet::{self, ACK, DISCOVER, Message, NAK, OFFER, RELEASE, REQUEST, Reply};
use dot1os_sdk::common::Networks;
use dot1os_sdk::{
    Def, FaultLog, FaultRecord, Hex, Link, List, Number, Object, Picture, Severity, Text, Values, choice, object,
};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// How long to wait for an answer, in seconds. After the last of these it doubles with each try, up to `LAST_WAIT`. All are
/// more or less by chance, so that a street that lost its power does not ask at once (RFC 2131, 4.1). A switch often lets
/// nothing through for some seconds after the cable is in, so the first ones are short.
const FIRST_WAITS: [f64; 8] = [0.25, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
const LAST_WAIT: f64 = 64.0;
/// How often an offer is asked for, which is a minute, before it is given up.
const TRIES: u32 = 13;
/// The same for an address from before the cable was pulled, a quarter of a minute.
const TRIES_AGAIN: u32 = 11;
/// The least time between two tries to get more time for a lease (RFC 2131, 4.4.5).
const LEAST: Duration = Duration::from_secs(60);
const FOR_EVER: u32 = u32::MAX;

choice!(
    /// As RFC 2131 names them.
    Progress { Init, Selecting, Requesting, Bound, Renewing, Rebinding }
);
object! {
    pub config struct Asked in "Device.DHCPv4.Client.{i}." by Alias, Interface {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Interface: Link<Networks> = "",
    }
}
object! {
    /// An option that the provider wants to be sent, such as who the gateway is.
    pub config struct Sent in "Device.DHCPv4.Client.{i}.SentOption.{i}." by Alias, Tag {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Tag: Number<1, 254> = "60",
        Value: Hex<255> = "",
    }
}
object! {
    /// What the provider gave. There is an address for as long as it may be used.
    pub status struct Got in "Device.DHCPv4.Client.{i}." {
        DHCPStatus: Progress,
        IPAddress: Option<Ipv4Addr>,
        SubnetMask: Option<Ipv4Addr>,
        IPRouters: List<Ipv4Addr, 4>,
        DNSServers: List<Ipv4Addr, 4>,
        DHCPServer: Option<Ipv4Addr>,
        LastError as "X_ISPX-CO_LastError": Text<64>,
        TimeoutCount as "X_ISPX-CO_TimeoutCount": u32,
    }
}
object! {
    /// Standard received DHCPv4 option values (`Tag` 42 NTP, 121 classless routes).
    pub status struct ReqOption in "Device.DHCPv4.Client.{i}.ReqOption.{i}." by Tag {
        Enable: bool,
        Tag: Number<1, 254>,
        Value: Hex<255>,
    }
}
object! {
    /// Standard DHCPv4 client packet counters.
    pub status struct ClientStats in "Device.DHCPv4.Client.{i}.Stats." {
        Discover: u64,
        Offer: u64,
        Request: u64,
        ACK: u64,
        NACK: u64,
        Release: u64,
        DiscardedPackets: u64,
        TransmitFailure: u64,
    }
}
/// The parameters of this client.
pub fn defs() -> Vec<Def> {
    let mut defs = [Asked::defs(), Sent::defs(), Got::defs(), ReqOption::defs(), ClientStats::defs()].concat();
    defs.extend(dot1os_sdk::fault_defs(
        "Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.",
        "Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault!",
    ));
    defs
}

/// An address that is ours for a time.
#[derive(Debug, Clone, PartialEq)]
struct Lease {
    reply: Reply,
    /// When to ask the server for more, when to ask any server, and when it is over. Never, for
    /// one that lasts for ever.
    times: Option<[Instant; 3]>,
}

#[derive(Debug, PartialEq)]
enum State {
    /// The port is down.
    Idle,
    /// Looking for a server.
    Asking,
    /// Offered, and asked for.
    Taking(Reply),
    /// Had before the port went down, and asked for again.
    Again(Lease),
    Bound(Lease),
}

pub struct Client {
    state: State,
    mac: [u8; 6],
    /// Options to send besides our own.
    more: BTreeMap<u8, Vec<u8>>,
    id: u32,
    /// How often this was said without an answer.
    tries: u32,
    /// How often in a row a server took back what it had offered.
    refused: u32,
    /// When it began to ask, and when it last said something new.
    began: Instant,
    sent: Instant,
    due: Option<Instant>,
    chance: Chance,
    faults: FaultLog,
    last_error: String,
    timeout_count: u32,
    stats: ClientStats,
    last_ip: Option<Ipv4Addr>,
}

/// What to send besides our own options: who we are, and what the provider asked for.
fn more(values: &Values, row: &str, identity: Option<[u8; 6]>) -> BTreeMap<u8, Vec<u8>> {
    let mut more = BTreeMap::new();
    if let Some(mac) = identity {
        // The name of this client on this gateway (RFC 4361): its number, and that of the gateway,
        // which is made of a hardware address (RFC 9915, 11.4). DHCPv6 has the same one.
        let number = row.trim_end_matches('.').rsplit('.').next().and_then(|number| number.parse::<u32>().ok());
        more.insert(61, [&[255][..], &number.unwrap_or(0).to_be_bytes(), &[0, 3, 0, 1], &mac].concat());
    }
    for (_, sent) in Sent::inside(values, row).into_iter().filter(|(_, sent)| sent.Enable) {
        let tag = sent.Tag.0 as u8;
        if packet::is_ours(tag) {
            eprintln!("dhcp: option {tag} is made by the client and cannot be set");
        } else {
            more.insert(tag, sent.Value.0);
        }
    }
    more
}

impl Client {
    pub fn new(chance: u32) -> Client {
        let now = Instant::now();
        Client {
            state: State::Idle,
            mac: [0; 6],
            more: BTreeMap::new(),
            id: chance,
            tries: 0,
            refused: 0,
            began: now,
            sent: now,
            due: None,
            chance: Chance::new(chance),
            faults: FaultLog::default(),
            last_error: String::new(),
            timeout_count: 0,
            stats: ClientStats::default(),
            last_ip: None,
        }
    }

    fn reply(&mut self, reply: Reply, now: Instant) -> Out {
        // Without a cable nobody was asked.
        self.due?;
        match reply.kind {
            OFFER => self.stats.Offer = self.stats.Offer.saturating_add(1),
            ACK => self.stats.ACK = self.stats.ACK.saturating_add(1),
            NAK => self.stats.NACK = self.stats.NACK.saturating_add(1),
            _ => self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1),
        }
        match (&self.state, reply.kind) {
            (State::Asking, OFFER) if self.tries > 0 => {
                self.tries = 0;
                self.sent = now;
                self.state = State::Taking(reply);
                self.speak(now)
            }
            // Another server may answer as well. Only the one that was chosen counts.
            (State::Taking(offer), ACK | NAK) if offer.server != reply.server => None,
            (State::Taking(_) | State::Again(_), ACK) => self.bind(reply),
            (State::Bound(lease), ACK) if lease.wants_more(self.sent) => self.bind(reply),
            (State::Bound(lease), NAK) if !lease.wants_more(self.sent) => None,
            (State::Taking(_) | State::Again(_) | State::Bound(_), NAK) => {
                self.refused += 1;
                self.last_error = "ServerNak".into();
                let server = reply.server.map(|s| s.to_string()).unwrap_or_default();
                self.faults.record(Severity::Error, "ServerNak", &server);
                if self.refused == 1 {
                    return self.ask(now);
                }
                // A server that offers and refuses again and again is left alone for a while.
                self.state = State::Asking;
                self.tries = 0;
                // Four seconds at first.
                let wait = self.wait(self.refused + FIRST_WAITS.len() as u32 - 1);
                self.due = Some(now + wait);
                None
            }
            _ => None,
        }
    }

    fn bind(&mut self, reply: Reply) -> Out {
        if !self.last_error.is_empty() || self.last_ip.is_some_and(|prev| prev != reply.address) {
            self.faults.record(Severity::Info, "Bound", &reply.address.to_string());
        }
        self.last_error.clear();
        self.last_ip = Some(reply.address);
        (self.tries, self.refused) = (0, 0);
        let lasts = f64::from(reply.seconds);
        // By chance a little earlier, unless the server said when.
        let early = 1.0 - 0.05 * self.chance.part();
        let rebind = reply.rebind.map_or(lasts * 0.875 * early, f64::from);
        let renew = reply.renew.map_or(lasts * 0.5 * early, f64::from);
        let in_order = 0.0 < renew && renew < rebind && rebind < lasts;
        let (renew, rebind) = if in_order { (renew, rebind) } else { (lasts * 0.5 * early, lasts * 0.875 * early) };
        // It counts from when it was asked for, as the server may have counted from then.
        let times = (reply.seconds != FOR_EVER)
            .then(|| [renew, rebind, lasts].map(|seconds| self.sent + Duration::from_secs_f64(seconds)));
        // For ever is no time to wait for, and the row still has to be seen as at work.
        self.due = Some(times.map_or(self.sent + Duration::from_secs(u64::from(FOR_EVER)), |times| times[0]));
        self.state = State::Bound(Lease { reply, times });
        None
    }

    /// Looks for a server from the start.
    fn ask(&mut self, now: Instant) -> Out {
        self.state = State::Asking;
        self.start(now);
        self.speak(now)
    }

    fn start(&mut self, now: Instant) {
        self.tries = 0;
        self.id = self.id.wrapping_add(1);
        (self.began, self.sent) = (now, now);
    }

    fn wait(&mut self, tries: u32) -> Duration {
        let first = FIRST_WAITS.get(tries as usize).copied();
        let wait = first.unwrap_or_else(|| 2f64.powi(tries as i32 + 1 - FIRST_WAITS.len() as i32).min(LAST_WAIT));
        // By chance up to a second sooner or later (RFC 2131, 4.1), and less for the short ones.
        let spread = (wait / 4.0).min(1.0);
        Duration::from_secs_f64(wait - spread + 2.0 * spread * self.chance.part())
    }

    /// Says what this state has to say, for the first time or again.
    fn speak(&mut self, now: Instant) -> Out {
        let mut to = Ipv4Addr::BROADCAST;
        let (mut kind, mut holding, mut wanted, mut server) = (REQUEST, None, None, None);
        let wait = match &self.state {
            State::Idle => return None,
            State::Asking => {
                kind = DISCOVER;
                self.wait(self.tries)
            }
            State::Taking(offer) => {
                (wanted, server) = (Some(offer.address), offer.server);
                self.wait(self.tries)
            }
            State::Again(lease) => {
                wanted = Some(lease.reply.address);
                self.wait(self.tries)
            }
            State::Bound(lease) => {
                let [_, rebind, end] = lease.times?;
                holding = Some(lease.reply.address);
                // Its own server first, and near the end whoever hears it.
                let until = if now < rebind { rebind } else { end };
                if now < rebind {
                    to = lease.reply.server.unwrap_or(to);
                }
                let left = until.saturating_duration_since(now);
                if self.sent < now {
                    self.began = if self.tries == 0 { now } else { self.began };
                    // Each try has a number of its own, so that an answer is known to be to this
                    // one, and the lease counts from here.
                    (self.sent, self.id) = (now, self.id.wrapping_add(1));
                }
                (left / 2).max(LEAST).min(left)
            }
        };
        self.tries += 1;
        match kind {
            DISCOVER => self.stats.Discover = self.stats.Discover.saturating_add(1),
            REQUEST => self.stats.Request = self.stats.Request.saturating_add(1),
            _ => {}
        }
        self.due = Some(now + wait);
        let seconds = now.saturating_duration_since(self.began).as_secs().min(u16::MAX.into()) as u16;
        Some((
            Message { kind, id: self.id, seconds, mac: self.mac, holding, wanted, server, more: &self.more }.write(),
            (to, 67).into(),
        ))
    }

    fn got(&self, now: Instant) -> Got {
        let progress = match &self.state {
            _ if self.due.is_none() => Progress::Init,
            State::Idle => Progress::Init,
            State::Asking => Progress::Selecting,
            State::Taking(_) | State::Again(_) => Progress::Requesting,
            State::Bound(lease) => match lease.times {
                Some([_, rebind, _]) if now >= rebind => Progress::Rebinding,
                Some([renew, ..]) if now >= renew => Progress::Renewing,
                _ => Progress::Bound,
            },
        };
        let State::Bound(Lease { reply, .. }) = &self.state else {
            return Got {
                DHCPStatus: progress,
                LastError: self.last_error.as_str().into(),
                TimeoutCount: self.timeout_count,
                ..Got::default()
            };
        };
        Got {
            DHCPStatus: progress,
            IPAddress: Some(reply.address),
            SubnetMask: Some(reply.mask),
            IPRouters: List(reply.routers.clone()),
            DNSServers: List(reply.dns.clone()),
            DHCPServer: reply.server,
            LastError: self.last_error.as_str().into(),
            TimeoutCount: self.timeout_count,
        }
    }
}

impl Talker for Client {
    fn configure(&mut self, values: &Values, row: &str, identity: Option<[u8; 6]>) {
        self.more = more(values, row, identity);
    }

    fn port(&mut self, up: Option<[u8; 6]>, now: Instant) -> Out {
        let Some(mac) = up else {
            self.due = None;
            self.state = match std::mem::replace(&mut self.state, State::Idle) {
                // It may be another network when the cable is back. Whoever is there is asked.
                State::Bound(lease) | State::Again(lease) => State::Again(lease),
                _ => State::Idle,
            };
            return None;
        };
        self.mac = mac;
        match &self.state {
            State::Idle => self.ask(now),
            State::Again(lease) if self.due.is_none() => {
                if lease.is_over(now) {
                    return self.ask(now);
                }
                self.start(now);
                self.speak(now)
            }
            _ => None,
        }
    }

    fn heard(&mut self, bytes: &[u8], now: Instant) -> Out {
        let client = self.more.get(&61).map(Vec::as_slice);
        let Some(reply) = packet::read(bytes, self.id, self.mac, client) else {
            self.stats.DiscardedPackets = self.stats.DiscardedPackets.saturating_add(1);
            return None;
        };
        self.reply(reply, now)
    }

    /// Nothing came in time, or it is time to ask for more.
    fn time(&mut self, now: Instant) -> Out {
        let over = match &self.state {
            State::Idle => return None,
            State::Asking => {
                if self.tries == TRIES {
                    self.timeout_count = self.timeout_count.saturating_add(1);
                    self.last_error = "DiscoverTimeout".into();
                    self.faults.record(Severity::Error, "DiscoverTimeout", "no DHCPv4 offer");
                }
                false
            }
            State::Taking(_) => {
                if self.tries >= TRIES {
                    self.timeout_count = self.timeout_count.saturating_add(1);
                    self.last_error = "RequestTimeout".into();
                    self.faults.record(Severity::Error, "RequestTimeout", "no DHCPv4 ack");
                    true
                } else {
                    false
                }
            }
            State::Again(lease) => {
                if self.tries >= TRIES_AGAIN {
                    self.timeout_count = self.timeout_count.saturating_add(1);
                    self.last_error = "ConfirmTimeout".into();
                    self.faults.record(Severity::Warning, "ConfirmTimeout", "previous lease not confirmed");
                    true
                } else if lease.is_over(now) {
                    self.timeout_count = self.timeout_count.saturating_add(1);
                    self.last_error = "LeaseExpired".into();
                    self.faults.record(Severity::Error, "LeaseExpired", &lease.reply.address.to_string());
                    true
                } else {
                    false
                }
            }
            State::Bound(lease) => {
                if lease.is_over(now) {
                    self.timeout_count = self.timeout_count.saturating_add(1);
                    self.last_error = "LeaseExpired".into();
                    self.faults.record(Severity::Error, "LeaseExpired", &lease.reply.address.to_string());
                    true
                } else {
                    false
                }
            }
        };
        if over { self.ask(now) } else { self.speak(now) }
    }

    fn due(&self) -> Option<Instant> {
        self.due
    }

    fn give_back(&mut self, _: Instant) -> Out {
        self.due?;
        let State::Bound(lease) = std::mem::replace(&mut self.state, State::Idle) else { return None };
        self.due = None;
        let (holding, server) = (Some(lease.reply.address), lease.reply.server);
        let id = self.id.wrapping_add(1);
        self.stats.Release = self.stats.Release.saturating_add(1);
        let message =
            Message { kind: RELEASE, id, seconds: 0, mac: self.mac, holding, wanted: None, server, more: &self.more };
        Some((message.write(), (server?, 67).into()))
    }

    fn say(&self, row: &str, now: Instant, said: &mut Picture) {
        said.say(row, &self.got(now));
        said.say(&format!("{row}Stats."), &self.stats);
        if let State::Bound(Lease { reply, .. }) = &self.state {
            if !reply.ntp.is_empty() {
                let bytes: Vec<u8> = reply.ntp.iter().flat_map(|ip| ip.octets()).collect();
                said.say_in(
                    &format!("{row}ReqOption."),
                    &ReqOption { Enable: true, Tag: Number(42), Value: Hex(bytes) },
                );
            }
            if !reply.routes.is_empty() {
                let mut bytes = Vec::new();
                for r in &reply.routes {
                    let sig = usize::from(r.prefix).div_ceil(8);
                    bytes.push(r.prefix);
                    bytes.extend_from_slice(&r.to.octets()[..sig]);
                    bytes.extend_from_slice(&r.router.unwrap_or(Ipv4Addr::UNSPECIFIED).octets());
                }
                said.say_in(
                    &format!("{row}ReqOption."),
                    &ReqOption { Enable: true, Tag: Number(121), Value: Hex(bytes) },
                );
            }
        }
        self.faults.show(&format!("{row}X_ISPX-CO_Fault."), said);
    }

    fn take_events(&mut self) -> Vec<FaultRecord> {
        self.faults.drain_events()
    }
}

impl Lease {
    fn is_over(&self, now: Instant) -> bool {
        self.times.is_some_and(|[.., end]| now >= end)
    }

    /// Whether more was asked for since it was given.
    fn wants_more(&self, sent: Instant) -> bool {
        self.times.is_some_and(|[renew, ..]| sent >= renew)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use packet::tests::{MAC, answer, with};
    use std::net::SocketAddr;

    const SERVER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 67);

    fn at(now: Instant, seconds: f64) -> Instant {
        now + Duration::from_secs_f64(seconds)
    }

    /// The kind of message, the address in use, and where it goes.
    fn said(out: &Out) -> Option<(u8, [u8; 4], SocketAddr)> {
        out.as_ref().map(|(packet, to)| (packet[242], packet[12..16].try_into().unwrap(), *to))
    }

    const NONE: [u8; 4] = [0; 4];
    const NINE: [u8; 4] = [192, 0, 2, 9];
    const ALL: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::BROADCAST), 67);

    impl Client {
        fn hears(&mut self, kind: u8, seconds: u32, now: Instant) -> Out {
            let bytes = answer(kind, self.id, 9, seconds);
            self.heard(&bytes, now)
        }

        fn wait_is(&self, now: Instant, least: f64, most: f64) {
            let wait = self.due.unwrap().saturating_duration_since(now).as_secs_f64();
            assert!((least..=most).contains(&wait), "{wait} is not from {least} to {most}");
        }
    }

    fn bound(now: Instant, seconds: u32) -> Client {
        let mut client = Client::new(6);
        assert_eq!(client.got(now).DHCPStatus, Progress::Init);
        assert_eq!(said(&client.port(Some(MAC), now)), Some((DISCOVER, NONE, ALL)));
        assert_eq!(client.got(now).DHCPStatus, Progress::Selecting);
        assert_eq!(said(&client.hears(OFFER, seconds, now)), Some((REQUEST, NONE, ALL)));
        assert_eq!(client.got(now).DHCPStatus, Progress::Requesting);
        assert_eq!(said(&client.hears(ACK, seconds, now)), None);
        let got = client.got(now);
        assert_eq!((got.DHCPStatus, got.IPAddress), (Progress::Bound, Some(NINE.into())));
        client
    }

    /// RFC 2131, 4.4.5: its own server from half of the time, anybody from seven eighths.
    #[test]
    fn a_lease_is_renewed_then_rebound_and_then_lost() {
        let now = Instant::now();
        let mut client = bound(now, 8000);
        client.wait_is(now, 3800.0, 4000.0);
        let renew = client.due.unwrap();
        assert_eq!(said(&client.time(renew)), Some((REQUEST, NINE, SERVER)));
        assert_eq!(client.got(renew).DHCPStatus, Progress::Renewing);
        // Half of what is left until seven eighths.
        client.wait_is(renew, 1300.0, 1600.0);
        let mut last = renew;
        while client.got(client.due.unwrap()).DHCPStatus == Progress::Renewing {
            let now = client.due.unwrap();
            assert!(now - last >= LEAST, "not more often than once in a minute");
            assert_eq!(said(&client.time(now)), Some((REQUEST, NINE, SERVER)));
            last = now;
        }
        let rebind = client.due.unwrap();
        assert!((6650.0..=7000.0).contains(&(rebind - now).as_secs_f64()));
        assert_eq!(said(&client.time(rebind)), Some((REQUEST, NINE, ALL)));
        assert_eq!(client.got(rebind).IPAddress, Some(NINE.into()), "still ours");
        let out = client.time(at(now, 8000.0));
        assert_eq!((said(&out), client.got(at(now, 8000.0)).IPAddress), (Some((DISCOVER, NONE, ALL)), None));
    }

    /// It counts from when it was asked for, and not from when the answer came.
    #[test]
    fn more_time_counts_from_the_question() {
        let now = Instant::now();
        let mut client = bound(now, 8000);
        let renew = client.due.unwrap();
        client.time(renew);
        client.hears(ACK, 8000, renew + Duration::from_secs(30));
        assert_eq!(client.got(renew).DHCPStatus, Progress::Bound);
        let State::Bound(lease) = &client.state else { panic!() };
        assert_eq!(lease.times.unwrap()[2], renew + Duration::from_secs(8000));
    }

    #[test]
    fn the_server_says_when_to_ask_for_more() {
        let now = Instant::now();
        let times = |renew: u8, rebind: u8| {
            let mut client = Client::new(6);
            client.port(Some(MAC), now);
            client.hears(OFFER, 200, now);
            let more = [58, 4, 0, 0, 0, renew, 59, 4, 0, 0, 0, rebind];
            client.heard(&with(answer(ACK, client.id, 9, 200), &more), now);
            let State::Bound(lease) = client.state else { panic!() };
            lease.times.unwrap().map(|time| (time - now).as_secs())
        };
        assert_eq!(times(20, 180), [20, 180, 200]);
        for (renew, rebind) in [(180, 20), (0, 180), (100, 250)] {
            let [renew, rebind, _] = times(renew, rebind);
            assert!((95..=100).contains(&renew) && (166..=175).contains(&rebind), "those make no sense");
        }
    }

    #[test]
    fn a_lease_for_ever_is_left_alone() {
        let now = Instant::now();
        let mut client = bound(now, FOR_EVER);
        let later = at(now, 1e9);
        assert!(client.due.unwrap() > later);
        assert_eq!((said(&client.time(later)), client.got(later).DHCPStatus), (None, Progress::Bound));
    }

    /// The first refusal may be about an address from before. After that it is the server.
    #[test]
    fn a_refusal_starts_over_but_not_in_a_storm() {
        let now = Instant::now();
        let mut client = bound(now, 100);
        assert_eq!(said(&client.hears(NAK, 0, now)), None, "nobody asked");
        let mut now = client.due.unwrap();
        client.time(now);
        assert_eq!(said(&client.hears(NAK, 0, now)), Some((DISCOVER, NONE, ALL)));
        assert_eq!(client.got(now).IPAddress, None);
        for (least, most) in [(3.0, 5.0), (7.0, 9.0), (15.0, 17.0)] {
            client.hears(OFFER, 100, now);
            assert_eq!(said(&client.hears(NAK, 0, now)), None);
            client.wait_is(now, least, most);
            assert_eq!(said(&client.hears(OFFER, 100, now)), None, "it has not asked again yet");
            now = client.due.unwrap();
            assert_eq!(said(&client.time(now)), Some((DISCOVER, NONE, ALL)));
        }
    }

    /// RFC 2131, 4.4.2: it asks for the address that it had, and any server may say no.
    #[test]
    fn a_cable_that_was_pulled_asks_for_the_same_address() {
        let now = Instant::now();
        let mut client = bound(now, 8000);
        client.port(None, now);
        assert_eq!((client.due, client.got(now).IPAddress), (None, None));
        assert_eq!(said(&client.hears(ACK, 100, now)), None);
        let (packet, to) = client.port(Some(MAC), at(now, 5.0)).unwrap();
        assert_eq!((packet[242], &packet[12..16], to), (REQUEST, &NONE[..], ALL));
        assert_eq!(packet[243..249], [50, 4, 192, 0, 2, 9], "and no server is named after it");
        assert_ne!(packet[249], 54);
        let mut gone = bound(now, 8000);
        client.hears(ACK, 8000, at(now, 5.0));
        assert_eq!(client.got(now).DHCPStatus, Progress::Bound);
        // Nobody knows it there, or it was away for too long.
        gone.port(None, now);
        gone.port(Some(MAC), now);
        for _ in 1..TRIES_AGAIN {
            assert_eq!(said(&gone.time(gone.due.unwrap())), Some((REQUEST, NONE, ALL)));
        }
        assert_eq!(said(&gone.time(gone.due.unwrap())), Some((DISCOVER, NONE, ALL)));
        let mut late = bound(now, 100);
        late.port(None, now);
        assert_eq!(said(&late.port(Some(MAC), at(now, 101.0))), Some((DISCOVER, NONE, ALL)));
    }

    /// RFC 2131, 4.1.
    #[test]
    fn a_server_that_is_away_is_asked_less_and_less() {
        let mut now = Instant::now();
        let mut client = Client::new(6);
        client.port(Some(MAC), now);
        // The first few are soon, because a switch lets nothing through for some seconds after the cable is in.
        let waits = [0.25, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 64.0].map(|wait| {
            let spread = f64::min(wait / 4.0, 1.0);
            client.wait_is(now, wait - spread, wait + spread);
            let took = client.due.unwrap() - now;
            now += took;
            let (packet, _) = client.time(now).unwrap();
            assert_eq!(packet[242], DISCOVER);
            assert!(wait < 2.0 || u16::from_be_bytes([packet[8], packet[9]]) > 0, "how long it has been asking");
            took
        });
        assert_ne!(waits[13], waits[14], "by chance");
    }

    #[test]
    fn an_offer_that_is_not_kept_is_given_up_after_a_minute() {
        let start = Instant::now();
        let mut client = Client::new(6);
        client.port(Some(MAC), start);
        client.hears(OFFER, 100, start);
        let mut other = answer(ACK, client.id, 9, 100);
        other[248] = 7;
        assert_eq!(other[245..249], [192, 0, 2, 7]);
        client.heard(&other, start);
        assert_eq!(client.got(start).DHCPStatus, Progress::Requesting, "another server than the one chosen");
        let mut now = client.due.unwrap();
        while said(&client.time(now)).unwrap().0 == REQUEST {
            now = client.due.unwrap();
        }
        assert!((60.0..=76.0).contains(&(now - start).as_secs_f64()));
    }

    #[test]
    fn an_address_is_given_back() {
        let now = Instant::now();
        let mut client = bound(now, 100);
        assert_eq!(said(&client.give_back(now)), Some((RELEASE, NINE, SERVER)));
        assert_eq!(said(&client.give_back(now)), None);
    }

    #[test]
    fn a_provider_sets_what_is_sent() {
        let mut values = Values::new();
        let row = "Device.DHCPv4.Client.2.";
        for (number, tag, value) in [(1, "60", "6162"), (2, "53", "09"), (3, "77", "01")] {
            values.insert(format!("{row}SentOption.{number}.Tag"), tag.into());
            values.insert(format!("{row}SentOption.{number}.Value"), value.into());
        }
        values.insert(format!("{row}SentOption.3.Enable"), "false".into());
        let name = vec![255, 0, 0, 0, 2, 0, 3, 0, 1, 2, 0xd1, 5, 0, 0, 1];
        assert_eq!(more(&values, row, Some(MAC)), [(60, b"ab".to_vec()), (61, name)].into());
        values.insert(format!("{row}SentOption.4.Tag"), "61".into());
        values.insert(format!("{row}SentOption.4.Value"), "01ff".into());
        assert_eq!(more(&values, row, Some(MAC))[&61], [1, 255], "its own name for us goes first");
    }

    #[test]
    fn dhcp4_records_nak_timeout_and_expiry_faults() {
        let start = Instant::now();
        let mut client = Client::new(7);
        client.port(Some(MAC), start);
        client.hears(OFFER, 100, start);
        client.hears(NAK, 0, start);
        assert_eq!(client.stats.NACK, 1);
        assert_eq!(client.got(start).LastError.0.as_str(), "ServerNak");
        client.hears(OFFER, 100, start);
        client.hears(NAK, 0, start);
        assert_eq!(client.stats.NACK, 2);
        let faults: Vec<_> = client.faults.entries().collect();
        assert_eq!(faults.len(), 1);
        assert_eq!((faults[0].Code.0.as_str(), faults[0].Count), ("ServerNak", 2));

        let mut now = start;
        client.state = State::Asking;
        client.tries = TRIES;
        client.time(now);
        assert_eq!(client.timeout_count, 1);
        assert_eq!(client.got(now).LastError.0.as_str(), "DiscoverTimeout");

        let mut b = bound(now, 60);
        now = at(now, 61.0);
        b.time(now);
        assert_eq!(b.timeout_count, 1);
        assert_eq!(b.got(now).LastError.0.as_str(), "LeaseExpired");
    }
}
