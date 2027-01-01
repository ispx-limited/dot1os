//! Radios as Linux has them: the kernel says what they can do (nl80211), and hostapd runs
//! them. What is special about one band is in here, and nowhere else.

mod client;
pub mod conf;
mod joins;
mod kernel;
mod scan;
mod server;

use crate::hardware::{Band, EndPointLive, Hardware, News, Radio, RadioMetrics, State};
use crate::neighbours::{Heard, choose};
use crate::objects::{Device, EndPointConnStatus, EndPointState, EndPointStats, EndPointStatus};
use crate::plan::{EndPointPlan, OnAir, block};
use crate::steer::{About, Act, Can};
use client::{Client, end_old_clients};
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

pub use client::WPA_SUPPLICANT;
pub use server::HOSTAPD;

pub fn end_old() {
    server::end_old();
    end_old_clients();
}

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
    channel: u32,
    /// When to listen who else is there. Nothing once it did.
    listen: Option<Instant>,
}

/// How long a radio is on before it listens for its neighbours: this, and up to as much again, which is another time for
/// each router, because a street gets its power back at once.
const SETTLED: Duration = Duration::from_secs(10);

pub struct Linux {
    kernel: Kernel,
    found: Vec<Found>,
    servers: BTreeMap<String, Server>,
    clients: BTreeMap<String, Client>,
    choices: BTreeMap<String, Choice>,
    /// The places of those that listen now.
    listening: BTreeSet<String>,
    heard: Vec<(String, Result<Heard, String>)>,
    beacons: Vec<(Mac, Mac, u8, String)>,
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
        let (kernel, found, servers, clients) = (Kernel::open()?, Vec::new(), BTreeMap::new(), BTreeMap::new());
        Ok(Linux {
            kernel,
            found,
            servers,
            clients,
            choices: BTreeMap::new(),
            listening: BTreeSet::new(),
            heard: Vec::new(),
            beacons: Vec::new(),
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
                        if let Some(beacon) = parse_beacon_resp(&line) {
                            self.beacons.push(beacon);
                        }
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

    /// Chooses the channel again, now that it is known who else is there.
    fn chose(&mut self, place: &str, heard: io::Result<Heard>) {
        let Some(choice) = self.choices.get_mut(place) else { return };
        let (_, band, width) = &choice.asked;
        match heard {
            Ok(heard) => {
                let best = choose(band, &choice.among, *width, &heard, choice.channel).unwrap_or(choice.channel);
                let (count, does) = (heard.neighbours.len(), if best == choice.channel { "stays on" } else { "takes" });
                println!("wifi: {place}: heard {count} neighbours, and {does} channel {best}");
                self.radios_changed |= best != choice.channel;
                choice.channel = best;
            }
            Err(error) => eprintln!("wifi: {place}: cannot listen for neighbours: {error}"),
        }
    }

    /// What a radio should do, with a channel. It starts on one at once, because the home waits for it, and looks for a
    /// better one when it is on. Where it starts is another one for each router, and always the same for this one.
    fn with_channel(&mut self, place: &str, air: &OnAir) -> OnAir {
        if air.channel.is_some() {
            return air.clone();
        }
        let asked = (air.country.clone(), air.band.clone(), air.width);
        if self.choices.get(place).is_none_or(|choice| choice.asked != asked) {
            self.choices.remove(place);
            let Some(found) = self.found.iter().find(|found| found.place == place) else { return air.clone() };
            let fits = |channel: &u32| block(&air.band, *channel, air.width, true).is_some();
            let among = conf::choices(air, found).into_iter().filter(fits).collect::<Vec<_>>();
            let own =
                air.networks.first().map_or(0, |network| u32::from(network.mac[4]) * 256 + u32::from(network.mac[5]));
            // Without any, hostapd chooses.
            let Some(channel) = among.get(own as usize % among.len().max(1)).copied() else { return air.clone() };
            let later = SETTLED + SETTLED * (own % 16) / 16;
            let listen = (among.len() > 1).then(|| Instant::now() + later);
            self.choices.insert(place.into(), Choice { asked, among, channel, listen });
        }
        OnAir { channel: self.choices.get(place).map(|choice| choice.channel), ..air.clone() }
    }

    /// Has those radios listen for whom it is time.
    fn listen_when_due(&mut self) {
        let is_on = |place: &String| self.servers.get(place).is_some_and(|server| matches!(server.state, State::Up(_)));
        let is_due = |choice: &Choice| choice.listen.is_some_and(|at| at <= Instant::now());
        let due = self
            .choices
            .iter()
            .filter(|(place, choice)| is_due(choice) && is_on(place) && !self.listening.contains(*place));
        for place in due.map(|(place, _)| place.clone()).collect::<Vec<_>>() {
            let Some(found) = self.found.iter().find(|found| found.place == place).cloned() else { continue };
            let Some(choice) = self.choices.get_mut(&place) else { continue };
            choice.listen = None;
            let (_, band, width) = &choice.asked;
            let raw = found.bands.iter().filter(|raw| raw.name() == band.name).flat_map(|raw| &raw.channels);
            // Every channel on which somebody can be heard who is in the way of one of these.
            let near = |number: u32| {
                let mut covered = choice.among.iter().filter_map(|one| block(band, *one, *width, true)).flatten();
                band.overlapping || covered.any(|one| one == number)
            };
            let frequencies =
                raw.filter(|(_, channel)| channel.allowed && near(channel.number)).map(|(frequency, _)| *frequency);
            let frequencies = frequencies.collect::<Vec<_>>();
            self.start_listening(found, frequencies, false);
        }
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
        let kept = self
            .servers
            .values()
            .flat_map(Server::ports)
            .chain(self.clients.values().map(|c| c.device.clone()))
            .chain(listens.map(scan::port));
        let kept = kept.gather::<BTreeSet<_>>();
        for port in self.kernel.interfaces()? {
            // Preserve active bSTA interfaces and kernel-created dynamic 4-address WDS AP links (`wifi*.sta*`).
            if port.device == found.device && !kept.contains(&port.name) && !port.name.contains(".sta") {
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
        // A choice is for as long as the radio is meant to be on.
        self.choices.retain(|place, _| wanted.contains_key(place));
        let ports = self.kernel.interfaces().unwrap_or_default();
        let mut sta_channels = BTreeMap::<u32, u32>::new();
        let mut unlinked_sta_phys = BTreeSet::<u32>::new();
        for client in self.clients.values() {
            if let Some(found) = self.found.iter().find(|f| f.place == client.radio_place) {
                let port = ports.iter().find(|p| p.name == client.device);
                let connected =
                    port.and_then(|p| self.kernel.devices(p.index, None).ok()).is_some_and(|v| !v.is_empty());
                if connected && let Some(ch) = port.and_then(|p| p.channel) {
                    sta_channels.insert(found.device, ch);
                } else {
                    // Hold colocated APs off while an active backhaul bSTA scans/roams across channels.
                    unlinked_sta_phys.insert(found.device);
                }
            }
        }
        let with = wanted.iter().filter(|(place, air)| {
            !air.networks.is_empty()
                && !self
                    .found
                    .iter()
                    .find(|f| f.place == **place)
                    .is_some_and(|f| unlinked_sta_phys.contains(&f.device))
        });
        let with = with
            .map(|(place, air)| {
                let mut air = air.clone();
                if let Some(found) = self.found.iter().find(|f| f.place == *place)
                    && let Some(&ch) = sta_channels.get(&found.device)
                {
                    air.channel = Some(ch);
                }
                (place.clone(), air)
            })
            .collect::<Vec<_>>();
        let ready = with.into_iter().map(|(place, air)| (place.clone(), self.with_channel(&place, &air)));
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
        self.listen_when_due();
    }

    fn make_endpoints(&mut self, wanted: &BTreeMap<String, EndPointPlan>) {
        let stale: Vec<String> = self
            .clients
            .iter()
            .filter(|(row, client)| {
                let Some(plan) = wanted.get(*row) else { return true };
                let Some(found) = self.found.iter().find(|f| f.place == plan.radio_row) else { return true };
                !client.matches(found, plan)
            })
            .map(|(row, _)| row.clone())
            .collect();
        for row in stale {
            if let Some(client) = self.clients.remove(&row) {
                let dev = client.device.clone();
                client.stop();
                if let Ok(idx) = dot1os_net::number(&dev) {
                    let _ = self.kernel.remove_interface(idx);
                }
            }
        }
        for (row, plan) in wanted {
            if self.clients.contains_key(row) {
                continue;
            }
            let Some(found) = self.found.iter().find(|f| f.place == plan.radio_row).cloned() else { continue };
            if dot1os_net::number(&plan.device).is_err()
                && let Err(e) = self.kernel.add_4addr_sta(&found, &plan.device, Some(plan.mac))
            {
                eprintln!("wifi: cannot add 4-addr bSTA {}: {e}", plan.device);
                continue;
            }
            let wake = self.wake.clone();
            match Client::start(&found, plan, move || wake()) {
                Ok(client) => {
                    self.clients.insert(row.clone(), client);
                }
                Err(e) => eprintln!("wifi: cannot start wpa_supplicant on {}: {e}", plan.device),
            }
        }
    }

    fn endpoint_states(&mut self) -> Vec<EndPointLive> {
        let ports = self.kernel.interfaces().unwrap_or_default();
        let mut out = Vec::new();
        for (row, client) in &mut self.clients {
            client.poll_alive();
            let port = ports.iter().find(|p| p.name == client.device);
            let station = port.and_then(|p| self.kernel.devices(p.index, None).ok()).and_then(|mut v| v.pop());
            client.connected = station.is_some();
            let status = if client.failed.is_some() { EndPointStatus::Error } else { EndPointStatus::Enabled };
            let conn_status = if client.failed.is_some() {
                EndPointConnStatus::Error
            } else if client.connected {
                EndPointConnStatus::Connected
            } else {
                EndPointConnStatus::Connecting
            };
            out.push(EndPointLive {
                row: row.clone(),
                ssid_row: client.ssid_row.clone(),
                radio_place: client.radio_place.clone(),
                state: EndPointState { Status: status, ConnectionStatus: conn_status },
                stats: EndPointStats {
                    LastDataDownlinkRate: station.as_ref().and_then(|s| s.LastDataDownlinkRate),
                    LastDataUplinkRate: station.as_ref().and_then(|s| s.LastDataUplinkRate),
                    SignalStrength: station.as_ref().and_then(|s| s.SignalStrength),
                    Retransmissions: 0,
                },
                device: client.device.clone(),
                bssid: station.as_ref().map(|s| s.MACAddress),
                mac: Mac(client.mac),
                channel: port.and_then(|p| p.channel),
            });
        }
        out
    }

    fn radio_stats(&mut self, place: &str) -> RadioMetrics {
        let netdev = self
            .servers
            .get(place)
            .map(|s| s.first_port.as_str())
            .or_else(|| self.clients.values().find(|c| c.radio_place == place).map(|c| c.device.as_str()));
        let noise = netdev.and_then(|dev| dot1os_net::number(dev).ok()).and_then(|idx| self.kernel.survey_noise(idx));
        let phy_stat = |file: &str| -> Option<u32> {
            let found = self.found.iter().find(|f| f.place == place)?;
            let path = format!("/sys/kernel/debug/ieee80211/phy{}/statistics/{file}", found.device);
            std::fs::read_to_string(path).ok()?.trim().parse().ok()
        };
        RadioMetrics { noise, fcs_errors: phy_stat("dot11FCSErrorCount"), plcp_errors: phy_stat("dot11PLCPErrorCount") }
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
        let servers = self.servers.iter().map(|(place, server)| (place.clone(), state(server)));
        servers.chain(broken).gather()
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
            joined: self.joins.joined(),
            left: self.joins.left(),
            beacons: std::mem::take(&mut self.beacons),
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

    fn exec_ap_cmd(&mut self, port: &str, cmd: &str) -> io::Result<()> {
        let server = self.server_of(port).ok_or_else(|| io::Error::other("AP interface is not running"))?;
        server.tell(&format!("IFNAME={port} {cmd}"))
    }

    fn exec_ep_cmd(&mut self, row: &str, cmd: &str) -> io::Result<()> {
        let client = self.clients.get(row).ok_or_else(|| io::Error::other("EndPoint is not running"))?;
        client.send_cmd(cmd)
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

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((n >> 18) & 63) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 63) as usize]));
        out.push(if chunk.len() > 1 { char::from(TABLE[((n >> 6) & 63) as usize]) } else { '=' });
        out.push(if chunk.len() > 2 { char::from(TABLE[(n & 63) as usize]) } else { '=' });
    }
    out
}

/// Parses a `hostapd` `BEACON-RESP-RX <sta> <token> <rep_mode> <hex_body>` line
/// into `(sta_mac, target_bssid, rcpi, raw_base64)` per IEEE 802.11-2020 Beacon Report layout.
fn parse_beacon_resp(line: &str) -> Option<(Mac, Mac, u8, String)> {
    let rest = line.split_once("BEACON-RESP-RX ")?.1;
    let mut parts = rest.split_whitespace();
    let sta = Mac::parse(parts.next()?)?;
    let _token = parts.next()?;
    let mode = u8::from_str_radix(parts.next()?, 16).ok()?;
    if mode != 0 {
        return None;
    }
    let hex = parts.next()?;
    if hex.len() < 42 {
        return None;
    }
    let bytes: Vec<u8> =
        (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect();
    if bytes.len() < 21 {
        return None;
    }
    let rcpi = bytes[13];
    let bssid: [u8; 6] = bytes[15..21].try_into().ok()?;
    Some((sta, Mac(bssid), rcpi, encode_base64(&bytes)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_beacon_resp_rx_line() {
        // op_class(1), chan(1), start_time(8), duration(2), frame_info(1), rcpi(1)=0xa0, rsni(1), bssid(6)
        let line = "BEACON-RESP-RX 02:00:00:00:09:01 1 00 73240000000000000000640000a050020000000202";
        let (sta, bssid, rcpi, raw) = parse_beacon_resp(line).unwrap();
        assert_eq!(sta, Mac([0x02, 0x00, 0x00, 0x00, 0x09, 0x01]));
        assert_eq!(bssid, Mac([0x02, 0x00, 0x00, 0x00, 0x02, 0x02]));
        assert_eq!(rcpi, 0xa0);
        assert!(!raw.is_empty());

        // Non-zero report mode (e.g. incap/refused) is rejected.
        let rejected = "BEACON-RESP-RX 02:00:00:00:09:01 1 02 73240000000000000000640000a050020000000202";
        assert!(parse_beacon_resp(rejected).is_none());
    }
}
