//! Which device belongs on another radio, and how it is made to go (decision 0028). It touches
//! nothing: it is told who is where, and says what to do about it.
//!
//! No band has a name here. A higher frequency carries more and does not reach as far, and that
//! is all there is to it.

use crate::plan::Network;
use dot1os_sdk::{Mac, choice};
use std::time::{Duration, Instant};

/// How often it is looked who is where.
pub const LOOK: Duration = Duration::from_secs(5);
/// How long a device has to be in the wrong place. Once can be somebody who walks past a door.
const SURE: Duration = Duration::from_millis(4500);
/// A device that carries more than this, in bits a second, is in the middle of something. It is
/// left where it is until that is over, unless it is hardly heard any more.
const BUSY: u64 = 6_000_000;
/// How long a device has to follow when it is asked.
pub const ASKED: Duration = Duration::from_secs(5);
/// How long it is then kept off the radio that it would not leave.
const KEPT_OFF: Duration = Duration::from_secs(10);
/// How long a device is left alone after a move, after one that failed, and after several.
const MOVED: Duration = Duration::from_secs(60);
const FAILED: Duration = Duration::from_secs(300);
const PING_PONG_WINDOW: Duration = Duration::from_secs(600);
const PING_PONG_BACKOFF: Duration = Duration::from_secs(1800);
const GIVEN_UP: Duration = Duration::from_secs(24 * 3600);
const TRIES: u32 = 3;
/// How much better than weak it has to be on a faster radio, in dB. Without room between the two
/// a device would go back and forth.
const ROOM: i32 = 8;
const MOST: usize = 256;

/// What the provider wants of a radio, by the numbers that TR-181 has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Policy {
    /// Nobody is moved away from it.
    Never,
    /// A device is asked, and may stay.
    Ask,
    Force,
}

/// One name on one radio that is on the air.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub network: Network,
    pub band: String,
    /// In MHz.
    pub frequency: u32,
    pub channel: u32,
    pub only_wpa3: bool,
    pub policy: Policy,
    /// Below this, in dBm, a device is better off elsewhere.
    pub weak: i32,
}

/// What a device says that it can do.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Can {
    pub bands: Vec<String>,
    /// Whether it joined with WPA3.
    pub wpa3: bool,
    /// Whether it can be asked to move.
    pub be_asked: bool,
}

/// What to do. The first of each is the port that the device is on.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// Ask it to go there, and say that it will be disconnected if it is to be forced.
    Ask {
        port: String,
        who: Mac,
        to: Box<Place>,
        force: bool,
    },
    /// Disconnect it, and do not let it back for now.
    KeepOff {
        port: String,
        who: Mac,
    },
    LetBack {
        port: String,
        who: Mac,
    },
    /// It is somewhere else, and did not say goodbye here.
    Forget {
        port: String,
        who: Mac,
    },
}

/// How often it was tried, and what came of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub asked: u64,
    pub followed: u64,
    pub stayed: u64,
    pub forced: u64,
    pub gave_in: u64,
    pub came_back: u64,
}

choice!(
    /// How a move ended.
    Outcome {
        Moved,
        /// It was only asked, and did not go.
        Stayed,
        /// It tried another radio and did not get in.
        CouldNotJoin,
        /// It did not try another one.
        CameBack,
        /// It is nowhere.
        Gone,
    }
);

/// A move that is over.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub who: Mac,
    pub from: [u8; 6],
    /// Nothing if it did not work.
    pub to: Option<[u8; 6]>,
    pub forced: bool,
    pub took: Duration,
    /// How loud it was, in dBm.
    pub before: i32,
    pub after: Option<i32>,
    pub outcome: Outcome,
}

struct Move {
    from: Place,
    to: Place,
    started: Instant,
    signal: i32,
    could_not_join: bool,
    /// Whether it is made to go if it does not follow.
    force: bool,
    until: Instant,
    kept_off: bool,
}

/// Where a device should go, since when, and how many bytes it had carried then.
struct Should {
    to: String,
    since: Instant,
    carried: Option<u64>,
}

