//! Radios as Linux has them: the kernel says what they can do (nl80211), and hostapd runs
//! them. What is special about one band is in here, and nowhere else.

mod conf;
mod joins;
mod kernel;
mod scan;
mod server;

use crate::hardware::{Band, Hardware, News, Radio, State};
use crate::neighbours::{Heard, choose};
use crate::objects::Device;
use crate::plan::{OnAir, block};
use crate::steer::{About, Act, Can};
use dot1os_sdk::{Gather, Mac};
use joins::Joins;
use kernel::{Found, Kernel};
use server::Server;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

pub use server::{HOSTAPD, end_old};

/// How long the kernel has to read the rules of a country.
const RULES: Duration = Duration::from_secs(1);

/// What the threads have to tell of the radio in a place.
enum Said {
    /// What hostapd wrote, or that it ended.
    Line { place: String, life: u64, line: Option<String> },
    /// Who else is on the air there.
    Heard { place: String, heard: io::Result<Heard>, asked: bool },
}

/// How the channel of a radio was chosen, when it was left to us. It stays until the radio is
/// off or is asked for something else.
struct Choice {
    asked: (String, Band, u32),
    among: Vec<u32>,
    /// Nothing while it listens.
    done: bool,
    /// Nothing if it could not listen. Then hostapd chooses.
    channel: Option<u32>,
}

