//! The DHCP manager, in two processes: clients towards the providers, here, and servers
//! for the networks at home. There is a client for each row of the table, on the network
//! that the row points at. Each says on the bus what it got, and the network manager puts
//! that to use, so this one needs no rights at all.

mod packet;
pub mod server;

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, rows, send};
use packet::{ACK, DISCOVER, NAK, OFFER, REQUEST, Reply};
use socket2::{Domain, Socket, Type};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

const CLIENTS: &str = "Device.DHCPv4.Client.";
/// How long each try waits, and then the last one again and again.
const WAITS: [u64; 5] = [1, 2, 4, 8, 16];

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let path = |name: &str| format!("{CLIENTS}{{i}}.{name}");
    let status = |name, kind| Def::status(&path(name), kind);
    vec![
        Def::config(&path("Enable"), Kind::Bool, "true"),
        Def::config(&path("Alias"), Kind::Text { max: 64 }, ""),
        Def::config(&path("Interface"), Kind::row(&["Device.IP.Interface."]), ""),
        status("DHCPStatus", Kind::choice(&["Init", "Selecting", "Bound"])),
        status("IPAddress", Kind::Ipv4),
        status("SubnetMask", Kind::Ipv4),
        status("IPRouters", Kind::List { of: Box::new(Kind::Ipv4), most: 4 }),
        status("DNSServers", Kind::List { of: Box::new(Kind::Ipv4), most: 4 }),
        status("DHCPServer", Kind::Ipv4),
    ]
}

/// A socket that hears and speaks on this port only. Without that, a server for the home
/// would answer the provider's network, and a computer in the home could answer our client.
/// It wakes up now and then, so that whoever reads it can see whether it should stop.
fn socket(port: &str, number: u16) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    socket.bind_device(Some(port.as_bytes()))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, number).into())?;
    Ok(socket.into())
}

/// A socket on a port, with a thread that hands on what it hears. It ends with this.
struct Ear {
    port: String,
    socket: UdpSocket,
    /// Gone when the ear is, and the thread sees that.
    _alive: Arc<()>,
}

impl Ear {
    fn open<T: Send + 'static>(
        port: &str,
        number: u16,
        to: Sender<T>,
        wrap: impl Fn(Vec<u8>) -> T + Send + 'static,
    ) -> io::Result<Ear> {
        let socket = socket(port, number)?;
        let alive = Arc::new(());
        let (reader, watch) = (socket.try_clone()?, Arc::downgrade(&alive));
        thread::spawn(move || {
            let mut buffer = [0; 1500];
            while watch.strong_count() > 0 {
                match reader.recv_from(&mut buffer) {
                    Ok((length, _)) if to.send(wrap(buffer[..length].to_vec())).is_ok() => {}
                    Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                    // A port that is down for a moment gives an error for each try.
                    Err(_) => thread::sleep(Duration::from_millis(100)),
                    Ok(_) => return,
                }
            }
        });
        Ok(Ear { port: port.into(), socket, _alive: alive })
    }
}

/// Takes in what changed on the bus.
fn learn(values: &mut BTreeMap<String, String>, new: BTreeMap<String, Option<String>>) {
    for (path, value) in new {
        match value {
            Some(value) => values.insert(path, value),
            None => values.remove(&path),
        };
    }
}

enum Event {
    Port(Option<[u8; 6]>),
    Packet(Vec<u8>),
}

enum Heard {
    Bus(Hear),
    /// On the port of this row.
    Packet(String, Vec<u8>),
    Gone,
}

#[derive(Debug, PartialEq)]
enum State {
    /// The port is down.
    Idle,
    Asking,
    /// Offered, and asked for.
    Taking(Reply),
    Bound {
        lease: Reply,
        since: Instant,
    },
}

struct Client {
    state: State,
    mac: [u8; 6],
    id: u32,
    tries: usize,
    due: Option<Instant>,
}