struct Device {
    who: Mac,
    can: Option<(String, Can)>,
    /// The bands that it was seen on, for one that does not say what it can do.
    seen: Vec<String>,
    should: Option<Should>,
    moving: Option<Move>,
    failures: u32,
    rests: Option<Instant>,
    last_moved: Option<(String, Instant, u32)>,
}

/// What can be asked of a device on a port. A back end leaves out what it does not know.
pub trait About {
    fn can(&mut self, _port: &str, _who: Mac) -> Can {
        Can::default()
    }

    /// How many bytes went to it and came from it.
    fn carried(&mut self, _port: &str, _who: Mac) -> Option<u64> {
        None
    }

    /// When it joined. A higher number is later.
    fn joined(&mut self, _port: &str, _who: Mac) -> Option<u64> {
        None
    }
}

#[derive(Default)]
pub struct Steering {
    devices: Vec<Device>,
    pub counts: Counts,
    /// The moves that ended since somebody took them from here.
    pub ended: Vec<Record>,
}

/// Whether a device on one finds the same network on the other. It joins with the same
/// password, or it would have to ask somebody.
fn same_network(one: &Network, other: &Network) -> bool {
    let same = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
    one.name == other.name && (same(&one.wpa2, &other.wpa2) || same(&one.wpa3, &other.wpa3))
}

/// How loud a device would be there, by how much sooner a higher frequency fades.
fn there(signal: i32, from: &Place, to: &Place) -> i32 {
    signal + (20.0 * (from.frequency as f32 / to.frequency as f32).log10()).round() as i32
}

/// The better place for a device, if there is one.
fn better<'a>(at: &Place, signal: i32, places: &'a [Place], usable: impl Fn(&Place) -> bool) -> Option<&'a Place> {
    let others = places.iter().filter(|to| to.band != at.band && same_network(&at.network, &to.network));
    let others = others.filter(|to| usable(to));
    if signal >= at.weak {
        let faster = others.filter(|to| to.frequency > at.frequency && there(signal, at, to) >= to.weak + ROOM);
        return faster.max_by_key(|to| to.frequency);
    }
    // The fastest of those that reach it, or else the one that reaches farthest.
    let farther = others.filter(|to| to.frequency < at.frequency).collect::<Vec<_>>();
    let good = farther.iter().filter(|to| there(signal, at, to) >= to.weak).max_by_key(|to| to.frequency);
    good.or(farther.iter().min_by_key(|to| to.frequency)).copied()
}

impl Steering {
    /// When the next step of a move is due.
    pub fn due(&self) -> Option<Instant> {
        self.devices.iter().filter_map(|device| Some(device.moving.as_ref()?.until)).min()
    }

    /// It tried another radio, and did not get in. Then it is not kept off its old one any longer,
    /// or it would have none.
    pub fn could_not_join(&mut self, who: Mac, now: Instant) {
        let moving =
            self.devices.iter_mut().filter(|device| device.who == who).filter_map(|device| device.moving.as_mut());
        moving.filter(|moving| moving.kept_off).for_each(|moving| (moving.until, moving.could_not_join) = (now, true));
    }

