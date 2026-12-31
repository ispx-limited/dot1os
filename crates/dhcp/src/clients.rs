//! What runs the clients towards the providers, for IPv4 and IPv6 alike. There is one for each
//! row of the two tables, on the network that the row points at. Each says on the bus what it got.

use crate::client::{self, Client};
use crate::client6;
use crate::{Ear, Heard};
use dot1os_sdk::common::{Network, Networks};
use dot1os_sdk::{Bus, Def, Link, Mac, Next, Object, Picture, Text, Values, object, random};
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Something to send, and where to.
pub type Out = Option<(Vec<u8>, SocketAddr)>;

/// One side of a conversation with a server. It works out what to do from what it hears and
/// what time it is, and touches nothing itself, so that every rule can be tested without waiting.
pub trait Talker {
    /// Reads its row. `identity` is what the gateway is known by, which stays the same.
    fn configure(&mut self, values: &Values, row: &str, identity: Option<[u8; 6]>);
    /// The network came up, with this address, or went.
    fn port(&mut self, up: Option<[u8; 6]>, now: Instant) -> Out;
    fn heard(&mut self, bytes: &[u8], now: Instant) -> Out;
    /// It is time for what `due` said.
    fn time(&mut self, now: Instant) -> Out;
    fn due(&self) -> Option<Instant>;
    /// The row is gone, and somebody else can have what we had.
    fn give_back(&mut self, now: Instant) -> Out;
    fn say(&self, row: &str, now: Instant, said: &mut Picture);
    /// Drains newly recorded fault events to emit over the bus.
    fn take_events(&mut self) -> Vec<dot1os_sdk::FaultRecord> {
        Vec::new()
    }
}

/// Numbers by chance, which nobody has to be unable to guess.
pub struct Chance(u32);

impl Chance {
    pub fn new(seed: u32) -> Chance {
        Chance(seed | 1)
    }

    pub fn number(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// From nothing to 1.
    pub fn part(&mut self) -> f64 {
        f64::from(self.number()) / f64::from(u32::MAX)
    }
}

/// Says a moment in seconds since the gateway started, which every process sees the same.
#[derive(Clone, Copy)]
pub struct Clock {
    now: Instant,
    seconds: u64,
}

impl Clock {
    pub fn read() -> Clock {
        Clock { now: Instant::now(), seconds: dot1os_clock::running().as_secs() }
    }

