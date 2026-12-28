//! The clients towards the providers (RFC 2131). There is one for each row of the table, on the
//! network that the row points at. Each says on the bus what it got.
//!
//! What a client does is worked out in `Client`, from what it hears and what time it is. It
//! touches nothing itself, so that every rule can be tested without waiting for it.

use crate::packet::{self, ACK, DISCOVER, Message, NAK, OFFER, RELEASE, REQUEST, Reply, Route};
use crate::{Ear, Heard};
use dot1os_sdk::common::{Network, Networks};
use dot1os_sdk::{Bus, Def, Hex, Link, List, Mac, Next, Number, Object, Text, Values, choice, object, random};
use std::collections::BTreeMap;
use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// How long to wait for an answer. It doubles with each try up to the last of these, and is a
/// second more or less by chance, so that a street that lost its power does not ask at once
/// (RFC 2131, 4.1).
const FIRST_WAIT: u64 = 4;
const LAST_WAIT: u64 = 64;
/// How often an offer is asked for, which is a minute, before it is given up.
const TRIES: u32 = 4;
/// The same for an address from before the cable was pulled.
const TRIES_AGAIN: u32 = 2;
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
        /// What else is reached this way (RFC 3442): `10.0.0.0/8 192.0.2.1`, or without a router.
        Routes as "X_ISPX-CO_Routes": List<Text<34>, 16>,
    }
}
object! {
    /// The sockets, for an address that stays the same.
    pub view struct Socket in "Device.Ethernet.Interface.{i}." { MACAddress: Text<17> }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [Asked::defs(), Sent::defs(), Got::defs()].concat()
}

enum Event {
    /// The network came up, with this address, or went.
    Port(Option<[u8; 6]>),
    Packet(Vec<u8>),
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

struct Client {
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
    /// What chance is made of.
    chance: u32,
}

/// Something to send, and where to.
type Out = Option<(Vec<u8>, Ipv4Addr)>;

/// A row of the table that has a port to work on.
struct Running {
    ear: Ear,
    client: Client,
}

impl Running {
    fn send(&self, out: Out) {
        if let Some((packet, to)) = out
            && let Err(error) = self.ear.socket.send_to(&packet, (to, 67))
        {
            eprintln!("dhcp: {}: cannot send: {error}", self.ear.port);
        }
    }
}

pub fn run() -> io::Result<()> {
    let mut bus = Bus::<Heard>::open(defs(), &["Device.DHCPv4.Client.", "Device.IP.", "Device.Ethernet."], || {})?;
    let tell = bus.teller();
    let mut running = BTreeMap::<String, Running>::new();
    let mut identity = None;
    loop {
        let due = running.values().filter_map(|one| one.client.due).min();
        let wait = due.map_or(Duration::from_secs(3600), |due| due.saturating_duration_since(Instant::now()));
        let mut gone = Vec::new();
        match bus.next(wait)? {
            Next::Changed => {
                identity = identity.or_else(|| self::identity(&bus.values));
                gone = follow_rows(&mut running, &bus.values, identity, &tell)?;
            }
            Next::Own((row, bytes)) => {
                if let Some(one) = running.get_mut(&row) {
                    let out = one.client.event(Event::Packet(bytes), Instant::now());
                    one.send(out);
                }
            }
            _ => {}
        }
        let now = Instant::now();
        for one in running.values_mut().filter(|one| one.client.due.is_some_and(|due| due <= now)) {
            let out = one.client.time(now);
            one.send(out);
        }
        for row in gone {
            bus.say(&row, &Got::default())?;
        }
        for (row, one) in &running {
            bus.say(row, &one.client.got(Instant::now()))?;
        }
    }
}

/// Starts a client for each row that has a network, and ends those that have none. Says which
/// ones ended.
fn follow_rows(
    running: &mut BTreeMap<String, Running>,
    values: &Values,
    identity: Option<[u8; 6]>,
    tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
) -> io::Result<Vec<String>> {
    let mut wanted = BTreeMap::new();
    for (row, asked) in Asked::all(values).into_iter().filter(|(_, asked)| asked.Enable) {
        if let (Some(port), Some(network)) = (asked.Interface.port(values), &asked.Interface.0) {
            wanted.insert(row, (port, &*Network::read(values, network).Status == "Up"));
        }
    }
    let gone = running.iter().filter(|(row, one)| wanted.get(*row).is_none_or(|(port, _)| *port != one.ear.port));
    let gone = gone.map(|(row, _)| row.clone()).collect::<Vec<_>>();
    for row in &gone {
        if let Some(mut one) = running.remove(row) {
            let out = one.client.give_back();
            one.send(out);
        }
    }
    for (row, (port, up)) in wanted {
        if !running.contains_key(&row) {
            let (of, tell) = (row.clone(), tell.clone());
            match Ear::open(&port, 68, move |bytes| tell((of.clone(), bytes))) {
                Ok(ear) => drop(running.insert(row.clone(), Running { ear, client: Client::new(random()?) })),
                Err(error) => {
                    eprintln!("dhcp: {port}: {error}");
                    continue;
                }
            }
        }
        let address = std::fs::read_to_string(format!("/sys/class/net/{port}/address")).unwrap_or_default();
        let mac = up.then(|| Mac::parse(&address)).flatten().map(|mac| mac.0);
        if let Some(one) = running.get_mut(&row) {
            one.client.more = more(values, &row, identity.or(mac));
            let out = one.client.event(Event::Port(mac), Instant::now());
            one.send(out);
        }
    }
    Ok(gone)
}

/// The address of the first socket, which is on the board and stays the same.
fn identity(values: &Values) -> Option<[u8; 6]> {
    Socket::all(values).into_iter().find_map(|(_, socket)| Mac::parse(&socket.MACAddress)).map(|mac| mac.0)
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
    fn new(chance: u32) -> Client {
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
            chance: chance | 1,
        }
    }