    /// Takes in who is where and how loud, by the port, and says what to do. What else it has to
    /// know of a device, it asks.
    pub fn look(
        &mut self,
        now: Instant,
        places: &[Place],
        found: &[(String, Mac, i32)],
        about: &mut dyn About,
    ) -> Vec<Act> {
        let mut acts = Vec::new();
        for (port, who, _) in found {
            let Some(place) = places.iter().find(|place| place.network.device == *port) else { continue };
            let at = match self.devices.iter().position(|device| device.who == *who) {
                Some(at) => at,
                None if self.devices.len() >= MOST => continue,
                None => {
                    let (seen, who) = (Vec::new(), *who);
                    let device = Device {
                        who,
                        can: None,
                        seen,
                        should: None,
                        moving: None,
                        failures: 0,
                        rests: None,
                        last_moved: None,
                    };
                    self.devices.push(device);
                    self.devices.len() - 1
                }
            };
            let device = &mut self.devices[at];
            if !device.seen.contains(&place.band) {
                device.seen.push(place.band.clone());
            }
        }
        for device in &mut self.devices {
            let at = found.iter().filter(|(_, who, _)| *who == device.who).collect::<Vec<_>>();
            if let Some(moving) = device.moving.take() {
                device.moving = go_on(moving, device, now, places, &at, &mut self.counts, &mut acts, &mut self.ended);
                continue;
            }
            // It went to another radio by itself and did not say goodbye. The last one it joined counts.
            let last =
                at.iter().max_by_key(|(port, who, _)| if at.len() > 1 { about.joined(port, *who) } else { None });
            let Some((port, who, signal)) = last else {
                device.should = None;
                continue;
            };
            let here = places.iter().find(|place| place.network.device == *port);
            for (old, ..) in at.iter().filter(|(old, ..)| old != port) {
                let there = places.iter().find(|place| place.network.device == *old);
                if here.zip(there).is_some_and(|(here, there)| same_network(&here.network, &there.network)) {
                    acts.push(Act::Forget { port: old.clone(), who: *who });
                }
            }
            let Some(place) = places.iter().find(|place| place.network.device == *port) else { continue };
            if place.policy == Policy::Never || device.rests.is_some_and(|until| now < until) {
                device.should = None;
                continue;
            }
            if device.can.as_ref().is_none_or(|(at, _)| at != port) {
                device.can = Some((port.clone(), about.can(port, *who)));
            }
            let can = device.can.as_ref().map(|(_, can)| can.clone()).unwrap_or_default();
            // Many phones do not say which bands they have. What has a higher one has the lower ones
            // too. The other way round nobody knows, so such a device is asked, and not made to go.
            let known = |to: &Place| can.bands.contains(&to.band) || device.seen.contains(&to.band);
            let silent = can.bands.is_empty();
            let usable = |to: &Place| {
                let may = known(to) || silent && (to.frequency < place.frequency || can.be_asked);
                may && (can.wpa3 || !to.only_wpa3)
            };
            let Some(to) = better(place, *signal, places, usable) else {
                device.should = None;
                continue;
            };
            let Some(before) = device.should.as_ref().filter(|should| should.to == to.network.device) else {
                let (to, carried) = (to.network.device.clone(), about.carried(port, *who));
                device.should = Some(Should { to, since: now, carried });
                continue;
            };
            let waited = now.duration_since(before.since);
            if waited < SURE {
                continue;
            }
            let since = about.carried(port, *who);
            let bytes = since.zip(before.carried).map_or(0, |(now, before)| now.saturating_sub(before));
            if *signal >= place.weak && bytes * 8000 / (waited.as_millis() as u64) > BUSY {
                device.should = Some(Should { to: to.network.device.clone(), since: now, carried: since });
                continue;
            }
            device.should = None;
            let force = place.policy == Policy::Force && (known(to) || to.frequency < place.frequency);
            let (from, port, who) = (place.clone(), port.clone(), *who);
            let kept_off = !can.be_asked;
            if can.be_asked {
                self.counts.asked += 1;
                acts.push(Act::Ask { port, who, to: Box::new(to.clone()), force });
            } else if force {
                self.counts.forced += 1;
                acts.push(Act::KeepOff { port, who });
            } else {
                continue;
            }
            let until = now + if kept_off { KEPT_OFF } else { ASKED };
            let (started, signal, could_not_join) = (now, *signal, false);
            device.moving =
                Some(Move { from, to: to.clone(), started, signal, could_not_join, until, kept_off, force });
        }
        let known = |device: &Device| {
            let here = found.iter().any(|(_, who, _)| *who == device.who);
            here || device.moving.is_some() || device.rests.is_some_and(|until| now < until)
        };
        self.devices.retain(known);
        acts
    }
}