    pub fn seconds(&self, moment: Instant) -> u64 {
        self.seconds + moment.saturating_duration_since(self.now).as_secs()
    }
}

object! {
    /// What both kinds of row have.
    pub view struct Row in "Device.DHCPv4.Client.{i}." | "Device.DHCPv6.Client.{i}." {
        Enable: bool,
        Interface: Link<Networks>,
    }
}
object! {
    /// The sockets, for an address that stays the same.
    pub view struct Socket in "Device.Ethernet.Interface.{i}." { MACAddress: Text<17> }
}

/// The parameters of all clients.
pub fn defs() -> Vec<Def> {
    [client::defs(), client6::defs()].concat()
}

/// A row of a table that has a port to work on.
struct Running {
    ear: Ear,
    client: Box<dyn Talker>,
}

impl Running {
    fn send(&self, out: Out) {
        if let Some((packet, to)) = out
            && let Err(error) = self.ear.socket.send_to(&packet, to)
            // For the first second a port has no address for IPv6. It is said again soon.
            && error.kind() != io::ErrorKind::AddrNotAvailable
        {
            eprintln!("dhcp: {}: cannot send: {error}", self.ear.port);
        }
    }
}

pub fn run() -> io::Result<()> {
    let watched = ["Device.DHCPv4.Client.", "Device.DHCPv6.Client.", "Device.IP.", "Device.Ethernet."];
    let mut bus = Bus::<Heard>::open(defs(), &watched, || {})?;
    let tell = bus.teller();
    let clock = Clock::read();
    let mut running = BTreeMap::<String, Running>::new();
    let mut identity = Identity::new(Instant::now());
    loop {
        let due = running.values().filter_map(|one| one.client.due()).min();
        let mut wait = due.map_or(Duration::from_secs(3600), |due| due.saturating_duration_since(Instant::now()));
        // Nobody is asked before it is known who asks.
        let nobody = identity.found.is_none();
        if nobody {
            wait = wait.min(Duration::from_secs(1));
        }
        let next = bus.next(wait)?;
        if let Some(name) = identity.get(&bus.values, Instant::now())
            && (nobody || next == Next::Changed)
        {
            follow_rows(&mut running, &bus.values, name, clock, &tell)?;
        }
        if let Next::Own((row, bytes)) = next
            && let Some(one) = running.get_mut(&row)
        {
            let out = one.client.heard(&bytes, Instant::now());
            one.send(out);
        }
        let now = Instant::now();
        for one in running.values_mut().filter(|one| one.client.due().is_some_and(|due| due <= now)) {
            let out = one.client.time(now);
            one.send(out);
        }
        let mut said = Picture::default();
        for (row, _) in Row::all(&bus.values) {
            match running.get(&row) {
                Some(one) => one.client.say(&row, now, &mut said),
                None => new(&row, clock, 1).say(&row, now, &mut said),
            }
        }
        bus.show(said)?;
        for (row, one) in &mut running {
            for evt in one.client.take_events() {
                bus.event(&format!("{row}X_ISPX-CO_Fault!"), &evt)?;
            }
        }
    }
}

fn is_six(row: &str) -> bool {
    row.starts_with("Device.DHCPv6.")
}

fn new(row: &str, clock: Clock, chance: u32) -> Box<dyn Talker> {
    let number = row.trim_end_matches('.').rsplit('.').next().and_then(|number| number.parse().ok()).unwrap_or(0);
    if is_six(row) { Box::new(client6::Client::new(number, chance, clock)) } else { Box::new(Client::new(chance)) }
}

/// Starts a client for each row that has a network, and ends those that have none.
fn follow_rows(
    running: &mut BTreeMap<String, Running>,
    values: &Values,
    identity: [u8; 6],
    clock: Clock,
    tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
) -> io::Result<()> {
    let mut wanted = BTreeMap::new();
    for (row, asked) in Row::all(values).into_iter().filter(|(_, asked)| asked.Enable) {
        if let (Some(port), Some(network)) = (asked.Interface.port(values), &asked.Interface.0) {
            wanted.insert(row, (port, &*Network::read(values, network).Status == "Up"));
        }
    }
    let gone = running.iter().filter(|(row, one)| wanted.get(*row).is_none_or(|(port, _)| *port != one.ear.port));
    for row in gone.map(|(row, _)| row.clone()).collect::<Vec<_>>() {
        if let Some(mut one) = running.remove(&row) {
            let out = one.client.give_back(Instant::now());
            one.send(out);
        }
    }
    for (row, (port, up)) in wanted {
        if !running.contains_key(&row) {
            let (of, tell) = (row.clone(), tell.clone());
            let hear = move |bytes, _| tell((of.clone(), bytes));
            let ear = if is_six(&row) { Ear::open6(&port, 546, None, hear) } else { Ear::open(&port, 68, hear) };
            match ear {
                Ok(ear) => drop(running.insert(row.clone(), Running { ear, client: new(&row, clock, random()?) })),
                Err(error) => {
                    eprintln!("dhcp: {port}: {error}");
                    continue;
                }
            }
        }
        let address = std::fs::read_to_string(format!("/sys/class/net/{port}/address")).unwrap_or_default();
        // A connection over PPP has no hardware address, and DHCPv6 needs none.
        let mac = Mac::parse(&address).map(|mac| mac.0).or_else(|| is_six(&row).then_some([0; 6]));
        if let Some(one) = running.get_mut(&row) {
            one.client.configure(values, &row, Some(identity));
            let out = one.client.port(mac.filter(|_| up), Instant::now());
            one.send(out);
        }
    }
    Ok(())
}

/// What the gateway is known by: the hardware address of its first socket, by number. It has to be the
/// same after every start (RFC 9915, 11), and sockets come in any order.
pub struct Identity {
    since: Instant,
    found: Option<[u8; 6]>,
}

/// How long the first socket has to come, before another one will do.
const FIRST_WITHIN: Duration = Duration::from_secs(10);

impl Identity {
    pub fn new(now: Instant) -> Identity {
        Identity { since: now, found: None }
    }

    /// Once there is one it stays, until the next start.
    pub fn get(&mut self, values: &Values, now: Instant) -> Option<[u8; 6]> {
        if self.found.is_none() {
            let sockets = Socket::all(values).into_iter().map(|(_, socket)| Mac::parse(&socket.MACAddress));
            let patient = now < self.since + FIRST_WITHIN;
            self.found = sockets.take(if patient { 1 } else { usize::MAX }).flatten().next().map(|mac| mac.0);
        }
        self.found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The model has the first socket, and it is the last one to come.
    #[test]
    fn the_first_socket_is_waited_for() {
        let mut values = Values::new();
        let mut comes = |row: u32, address: &str| {
            values.insert(format!("Device.Ethernet.Interface.{row}.MACAddress"), address.into());
            values.clone()
        };
        let start = Instant::now();
        let mut identity = Identity::new(start);
        comes(1, "");
        let without = comes(6, "02:d1:05:00:00:06");
        assert_eq!(identity.get(&without, start), None, "not yet");
        let with = comes(1, "02:d1:05:00:00:01");
        assert_eq!(identity.get(&with, start), Some([2, 0xd1, 5, 0, 0, 1]));
        assert_eq!(identity.get(&without, start + FIRST_WITHIN), Some([2, 0xd1, 5, 0, 0, 1]), "it stays");
        let mut identity = Identity::new(start);
        assert_eq!(identity.get(&without, start + FIRST_WITHIN), Some([2, 0xd1, 5, 0, 0, 6]), "it may be broken");
    }
}