/// What to do about an event.
#[derive(Default)]
struct Output {
    packet: Option<Vec<u8>>,
    /// The lease changed. `None` inside means that there is none.
    lease: Option<Option<Reply>>,
}

/// A row of the table that has a port to work on.
struct Running {
    ear: Ear,
    client: Client,
}

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (events, inbox) = channel();
    let heard = events.clone();
    thread::spawn(move || {
        while receive(&mut reader).is_ok_and(|hear| heard.send(Heard::Bus(hear)).is_ok()) {}
        let _ = heard.send(Heard::Gone);
    });
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    send(&mut bus, &Say::Watch { prefixes: vec![CLIENTS.into(), "Device.IP.".into()] })?;
    let mut values = BTreeMap::new();
    let mut running = BTreeMap::<String, Running>::new();
    loop {
        let now = Instant::now();
        let due = running.values().filter_map(|one| one.client.due).min();
        let wait = due.map_or(Duration::from_secs(3600), |due| due.saturating_duration_since(now));
        let mut outputs = Vec::new();
        match inbox.recv_timeout(wait) {
            Ok(Heard::Bus(Hear::Changed { values: new })) => {
                learn(&mut values, new);
                outputs = follow_rows(&mut running, &values, &events)?;
            }
            Ok(Heard::Packet(row, bytes)) => {
                if let Some(one) = running.get_mut(&row) {
                    outputs.push((row, one.client.event(Event::Packet(bytes), Instant::now())));
                }
            }
            Ok(Heard::Bus(_)) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Heard::Gone) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        let now = Instant::now();
        for (row, one) in running.iter_mut().filter(|(_, one)| one.client.due.is_some_and(|due| due <= now)) {
            outputs.push((row.clone(), one.client.time(now)));
        }
        for (row, out) in outputs {
            if let (Some(packet), Some(one)) = (out.packet, running.get(&row))
                && let Err(error) = one.ear.socket.send_to(&packet, (Ipv4Addr::BROADCAST, 67))
            {
                eprintln!("dhcp: {}: cannot send: {error}", one.ear.port);
            }
            if let Some(lease) = out.lease {
                send(&mut bus, &Say::Publish { values: describe(&row, lease.as_ref()) })?;
            }
        }
    }
}

/// Starts a client for each row that has a network, and ends those that have none.
fn follow_rows(
    running: &mut BTreeMap<String, Running>,
    values: &BTreeMap<String, String>,
    events: &Sender<Heard>,
) -> io::Result<Vec<(String, Output)>> {
    let get = |row: &str, name: &str| values.get(&format!("{row}{name}")).map_or("", String::as_str);
    let mut outputs = Vec::new();
    let mut wanted = BTreeMap::new();
    for row in rows::rows(values, CLIENTS).into_iter().filter(|row| matches!(get(row, "Enable"), "true" | "1")) {
        let Some(network) = rows::follow(values, get(&row, "Interface")) else { continue };
        let port = get(&network, "Name");
        if !port.is_empty() {
            wanted.insert(row, (port.to_string(), get(&network, "Status") == "Up"));
        }
    }
    let gone = running.iter().filter(|(row, one)| wanted.get(*row).is_none_or(|(port, _)| *port != one.ear.port));
    for row in gone.map(|(row, _)| row.clone()).collect::<Vec<_>>() {
        running.remove(&row);
        outputs.push((row, Output { packet: None, lease: Some(None) }));
    }
    for (row, (port, up)) in wanted {
        if !running.contains_key(&row) {
            let of = row.clone();
            match Ear::open(&port, 68, events.clone(), move |bytes| Heard::Packet(of.clone(), bytes)) {
                Ok(ear) => {
                    let client = Client { state: State::Idle, mac: [0; 6], id: random()?, tries: 0, due: None };
                    running.insert(row.clone(), Running { ear, client });
                }
                Err(error) => {
                    eprintln!("dhcp: {port}: {error}");
                    continue;
                }
            }
        }
        let address = std::fs::read_to_string(format!("/sys/class/net/{port}/address")).unwrap_or_default();
        let mac = up.then(|| mac(address.trim())).flatten();
        if let Some(one) = running.get_mut(&row) {
            outputs.push((row, one.client.event(Event::Port(mac), Instant::now())));
        }
    }
    Ok(outputs)
}

