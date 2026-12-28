//! The DHCP manager, in two processes: a client on the port to the provider, here,
//! and a server on the port to the home. The client asks for an address and says on
//! the bus what it got. The WAN manager puts it to use, so this one needs no rights
//! at all.

mod packet;
pub mod server;

use dot1os_bus::{Def, Hear, Kind, Say, connection, receive, send};
use packet::{ACK, DISCOVER, NAK, OFFER, REQUEST, Reply};
use socket2::{Domain, Socket, Type};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

pub const CLIENT: &str = "Device.DHCPv4.Client.1.";
const PORT: &str = "Device.Ethernet.Interface.1.";
/// How long each try waits, and then the last one again and again.
const WAITS: [u64; 5] = [1, 2, 4, 8, 16];

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let text = |name, max| Def::status(&format!("Device.DHCPv4.Client.{{i}}.{name}"), Kind::Text { max });
    vec![
        text("DHCPStatus", 16),
        text("IPAddress", 15),
        text("SubnetMask", 15),
        text("IPRouters", 15),
        text("DNSServers", 64),
        text("DHCPServer", 15),
    ]
}

/// A socket that hears and speaks on this port only. Without that, a server for
/// the home would answer the provider's network, and a computer in the home could
/// answer our client.
fn socket(port: &str, number: u16) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    socket.bind_device(Some(port.as_bytes()))?;
    socket.set_broadcast(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, number).into())?;
    Ok(socket.into())
}

enum Event {
    Port(Option<[u8; 6]>),
    Packet(Vec<u8>),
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

pub fn run() -> io::Result<()> {
    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    send(&mut bus, &Say::Own { defs: defs(), first_rows: Vec::new() })?;
    send(&mut bus, &Say::Watch { prefixes: vec![PORT.into()] })?;
    let mut port = BTreeMap::new();
    let name = loop {
        if let Some(Some(name)) = port.get(&format!("{PORT}Name")) {
            break String::clone(name);
        }
        if let Hear::Changed { values } = receive(&mut reader)? {
            port.extend(values);
        }
    };
    let socket = socket(&name, 68)?;
    let (events, inbox) = channel();

    let packets = (socket.try_clone()?, events.clone());
    thread::spawn(move || {
        let mut buffer = [0; 1500];
        while let Ok((length, _)) = packets.0.recv_from(&mut buffer) {
            if packets.1.send(Event::Packet(buffer[..length].to_vec())).is_err() {
                return;
            }
        }
    });
    thread::spawn(move || {
        loop {
            let get = |name: &str| port.get(&format!("{PORT}{name}")).cloned().flatten().unwrap_or_default();
            let mac = (get("Status") == "Up").then(|| mac(&get("MACAddress"))).flatten();
            if events.send(Event::Port(mac)).is_err() {
                return;
            }
            match receive(&mut reader) {
                Ok(Hear::Changed { values }) => port.extend(values),
                Ok(_) => {}
                Err(_) => return,
            }
        }
    });

    let mut client = Client { state: State::Idle, mac: [0; 6], id: random()?, tries: 0, due: None };
    loop {
        let out = match client.next(&inbox) {
            Ok(event) => client.event(event, Instant::now()),
            Err(RecvTimeoutError::Timeout) => client.time(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        if let Some(packet) = out.packet
            && let Err(error) = socket.send_to(&packet, (Ipv4Addr::BROADCAST, 67))
        {
            eprintln!("dhcp: cannot send: {error}");
        }
        if let Some(lease) = out.lease {
            send(&mut bus, &Say::Publish { values: describe(lease.as_ref()) })?;
        }
    }
}

impl Client {
    fn next(&self, inbox: &Receiver<Event>) -> Result<Event, RecvTimeoutError> {
        let far = Duration::from_secs(3600);
        inbox.recv_timeout(self.due.map_or(far, |due| due.saturating_duration_since(Instant::now())))
    }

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

fn describe(lease: Option<&Reply>) -> BTreeMap<String, String> {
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
    .map(|(name, value)| (format!("{CLIENT}{name}"), value))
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