    /// From nothing to 1, by chance.
    fn chance(&mut self) -> f64 {
        self.chance ^= self.chance << 13;
        self.chance ^= self.chance >> 17;
        self.chance ^= self.chance << 5;
        f64::from(self.chance) / f64::from(u32::MAX)
    }

    fn event(&mut self, event: Event, now: Instant) -> Out {
        match event {
            Event::Port(None) => {
                self.due = None;
                self.state = match std::mem::replace(&mut self.state, State::Idle) {
                    // It may be another network when the cable is back. Whoever is there is asked.
                    State::Bound(lease) | State::Again(lease) => State::Again(lease),
                    _ => State::Idle,
                };
                None
            }
            Event::Port(Some(mac)) => {
                self.mac = mac;
                match &self.state {
                    State::Idle => self.ask(now),
                    State::Again(lease) if self.due.is_none() => {
                        if lease.is_over(now) {
                            return self.ask(now);
                        }
                        self.start(now);
                        self.say(now)
                    }
                    _ => None,
                }
            }
            Event::Packet(bytes) => {
                let client = self.more.get(&61).map(Vec::as_slice);
                let reply = packet::read(&bytes, self.id, self.mac, client)?;
                self.reply(reply, now)
            }
        }
    }

    fn reply(&mut self, reply: Reply, now: Instant) -> Out {
        // Without a cable nobody was asked.
        self.due?;
        match (&self.state, reply.kind) {
            (State::Asking, OFFER) if self.tries > 0 => {
                self.tries = 0;
                self.sent = now;
                self.state = State::Taking(reply);
                self.say(now)
            }
            // Another server may answer as well. Only the one that was chosen counts.
            (State::Taking(offer), ACK | NAK) if offer.server != reply.server => None,
            (State::Taking(_) | State::Again(_), ACK) => self.bind(reply),
            (State::Bound(lease), ACK) if lease.wants_more(self.sent) => self.bind(reply),
            (State::Bound(lease), NAK) if !lease.wants_more(self.sent) => None,
            (State::Taking(_) | State::Again(_) | State::Bound(_), NAK) => {
                self.refused += 1;
                if self.refused == 1 {
                    return self.ask(now);
                }
                // A server that offers and refuses again and again is left alone for a while.
                self.state = State::Asking;
                self.tries = 0;
                let wait = self.wait(self.refused - 2);
                self.due = Some(now + wait);
                None
            }
            _ => None,
        }
    }