impl Client {
    fn event(&mut self, event: Event, now: Instant) -> Output {
        match (event, &self.state) {
            (Event::Port(None), State::Idle) => Output::default(),
            (Event::Port(None), _) => {
                self.state = State::Idle;
                self.due = None;
                Output { packet: None, lease: Some(None) }
            }
            (Event::Port(Some(mac)), State::Idle) => {
                self.mac = mac;
                self.ask(now)
            }
            (Event::Port(Some(_)), _) => Output::default(),
            (Event::Packet(bytes), _) => match packet::read(&bytes, self.id, self.mac) {
                Some(reply) => self.reply(reply, now),
                None => Output::default(),
            },
        }
    }

    fn reply(&mut self, reply: Reply, now: Instant) -> Output {
        match (&self.state, reply.kind) {
            (State::Asking, OFFER) => {
                self.tries = 0;
                self.state = State::Taking(reply);
                self.repeat(now)
            }
            (State::Taking(_) | State::Bound { .. }, ACK) => {
                self.tries = 0;
                self.due = Some(now + Duration::from_secs(u64::from(reply.seconds / 2)).max(Duration::from_secs(1)));
                self.state = State::Bound { lease: reply.clone(), since: now };
                Output { packet: None, lease: Some(Some(reply)) }
            }
            (State::Taking(_) | State::Bound { .. }, NAK) => {
                let had = matches!(self.state, State::Bound { .. });
                let mut out = self.ask(now);
                out.lease = had.then_some(None);
                out
            }
            _ => Output::default(),
        }
    }

    /// Nothing came in time, or it is time to renew.
    fn time(&mut self, now: Instant) -> Output {
        match &self.state {
            State::Idle => Output::default(),
            State::Taking(_) if self.tries >= WAITS.len() => self.ask(now),
            State::Bound { lease, since } if now >= *since + Duration::from_secs(lease.seconds.into()) => {
                let mut out = self.ask(now);
                out.lease = Some(None);
                out
            }
            _ => self.repeat(now),
        }
    }

    fn ask(&mut self, now: Instant) -> Output {
        self.state = State::Asking;
        self.tries = 0;
        self.id = self.id.wrapping_add(1);
        self.repeat(now)
    }

    /// Says what this state has to say, again.
    fn repeat(&mut self, now: Instant) -> Output {
        let mut wait = Duration::from_secs(WAITS[self.tries.min(WAITS.len() - 1)]);
        self.tries += 1;
        let packet = match &self.state {
            State::Idle => return Output::default(),
            State::Asking => packet::write(DISCOVER, self.id, self.mac, None, None),
            State::Taking(offer) => {
                packet::write(REQUEST, self.id, self.mac, None, Some((offer.address, offer.server)))
            }
            State::Bound { lease, since } => {
                // Never past the end, so that a lease which was lost is noticed.
                let left = (*since + Duration::from_secs(lease.seconds.into())).saturating_duration_since(now);
                wait = (left / 2).max(Duration::from_secs(1)).min(left.max(Duration::from_millis(1)));
                packet::write(REQUEST, self.id, self.mac, Some(lease.address), None)
            }
        };
        self.due = Some(now + wait);
        Output { packet: Some(packet), lease: None }
    }
}

