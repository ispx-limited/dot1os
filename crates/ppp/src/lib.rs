//! The PPP manager: connections to providers over PPPoE. There is one for each row of the table,
//! on the socket or VLAN that the row points at.
//!
//! What is said to a provider is worked out in `session`. This does it: frames on the port, a
//! session in the kernel, and a port `ppp<row>` for the traffic, which the kernel carries by
//! itself. The network manager gives that port its address. Nothing here can change the network
//! ([the door](door)).

mod discovery;
mod door;
mod layer;
mod md5;
mod options;
mod session;

use discovery::Mac;
use door::Door;
pub use door::{DOOR, door};
use dot1os_net::Stats;
use dot1os_pppox::{DISCOVERY, SESSION, Wire, carry};
use dot1os_sdk::common::Network;
use dot1os_sdk::{
    Bus, Def, Link, List, Next, Number, Object, Picture, Secret, Text, Values, choice, object, random, tables,
};
use options::Login;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use session::{Act, Fault, Phase, Session, Settings, USUAL};
use std::collections::VecDeque;
use std::collections::btree_map::{BTreeMap, Entry};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::fd::AsFd;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

const PPP: &str = "Device.PPP.Interface.";
const COUNT_EVERY: Duration = Duration::from_secs(10);
/// How long the network manager has to make room for full packets, before we go on without.
const ROOM_WITHIN: Duration = Duration::from_secs(2);
/// PPPoE and PPP need this much of a frame.
const HEAD: u32 = 8;

choice!(
    /// Whether traffic can go over it.
    State { Down, Up, Dormant, LowerLayerDown, Error }
);
choice!(Connection { Unconfigured, Connecting, Authenticating, Connected, Disconnecting, Disconnected });
choice!(Trouble {
    None = "ERROR_NONE",
    NoAnswer = "ERROR_NO_ANSWER",
    TimeOut = "ERROR_ISP_TIME_OUT",
    Refused = "ERROR_NOT_ENABLED_FOR_INTERNET",
    Login = "ERROR_AUTHENTICATION_FAILURE",
    Ended = "ERROR_ISP_DISCONNECT",
    Address = "ERROR_IP_CONFIGURATION",
});
choice!(Protocol { None, Pap = "PAP", Chap = "CHAP" });
tables!(
    /// What a connection can be on.
    Ports = "Device.Ethernet.Interface.",
    "Device.Ethernet.VLANTermination."
);

object! {
    pub config struct Asked in "Device.PPP.Interface.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        LowerLayers: Link<Ports> = "",
        Username: Text<255> = "",
        Password: Secret<255> = "",
        /// The largest packet. More than 1492 bytes needs a provider and a port that have room for it, and
        /// 1492 is taken where they have not.
        MaxMRUSize: Number<576, 9000> = "1500",
        /// Seconds between two questions whether the provider is there, and how many may stay without an answer.
        LCPEcho: Number<0, 3600> = "10",
        LCPEchoRetry: Number<1, 100> = "3",
        IPCPEnable: bool = "true",
        IPv6CPEnable: bool = "true",
    }
}
object! {
    /// Which provider and which service, where there are several on one line.
    pub config struct Wanted in "Device.PPP.Interface.{i}.PPPoE." {
        ACName: Text<64> = "",
        ServiceName: Text<64> = "",
    }
}
object! {
    pub status struct Said in "Device.PPP.Interface.{i}." by Name {
        Name: Text<16>,
        Status: State,
        ConnectionStatus: Connection,
        LastConnectionError: Trouble,
        AuthenticationProtocol: Protocol,
        CurrentMRUSize: Option<u32>,
        TimeoutCount as "X_ISPX-CO_TimeoutCount": u32,
        AuthFailureCount as "X_ISPX-CO_AuthFailureCount": u32,
        DisconnectCount as "X_ISPX-CO_DisconnectCount": u32,
    }
}
object! {
    /// Peer-advertised MRU passed to `network` on the internal `ppp.` bus prefix.
    pub status struct PeerMru in "ppp.Interface.{i}." {
        LargestSent: Option<u32>,
    }
}
object! {
    pub status struct Found in "Device.PPP.Interface.{i}.PPPoE." { SessionID: Option<u32> }
}
object! {
    pub status struct Got in "Device.PPP.Interface.{i}.IPCP." {
        LocalIPAddress: Option<Ipv4Addr>,
        RemoteIPAddress: Option<Ipv4Addr>,
        DNSServers: List<Ipv4Addr, 4>,
    }
}