pub struct Linux {
    kernel: Kernel,
    found: Vec<Found>,
    servers: BTreeMap<String, Server>,
    choices: BTreeMap<String, Choice>,
    /// The places of those that listen now.
    listening: BTreeSet<String>,
    heard: Vec<(String, Result<Heard, String>)>,
    joins: Joins,
    /// Whether a radio is in another state than when somebody last asked for news.
    radios_changed: bool,
    lives: u64,
    /// Why a radio could not be started.
    broken: BTreeMap<String, String>,
    sender: Sender<Said>,
    inbox: Receiver<Said>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Linux {
    /// `wake` is called when a radio has something new to say.
    pub fn open(wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Linux> {
        let (sender, inbox) = channel();
        let (kernel, found, servers) = (Kernel::open()?, Vec::new(), BTreeMap::new());
        Ok(Linux {
            kernel,
            found,
            servers,
            choices: BTreeMap::new(),
            listening: BTreeSet::new(),
            heard: Vec::new(),
            joins: Joins::default(),
            radios_changed: false,
            lives: 0,
            broken: BTreeMap::new(),
            sender,
            inbox,
            wake,
        })
    }

    fn take_in(&mut self) {
        while let Ok(said) = self.inbox.try_recv() {
            match said {
                Said::Line { place, life, line } => {
                    let server = self.servers.get_mut(&place).filter(|server| server.life == life);
                    let Some(server) = server else { continue };
                    self.radios_changed |= server.heard(line.as_deref());
                    if let Some(line) = line {
                        self.joins.heard(&line, Instant::now());
                    }
                }
                Said::Heard { place, heard, asked } => {
                    self.listening.remove(&place);
                    if asked {
                        self.heard.push((place, heard.map_err(|error| error.to_string())));
                    } else {
                        self.chose(&place, heard);
                    }
                }
            }
        }
    }

    /// Chooses the channel, now that it is known who else is there.
    fn chose(&mut self, place: &str, heard: io::Result<Heard>) {
        let Some(choice) = self.choices.get_mut(place) else { return };
        let (_, band, width) = &choice.asked;
        match heard {
            Ok(heard) => {
                choice.channel = choose(band, &choice.among, *width, &heard);
                let (count, channel) = (heard.neighbours.len(), choice.channel.unwrap_or(0));
                println!("wifi: {place}: heard {count} neighbours, and takes channel {channel}");
            }
            Err(error) => eprintln!("wifi: {place}: cannot listen for neighbours: {error}"),
        }
        choice.done = true;
        self.radios_changed = true;
    }

    /// What a radio should do, with a channel. Nothing while it still listens for one.
    fn with_channel(&mut self, place: &str, air: &OnAir) -> Option<OnAir> {
        if air.channel.is_some() {
            return Some(air.clone());
        }
        let asked = (air.country.clone(), air.band.clone(), air.width);
        match self.choices.get(place) {
            Some(choice) if !choice.done => return None,
            Some(choice) if choice.asked == asked => return Some(OnAir { channel: choice.channel, ..air.clone() }),
            _ => {}
        }
        // Somebody asked it to listen a moment ago, and it is done soon.
        if self.listening.contains(place) {
            return None;
        }
        let found = self.found.iter().find(|found| found.place == place)?.clone();
        let among = conf::choices(air, &found);
        if among.len() < 2 {
            return Some(OnAir { channel: among.first().copied(), ..air.clone() });
        }
        // What it did before is in the way of listening.
        if let Some(server) = self.servers.remove(place) {
            server.stop();
        }
        if let Err(error) = self.clear(&found) {
            eprintln!("wifi: {place}: cannot listen for neighbours: {error}");
        }
        let raw = found.bands.iter().filter(|raw| raw.name() == air.band.name).flat_map(|raw| &raw.channels);
        // Every channel on which somebody can be heard who is in the way of one of these.
        let near = |number: u32| {
            let mut covered = among.iter().filter_map(|one| block(&air.band, *one, air.width, true)).flatten();
            air.band.overlapping || covered.any(|one| one == number)
        };
        let frequencies =
            raw.filter(|(_, channel)| channel.allowed && near(channel.number)).map(|(frequency, _)| *frequency);
        let frequencies = frequencies.collect::<Vec<_>>();
        self.start_listening(found, frequencies, false);
        self.choices.insert(place.into(), Choice { asked, among, done: false, channel: None });
        None
    }

    fn start_listening(&mut self, found: Found, frequencies: Vec<u32>, asked: bool) {
        let (sender, wake, place) = (self.sender.clone(), self.wake.clone(), found.place.clone());
        self.listening.insert(place.clone());
        thread::spawn(move || {
            let heard = scan::listen(&found, &frequencies);
            if sender.send(Said::Heard { place, heard, asked }).is_ok() {
                wake();
            }
        });
    }

    fn server_of(&self, port: &str) -> Option<&Server> {
        self.servers.values().find(|server| server.ports().any(|one| one == port))
    }

    /// Takes away the ports of a radio. Linux makes one for each device by itself, and an earlier
    /// hostapd may have left more. Another radio of the same device keeps its own.
    fn clear(&self, found: &Found) -> io::Result<()> {
        let listens = self.found.iter().filter(|found| self.listening.contains(&found.place));
        let kept = self.servers.values().flat_map(Server::ports).chain(listens.map(scan::port));
        let kept = kept.gather::<BTreeSet<_>>();
        for port in self.kernel.interfaces()? {
            if port.device == found.device && !kept.contains(&port.name) {
                self.kernel.remove_interface(port.index)?;
            }
        }
        Ok(())
    }

    fn start(&mut self, found: &Found, air: &OnAir) -> io::Result<Server> {
        self.clear(found)?;
        let first = air.networks.first().ok_or(io::ErrorKind::InvalidInput)?;
        self.kernel.add_interface(found, &first.device, first.mac)?;
        self.lives += 1;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let (place, life) = (found.place.clone(), self.lives);
        Server::start(found, air, life, move |line| {
            if sender.send(Said::Line { place: place.clone(), life, line }).is_ok() {
                wake();
            }
        })
    }
}

impl About for Linux {
    fn can(&mut self, port: &str, who: Mac) -> Can {
        let about = self.server_of(port).and_then(|server| server.ask(&format!("IFNAME={port} STA {who}")).ok());
        conf::can(&about.unwrap_or_default())
    }

    fn carried(&mut self, port: &str, who: Mac) -> Option<u64> {
        let counts = self.kernel.counts(dot1os_net::number(port).ok()?, who, &[23, 24]).ok()?;
        counts.into_iter().reduce(|one, other| one + other)
    }

    fn joined(&mut self, port: &str, who: Mac) -> Option<u64> {
        self.kernel.counts(dot1os_net::number(port).ok()?, who, &[42]).ok()?.pop()
    }
}

impl Hardware for Linux {
    fn look(&mut self) -> io::Result<(Vec<Radio>, String)> {
        self.found = self.kernel.radios()?;
        Ok((self.found.iter().map(Found::radio).collect(), self.kernel.country()?))
    }

    fn set_country(&mut self, country: &str) -> io::Result<()> {
        self.kernel.set_country(country)?;
        let asked = Instant::now();
        while self.kernel.country()? != country {
            if asked.elapsed() > RULES {
                return Err(io::Error::other("the kernel has no rules for it"));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn make(&mut self, wanted: &BTreeMap<String, OnAir>) {
        self.take_in();
        // A choice is for as long as the radio is meant to be on. One that listens is waited for.
        self.choices.retain(|place, choice| !choice.done || wanted.contains_key(place));
        let with = wanted.iter().filter(|(_, air)| !air.networks.is_empty());
        let with = with.map(|(place, air)| (place.clone(), air.clone())).collect::<Vec<_>>();
        let ready = with.into_iter().filter_map(|(place, air)| Some((place.clone(), self.with_channel(&place, &air)?)));
        let ready = ready.collect::<Vec<_>>().into_iter().gather::<BTreeMap<_, _>>();
        let wanted = &ready;
        let found = |place: &str| self.found.iter().find(|found| found.place == place);
        let stays = |place: &String, server: &Server| {
            found(place).zip(wanted.get(place)).is_some_and(|(found, air)| server.can_become(found, air))
        };
        let old = self.servers.iter().filter(|(place, server)| !stays(place, server));
        let old = old.map(|(place, _)| place.clone()).collect::<Vec<_>>();
        // All at once, and then waited for.
        old.iter().filter_map(|place| self.servers.get(place)).for_each(Server::ask_to_stop);
        old.iter().filter_map(|place| self.servers.remove(place)).for_each(Server::stop);
        self.broken.retain(|place, _| wanted.contains_key(place));
        for (place, air) in wanted {
            if let Some(server) = self.servers.get_mut(place) {
                server.become_like(air);
                continue;
            }
            let Some(found) = self.found.iter().find(|found| found.place == *place).cloned() else { continue };
            // It is tried again once the manager has taken it out and put it back.
            if self.broken.contains_key(place) {
                continue;
            }
            match self.start(&found, air) {
                Ok(server) => drop(self.servers.insert(place.clone(), server)),
                Err(error) => drop(self.broken.insert(place.clone(), format!("hostapd does not start: {error}"))),
            }
        }
    }

    fn states(&mut self) -> BTreeMap<String, State> {
        self.take_in();
        let ports = self.kernel.interfaces().unwrap_or_default();
        let state = |server: &Server| match &server.state {
            State::Up(_) => {
                let port = ports.iter().find(|port| port.name == server.first_port);
                State::Up(port.and_then(|port| Some((port.channel?, port.width?))))
            }
            other => other.clone(),
        };
        let broken = self.broken.iter().map(|(place, why)| (place.clone(), State::Failed(why.clone())));
        let listens = self.choices.iter().filter(|(_, choice)| !choice.done);
        let listens = listens.map(|(place, _)| (place.clone(), State::Starting));
        let servers = self.servers.iter().map(|(place, server)| (place.clone(), state(server)));
        servers.chain(listens).chain(broken).gather()
    }

    fn devices(&mut self, network: &str) -> Vec<Device> {
        let port = dot1os_net::number(network);
        port.and_then(|port| self.kernel.devices(port, None)).unwrap_or_default()
    }

    fn device(&mut self, network: &str, who: Mac) -> Option<Device> {
        let port = dot1os_net::number(network).ok()?;
        self.kernel.devices(port, Some(who)).ok()?.pop()
    }

    fn news(&mut self) -> News {
        self.take_in();
        News {
            radios: std::mem::take(&mut self.radios_changed),
            moved: self.joins.moved(),
            refused: self.joins.refused(Instant::now()),
            heard: std::mem::take(&mut self.heard),
        }
    }

    fn about(&mut self) -> &mut dyn About {
        self
    }

    fn steer(&mut self, act: &Act) {
        let (port, what) = conf::step(act);
        let Some(server) = self.server_of(port) else { return };
        if let Err(error) = server.tell(&format!("IFNAME={port} {what}")) {
            eprintln!("wifi: {port}: {error}, for {what}");
        }
    }

    fn listen(&mut self) -> Vec<String> {
        let on = |found: &&Found| {
            let up = self.servers.get(&found.place).is_some_and(|server| matches!(server.state, State::Up(_)));
            up && !self.listening.contains(&found.place)
        };
        let radios = self.found.iter().filter(on).cloned().collect::<Vec<_>>();
        let places = radios.iter().map(|found| found.place.clone()).collect();
        for found in radios {
            let channels = found.bands.iter().flat_map(|band| &band.channels);
            let allowed = channels.filter(|(_, channel)| channel.allowed).map(|(frequency, _)| *frequency);
            let frequencies = allowed.collect();
            self.start_listening(found, frequencies, true);
        }
        places
    }
}

/// The beacon of a neighbour, for `make fuzz`.
#[cfg(fuzzing)]
pub fn fuzz_beacon(bytes: &[u8]) {
    let mut about = Vec::new();
    dot1os_net::attribute(&mut about, 2, &5180u32.to_ne_bytes());
    dot1os_net::attribute(&mut about, 7, &(-5000i32).to_ne_bytes());
    dot1os_net::attribute(&mut about, 6, &bytes[..bytes.len().min(2048)]);
    scan::neighbour(&about);
    scan::neighbour(bytes);
}

/// What hostapd says of whoever is nearby, for `make fuzz`.
#[cfg(fuzzing)]
pub fn fuzz_joins(bytes: &[u8]) {
    let (mut joins, start) = (Joins::default(), Instant::now());
    for (second, line) in String::from_utf8_lossy(bytes).lines().enumerate() {
        let now = start + Duration::from_secs(second as u64);
        joins.heard(line, now);
        if second % 8 == 7 {
            joins.refused(now);
            joins.moved();
        }
    }
}