fn describe(row: &str, lease: Option<&Reply>) -> BTreeMap<String, String> {
    let text = |address: Option<Ipv4Addr>| address.map(|address| address.to_string()).unwrap_or_default();
    let dns = lease.map(|lease| lease.dns.iter().map(Ipv4Addr::to_string).collect::<Vec<_>>().join(","));
    [
        ("DHCPStatus", if lease.is_some() { "Bound" } else { "Selecting" }.to_string()),
        ("IPAddress", text(lease.map(|lease| lease.address))),
        ("SubnetMask", text(lease.map(|lease| lease.mask))),
        ("IPRouters", text(lease.and_then(|lease| lease.router))),
        ("DNSServers", dns.unwrap_or_default()),
        ("DHCPServer", text(lease.map(|lease| lease.server))),
    ]
    .map(|(name, value)| (format!("{row}{name}"), value))
    .into()
}

fn mac(text: &str) -> Option<[u8; 6]> {
    let bytes = text.split(':').map(|part| u8::from_str_radix(part, 16)).collect::<Result<Vec<_>, _>>().ok()?;
    bytes.try_into().ok()
}

fn random() -> io::Result<u32> {
    let mut bytes = [0; 4];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u32::from_ne_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use packet::tests::{MAC, answer};

    fn kind(out: &Output) -> Option<u8> {
        out.packet.as_ref().map(|packet| packet[242])
    }

    fn bound(now: Instant) -> Client {
        let mut client = Client { state: State::Idle, mac: [0; 6], id: 6, tries: 0, due: None };
        assert_eq!(kind(&client.event(Event::Port(Some(MAC)), now)), Some(DISCOVER));
        assert_eq!(kind(&client.event(Event::Packet(answer(OFFER, 7, 9, 100)), now)), Some(REQUEST));
        let out = client.event(Event::Packet(answer(ACK, 7, 9, 100)), now);
        assert_eq!(out.lease.unwrap().unwrap().address, Ipv4Addr::new(192, 0, 2, 9));
        client
    }

    #[test]
    fn a_lease_is_renewed_and_then_lost() {
        let now = Instant::now();
        let at = |seconds| now + Duration::from_secs(seconds);
        let mut client = bound(now);
        assert_eq!(client.due, Some(at(50)));
        let out = client.time(at(50));
        assert_eq!((kind(&out), &out.packet.unwrap()[12..16]), (Some(REQUEST), &[192, 0, 2, 9][..]));
        client.event(Event::Packet(answer(ACK, 7, 9, 100)), at(51));
        assert_eq!(client.due, Some(at(101)), "from the start again");
        assert!(client.time(at(140)).lease.is_none(), "still ours");
        let out = client.time(at(151));
        assert_eq!((kind(&out), out.lease), (Some(DISCOVER), Some(None)));
    }

    #[test]
    fn a_refusal_starts_over() {
        let now = Instant::now();
        let mut client = bound(now);
        let out = client.event(Event::Packet(answer(NAK, 7, 9, 0)), now);
        assert_eq!((kind(&out), out.lease), (Some(DISCOVER), Some(None)));
    }

    #[test]
    fn a_cable_that_is_pulled_ends_the_lease() {
        let now = Instant::now();
        let mut client = bound(now);
        assert_eq!(client.event(Event::Port(None), now).lease, Some(None));
        assert_eq!(client.due, None);
        assert_eq!(kind(&client.event(Event::Port(Some(MAC)), now)), Some(DISCOVER));
    }

    #[test]
    fn a_server_that_is_away_is_asked_less_and_less() {
        let mut now = Instant::now();
        let mut client = Client { state: State::Idle, mac: [0; 6], id: 6, tries: 0, due: None };
        client.event(Event::Port(Some(MAC)), now);
        let waits = [0; 7].map(|_| {
            let wait = client.due.unwrap() - now;
            now += wait;
            assert_eq!(kind(&client.time(now)), Some(DISCOVER));
            wait.as_secs()
        });
        assert_eq!(waits, [1, 2, 4, 8, 16, 16, 16]);
    }

    #[test]
    fn a_mac_address_is_six_bytes() {
        assert_eq!(mac("02:d1:05:00:00:01"), Some(MAC));
        assert_eq!(mac("02:d1:05:00:00"), None);
        assert_eq!(mac(""), None);
    }
}