    fn bind(&mut self, reply: Reply) -> Out {
        (self.tries, self.refused) = (0, 0);
        let lasts = f64::from(reply.seconds);
        // By chance a little earlier, unless the server said when.
        let early = 1.0 - 0.05 * self.chance();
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

    /// Nothing came in time, or it is time to ask for more.
    fn time(&mut self, now: Instant) -> Out {
        let over = match &self.state {
            State::Idle => return None,
            State::Asking => false,
            State::Taking(_) => self.tries >= TRIES,
            State::Again(lease) => self.tries >= TRIES_AGAIN || lease.is_over(now),
            State::Bound(lease) => lease.is_over(now),
        };
        if over { self.ask(now) } else { self.say(now) }
    }

    /// Looks for a server from the start.
    fn ask(&mut self, now: Instant) -> Out {
        self.state = State::Asking;
        self.start(now);
        self.say(now)
    }

    fn start(&mut self, now: Instant) {
        self.tries = 0;
        self.id = self.id.wrapping_add(1);
        (self.began, self.sent) = (now, now);
    }

    fn wait(&mut self, tries: u32) -> Duration {
        let wait = FIRST_WAIT.checked_shl(tries).unwrap_or(LAST_WAIT).min(LAST_WAIT);
        Duration::from_secs_f64(wait as f64 - 1.0 + 2.0 * self.chance())
    }

    /// Says what this state has to say, for the first time or again.
    fn say(&mut self, now: Instant) -> Out {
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
        self.due = Some(now + wait);
        let seconds = now.saturating_duration_since(self.began).as_secs().min(u16::MAX.into()) as u16;
        Some((
            Message { kind, id: self.id, seconds, mac: self.mac, holding, wanted, server, more: &self.more }.write(),
            to,
        ))
    }

    /// The row is gone, and somebody else can have the address.
    fn give_back(&mut self) -> Out {
        self.due?;
        let State::Bound(lease) = std::mem::replace(&mut self.state, State::Idle) else { return None };
        self.due = None;
        let (holding, server) = (Some(lease.reply.address), lease.reply.server);
        let id = self.id.wrapping_add(1);
        let message =
            Message { kind: RELEASE, id, seconds: 0, mac: self.mac, holding, wanted: None, server, more: &self.more };
        Some((message.write(), server?))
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
            return Got { DHCPStatus: progress, ..Got::default() };
        };
        let route = |route: &Route| {
            let router = route.router.map(|router| format!(" {router}")).unwrap_or_default();
            format!("{}/{}{router}", route.to, route.prefix)
        };
        Got {
            DHCPStatus: progress,
            IPAddress: Some(reply.address),
            SubnetMask: Some(reply.mask),
            IPRouters: List(reply.routers.clone()),
            DNSServers: List(reply.dns.clone()),
            DHCPServer: reply.server,
            Routes: reply.routes.iter().map(route).collect(),
        }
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

    const SERVER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

    fn at(now: Instant, seconds: f64) -> Instant {
        now + Duration::from_secs_f64(seconds)
    }

    /// The kind of message, the address in use, and where it goes.
    fn said(out: &Out) -> Option<(u8, [u8; 4], Ipv4Addr)> {
        out.as_ref().map(|(packet, to)| (packet[242], packet[12..16].try_into().unwrap(), *to))
    }

    const NONE: [u8; 4] = [0; 4];
    const NINE: [u8; 4] = [192, 0, 2, 9];
    const ALL: Ipv4Addr = Ipv4Addr::BROADCAST;

    impl Client {
        fn hears(&mut self, kind: u8, seconds: u32, now: Instant) -> Out {
            let bytes = answer(kind, self.id, 9, seconds);
            self.event(Event::Packet(bytes), now)
        }

        fn wait_is(&self, now: Instant, least: f64, most: f64) {
            let wait = self.due.unwrap().saturating_duration_since(now).as_secs_f64();
            assert!((least..=most).contains(&wait), "{wait} is not from {least} to {most}");
        }
    }

    fn bound(now: Instant, seconds: u32) -> Client {
        let mut client = Client::new(6);
        assert_eq!(client.got(now).DHCPStatus, Progress::Init);
        assert_eq!(said(&client.event(Event::Port(Some(MAC)), now)), Some((DISCOVER, NONE, ALL)));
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
            client.event(Event::Port(Some(MAC)), now);
            client.hears(OFFER, 200, now);
            let more = [58, 4, 0, 0, 0, renew, 59, 4, 0, 0, 0, rebind];
            client.event(Event::Packet(with(answer(ACK, client.id, 9, 200), &more)), now);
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
        client.event(Event::Port(None), now);
        assert_eq!((client.due, client.got(now).IPAddress), (None, None));
        assert_eq!(said(&client.hears(ACK, 100, now)), None);
        let (packet, to) = client.event(Event::Port(Some(MAC)), at(now, 5.0)).unwrap();
        assert_eq!((packet[242], &packet[12..16], to), (REQUEST, &NONE[..], ALL));
        assert_eq!(packet[243..249], [50, 4, 192, 0, 2, 9], "and no server is named after it");
        assert_ne!(packet[249], 54);
        let mut gone = bound(now, 8000);
        client.hears(ACK, 8000, at(now, 5.0));
        assert_eq!(client.got(now).DHCPStatus, Progress::Bound);
        // Nobody knows it there, or it was away for too long.
        gone.event(Event::Port(None), now);
        gone.event(Event::Port(Some(MAC)), now);
        gone.time(gone.due.unwrap());
        assert_eq!(said(&gone.time(gone.due.unwrap())), Some((DISCOVER, NONE, ALL)));
        let mut late = bound(now, 100);
        late.event(Event::Port(None), now);
        assert_eq!(said(&late.event(Event::Port(Some(MAC)), at(now, 101.0))), Some((DISCOVER, NONE, ALL)));
    }

    /// RFC 2131, 4.1.
    #[test]
    fn a_server_that_is_away_is_asked_less_and_less() {
        let mut now = Instant::now();
        let mut client = Client::new(6);
        client.event(Event::Port(Some(MAC)), now);
        let waits = [4.0, 8.0, 16.0, 32.0, 64.0, 64.0, 64.0].map(|wait| {
            client.wait_is(now, wait - 1.0, wait + 1.0);
            let took = client.due.unwrap() - now;
            now += took;
            let (packet, _) = client.time(now).unwrap();
            assert_eq!(packet[242], DISCOVER);
            assert!(u16::from_be_bytes([packet[8], packet[9]]) > 0, "how long it has been asking");
            took
        });
        assert_ne!(waits[5], waits[6], "by chance");
    }

    #[test]
    fn an_offer_that_is_not_kept_is_given_up_after_a_minute() {
        let start = Instant::now();
        let mut client = Client::new(6);
        client.event(Event::Port(Some(MAC)), start);
        client.hears(OFFER, 100, start);
        let mut other = answer(ACK, client.id, 9, 100);
        other[248] = 7;
        assert_eq!(other[245..249], [192, 0, 2, 7]);
        client.event(Event::Packet(other), start);
        assert_eq!(client.got(start).DHCPStatus, Progress::Requesting, "another server than the one chosen");
        let mut now = client.due.unwrap();
        while said(&client.time(now)).unwrap().0 == REQUEST {
            now = client.due.unwrap();
        }
        assert!((56.0..=64.0).contains(&(now - start).as_secs_f64()));
    }

    #[test]
    fn an_address_is_given_back() {
        let now = Instant::now();
        let mut client = bound(now, 100);
        assert_eq!(said(&client.give_back()), Some((RELEASE, NINE, SERVER)));
        assert_eq!(said(&client.give_back()), None);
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
}