object! {
    /// The addresses of both ends on the link, for IPv6.
    pub status struct Got6 in "Device.PPP.Interface.{i}.IPv6CP." {
        LocalInterfaceIdentifier: Option<Ipv6Addr>,
        RemoteInterfaceIdentifier: Option<Ipv6Addr>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let mut defs =
        [Asked::defs(), Wanted::defs(), Said::defs(), PeerMru::defs(), Found::defs(), Got::defs(), Got6::defs()]
            .concat();
    defs.extend(Stats::defs().into_iter().filter(|def| def.path.starts_with(PPP)));
    defs.extend(dot1os_sdk::fault_defs(
        "Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.",
        "Device.PPP.Interface.{i}.X_ISPX-CO_Fault!",
    ));
    defs
}

/// Something that a thread heard, for this row.
#[derive(PartialEq)]
struct Heard {
    row: String,
    from: From,
}

#[derive(PartialEq)]
enum From {
    Port(Vec<u8>),
    /// A packet of a session that the kernel does not know.
    Before(Vec<u8>),
    /// About a link or a network on it. Each session has a number, because the last words of an
    /// old one may come when there is a new one. Nothing is that the kernel ended it.
    Session(u32, Vec<u8>),
}

/// What the kernel has of a session.
struct Held {
    number: u32,
    _session: dot1os_pppox::Session,
    file: File,
    carries: bool,
    alive: Arc<()>,
}

/// A row of the table that has a port to work on.
struct Line {
    port: String,
    row: String,
    /// The row's number, which is also that of its port.
    number: u32,
    /// The largest packet that was asked for.
    largest: u32,
    wire: Wire,
    session: Session,
    held: Option<Held>,
    sessions: u32,
    /// The port for the traffic. It stays from one session to the next.
    traffic: Option<File>,
    /// While there is no session, there may be one from before. Then each of its packets is seen
    /// here, which would cost far too much with traffic on it.
    before: Option<Arc<()>>,
    since: Instant,
    stats: Stats,
    alive: Arc<()>,
}

pub fn run() -> io::Result<()> {
    let door = Door::start()?;
    let mut bus = Bus::<Heard>::open(defs(), &[PPP, "Device.Ethernet."], || {})?;
    let tell = bus.teller();
    let mut lines = BTreeMap::<String, Line>::new();
    let mut counted = Instant::now();
    loop {
        let now = Instant::now();
        let due = lines.values().filter_map(Line::due).min();
        let count = counted + COUNT_EVERY;
        let due = due.map_or(count, |due| due.min(count));
        match bus.next(due.saturating_duration_since(now))? {
            Next::Own(Heard { row, from }) => {
                if let Some(line) = lines.get_mut(&row) {
                    line.hears(from, &door, &tell)?;
                }
            }
            Next::Changed => follow_rows(&mut lines, &bus.values, &door, &tell)?,
            _ => {}
        }
        let now = Instant::now();
        let count = now >= counted + COUNT_EVERY;
        if count {
            counted = now;
        }
        let mut said = Picture::default();
        for (row, asked) in Asked::all(&bus.values) {
            match lines.get_mut(&row) {
                Some(line) => {
                    line.time(&door, &tell)?;
                    line.say(count, &mut said);
                }
                None => {
                    let state = if asked.Enable { State::LowerLayerDown } else { State::Down };
                    said.say(&row, &Said { Status: state, ..Said::default() });
                    said.say(&format!("{row}IPCP."), &Got::default());
                    said.say(&format!("{row}IPv6CP."), &Got6::default());
                }
            }
        }
        bus.show(said)?;
        for line in lines.values_mut() {
            for evt in line.session.faults.drain_events() {
                bus.event(&format!("{}X_ISPX-CO_Fault!", line.row), &evt)?;
            }
        }
    }
}

/// Starts a connection for each row whose port is on, and ends the others.
fn follow_rows(
    lines: &mut BTreeMap<String, Line>,
    values: &Values,
    door: &Door,
    tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
) -> io::Result<()> {
    let mut wanted = BTreeMap::new();
    for (row, asked) in Asked::all(values).into_iter().filter(|(_, asked)| asked.Enable) {
        let Some(below) = &asked.LowerLayers.0 else { continue };
        // A socket and a VLAN have a name and a state as a network has.
        let below = Network::read(values, below);
        if &*below.Status == "Up" && !below.Name.is_empty() {
            let service = Wanted::read(values, &format!("{row}PPPoE."));
            let settings = Settings {
                name: asked.Username.0,
                password: asked.Password.0,
                service: service.ServiceName.0,
                provider: service.ACName.0,
                largest: USUAL,
                four: asked.IPCPEnable,
                six: asked.IPv6CPEnable,
                echo: asked.LCPEcho.0 as u32,
                echo_misses: asked.LCPEchoRetry.0 as u32,
            };
            wanted.insert(row, (below.Name.0, asked.MaxMRUSize.0 as u32, settings));
        }
    }
    let rows = lines.keys().cloned().collect::<Vec<_>>();
    for row in rows {
        let same = wanted.get(&row).is_some_and(|(port, largest, settings)| {
            let line = &lines[&row];
            let settings = Settings { largest: line.session.settings.largest, ..settings.clone() };
            (port, *largest, &settings) == (&line.port, line.largest, &line.session.settings)
        });
        if !same && let Some(mut line) = lines.remove(&row) {
            // The provider hears it now, and not when it notices that nobody answers.
            let acts = line.session.stop(Fault::None, Instant::now());
            line.act(acts, door, tell)?;
        }
    }
    for (row, (port, largest, settings)) in wanted {
        if let Entry::Vacant(place) = lines.entry(row) {
            match Line::open(place.key(), &port, largest, settings, tell) {
                Ok(line) => drop(place.insert(line)),
                Err(error) => eprintln!("ppp: {port}: {error}"),
            }
        }
    }
    Ok(())
}

impl Line {
    fn open(
        row: &str,
        port: &str,
        largest: u32,
        settings: Settings,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
    ) -> io::Result<Line> {
        let wire = Wire::open(dot1os_net::number(port)?, DISCOVERY)?;
        let number = row.trim_end_matches('.').rsplit('.').next().and_then(|number| number.parse().ok());
        let line = Line {
            port: port.into(),
            row: row.into(),
            number: number.ok_or(io::ErrorKind::InvalidInput)?,
            largest,
            session: Session::new(settings, random()?),
            held: None,
            sessions: 0,
            traffic: None,
            before: None,
            since: Instant::now(),
            stats: Stats::default(),
            alive: Arc::new(()),
            wire,
        };
        line.watch(line.wire.try_clone()?, &line.alive, tell, From::Port)?;
        Ok(line)
    }

