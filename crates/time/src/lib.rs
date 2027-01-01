//! The time manager. It asks servers what time it is over NTP version 4 (RFC 5905), and sets the
//! clock of the kernel, which every process then asks (`dot1os_clock`).
//!
//! It reads what strangers send, so it has as little as there can be: the one right to set the
//! clock, no port that is open while nobody was asked, and one packet of a fixed size for each question. Nobody
//! who is on the way to the server is kept from lying, because NTP has no signature. So the clock is moved
//! far only once, at the start, and never to before this system was built.

mod ask;
mod keeper;
mod packet;

use ask::{Outcome, Source};
use dot1os_sdk::common::{Network, Networks};
use dot1os_sdk::{Bus, Def, Hex, Link, List, Next, Number, Object, Text, Time, Values, choice, object, random};
use keeper::{Act, Keeper, State};
use packet::Sample;
use std::io;
use std::time::{Duration, Instant};

const TIME: &str = "Device.Time.";
/// More servers than this are not asked.
const MOST: usize = 8;
/// How long a round takes at most, and how long the others have once one has answered.
const ROUND: Duration = Duration::from_secs(12);
const OTHERS: Duration = Duration::from_secs(2);
/// How long a server is left alone that wants to be asked less often, and one that does not want to be asked.
const REST: Duration = Duration::from_secs(3600);
const LONG_REST: Duration = Duration::from_secs(86400);
/// So many rounds in which half of the servers or fewer answer are not believed at the start, and how long after such a
/// one the next is. Whoever is the first to answer could be the one that lies.
const THIN: u32 = 4;
const AFTER_THIN: Duration = Duration::from_secs(4);
/// How often the time is said on the bus.
const SAID: Duration = Duration::from_secs(10);
/// The time is later than this, if the image does not say when it was built. It is a day in 2023.
const BUILT: u64 = 1_700_000_000;

