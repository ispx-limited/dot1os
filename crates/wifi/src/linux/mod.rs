//! Radios as Linux has them: the kernel says what they can do (nl80211), and hostapd runs
//! them. What is special about one band is in here, and nowhere else.

mod conf;
mod joins;
mod kernel;
mod server;

use crate::hardware::{Hardware, News, Radio, State};
use crate::objects::Device;
use crate::plan::OnAir;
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

pub use server::end_old;

/// How long the kernel has to read the rules of a country.
const RULES: Duration = Duration::from_secs(1);

/// What hostapd wrote for the radio in this place, or that it ended.
struct Said {
    place: String,
    life: u64,
    line: Option<String>,
}

pub struct Linux {
    kernel: Kernel,
    found: Vec<Found>,
    servers: BTreeMap<String, Server>,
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
            joins: Joins::default(),
            radios_changed: false,
            lives: 0,
            broken: BTreeMap::new(),
            sender,
            inbox,
            wake,
        })
    }

    fn listen(&mut self) {
        while let Ok(Said { place, life, line }) = self.inbox.try_recv() {
            if let Some(server) = self.servers.get_mut(&place).filter(|server| server.life == life) {
                self.radios_changed |= server.heard(line.as_deref());
                if let Some(line) = line {
                    self.joins.heard(&line, Instant::now());
                }
            }
        }
    }

    fn start(&mut self, found: &Found, air: &OnAir) -> io::Result<Server> {
        // Linux makes one port for each device by itself, and an earlier hostapd may have left
        // more. Another radio of the same device keeps its own.
        let kept = self.servers.values().flat_map(Server::ports).gather::<BTreeSet<_>>();
        for port in self.kernel.interfaces()? {
            if port.device == found.device && !kept.contains(&port.name) {
                self.kernel.remove_interface(port.index)?;
            }
        }
        let first = air.networks.first().ok_or(io::ErrorKind::InvalidInput)?;
        self.kernel.add_interface(found, &first.device, first.mac)?;
        self.lives += 1;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let (place, life) = (found.place.clone(), self.lives);
        Server::start(found, air, life, move |line| {
            if sender.send(Said { place: place.clone(), life, line }).is_ok() {
                wake();
            }
        })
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
        self.listen();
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
        for (place, air) in wanted.iter().filter(|(_, air)| !air.networks.is_empty()) {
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
        self.listen();
        let ports = self.kernel.interfaces().unwrap_or_default();
        let state = |server: &Server| match &server.state {
            State::Up(_) => {
                let port = ports.iter().find(|port| port.name == server.first_port);
                State::Up(port.and_then(|port| Some((port.channel?, port.width?))))
            }
            other => other.clone(),
        };
        let broken = self.broken.iter().map(|(place, why)| (place.clone(), State::Failed(why.clone())));
        self.servers.iter().map(|(place, server)| (place.clone(), state(server))).chain(broken).gather()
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
        self.listen();
        News {
            radios: std::mem::take(&mut self.radios_changed),
            moved: self.joins.moved(),
            refused: self.joins.refused(Instant::now()),
        }
    }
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