    /// Listens to the frames on the port, for as long as this is alive.
    fn watch(
        &self,
        wire: Wire,
        alive: &Arc<()>,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
        what: fn(Vec<u8>) -> From,
    ) -> io::Result<()> {
        let (reader, of, tell) = (wire.try_clone()?, self.row.clone(), tell.clone());
        listen(wire, Arc::downgrade(alive), move |buffer| match reader.next(buffer) {
            Ok(length) => tell(Heard { row: of.clone(), from: what(buffer[..length].to_vec()) }),
            // A port that is off for a moment says so once.
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
                true
            }
        });
        Ok(())
    }

    fn hears(
        &mut self,
        from: From,
        door: &Door,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
    ) -> io::Result<()> {
        let now = Instant::now();
        let acts = match from {
            From::Port(bytes) => self.session.found(&bytes, now),
            From::Before(bytes) => self.session.left_over(&bytes),
            From::Session(number, _) if self.held.as_ref().is_none_or(|held| held.number != number) => return Ok(()),
            From::Session(_, bytes) if bytes.is_empty() => self.session.lost(now),
            From::Session(_, bytes) => self.session.heard(&bytes, now),
        };
        self.act(acts, door, tell)
    }

    fn due(&self) -> Option<Instant> {
        let soon = || Instant::now() + Duration::from_millis(100);
        self.session.due().or_else(|| (self.session.phase() == Phase::Idle || self.traffic.is_none()).then(soon))
    }