choice!(
    /// Of all clients together.
    Status { Unsynchronized, Synchronized, Disabled, Error }
);
choice!(
    /// Of one.
    ClientStatus { Unsynchronized, Synchronized, Disabled, Failed = "Error_FailedToSynchronize" }
);
object! {
    pub config struct Wanted in "Device.Time." { Enable: bool = "true" }
}
object! {
    pub status struct Now in "Device.Time." {
        Status: Status,
        /// In UTC. It is said every ten seconds.
        CurrentLocalTime: Time,
    }
}
object! {
    pub config struct Client in "Device.Time.Client.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        /// The network that the servers are in. Without one it is the way to the internet.
        Interface: Link<Networks> = "",
        /// Names or addresses. With three or more, one that lies is found out.
        Servers: List<Text<255>, 8> = "",
        Port: Number<1, 65535> = "123",
        /// The time between two questions, as a power of two in seconds. The shortest of all clients counts.
        MinPoll: Number<4, 17> = "6",
        MaxPoll: Number<4, 17> = "10",
        /// These are asked only while no provider names a server over DHCP.
        AfterDHCP as "X_ISPX-CO_AfterDHCP": bool = "false",
    }
}
object! {
    pub status struct ClientNow in "Device.Time.Client.{i}." { Status: ClientStatus, ServerInUse: Text<255> }
}
object! {
    /// DHCPv4/DHCPv6 client interface links; NTP servers come from standard option tables.
    pub view struct Dhcp4Client in "Device.DHCPv4.Client.{i}." {
        Interface: Link<Networks>,
    }
}
object! {
    pub view struct Dhcp4ReqOpt in "Device.DHCPv4.Client.{i}.ReqOption.{i}." {
        Enable: bool,
        Tag: Number<1, 254>,
        Value: Hex<255>,
    }
}
object! {
    pub view struct Dhcp6Client in "Device.DHCPv6.Client.{i}." {
        Interface: Link<Networks>,
    }
}
object! {
    pub view struct Dhcp6RecOpt in "Device.DHCPv6.Client.{i}.ReceivedOption.{i}." {
        Tag: Number<0, 65535>,
        Value: Hex<255>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [Wanted::defs(), Now::defs(), Client::defs(), ClientNow::defs()].concat()
}

/// Whom to ask: those that a controller set, or else those of the providers, or else those that are for when there
/// are none.
fn sources(values: &Values) -> Vec<Source> {
    let mut all = Vec::<Source>::new();
    let mut add = |names: List<Text<255>, 8>, number: u16, port: &Option<String>, row: Option<&String>| {
        for name in names.0 {
            let source = Source { name: name.0, number, port: port.clone(), row: row.cloned() };
            // One that is named twice has one voice.
            let same = |one: &Source| (&one.name, one.number, &one.port) == (&source.name, number, port);
            if all.len() < MOST && !all.iter().any(same) {
                all.push(source);
            }
        }
        all.len()
    };
    let mut count = 0;
    for after in [false, true] {
        for (row, client) in Client::all(values) {
            let port = client.Interface.port(values);
            // One whose network does not work has nobody to ask, and does not go another way.
            let works = port.is_some() || client.Interface.0.is_none();
            if client.Enable && client.AfterDHCP == after && works {
                count = add(client.Servers, client.Port.0 as u16, &port, Some(&row));
            }
        }
        if count == 0 {
            for (row, lease) in Dhcp4Client::all(values) {
                if let port @ Some(_) = lease.Interface.port(values) {
                    let mut names = Vec::new();
                    for (_, opt) in Dhcp4ReqOpt::inside(values, &row) {
                        if opt.Enable && opt.Tag.0 == 42 {
                            for &chunk in opt.Value.0.as_chunks::<4>().0 {
                                let ip = std::net::Ipv4Addr::from(chunk);
                                names.push(ip.to_string().into());
                            }
                        }
                    }
                    count = add(List(names), 123, &port, None);
                }
            }
            for (row, lease) in Dhcp6Client::all(values) {
                if let port @ Some(_) = lease.Interface.port(values) {
                    let mut names = Vec::new();
                    for (_, opt) in Dhcp6RecOpt::inside(values, &row) {
                        if opt.Tag.0 == 56 {
                            for server in decode_ntp6_option(&opt.Value.0) {
                                names.push(server.into());
                            }
                        }
                    }
                    count = add(List(names), 123, &port, None);
                }
            }
        }
        if count > 0 {
            break;
        }
    }
    all
}

fn decode_ntp6_option(mut bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    while bytes.len() >= 4 {
        let subopt = u16::from_be_bytes([bytes[0], bytes[1]]);
        let len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        bytes = &bytes[4..];
        let Some((body, rest)) = bytes.split_at_checked(len) else { break };
        bytes = rest;
        if subopt == 1 && body.len() == 16 {
            let octets: [u8; 16] = body.try_into().unwrap_or([0; 16]);
            out.push(std::net::Ipv6Addr::from(octets).to_string());
        } else if subopt == 3 {
            let mut labels = Vec::new();
            let mut cur = body;
            while let Some(&n) = cur.first() {
                if n == 0 {
                    break;
                }
                cur = &cur[1..];
                let Some((lbl, next)) = cur.split_at_checked(usize::from(n)) else {
                    labels.clear();
                    break;
                };
                if let Ok(s) = std::str::from_utf8(lbl) {
                    labels.push(s);
                }
                cur = next;
            }
            if !labels.is_empty() {
                out.push(labels.join("."));
            }
        }
    }
    out
}

/// A server, and what came of asking it.
struct Asked {
    source: Source,
    /// Not before this.
    rest: Option<Instant>,
    sample: Option<Sample>,
    /// Whether it was right the last time. Nothing before the first one.
    agreed: Option<bool>,
}

/// Those who were asked and have not answered.
#[derive(Default)]
struct Round {
    asked: usize,
    waiting: usize,
    /// When it is over. Without one there is no round.
    until: Option<Instant>,
}

/// An answer, with the number of the list that it is from and of the server in it.
type Heard = (u32, usize, Outcome);

struct Times {
    keeper: Keeper,
    asked: Vec<Asked>,
    list: u32,
    round: Round,
    /// Those of an older list count here too, so that there are never more than `MOST` threads for long.
    threads: usize,
    due: Instant,
    built: Duration,
    in_use: String,
    /// The rounds so far in which too few answered.
    thin: u32,
    /// Whether it was said that the clock cannot be set.
    helpless: bool,
}

pub fn run() -> io::Result<()> {
    let watched = [TIME, "Device.DHCPv4.Client.", "Device.DHCPv6.Client.", "Device.IP.Interface."];
    let mut bus = Bus::<Heard>::open(defs(), &watched, || {})?;
    let tell = bus.teller();
    let built = std::env::var("DOT1OS_BUILT").ok().and_then(|text| text.parse().ok()).unwrap_or(BUILT);
    let now = Instant::now();
    let mut times = Times {
        keeper: Keeper::new(dot1os_clock::is_right(), now),
        asked: Vec::new(),
        list: 0,
        round: Round::default(),
        threads: 0,
        due: now,
        built: Duration::from_secs(built),
        in_use: String::new(),
        thin: 0,
        helpless: false,
    };
    let (mut on, mut networks) = (true, Vec::new());
    loop {
        let now = Instant::now();
        let clients = Client::all(&bus.values);
        if on != Wanted::read(&bus.values, TIME).Enable {
            on = !on;
            // Turned on again it may jump, which is the way out when it believed a liar at the start.
            times.keeper = Keeper::new(false, now);
            times.start_over(Vec::new(), now);
            if !on {
                let _ = dot1os_clock::not_right();
            }
        }
        let wanted = if on { sources(&bus.values) } else { Vec::new() };
        // A network that comes up may be the way to them.
        let up = Network::all(&bus.values).into_iter().filter(|(_, network)| &*network.Status == "Up");
        let up = up.map(|(row, _)| row).collect::<Vec<_>>();
        if !times.asked.iter().map(|one| &one.source).eq(&wanted) {
            times.start_over(wanted, now);
        } else if up != networks {
            times.due = now;
        }
        networks = up;

        let polls = clients.iter().filter(|(_, client)| client.Enable);
        let polls = polls.map(|(_, client)| (client.MinPoll.0 as u8, client.MaxPoll.0 as u8));
        let polls = polls.reduce(|all, one| (all.0.min(one.0), all.1.min(one.1))).unwrap_or((6, 10));
        if times.round.until.is_some_and(|until| times.round.waiting == 0 || until <= now) {
            let act = times.conclude(polls, now)?;
            times.carry_out(act, now);
        }
        if times.round.until.is_none() && times.due <= now && times.threads == 0 {
            times.ask(&tell, now);
        }

        bus.say(TIME, &times.now(on))?;
        for (row, client) in &clients {
            bus.say(row, &times.client(row, on && client.Enable))?;
        }
        let next = times.round.until.unwrap_or(if times.threads == 0 { times.due } else { now + SAID });
        let wait = if times.asked.is_empty() { SAID } else { next.saturating_duration_since(now).min(SAID) };
        if let Next::Own(heard) = bus.next(wait)? {
            times.heard(heard, Instant::now());
        }
    }
}

impl Times {
    /// Other servers are to be asked, and at once.
    fn start_over(&mut self, sources: Vec<Source>, now: Instant) {
        self.asked =
            sources.into_iter().map(|source| Asked { source, rest: None, sample: None, agreed: None }).collect();
        (self.list, self.round, self.due) = (self.list.wrapping_add(1), Round::default(), now);
        self.thin = 0;
    }