/// The next step of a move, and what it became if that is not its end.
#[allow(clippy::too_many_arguments)]
fn go_on(
    mut moving: Move,
    device: &mut Device,
    now: Instant,
    places: &[Place],
    at: &[&(String, Mac, i32)],
    counts: &mut Counts,
    acts: &mut Vec<Act>,
    ended: &mut Vec<Record>,
) -> Option<Move> {
    let (from, who) = (moving.from.network.device.clone(), device.who);
    let still_here = at.iter().any(|(port, ..)| *port == from);
    // Any other radio with this network will do.
    let elsewhere = at.iter().filter(|(port, ..)| *port != from).find_map(|(port, _, signal)| {
        let place = places.iter().find(|place| place.network.device == *port)?;
        same_network(&place.network, &moving.to.network).then_some((place.network.mac, *signal))
    });
    let mut end = |moving: &Move, outcome| {
        ended.push(Record {
            who,
            from: moving.from.network.mac,
            to: elsewhere.map(|(mac, _)| mac),
            forced: moving.kept_off,
            took: now.duration_since(moving.started),
            before: moving.signal,
            after: elsewhere.map(|(_, signal)| signal),
            outcome,
        });
    };
    if elsewhere.is_some() {
        end(&moving, Outcome::Moved);
        *if moving.kept_off { &mut counts.gave_in } else { &mut counts.followed } += 1;
        if moving.kept_off {
            acts.push(Act::LetBack { port: from.clone(), who });
        } else if still_here {
            acts.push(Act::Forget { port: from.clone(), who });
        }
        let repeats = match &device.last_moved {
            Some((prev_from, prev_at, prev_n))
                if *prev_from == from && now.saturating_duration_since(*prev_at) < PING_PONG_WINDOW =>
            {
                prev_n + 1
            }
            _ => 1,
        };
        device.last_moved = Some((from, now, repeats));
        let cooldown = match repeats {
            1 => MOVED,
            2 => FAILED,
            _ => PING_PONG_BACKOFF,
        };
        (device.failures, device.rests) = (0, Some(now + cooldown));
        return None;
    }
    if now < moving.until {
        return Some(moving);
    }
    if moving.kept_off {
        counts.came_back += 1;
        acts.push(Act::LetBack { port: from, who });
        let outcome = match (moving.could_not_join, still_here) {
            (true, _) => Outcome::CouldNotJoin,
            (_, true) => Outcome::CameBack,
            _ => Outcome::Gone,
        };
        end(&moving, outcome);
    } else {
        counts.stayed += 1;
        if moving.force {
            counts.forced += 1;
            acts.push(Act::KeepOff { port: from, who });
            (moving.kept_off, moving.until) = (true, now + KEPT_OFF);
            return Some(moving);
        }
        end(&moving, if still_here { Outcome::Stayed } else { Outcome::Gone });
    }
    device.failures += 1;
    let given_up = device.failures >= TRIES;
    device.rests = Some(now + if given_up { GIVEN_UP } else { FAILED });
    if given_up {
        device.failures = 0;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: Mac = Mac([2, 0, 0, 0, 0, 9]);

    fn place(port: &str, frequency: u32, policy: Policy) -> Place {
        let network = Network {
            device: port.into(),
            name: "Home".into(),
            wpa2: Some("password".into()),
            wpa3: Some("password".into()),
            ..Network::default()
        };
        let band = format!("{}GHz", frequency / 1000);
        Place { network, band, frequency, channel: 1, only_wpa3: frequency > 5900, policy, weak: -75 }
    }

    fn can(bands: &[&str], be_asked: bool) -> Can {
        Can { bands: bands.iter().map(|band| band.to_string()).collect(), wpa3: false, be_asked }
    }

    /// Looks every five seconds, with the phone on these ports, and returns what was done.
    struct Home(Steering, Vec<Place>, Can, Instant, u64);

    impl About for (Can, u64) {
        fn can(&mut self, _: &str, _: Mac) -> Can {
            self.0.clone()
        }

        fn carried(&mut self, _: &str, _: Mac) -> Option<u64> {
            Some(self.1)
        }

        /// Whoever is on both came to 2.4 GHz last.
        fn joined(&mut self, port: &str, _: Mac) -> Option<u64> {
            Some(if port == "two" { 200 } else { 100 })
        }
    }

    impl Home {
        fn new(policy: Policy, can: Can) -> Home {
            let places = [("two", 2412), ("five", 5180), ("six", 6115)].map(|(port, at)| place(port, at, policy));
            Home(Steering::default(), places.into(), can, Instant::now(), 0)
        }

        fn at(&mut self, seconds: u64, all: &[(&str, i32)]) -> Vec<Act> {
            let found = all.iter().map(|(port, signal)| (port.to_string(), PHONE, *signal)).collect::<Vec<_>>();
            let mut about = (self.2.clone(), self.4);
            self.0.look(self.3 + Duration::from_secs(seconds), &self.1, &found, &mut about)
        }
    }

    fn keep_off(port: &str) -> Act {
        Act::KeepOff { port: port.into(), who: PHONE }
    }

    fn let_back(port: &str) -> Act {
        Act::LetBack { port: port.into(), who: PHONE }
    }

    #[test]
    fn a_device_goes_where_it_belongs() {
        let all = [2412, 5180, 6115].map(|at| place(&at.to_string(), at, Policy::Force));
        let to = |at: usize, signal, wpa3: bool| {
            better(&all[at], signal, &all, |to| wpa3 || !to.only_wpa3).map(|to| to.frequency)
        };
        // Close by, and then farther away.
        assert_eq!((to(0, -40, false), to(0, -40, true)), (Some(5180), Some(6115)));
        assert_eq!((to(0, -59, false), to(0, -62, false)), (Some(5180), None));
        assert_eq!((to(1, -70, false), to(1, -76, false), to(1, -90, false)), (None, Some(2412), Some(2412)));
        // Weak in the highest band, the middle one is hardly better, and the lowest one is.
        assert_eq!((to(2, -76, true), to(2, -78, true)), (Some(5180), Some(2412)));
        // Wherever it was sent, it does not come straight back.
        for signal in -95..-75 {
            assert_eq!(to(0, there(signal, &all[1], &all[0]), false), None, "{signal}");
        }
        let mut other = all.clone();
        other[1].network.name = "Guest".into();
        assert_eq!(better(&other[0], -40, &other, |to| !to.only_wpa3), None);
        other[1] = all[1].clone();
        (other[1].network.wpa2, other[1].network.wpa3) = (Some("another".into()), None);
        assert_eq!(better(&other[0], -40, &other, |to| !to.only_wpa3), None, "it has not that password");
    }

    #[test]
    fn it_is_asked_and_then_forced() {
        let mut home = Home::new(Policy::Force, can(&["5GHz"], true));
        assert_eq!(home.at(0, &[("two", -40)]), [], "once is not enough");
        let asked = home.at(5, &[("two", -40)]);
        assert!(matches!(&asked[..], [Act::Ask { to, force: true, .. }] if to.network.device == "five"), "{asked:?}");
        assert_eq!(home.at(8, &[("two", -40)]), [], "it has time");
        assert_eq!(home.at(10, &[("two", -40)]), [keep_off("two")]);
        assert_eq!(home.at(12, &[]), []);
        assert_eq!(home.at(13, &[("five", -48)]), [let_back("two")]);
        assert_eq!(home.0.counts, Counts { asked: 1, stayed: 1, forced: 1, gave_in: 1, ..Counts::default() });
        let [ended] = &home.0.ended[..] else { panic!("one move, though it took two steps") };
        assert_eq!((ended.forced, ended.took, ended.outcome), (true, Duration::from_secs(8), Outcome::Moved));
        assert_eq!((ended.before, ended.after), (-40, Some(-48)));
        assert_eq!((home.at(18, &[("five", -90)]), home.at(23, &[("five", -90)])), (vec![], vec![]), "it rests");
        assert_eq!(home.at(80, &[("five", -90)]), []);
        assert_eq!(home.at(85, &[("five", -90)]).len(), 1);
        let forget = Act::Forget { port: "five".into(), who: PHONE };
        assert_eq!(home.at(87, &[("five", -90), ("two", -83)]), [forget], "it followed, and said nothing");
        assert_eq!(home.0.counts.followed, 1);
    }

    #[test]
    fn one_that_will_not_go_is_let_back_and_left_alone() {
        let mut home = Home::new(Policy::Force, can(&["5GHz"], false));
        let mut now = 0;
        for _ in 0..TRIES {
            home.at(now, &[("two", -40)]);
            assert_eq!(home.at(now + 5, &[("two", -40)]), [keep_off("two")], "it cannot be asked");
            assert_eq!(home.at(now + 15, &[]), [let_back("two")]);
            now += 15 + FAILED.as_secs();
        }
        for later in [now, now + 5, now + 3600] {
            assert_eq!(home.at(later, &[("two", -40)]), []);
        }
        assert_eq!(home.0.counts.came_back, 3);
        assert_eq!(home.at(now + 90_000, &[("two", -40)]), []);
        assert_eq!(home.at(now + 90_005, &[("two", -40)]), [keep_off("two")], "a day later");
    }

    #[test]
    fn one_that_cannot_get_in_elsewhere_is_let_back_at_once() {
        let mut home = Home::new(Policy::Force, can(&["5GHz"], false));
        home.at(0, &[("two", -40)]);
        assert_eq!(home.at(5, &[("two", -40)]), [keep_off("two")]);
        home.0.could_not_join(Mac([2, 0, 0, 0, 0, 8]), home.3 + Duration::from_secs(6));
        assert_eq!(home.at(6, &[]), [], "that was somebody else");
        home.0.could_not_join(PHONE, home.3 + Duration::from_secs(6));
        assert_eq!((home.at(6, &[]), home.0.counts.came_back), (vec![let_back("two")], 1));
        assert_eq!((home.0.ended[0].outcome, home.0.ended[0].to), (Outcome::CouldNotJoin, None));
        assert_eq!((home.at(10, &[("two", -40)]), home.at(15, &[("two", -40)])), (vec![], vec![]), "it rests");
    }

    #[test]
    fn one_that_went_by_itself_is_forgotten_where_it_was() {
        let mut home = Home::new(Policy::Force, can(&["5GHz"], true));
        let forget = Act::Forget { port: "five".into(), who: PHONE };
        assert_eq!(home.at(0, &[("five", -50), ("two", -40)]), [forget]);
        // And where it is now counts.
        assert!(matches!(home.at(5, &[("two", -40)])[..], [Act::Ask { .. }]));
        // Another network is another matter.
        let mut home = Home::new(Policy::Never, can(&["5GHz"], true));
        home.1[1].network.name = "Guest".into();
        assert_eq!(home.at(0, &[("five", -50), ("two", -40)]), []);
    }

    #[test]
    fn one_that_is_busy_is_left_until_it_is_done() {
        let mut home = Home::new(Policy::Force, can(&["2GHz", "5GHz"], true));
        // Four megabytes in five seconds are more than six megabits a second.
        for look in 0..4 {
            home.4 = look * 4_000_000;
            assert_eq!(home.at(look * 5, &[("two", -40)]), [], "look {look}");
        }
        // A little goes on all the time.
        home.4 += 500_000;
        assert_eq!(home.at(20, &[("two", -40)]).len(), 1);
        // One that is hardly heard is moved whatever it does.
        let mut home = Home::new(Policy::Force, can(&["2GHz", "5GHz"], true));
        home.at(0, &[("five", -80)]);
        home.4 = 40_000_000;
        assert_eq!(home.at(5, &[("five", -80)]).len(), 1);
        // Another look in between, for somebody else, proves nothing.
        let mut home = Home::new(Policy::Force, can(&["5GHz"], true));
        assert_eq!((home.at(0, &[("two", -40)]), home.at(1, &[("two", -40)])), (vec![], vec![]));
        assert_eq!(home.at(5, &[("two", -40)]).len(), 1);
    }

    #[test]
    fn a_provider_can_have_it_ask_only_or_not_at_all() {
        let mut home = Home::new(Policy::Ask, can(&["5GHz"], true));
        home.at(0, &[("two", -40)]);
        assert!(matches!(home.at(5, &[("two", -40)])[..], [Act::Ask { force: false, .. }]));
        assert_eq!((home.at(10, &[("two", -40)]), home.0.counts.stayed), (vec![], 1));
        for (policy, able) in [(Policy::Never, can(&["5GHz"], true)), (Policy::Ask, can(&["5GHz"], false))] {
            let mut home = Home::new(policy, able);
            assert_eq!((home.at(0, &[("two", -40)]), home.at(5, &[("two", -40)])), (vec![], vec![]));
        }
    }

    #[test]
    fn only_a_device_that_can_is_moved() {
        let mut home = Home::new(Policy::Force, can(&["2GHz"], true));
        assert_eq!((home.at(0, &[("two", -40)]), home.at(5, &[("two", -40)])), (vec![], vec![]));
        // It says nothing. Up it is asked, and may not have that band. Down it is made to go.
        for (from, signal, force) in [("two", -40, false), ("five", -80, true)] {
            let mut home = Home::new(Policy::Force, can(&[], true));
            home.at(0, &[(from, signal)]);
            let asked = home.at(5, &[(from, signal)]);
            assert!(matches!(asked[..], [Act::Ask { force: is, .. }] if is == force), "{asked:?}");
            let then = if force { vec![keep_off(from)] } else { vec![] };
            assert_eq!(home.at(10, &[(from, signal)]), then);
        }
        // Nor can it be asked. Up it is left alone.
        let mut home = Home::new(Policy::Force, can(&[], false));
        assert_eq!((home.at(0, &[("two", -40)]), home.at(5, &[("two", -40)])), (vec![], vec![]));
        assert_eq!((home.at(10, &[("five", -80)]), home.at(15, &[("five", -80)])), (vec![], vec![keep_off("five")]));
        // It was seen there before.
        let mut home = Home::new(Policy::Force, can(&[], true));
        home.at(0, &[("five", -60)]);
        home.at(5, &[("two", -40)]);
        assert_eq!(home.at(10, &[("two", -40)]).len(), 1);
    }

    #[test]
    fn repeated_moves_from_same_radio_escalate_cooldown() {
        let mut home = Home::new(Policy::Force, can(&["2GHz", "5GHz"], true));
        // Move 1: 5 GHz -> 2.4 GHz (60 s cooldown).
        assert!(home.at(0, &[("five", -80)]).is_empty());
        assert!(matches!(home.at(5, &[("five", -80)])[..], [Act::Ask { force: true, .. }]));
        assert!(home.at(6, &[("two", -65)]).is_empty());
        // Still resting at 60 s after move 1 (6 + 59 = 65 s), resumes after 6 + 60 = 66 s.
        assert!(home.at(65, &[("five", -80)]).is_empty());
        assert!(home.at(66, &[("five", -80)]).is_empty()); // first dwell sample
        // Move 2 within 5 min window -> 300 s cooldown.
        assert!(matches!(home.at(71, &[("five", -80)])[..], [Act::Ask { force: true, .. }]));
        assert!(home.at(72, &[("two", -65)]).is_empty());
        assert!(home.at(371, &[("five", -80)]).is_empty());
        assert!(home.at(372, &[("five", -80)]).is_empty()); // first dwell sample
        // Move 3 within 5 min window -> 1800 s cooldown.
        assert!(matches!(home.at(377, &[("five", -80)])[..], [Act::Ask { force: true, .. }]));
        assert!(home.at(378, &[("two", -65)]).is_empty());
        assert!(home.at(1000, &[("five", -80)]).is_empty());
        assert!(home.at(2177, &[("five", -80)]).is_empty());
        assert!(home.at(2178, &[("five", -80)]).is_empty()); // first dwell sample
        assert!(matches!(home.at(2183, &[("five", -80)])[..], [Act::Ask { force: true, .. }]));
    }
}