    fn time(&mut self, door: &Door, tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static)) -> io::Result<()> {
        if self.traffic.is_none() {
            match door.port(self.number) {
                Ok(file) => self.traffic = Some(file),
                // Without the door there is no way on, and a new start makes another one.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Err(error),
                // The one from before is still going.
                Err(error) if self.since.elapsed() > ROOM_WITHIN => {
                    eprintln!("ppp: ppp{}: {error}", self.number);
                    self.since = Instant::now();
                }
                Err(_) => {}
            }
            return Ok(());
        }
        if self.session.agreed().is_some() {
            self.before = None;
        } else if self.before.is_none() {
            let alive = Arc::new(());
            self.watch(Wire::open(dot1os_net::number(&self.port)?, SESSION)?, &alive, tell, From::Before)?;
            self.before = Some(alive);
        }
        let now = Instant::now();
        let room = dot1os_net::read(&self.port, "mtu").parse::<u32>().unwrap_or(0).saturating_sub(HEAD);
        if matches!(self.session.phase(), Phase::Idle | Phase::Waiting | Phase::Finding) {
            self.session.settings.largest = self.largest.min(room).max(576) as u16;
        }
        let acts = if self.session.phase() == Phase::Idle {
            if room < self.largest.min(1500) && self.largest > USUAL.into() && self.since.elapsed() < ROOM_WITHIN {
                return Ok(());
            }
            let mac: Mac = dot1os_net::mac(&self.port).unwrap_or_default();
            self.session.start(mac, now)
        } else {
            self.session.time(now)
        };
        self.act(acts, door, tell)
    }

    /// Does what the session came to. Something that does not work is news for it.
    fn act(
        &mut self,
        acts: Vec<Act>,
        door: &Door,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
    ) -> io::Result<()> {
        let mut acts = VecDeque::from(acts);
        while let Some(act) = acts.pop_front() {
            let done = match act {
                Act::Discover(frame) => {
                    if let Err(error) = self.wire.send(&frame) {
                        eprintln!("ppp: {}: cannot send: {error}", self.port);
                    }
                    Ok(())
                }
                Act::Join(peer, number) => self.join(peer, number, door, tell),
                Act::Say(bytes) => self.speak(&bytes),
                Act::Carry => self.carry(tell),
                Act::Leave => {
                    self.held = None;
                    Ok(())
                }
                Act::Tell(text) => {
                    eprintln!("ppp: {}: {text}", self.port);
                    Ok(())
                }
            };
            if let Err(error) = done {
                eprintln!("ppp: {}: {error}", self.port);
                acts = self.session.lost(Instant::now()).into();
            }
        }
        Ok(())
    }

    fn join(
        &mut self,
        peer: Mac,
        number: u16,
        door: &Door,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
    ) -> io::Result<()> {
        let session = dot1os_pppox::Session::open(&self.port, peer, number)?;
        let file = door.session(session.number()?)?;
        self.sessions += 1;
        let alive = Arc::new(());
        self.hear(&file, &alive, tell)?;
        self.held = Some(Held { number: self.sessions, _session: session, file, carries: false, alive });
        Ok(())
    }

    /// Listens to a file of the session that is made now, or is there.
    fn hear(
        &self,
        file: &File,
        alive: &Arc<()>,
        tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static),
    ) -> io::Result<()> {
        let (row, tell, reader, number) = (self.row.clone(), tell.clone(), file.try_clone()?, self.sessions);
        listen(file.try_clone()?, Arc::downgrade(alive), move |buffer| {
            let bytes = match (&reader).read(buffer) {
                Ok(length) => buffer[..length].to_vec(),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return true,
                Err(_) => Vec::new(),
            };
            let goes_on = !bytes.is_empty();
            tell(Heard { row: row.clone(), from: From::Session(number, bytes) }) && goes_on
        });
        Ok(())
    }

    /// Lets the traffic go over the session. From now on, what is about a network on the link comes
    /// by the port for the traffic. Before, the kernel says that there is nothing and never will be.
    fn carry(&mut self, tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static)) -> io::Result<()> {
        let (Some(held), Some(traffic)) = (&mut self.held, &self.traffic) else { return Ok(()) };
        if !std::mem::replace(&mut held.carries, true) {
            carry(&held.file, self.number)?;
            let alive = held.alive.clone();
            self.hear(traffic, &alive, tell)?;
        }
        Ok(())
    }

    /// What is about a network on the link goes by its port, as the kernel wants it.
    fn speak(&self, bytes: &[u8]) -> io::Result<()> {
        let about_link = bytes.first().is_some_and(|first| *first >= 0xc0);
        let held = self.held.as_ref().ok_or(io::ErrorKind::NotConnected)?;
        let mut to = if about_link { &held.file } else { self.traffic.as_ref().unwrap_or(&held.file) };
        to.write_all(bytes)
    }

    fn say(&mut self, count: bool, said: &mut Picture) {
        let name = if self.traffic.is_some() { format!("ppp{}", self.number) } else { String::new() };
        let phase = self.session.phase();
        let (connection, state) = match phase {
            Phase::Idle | Phase::Finding | Phase::Connecting => (Connection::Connecting, State::Dormant),
            Phase::Waiting => (Connection::Disconnected, State::Dormant),
            Phase::LoggingIn => (Connection::Authenticating, State::Dormant),
            Phase::Connected => (Connection::Connected, State::Up),
            Phase::Ending => (Connection::Disconnecting, State::Dormant),
        };
        let agreed = self.session.agreed();
        let link = agreed.map(|(_, _, link, _)| link).filter(|_| phase == Phase::Connected);
        let trouble = match self.session.fault {
            _ if phase == Phase::Connected => Trouble::None,
            Fault::None => Trouble::None,
            Fault::NoProvider => Trouble::NoAnswer,
            Fault::NoAnswer => Trouble::TimeOut,
            Fault::Refused => Trouble::Refused,
            Fault::LoginRefused => Trouble::Login,
            Fault::Ended => Trouble::Ended,
            Fault::NoAddress => Trouble::Address,
        };
        let protocol = match link.map(|link| link.login) {
            Some(Login::Pap) => Protocol::Pap,
            Some(Login::Chap) => Protocol::Chap,
            _ => Protocol::None,
        };
        said.say(
            &self.row,
            &Said {
                Name: name.as_str().into(),
                Status: state,
                ConnectionStatus: connection,
                LastConnectionError: trouble,
                AuthenticationProtocol: protocol,
                CurrentMRUSize: link.map(|link| link.takes().into()),
                TimeoutCount: self.session.timeout_count,
                AuthFailureCount: self.session.auth_failure_count,
                DisconnectCount: self.session.disconnect_count,
            },
        );
        said.say(
            &format!("ppp.Interface.{}.", self.number),
            &PeerMru { LargestSent: link.map(|link| link.sends().into()) },
        );
        self.session.faults.show(&format!("{}X_ISPX-CO_Fault.", self.row), said);
        said.say(&format!("{}PPPoE.", self.row), &Found { SessionID: agreed.map(|(_, number, ..)| number.into()) });
        let internet = agreed.and_then(|(.., internet)| internet);
        said.say(
            &format!("{}IPCP.", self.row),
            &Got {
                LocalIPAddress: internet.and_then(|internet| internet.address),
                RemoteIPAddress: internet.and_then(|internet| internet.peer),
                DNSServers: internet.map(|internet| List(internet.dns())).unwrap_or_default(),
            },
        );
        let six = self.session.agreed6();
        let on_link = |number: u64| Ipv6Addr::from(0xfe80_u128 << 112 | u128::from(number));
        said.say(
            &format!("{}IPv6CP.", self.row),
            &Got6 {
                LocalInterfaceIdentifier: six.map(|six| on_link(six.ours)),
                RemoteInterfaceIdentifier: six.and_then(|six| six.theirs).map(on_link),
            },
        );
        if count && !name.is_empty() {
            self.stats = Stats::of(&name);
        }
        said.say(&format!("{}Stats.", self.row), &self.stats);
    }
}

/// A thread that calls `read` whenever there is something, until it says no or nobody wants it.
fn listen(file: impl AsFd + Send + 'static, alive: Weak<()>, read: impl Fn(&mut [u8]) -> bool + Send + 'static) {
    thread::spawn(move || {
        let mut buffer = vec![0; 9100];
        while alive.strong_count() > 0 {
            let wait = Timespec { tv_sec: 1, tv_nsec: 0 };
            let there = poll(&mut [PollFd::new(&file, PollFlags::IN)], Some(&wait));
            if there.is_ok_and(|count| count > 0) && !read(&mut buffer) {
                return;
            }
        }
    });
}

/// What a provider says, for `make fuzz`: frames that find one, and packets of a session that got
/// as far as logging in.
#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    session::fuzz(bytes);
}