    fn ask(&mut self, tell: &(impl Fn(Heard) -> bool + Send + Clone + 'static), now: Instant) {
        for (index, one) in self.asked.iter_mut().enumerate() {
            one.sample = None;
            if one.rest.is_some_and(|rest| now < rest) {
                continue;
            }
            let (list, source, tell, built) = (self.list, one.source.clone(), tell.clone(), self.built);
            // Looking up a name takes as long as it takes, and nothing here waits for it.
            let started = std::thread::Builder::new().name("ask".into()).spawn(move || {
                tell((list, index, ask::ask(&source, built)));
            });
            if started.is_ok() {
                (self.round.asked, self.round.waiting) = (self.round.asked + 1, self.round.waiting + 1);
                self.threads += 1;
            }
        }
        self.round.until = Some(now + ROUND);
    }

    fn heard(&mut self, (list, index, outcome): Heard, now: Instant) {
        self.threads -= 1;
        // Somebody of a list that is no longer there, or who was too late.
        let Some(until) = self.round.until.filter(|_| list == self.list) else { return };
        let Some(one) = self.asked.get_mut(index) else { return };
        self.round.waiting -= 1;
        match outcome {
            Outcome::Time(sample) => {
                one.sample = Some(sample);
                self.round.until = Some(until.min(now + OTHERS));
            }
            Outcome::LessOften => one.rest = Some(now + REST),
            Outcome::Never => one.rest = Some(now + LONG_REST),
            Outcome::Nothing => {}
        }
    }

    /// Everybody has answered, or had the time to. It says what is to be done with the clock, and touches nothing.
    fn conclude(&mut self, polls: (u8, u8), now: Instant) -> io::Result<Act> {
        let asked = std::mem::take(&mut self.round).asked;
        let (which, samples): (Vec<_>, Vec<_>) =
            self.asked.iter().enumerate().filter_map(|(index, one)| Some((index, one.sample?))).unzip();
        let is_few = !samples.is_empty() && samples.len() * 2 <= asked;
        let is_thin = is_few && !self.keeper.is_set() && self.thin < THIN;
        self.thin += u32::from(is_thin);
        let chosen = keeper::choose(&samples).filter(|_| !is_thin);
        for one in &mut self.asked {
            one.agreed = Some(false);
        }
        if let Some((best, agree)) = &chosen {
            for (place, index) in which.iter().enumerate() {
                self.asked[*index].agreed = Some(agree[place]);
                if samples[place] == *best {
                    self.in_use = self.asked[*index].source.name.clone();
                }
            }
        } else if samples.len() > 1 && !is_thin {
            eprintln!("time: the servers do not agree, and none is believed");
        }
        let best = chosen.map(|(best, _)| best);
        let before = self.keeper.state;
        let act = self.keeper.round(best, polls, now);
        if self.keeper.state == State::Doubt && before != State::Doubt {
            eprintln!("time: the servers say something that cannot be, and are not followed");
        }
        // A tenth more or less by chance, so that a town does not ask at once after a power cut.
        let wait = if is_thin { AFTER_THIN } else { Duration::from_secs(1 << self.keeper.every) };
        self.due = now + wait.mul_f64(0.9 + 0.2 * f64::from(random()?) / f64::from(u32::MAX));
        Ok(act)
    }

    /// Does it to the clock of this machine.
    fn carry_out(&mut self, act: Act, now: Instant) {
        let Err(error) = self.act(act, now) else { return };
        // Something else keeps this clock. Whether it is right was measured all the same.
        if let Act::Jump(offset) | Act::Creep(offset) = act
            && offset.abs() >= 1_000_000_000
        {
            self.keeper.state = State::Doubt;
            if !std::mem::replace(&mut self.helpless, true) {
                eprintln!("time: the clock is wrong and cannot be set: {error}");
            }
        }
    }

    fn act(&self, act: Act, now: Instant) -> io::Result<()> {
        let error = self.keeper.error(now).unwrap_or_default();
        match act {
            Act::Nothing if self.keeper.state == State::Right => dot1os_clock::still_right(error),
            Act::Nothing => Ok(()),
            Act::Jump(offset) => {
                let clock = dot1os_clock::read();
                let by = Duration::from_nanos(offset.unsigned_abs());
                dot1os_clock::jump(if offset < 0 { clock.saturating_sub(by) } else { clock + by })?;
                eprintln!("time: the clock is set, from {}", self.in_use);
                dot1os_clock::steer(0, self.keeper.every, error)
            }
            Act::Steer(offset) => dot1os_clock::steer(offset / 1000, self.keeper.every, error),
            Act::Creep(offset) => {
                dot1os_clock::creep(offset / 1000)?;
                dot1os_clock::still_right(error + Duration::from_nanos(offset.unsigned_abs()))
            }
            Act::Lose => dot1os_clock::not_right(),
        }
    }

    fn now(&self, on: bool) -> Now {
        let status = match self.keeper.state {
            _ if !on => Status::Disabled,
            State::Right => Status::Synchronized,
            State::Unknown | State::Creeping => Status::Unsynchronized,
            State::Doubt => Status::Error,
        };
        Now { Status: status, CurrentLocalTime: Time::now() }
    }

    fn client(&self, row: &str, on: bool) -> ClientNow {
        let mine = || self.asked.iter().filter(|one| one.source.row.as_deref() == Some(row));
        let status = match mine().filter_map(|one| one.agreed).max() {
            _ if !on => ClientStatus::Disabled,
            None => ClientStatus::Unsynchronized,
            Some(true) if self.keeper.state == State::Right => ClientStatus::Synchronized,
            Some(true) => ClientStatus::Unsynchronized,
            Some(false) => ClientStatus::Failed,
        };
        let in_use = mine().find(|one| status == ClientStatus::Synchronized && one.source.name == self.in_use);
        ClientNow { Status: status, ServerInUse: in_use.map(|one| one.source.name.clone()).unwrap_or_default().into() }
    }
}

/// What a server says, for `make fuzz`. The first bytes are the secret of the question, or it would look
/// no further.
#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    let Some(secret) = bytes.get(24..32) else { return };
    let secret = u64::from_be_bytes(secret.try_into().unwrap());
    if let Some(packet::Answer::Time(stamps)) = packet::read(bytes, secret) {
        for (clock, took) in [(0, 0), (1_800_000_000, 1), (u64::MAX, 3), (4_000_000_000, 1000)] {
            if let Some(sample) = stamps.sample(Duration::from_secs(clock), Duration::from_millis(took)) {
                let now = Instant::now();
                let chosen = keeper::choose(&[sample, Sample { offset: 0, error: 0 }, sample]);
                assert!(chosen.is_some_and(|(best, _)| best.error >= 0));
                Keeper::new(true, now).round(Some(sample), (6, 10), now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(text: &str) -> Values {
        let network =
            "IP.Interface.1.Name=eth0 IP.Interface.1.Status=Up IP.Interface.3.Name=eth0.9 IP.Interface.3.Status=Up ";
        let all = format!("{network}{text}");
        all.split_whitespace()
            .filter_map(|part| part.split_once('='))
            .map(|(name, value)| (format!("Device.{name}"), value.to_string()))
            .collect()
    }

    fn names(text: &str) -> Vec<String> {
        let shown = |source: Source| format!("{}@{}", source.name, source.port.unwrap_or_default());
        sources(&values(text)).into_iter().map(shown).collect()
    }

    const PROVIDERS: &str = "
        DHCPv4.Client.1.Interface=Device.IP.Interface.1 DHCPv4.Client.1.ReqOption.1.Enable=true DHCPv4.Client.1.ReqOption.1.Tag=42 DHCPv4.Client.1.ReqOption.1.Value=c0000201c0000202
        DHCPv4.Client.2.Interface=Device.IP.Interface.3 DHCPv4.Client.2.ReqOption.1.Enable=true DHCPv4.Client.2.ReqOption.1.Tag=42 DHCPv4.Client.2.ReqOption.1.Value=c0000201
        DHCPv6.Client.1.Interface=Device.IP.Interface.1 DHCPv6.Client.1.ReceivedOption.1.Tag=56 DHCPv6.Client.1.ReceivedOption.1.Value=0001001020010db80000000000000000000000010003000e0474696d65076578616d706c6500 ";

    #[test]
    fn a_controller_comes_first_then_the_providers_and_then_the_model() {
        let model = "Time.Client.1.Servers=model.example Time.Client.1.X_ISPX-CO_AfterDHCP=true ";
        let set = "Time.Client.4.Servers=a.example,b.example,a.example Time.Client.5.Servers=c.example Time.Client.5.Interface=Device.IP.Interface.3 ";
        assert_eq!(names(&format!("{PROVIDERS}{model}{set}")), ["a.example@", "b.example@", "c.example@eth0.9"]);
        // Each is asked in the network of whoever named it, and two networks can have the same address.
        let providers =
            ["192.0.2.1@eth0", "192.0.2.2@eth0", "192.0.2.1@eth0.9", "2001:db8::1@eth0", "time.example@eth0"];
        assert_eq!(names(&format!("{PROVIDERS}{model}")), providers);
        assert_eq!(
            names(&format!("{PROVIDERS}{model}{set}Time.Client.4.Enable=false Time.Client.5.Enable=false")),
            providers
        );
        assert_eq!(names(model), ["model.example@"]);
        assert_eq!(names(""), [""; 0], "nobody is asked whom nobody named");
        assert_eq!(
            names(
                "Time.Client.1.Servers=a.example Time.Client.1.Interface=Device.IP.Interface.7 IP.Interface.7.Status=Down"
            ),
            [""; 0]
        );
        assert_eq!(names("Time.Client.1.Servers=1,2,3,4,5,6,7,8 Time.Client.2.Servers=9").len(), MOST);
    }

    fn times(names: &[&str]) -> Times {
        let now = Instant::now();
        let mut times = Times {
            keeper: Keeper::new(false, now),
            asked: Vec::new(),
            list: 0,
            round: Round::default(),
            threads: 0,
            due: now,
            built: Duration::ZERO,
            in_use: String::new(),
            thin: 0,
            helpless: false,
        };
        let source =
            |name: &&str| Source { name: name.to_string(), number: 123, port: None, row: Some(name.to_string()) };
        times.start_over(names.iter().map(source).collect(), now);
        times
    }

    #[test]
    fn a_round_waits_a_little_for_the_others() {
        let (mut times, now) = (times(&["one", "two"]), Instant::now());
        (times.round, times.threads) = (Round { asked: 2, waiting: 2, until: Some(now + ROUND) }, 3);
        times.heard((times.list - 1, 0, Outcome::Never), now);
        assert_eq!((times.round.waiting, times.threads), (2, 2), "that was an answer to an older list");
        assert!(times.asked[0].rest.is_none());
        times.heard((times.list, 0, Outcome::Time(Sample { offset: 0, error: 1 })), now);
        assert_eq!((times.round.waiting, times.round.until), (1, Some(now + OTHERS)));
        times.heard((times.list, 1, Outcome::Never), now);
        assert_eq!((times.round.waiting, times.threads, times.asked[1].rest), (0, 0, Some(now + LONG_REST)));
    }

    /// The one that lies is the first to answer, and the others are slow.
    #[test]
    fn whoever_answers_alone_is_not_believed_at_once() {
        let (mut times, now) = (times(&["liar", "two", "three"]), Instant::now());
        let mut round = |answers: usize| {
            times.round.asked = 3;
            for (place, one) in times.asked.iter_mut().enumerate() {
                one.sample = (place < answers).then_some(Sample { offset: 9_000_000_000, error: 1000 });
            }
            times.conclude((6, 10), now).unwrap()
        };
        // Before there is a network nobody answers, and that uses nothing up.
        assert!((0..9).all(|_| round(0) == Act::Nothing));
        assert!((0..THIN).all(|_| round(1) == Act::Nothing));
        // The others may be gone for good.
        assert_eq!(round(1), Act::Jump(9_000_000_000));
        // After that one is enough, because the clock does not jump any more.
        assert_eq!(round(1), Act::Creep(9_000_000_000));
    }

    #[test]
    fn each_client_says_whether_its_servers_were_right() {
        let (mut times, now) = (times(&["one", "two", "liar"]), Instant::now());
        assert_eq!(times.client("one", true).Status, ClientStatus::Unsynchronized);
        for (one, offset) in times.asked.iter_mut().zip([0, 5, 70_000_000_000]) {
            one.sample = Some(Sample { offset, error: 1000 - offset % 7 });
        }
        assert!(matches!(times.conclude((6, 10), now), Ok(Act::Steer(0..=5))));
        assert_eq!((times.now(true).Status, times.now(false).Status), (Status::Synchronized, Status::Disabled));
        assert_eq!(times.client("one", true).Status, ClientStatus::Synchronized);
        assert_eq!(times.client("liar", true).Status, ClientStatus::Failed);
        assert_eq!(times.client("one", false).Status, ClientStatus::Disabled);
        assert_eq!(&*times.client("two", true).ServerInUse, "two");
        let wait = times.due.duration_since(now).as_secs_f64();
        assert!((57.0..=71.0).contains(&wait), "{wait}");
    }
}
