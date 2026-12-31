//! One connection to a provider, from the first question to the last goodbye. It is worked out
//! from what is heard and what time it is, and touches nothing: what has to be done is a list
//! of `Act`. So each rule can be tested, and an hour takes no time.

use crate::discovery::{CONFIRMATION, Frame, Mac, OFFER, Offer, TERMINATION, Wish};
use crate::layer::{Happened, Layer, Options, State, message, read};
use crate::md5::md5;
use crate::options::{CHAP, Internet, Internet6, Link, Login, PAP};
use dot1os_sdk::{FaultLog, Severity};
use std::time::{Duration, Instant};

/// What fits in an Ethernet frame of the usual size (RFC 2516, 7).
pub const USUAL: u16 = 1492;
/// The waits double up to the longest one, with chance in them, so that a town does not come
/// back all at once.
const FIRST_WAIT: f64 = 1.0;
const LONGEST_WAIT: f64 = 60.0;
/// Some providers lock a line that logs in wrongly too often.
const FIRST_AFTER_REFUSAL: f64 = 5.0;
const LONGEST_AFTER_REFUSAL: f64 = 300.0;
/// How often an offer is asked for, and a login is sent.
const TRIES: u32 = 4;
const LOGINS: u32 = 10;
const AGAIN: Duration = Duration::from_secs(3);
/// A provider that wants a login has to come to an end with it.
const LOGIN_LIMIT: Duration = Duration::from_secs(30);
/// One that held this long was a good one.
const HELD: Duration = Duration::from_secs(60);

const ECHO: u8 = 9;
const ECHOED: u8 = 10;
const DISCARD: u8 = 11;
const NO_PROTOCOL: u8 = 8;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub name: String,
    pub password: String,
    pub service: String,
    pub provider: String,
    /// The largest packet, as far as the port has room for it.
    pub largest: u16,
    /// Seconds between the questions whether the other end is there, and how many may go
    /// unanswered. Nothing is asked if it is 0.
    pub echo: u32,
    /// Which networks are wanted on the link.
    pub four: bool,
    pub six: bool,
    pub echo_misses: u32,
}

/// Why the last one ended, or did not come to be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fault {
    None,
    NoProvider,
    NoAnswer,
    Refused,
    LoginRefused,
    Ended,
    NoAddress,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// A frame for the port.
    Discover(Vec<u8>),
    /// The kernel is told of the session, which is with this provider.
    Join(Mac, u16),
    /// About the link, and about a network on it.
    Say(Vec<u8>),
    /// Traffic may go over it.
    Carry,
    /// The kernel forgets the session.
    Leave,
    /// For the log.
    Tell(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Idle,
    /// Until the next try.
    Waiting,
    Finding,
    Connecting,
    LoggingIn,
    Connected,
    Ending,
}

struct Joined {
    peer: Mac,
    provider: String,
    number: u16,
    link: Layer<Link>,
    /// Whether the provider has let us in.
    open: bool,
    carried: bool,
    logins: u32,
    internet: Layer<Internet>,
    internet6: Layer<Internet6>,
    /// Whether there is still hope for each of them. They know nothing of each other (RFC 7084, WLL-3), and
    /// only without both the connection is of no use.
    hope: [bool; 2],
    /// Since when there is an address.
    good_from: Option<Instant>,
    /// The provider said goodbye, and this is why.
    goodbye: Option<(Fault, String)>,
    login_due: Option<Instant>,
    login_limit: Option<Instant>,
    echo_due: Option<Instant>,
    misses: u32,
    why: Fault,
}

enum Stage {
    Idle,
    Waiting(Instant),
    Finding { tries: u32, due: Instant },
    Asking { offer: Offer, tries: u32, due: Instant },
    Joined(Box<Joined>),
}

pub struct Session {
    pub settings: Settings,
    wish: Wish,
    stage: Stage,
    failures: u32,
    refusals: u32,
    pub fault: Fault,
    pub faults: FaultLog,
    pub timeout_count: u32,
    pub auth_failure_count: u32,
    pub disconnect_count: u32,
    had_fault: bool,
    /// What chance is made of.
    chance: u32,
}

impl Session {
    pub fn new(settings: Settings, chance: u32) -> Session {
        Session {
            settings,
            wish: Wish::default(),
            stage: Stage::Idle,
            failures: 0,
            refusals: 0,
            fault: Fault::None,
            faults: FaultLog::default(),
            timeout_count: 0,
            auth_failure_count: 0,
            disconnect_count: 0,
            had_fault: false,
            chance: chance | 1,
        }
    }

    fn random(&mut self) -> u32 {
        self.chance ^= self.chance << 13;
        self.chance ^= self.chance >> 17;
        self.chance ^= self.chance << 5;
        self.chance
    }

    /// Between three quarters and five quarters of this.
    fn about(&mut self, seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds * (0.75 + 0.5 * f64::from(self.random()) / f64::from(u32::MAX)))
    }

    /// The port came up, with this address.
    pub fn start(&mut self, from: Mac, now: Instant) -> Vec<Act> {
        if !matches!(self.stage, Stage::Idle) {
            return Vec::new();
        }
        self.wish.from = from;
        let mut acts = Vec::new();
        self.find(now, &mut acts);
        acts
    }

    /// The port is gone, or nobody wants the connection any more. A provider that can still
    /// hear it is told.
    pub fn stop(&mut self, fault: Fault, now: Instant) -> Vec<Act> {
        let mut acts = Vec::new();
        if let Stage::Joined(joined) = &mut self.stage {
            let mut out = Vec::new();
            joined.link.close(now, &mut out);
            acts.extend(out.into_iter().map(Act::Say));
            acts.extend(self.leave());
        }
        self.stage = Stage::Idle;
        (self.fault, self.failures, self.refusals) = (fault, 0, 0);
        acts
    }

    /// Ends the session on both sides (RFC 2516, 5.5).
    fn leave(&self) -> Vec<Act> {
        let Stage::Joined(joined) = &self.stage else { return Vec::new() };
        vec![Act::Leave, Act::Discover(Frame::end(self.wish.from, joined.peer, joined.number).write())]
    }

    /// Something went wrong. It tries again after a while.
    fn fail(&mut self, fault: Fault, why: &str, now: Instant, acts: &mut Vec<Act>) {
        acts.extend(self.leave());
        if let Stage::Joined(joined) = &self.stage
            && joined.good_from.is_some_and(|from| now >= from + HELD)
        {
            (self.failures, self.refusals) = (0, 0);
        }
        self.fault = fault;
        match fault {
            Fault::NoProvider => {
                self.timeout_count = self.timeout_count.saturating_add(1);
                self.faults.record(Severity::Error, "NoProvider", "PPPoE discovery timed out");
                self.had_fault = true;
            }
            Fault::NoAnswer => {
                self.timeout_count = self.timeout_count.saturating_add(1);
                self.faults.record(Severity::Error, "Timeout", "PPP peer did not answer");
                self.had_fault = true;
            }
            Fault::Refused => {
                self.disconnect_count = self.disconnect_count.saturating_add(1);
                self.faults.record(Severity::Error, "ProviderRefused", "PPPoE service refused");
                self.had_fault = true;
            }
            Fault::LoginRefused => {
                self.auth_failure_count = self.auth_failure_count.saturating_add(1);
                self.faults.record(Severity::Error, "AuthFailed", "authentication refused");
                self.had_fault = true;
            }
            Fault::Ended => {
                self.disconnect_count = self.disconnect_count.saturating_add(1);
                self.faults.record(Severity::Warning, "PeerDisconnect", "provider ended session");
                self.had_fault = true;
            }
            Fault::NoAddress => {
                self.disconnect_count = self.disconnect_count.saturating_add(1);
                self.faults.record(Severity::Error, "IpConfigFailed", "no IPCP or IPv6CP agreement");
                self.had_fault = true;
            }
            Fault::None => {}
        }
        let doubled = |first: f64, times: u32, longest: f64| (first * f64::from(1u32 << times.min(16))).min(longest);
        let wait = if fault == Fault::LoginRefused {
            self.refusals += 1;
            doubled(FIRST_AFTER_REFUSAL, self.refusals - 1, LONGEST_AFTER_REFUSAL)
        } else {
            self.failures += 1;
            doubled(FIRST_WAIT, self.failures - 1, LONGEST_WAIT)
        };
        let wait = self.about(wait);
        acts.push(Act::Tell(format!("{why}. The next try is in {} s", wait.as_secs().max(1))));
        self.stage = Stage::Waiting(now + wait);
    }

    fn find(&mut self, now: Instant, acts: &mut Vec<Act>) {
        let (a, b) = (self.random(), self.random());
        self.wish = Wish {
            from: self.wish.from,
            service: self.settings.service.clone(),
            provider: self.settings.provider.clone(),
            unique: [a.to_be_bytes(), b.to_be_bytes()].concat().try_into().unwrap_or_default(),
            largest: Some(self.settings.largest).filter(|largest| *largest > USUAL),
        };
        self.look(0, now, acts);
    }

    /// Asks who is there, for the first time or again.
    fn look(&mut self, tries: u32, now: Instant, acts: &mut Vec<Act>) {
        if tries == TRIES {
            self.fault = Fault::NoProvider;
            self.timeout_count = self.timeout_count.saturating_add(1);
            self.faults.record(Severity::Error, "NoProvider", "PPPoE discovery timed out");
            self.had_fault = true;
            acts.push(Act::Tell("no provider answers, and it is asked again and again".into()));
        }
        acts.push(Act::Discover(self.wish.initiation().write()));
        let wait = self.about((2.0 * f64::from(1u32 << tries.min(8))).min(LONGEST_WAIT));
        self.stage = Stage::Finding { tries: tries + 1, due: now + wait };
    }

    /// When `time` has something to do.
    pub fn due(&self) -> Option<Instant> {
        match &self.stage {
            Stage::Idle => None,
            Stage::Waiting(due) | Stage::Finding { due, .. } | Stage::Asking { due, .. } => Some(*due),
            Stage::Joined(joined) => [
                joined.link.due,
                joined.internet.due,
                joined.internet6.due,
                joined.login_due,
                joined.login_limit,
                joined.echo_due,
            ]
            .into_iter()
            .flatten()
            .min(),
        }
    }

    pub fn time(&mut self, now: Instant) -> Vec<Act> {
        let mut acts = Vec::new();
        match &self.stage {
            Stage::Waiting(due) if *due <= now => self.find(now, &mut acts),
            Stage::Finding { tries, due } if *due <= now => {
                let tries = *tries;
                self.look(tries, now, &mut acts);
            }
            Stage::Asking { offer, tries, due } if *due <= now => {
                let (offer, tries) = (offer.clone(), *tries);
                if tries >= TRIES {
                    self.fail(Fault::NoAnswer, "the provider offered and did not confirm", now, &mut acts);
                } else {
                    self.ask(offer, tries, now, &mut acts);
                }
            }
            Stage::Joined(_) => self.joined_time(now, &mut acts),
            _ => {}
        }
        acts
    }

    fn ask(&mut self, offer: Offer, tries: u32, now: Instant, acts: &mut Vec<Act>) {
        acts.push(Act::Discover(self.wish.request(&offer).write()));
        let wait = self.about(2.0 * f64::from(1u32 << tries.min(8)));
        self.stage = Stage::Asking { offer, tries: tries + 1, due: now + wait };
    }

    /// A frame of the discovery came.
    pub fn found(&mut self, bytes: &[u8], now: Instant) -> Vec<Act> {
        let mut acts = Vec::new();
        let Some(frame) = Frame::read(bytes) else { return acts };
        match &self.stage {
            Stage::Finding { .. } => {
                if let Some(offer) = self.wish.offered(&frame) {
                    // Without a word about it, the usual size holds (RFC 4638).
                    if !frame.agrees_to(self.wish.largest) {
                        self.wish.largest = None;
                    }
                    self.ask(offer, 0, now, &mut acts);
                } else if self.wish.is_answer(&frame, OFFER)
                    && let Some(error) = frame.error()
                {
                    acts.push(Act::Tell(format!("a provider cannot take us: {error}")));
                    self.fault = Fault::Refused;
                }
            }
            Stage::Asking { offer, .. } if self.wish.is_answer(&frame, CONFIRMATION) && frame.from == offer.from => {
                if let (Some(error), _) | (None, Some(error)) =
                    (frame.error(), matches!(frame.session, 0 | 0xffff).then(|| "it named no session".to_string()))
                {
                    self.fail(Fault::Refused, &format!("the provider refused: {error}"), now, &mut acts);
                    return acts;
                }
                let most = if frame.agrees_to(self.wish.largest) { self.settings.largest } else { USUAL };
                let provider = offer.name.clone();
                let magic = self.random();
                let mut joined = Joined {
                    peer: frame.from,
                    provider,
                    number: frame.session,
                    link: Layer::new(Link::new(most.min(self.settings.largest), magic)),
                    open: false,
                    carried: false,
                    logins: 0,
                    internet: Layer::new(Internet::default()),
                    internet6: Layer::new(Internet6::new(self.wish.from)),
                    hope: [self.settings.four, self.settings.six],
                    good_from: None,
                    goodbye: None,
                    login_due: None,
                    login_limit: None,
                    echo_due: None,
                    misses: 0,
                    why: Fault::Ended,
                };
                acts.push(Act::Join(joined.peer, joined.number));
                let mut out = Vec::new();
                joined.link.open(now, &mut out);
                acts.extend(out.into_iter().map(Act::Say));
                self.stage = Stage::Joined(Box::new(joined));
            }
            Stage::Joined(joined)
                if frame.code == TERMINATION
                    && (frame.from, frame.to, frame.session) == (joined.peer, self.wish.from, joined.number) =>
            {
                let (fault, why) = joined.end_of("the provider ended the session");
                self.fail(fault, &why, now, &mut acts);
            }
            _ => {}
        }
        acts
    }

    /// A packet of a session came while there is none. It is from before the power was cut, and
    /// some providers let nobody in again until it ended.
    pub fn left_over(&mut self, bytes: &[u8]) -> Vec<Act> {
        let Some(head) = bytes.get(..18) else { return Vec::new() };
        let ours = head[..6] == self.wish.from && head[12..16] == [0x88, 0x64, 0x11, 0];
        let number = u16::from_be_bytes([head[16], head[17]]);
        if !ours || number == 0 || head[6] & 1 != 0 || self.agreed().is_some() {
            return Vec::new();
        }
        let from = [head[6], head[7], head[8], head[9], head[10], head[11]];
        vec![
            Act::Tell("a session from before is still there, and is ended".into()),
            Act::Discover(Frame::end(self.wish.from, from, number).write()),
        ]
    }

    /// The kernel no longer has the session.
    pub fn lost(&mut self, now: Instant) -> Vec<Act> {
        let mut acts = Vec::new();
        if let Stage::Joined(joined) = &self.stage {
            let (fault, why) = joined.end_of("the session is gone");
            self.fail(fault, &why, now, &mut acts);
        }
        acts
    }

    /// A packet came over the session: the protocol, and what it says.
    pub fn heard(&mut self, bytes: &[u8], now: Instant) -> Vec<Act> {
        let (mut out, mut acts) = (Vec::new(), Vec::new());
        let Stage::Joined(joined) = &mut self.stage else { return acts };
        let Some((protocol, packet)) = bytes.split_first_chunk().map(|(two, rest)| (u16::from_be_bytes(*two), rest))
        else {
            return acts;
        };
        let mut end = None;
        match protocol {
            Link::PROTOCOL => match joined.link.hears(packet, now, &mut out) {
                Happened::Up => {
                    joined.open = joined.link.options.login == Login::None;
                    joined.login(&self.settings, now, &mut out);
                }
                Happened::Down => {
                    if joined.link.state == State::Stopping {
                        joined.goodbye = Some(joined.end_of("the provider ended the connection"));
                    }
                    joined.down();
                }
                Happened::Over => end = Some(joined.end_of("the provider ended the connection")),
                Happened::Other => end = joined.about_link(packet, now, &mut out),
                Happened::Nothing => {}
            },
            // Before the link is agreed on, nothing else counts (RFC 1661, 3.4).
            _ if joined.link.state != State::Opened => {}
            PAP | CHAP => {
                if let Some(text) = joined.answered(protocol, packet, &self.settings, &mut out) {
                    joined.why = Fault::LoginRefused;
                    joined.link.close(now, &mut out);
                    end = Some((Fault::LoginRefused, format!("the provider refused the login: {text}")));
                }
            }
            // The same until the provider has let us in (RFC 1661, 3.5).
            _ if !joined.open => {}
            Internet::PROTOCOL => match joined.internet.hears(packet, now, &mut out) {
                Happened::Up if !joined.internet.options.is_good() => {
                    joined.internet.close(now, &mut out);
                    end = joined.without(0, now, &mut out);
                }
                Happened::Over => end = joined.without(0, now, &mut out),
                Happened::Up => joined.good_from = joined.good_from.or(Some(now)),
                _ => {}
            },
            Internet6::PROTOCOL if self.settings.six => match joined.internet6.hears(packet, now, &mut out) {
                Happened::Over => end = joined.without(1, now, &mut out),
                Happened::Up => joined.good_from = joined.good_from.or(Some(now)),
                _ => {}
            },
            _ => {
                let most = usize::from(joined.link.options.sends());
                out.push(joined.link.no_protocol(bytes, most));
            }
        }
        if joined.open && !joined.carried {
            joined.carried = true;
            (joined.login_due, joined.login_limit) = (None, None);
            joined.echo_due = echo_after(&self.settings, now);
            joined.misses = 0;
            acts.extend(out.drain(..).map(Act::Say));
            acts.push(Act::Carry);
            joined.hope = [self.settings.four, self.settings.six];
            if self.settings.four {
                joined.internet.open(now, &mut out);
            }
            if self.settings.six {
                joined.internet6.open(now, &mut out);
            }
        }
        acts.extend(out.into_iter().map(Act::Say));
        if let Some((fault, why)) = end {
            self.fail(fault, &why, now, &mut acts);
        }
        acts
    }

    fn joined_time(&mut self, now: Instant, acts: &mut Vec<Act>) {
        let Stage::Joined(joined) = &mut self.stage else { return };
        let mut out = Vec::new();
        let mut end = None;
        let is_due = |due: Option<Instant>| due.is_some_and(|due| due <= now);
        if joined.link.time(now, &mut out) == Happened::Over {
            let none = || (Fault::NoAnswer, "there is no agreement on the link".into());
            end = Some(joined.goodbye.take().unwrap_or_else(none));
        } else if joined.internet.time(now, &mut out) == Happened::Over {
            end = joined.without(0, now, &mut out);
        } else if joined.internet6.time(now, &mut out) == Happened::Over {
            end = joined.without(1, now, &mut out);
        } else if is_due(joined.login_limit) || is_due(joined.login_due) && joined.logins >= LOGINS {
            joined.link.close(now, &mut out);
            end = Some((Fault::NoAnswer, "the provider did not answer the login".into()));
        } else if is_due(joined.login_due) {
            joined.login(&self.settings, now, &mut out);
        } else if is_due(joined.echo_due) {
            if joined.misses >= self.settings.echo_misses.max(1) {
                end = Some((Fault::NoAnswer, "the provider is no longer there".into()));
            } else {
                joined.misses += 1;
                joined.echo_due = echo_after(&self.settings, now);
                let id = joined.link.next_id();
                out.push(message(Link::PROTOCOL, ECHO, id, &joined.magic()));
            }
        }
        acts.extend(out.into_iter().map(Act::Say));
        if let Some((fault, why)) = end {
            self.fail(fault, &why, now, acts);
        } else if self.had_fault && self.phase() == Phase::Connected {
            self.had_fault = false;
            self.faults.record(Severity::Info, "Connected", "session up");
        }
    }

    pub fn phase(&self) -> Phase {
        match &self.stage {
            Stage::Idle => Phase::Idle,
            Stage::Waiting(_) => Phase::Waiting,
            Stage::Finding { .. } => Phase::Finding,
            Stage::Asking { .. } => Phase::Connecting,
            Stage::Joined(joined) => match joined.link.state {
                State::Closing | State::Stopping | State::Closed => Phase::Ending,
                State::Opened if !joined.open => Phase::LoggingIn,
                State::Opened if [joined.internet.state, joined.internet6.state].contains(&State::Opened) => {
                    Phase::Connected
                }
                _ => Phase::Connecting,
            },
        }
    }

    /// What was agreed on: the provider, the number of the session, the link and the address.
    pub fn agreed(&self) -> Option<(&str, u16, &Link, Option<&Internet>)> {
        let Stage::Joined(joined) = &self.stage else { return None };
        let internet = (joined.internet.state == State::Opened).then_some(&joined.internet.options);
        Some((&joined.provider, joined.number, &joined.link.options, internet))
    }
}

impl Session {
    /// The numbers of both ends for IPv6.
    pub fn agreed6(&self) -> Option<&Internet6> {
        let Stage::Joined(joined) = &self.stage else { return None };
        (joined.internet6.state == State::Opened).then_some(&joined.internet6.options)
    }
}

fn echo_after(settings: &Settings, now: Instant) -> Option<Instant> {
    (settings.echo > 0).then(|| now + Duration::from_secs(settings.echo.into()))
}

/// Text of a provider, for a log.
fn shown(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let text = text.chars().filter(|letter| !letter.is_control()).take(120).collect::<String>();
    if text.is_empty() { "it gave no reason".into() } else { text }
}

impl Joined {
    fn magic(&self) -> [u8; 4] {
        self.link.options.magic.unwrap_or(0).to_be_bytes()
    }

    /// The reason that was known already, or this one.
    fn end_of(&self, why: &str) -> (Fault, String) {
        match self.why {
            // Some say nothing and only end it when they do not like the login.
            Fault::Ended if !self.open && self.logins > 0 => (Fault::LoginRefused, format!("{why}, after our login")),
            fault => (fault, why.into()),
        }
    }

    /// The link is agreed on anew, and all that stood on it with it.
    fn down(&mut self) {
        (self.open, self.carried, self.logins) = (false, false, 0);
        (self.login_due, self.login_limit, self.echo_due) = (None, None, None);
        self.internet = Layer::new(Internet::default());
        self.internet6 = Layer::new(Internet6 { theirs: None, ..self.internet6.options });
    }

    /// One of the networks came to nothing. The other one goes on.
    fn without(&mut self, which: usize, now: Instant, out: &mut Vec<Vec<u8>>) -> Option<(Fault, String)> {
        self.hope[which] = false;
        if self.hope.contains(&true) {
            return None;
        }
        self.link.close(now, out);
        Some((Fault::NoAddress, "there is no agreement on an address".into()))
    }

    /// Says who we are with PAP, or waits to be asked with CHAP.
    fn login(&mut self, settings: &Settings, now: Instant, out: &mut Vec<Vec<u8>>) {
        if self.open {
            return;
        }
        self.login_limit = self.login_limit.or(Some(now + LOGIN_LIMIT));
        if self.link.options.login == Login::Pap {
            let id = self.link.next_id();
            let mut data = Vec::new();
            for text in [&settings.name, &settings.password] {
                let text = &text.as_bytes()[..text.len().min(255)];
                data.push(text.len() as u8);
                data.extend(text);
            }
            out.push(message(PAP, 1, id, &data));
            self.logins += 1;
            self.login_due = Some(now + AGAIN);
        }
    }

    /// What the provider says about the login. The text is why it refuses.
    fn answered(
        &mut self,
        protocol: u16,
        packet: &[u8],
        settings: &Settings,
        out: &mut Vec<Vec<u8>>,
    ) -> Option<String> {
        let (code, id, data) = read(packet)?;
        match (protocol, self.link.options.login, code) {
            (PAP, Login::Pap, 2) | (CHAP, Login::Chap, 3) if self.logins > 0 => self.open = true,
            (PAP, Login::Pap, 3) if !self.open => {
                let text = data.split_first().map_or(&[][..], |(_, text)| text);
                return Some(shown(text));
            }
            (CHAP, Login::Chap, 4) => return Some(shown(data)),
            // It may ask again at any time (RFC 1994, 2).
            (CHAP, Login::Chap, 1) => {
                let (length, rest) = data.split_first()?;
                let challenge = rest.get(..usize::from(*length)).filter(|challenge| !challenge.is_empty())?;
                let secret = md5(&[&[id], settings.password.as_bytes(), challenge].concat());
                out.push(message(CHAP, 2, id, &[&[16], &secret[..], settings.name.as_bytes()].concat()));
                self.logins += 1;
            }
            _ => {}
        }
        None
    }

    /// What is said about the link after it is agreed on (RFC 1661, 5.7 to 5.9).
    fn about_link(&mut self, packet: &[u8], now: Instant, out: &mut Vec<Vec<u8>>) -> Option<(Fault, String)> {
        let (code, id, data) = read(packet)?;
        match code {
            ECHO if self.link.state == State::Opened => {
                let rest = data.get(4..)?;
                // Not more than they take.
                let rest = &rest[..rest.len().min(usize::from(self.link.options.sends()) - 8)];
                out.push(message(Link::PROTOCOL, ECHOED, id, &[&self.magic(), rest].concat()));
            }
            ECHOED => {
                // Our own question that came back is no answer.
                if data.get(..4)? != self.magic() || self.link.options.magic.is_none() {
                    self.misses = 0;
                }
            }
            DISCARD | ECHO => {}
            NO_PROTOCOL => {
                // It has no such network.
                if data.get(..2)? == Internet::PROTOCOL.to_be_bytes() {
                    self.internet = Layer::new(Internet::default());
                    return self.without(0, now, out);
                }
                if data.get(..2)? == Internet6::PROTOCOL.to_be_bytes() {
                    self.internet6 = Layer::new(Internet6 { theirs: None, ..self.internet6.options });
                    return self.without(1, now, out);
                }
            }
            _ => {
                let answer = self.link.unknown(packet, self.link.options.sends().into());
                out.push(answer);
            }
        }
        None
    }
}

/// Frames and packets as they come from a stranger, and time that goes by.
#[cfg(any(test, fuzzing))]
pub fn fuzz(bytes: &[u8]) {
    let mut now = Instant::now();
    let settings = Settings { largest: 1500, echo: 5, echo_misses: 2, four: true, six: true, ..Settings::default() };
    let mut session = Session::new(settings, 7);
    session.start([2; 6], now);
    let mut rest = bytes;
    while let [kind, length, after @ ..] = rest {
        let part = &after[..after.len().min((*length).into())];
        rest = &after[part.len()..];
        let acts = match kind % 4 {
            0 => session.found(part, now),
            1 => session.heard(part, now),
            2 => {
                // A session that got through the discovery, or the fuzzer would hardly find one.
                if let Stage::Finding { .. } = session.stage {
                    let mut link = Layer::new(Link::new(1492, 9));
                    link.open(now, &mut Vec::new());
                    let joined = Joined {
                        peer: [4; 6],
                        provider: String::new(),
                        number: 1,
                        link,
                        open: false,
                        carried: false,
                        logins: 0,
                        internet: Layer::new(Internet::default()),
                        internet6: Layer::new(Internet6::new([2; 6])),
                        hope: [true; 2],
                        good_from: None,
                        goodbye: None,
                        login_due: None,
                        login_limit: None,
                        echo_due: None,
                        misses: 0,
                        why: Fault::Ended,
                    };
                    session.stage = Stage::Joined(Box::new(joined));
                }
                session.heard(part, now)
            }
            _ => {
                now += Duration::from_secs(u64::from(*length));
                session.time(now)
            }
        };
        for act in acts {
            if let Act::Say(said) = act {
                assert!(said.len() <= 1500 + 2, "larger than anybody takes");
            }
        }
        let _ = (session.phase(), session.agreed(), session.due());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::tests::{THEM, US, answer};
    use std::net::Ipv4Addr;

    const LCP: u16 = 0xc021;
    const IPCP: u16 = 0x8021;
    const NAME: (u16, &[u8]) = (0x0102, b"bng");

    fn settings() -> Settings {
        let echo = (10, 3);
        let name = |text: &str| text.to_string();
        Settings {
            name: name("me@isp"),
            password: name("secret"),
            largest: 1500,
            echo: echo.0,
            four: true,
            echo_misses: echo.1,
            ..Settings::default()
        }
    }

    /// A gateway, what it said last, and what time it is.
    struct Line {
        session: Session,
        said: Vec<Act>,
        now: Instant,
    }

    impl Line {
        fn new(settings: Settings) -> Line {
            let now = Instant::now();
            let mut session = Session::new(settings, 5);
            let said = session.start(US, now);
            Line { session, said, now }
        }

        /// The packets of this protocol that it said: the code, the number and what is in them.
        fn packets(&self, protocol: u16) -> Vec<(u8, u8, Vec<u8>)> {
            let one = |act: &Act| match act {
                Act::Say(bytes) if bytes[..2] == protocol.to_be_bytes() => {
                    read(&bytes[2..]).map(|(code, id, data)| (code, id, data.to_vec()))
                }
                _ => None,
            };
            self.said.iter().filter_map(one).collect()
        }

        fn frame(&self) -> Vec<u8> {
            let one = |act: &Act| if let Act::Discover(frame) = act { Some(frame.clone()) } else { None };
            self.said.iter().filter_map(one).next().expect("a frame")
        }

        fn finds(&mut self, code: u8, session: u16, more: &[(u16, &[u8])]) {
            self.said = self.session.found(&answer(&self.frame(), code, session, more), self.now);
        }

        fn hears(&mut self, protocol: u16, code: u8, id: u8, data: &[u8]) {
            self.said = self.session.heard(&message(protocol, code, id, data), self.now);
        }

        /// Goes on to when it has something to do.
        fn waits(&mut self) -> Duration {
            let due = self.session.due().unwrap();
            let took = due.saturating_duration_since(self.now);
            self.now = self.now.max(due);
            self.said = self.session.time(self.now);
            took
        }

        /// As far as a link that both agree on, with this for a login.
        fn linked(settings: Settings, login: &[u8]) -> Line {
            let mut line = Line::new(settings);
            line.finds(OFFER, 0, &[NAME, (0x0104, b"cookie")]);
            line.finds(CONFIRMATION, 7, &[]);
            assert_eq!(line.said[0], Act::Join(THEM, 7));
            let (code, id, ours) = line.packets(LCP).remove(0);
            assert_eq!((code, &ours[..4]), (1, &[1, 4, 5, 220][..]), "1500 bytes, as the provider agreed");
            line.hears(LCP, 1, 1, &[&[1, 4, 5, 212, 5, 6, 1, 2, 3, 4], login].concat());
            assert_eq!(line.packets(LCP)[0].0, 2);
            line.hears(LCP, 2, id, &ours);
            line
        }

        /// The provider names an address and DNS servers.
        fn addressed(&mut self) {
            let (code, id, asked) = self.packets(IPCP).remove(0);
            assert_eq!((code, asked), (1, [[3, 6, 0, 0, 0, 0], [129, 6, 0, 0, 0, 0], [131, 6, 0, 0, 0, 0]].concat()));
            self.hears(IPCP, 1, 1, &[3, 6, 198, 51, 100, 1]);
            assert_eq!(self.packets(IPCP)[0].0, 2);
            let better = [[3, 6, 198, 51, 100, 9], [129, 6, 192, 0, 2, 1], [131, 6, 192, 0, 2, 2]].concat();
            self.hears(IPCP, 3, id, &better);
            let (_, id, asked) = self.packets(IPCP).remove(0);
            assert_eq!(asked, better);
            self.hears(IPCP, 2, id, &better);
            assert_eq!(self.session.phase(), Phase::Connected);
        }

        fn connected() -> Line {
            let mut line = Line::linked(settings(), &[]);
            assert_eq!(line.said.iter().filter(|act| **act == Act::Carry).count(), 1);
            line.addressed();
            line
        }

        fn is_told(&self, what: &str) {
            let told = self.said.iter().any(|act| matches!(act, Act::Tell(text) if text.contains(what)));
            assert!(told, "not {what:?}: {:?}", self.said);
        }
    }

    const ASK_CHAP: [u8; 5] = [3, 5, 0xc2, 0x23, 5];
    const ASK_PAP: [u8; 4] = [3, 4, 0xc0, 0x23];

    /// RFC 1994. The answer was made with `printf '\\x05secretchallenge' | md5sum`.
    #[test]
    fn it_logs_in_with_chap_and_gets_an_address() {
        let mut line = Line::linked(settings(), &ASK_CHAP);
        assert_eq!(line.session.phase(), Phase::LoggingIn);
        line.hears(IPCP, 1, 1, &[3, 6, 198, 51, 100, 1]);
        assert_eq!(line.said, [], "not before it is let in");
        let challenge = [&[9], &b"challenge"[..], b"bng"].concat();
        line.hears(CHAP, 1, 5, &challenge);
        let (code, id, data) = line.packets(CHAP).remove(0);
        assert_eq!((code, id, data[0], &data[17..]), (2, 5, 16, &b"me@isp"[..]));
        assert_eq!(data[1..17], md5(b"\x05secretchallenge"));
        line.hears(CHAP, 3, 5, b"welcome");
        assert!(line.said.contains(&Act::Carry));
        line.addressed();
        let (provider, number, link, internet) = line.session.agreed().unwrap();
        assert_eq!((provider, number, link.sends(), link.takes()), ("bng", 7, 1492, 1500), "what they take");
        let internet = internet.unwrap();
        assert_eq!(internet.address, Some(Ipv4Addr::new(198, 51, 100, 9)));
        assert_eq!(internet.dns(), [Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2)]);
        line.hears(CHAP, 1, 6, &challenge);
        assert_eq!(line.packets(CHAP)[0].0, 2, "it may be asked again at any time");
        assert_eq!(line.session.phase(), Phase::Connected);
    }

    #[test]
    fn a_login_that_is_refused_is_not_tried_in_a_storm() {
        let mut line = Line::linked(settings(), &ASK_PAP);
        let mut waits = Vec::new();
        for _ in 0..9 {
            let (code, id, data) = line.packets(PAP).remove(0);
            assert_eq!((code, &data[..]), (1, &b"\x06me@isp\x06secret"[..]));
            line.hears(PAP, 3, id, b"\x05wrong");
            line.is_told("refused the login: wrong");
            let last = line.said.iter().rev().find(|act| matches!(act, Act::Discover(_)));
            assert!(matches!(last, Some(Act::Discover(frame)) if frame[15] == TERMINATION), "the provider is told");
            assert_eq!((line.session.fault, line.session.phase()), (Fault::LoginRefused, Phase::Waiting));
            waits.push(line.waits().as_secs());
            line.finds(OFFER, 0, &[NAME, (0x0104, b"cookie")]);
            line.finds(CONFIRMATION, 7, &[]);
            let (_, id, ours) = line.packets(LCP).remove(0);
            line.hears(LCP, 1, 1, &ASK_PAP);
            line.hears(LCP, 2, id, &ours);
        }
        assert!((3..=6).contains(&waits[0]) && waits[8] >= 225 && waits[8] <= 375, "{waits:?}");
    }

    /// Only a method that we have. One that is not known is answered with one that is.
    #[test]
    fn another_way_to_log_in_is_answered_with_chap() {
        let mut line = Line::linked(settings(), &[]);
        line.hears(LCP, 1, 9, &[3, 5, 0xc2, 0x23, 0x81]);
        assert_eq!(line.packets(LCP).last().unwrap(), &(3, 9, ASK_CHAP.to_vec()));
        // RFC 2516, 7: these are never taken, and the answer has nothing else in it.
        line.hears(LCP, 1, 10, &[1, 4, 5, 212, 7, 2, 8, 2, 2, 6, 0, 0, 0, 0]);
        assert_eq!(line.packets(LCP).last().unwrap(), &(4, 10, vec![7, 2, 8, 2, 2, 6, 0, 0, 0, 0]));
    }

    /// RFC 4638: more than 1492 only if the provider says so too.
    #[test]
    fn full_packets_only_where_both_have_room() {
        let mut line = Line::new(settings());
        let mut offer = answer(&line.frame(), OFFER, 0, &[NAME]);
        // The tag, 0x0120, becomes one that nobody knows, as a provider without it says nothing.
        let at = offer.windows(4).position(|part| part == [1, 0x20, 0, 2]).unwrap();
        offer[at] = 0x77;
        line.said = line.session.found(&offer, line.now);
        assert!(!line.frame().windows(4).any(|part| part == [1, 0x20, 0, 2]));
        line.finds(CONFIRMATION, 7, &[]);
        assert_eq!(line.packets(LCP)[0].2[..4], [1, 4, 5, 212]);
        let small = Line::new(Settings { largest: 1492, ..settings() });
        assert!(!small.frame().windows(4).any(|part| part == [1, 0x20, 0, 2]), "nobody asked for more");
    }

    #[test]
    fn a_provider_that_is_away_is_asked_less_and_less() {
        let mut line = Line::new(settings());
        let waits = [2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0].map(|wait: f64| {
            let took = line.waits().as_secs_f64();
            assert!((wait * 0.75..=wait * 1.25).contains(&took), "{took} for {wait}");
            assert_eq!(line.frame()[15], 9);
            took
        });
        assert_ne!(waits[5], waits[6], "by chance");
        assert_eq!(line.session.fault, Fault::NoProvider);
        // One that offers and then says nothing is given up, and somebody else may answer.
        line.finds(OFFER, 0, &[NAME]);
        for _ in 1..TRIES {
            line.waits();
            assert_eq!(line.frame()[15], 0x19);
        }
        line.waits();
        line.is_told("did not confirm");
        line.waits();
        assert_eq!(line.frame()[15], 9);
    }

    /// RFC 2516, 5.4: a session of number 0 is a refusal, with the reason.
    #[test]
    fn a_provider_can_refuse_a_session() {
        let mut line = Line::new(settings());
        line.finds(OFFER, 0, &[NAME]);
        line.finds(CONFIRMATION, 0, &[(0x0201, b"no such service")]);
        line.is_told("no such service");
        assert_eq!(line.session.fault, Fault::Refused);
    }

    /// RFC 1661, 5.8. One that answers is there, and one that does not is given up.
    #[test]
    fn a_provider_that_died_is_noticed() {
        let mut line = Line::connected();
        for _ in 0..5 {
            assert_eq!(line.waits(), Duration::from_secs(10));
            let (code, id, magic) = line.packets(LCP).remove(0);
            assert_eq!(code, 9);
            line.hears(LCP, 10, id, &[1, 2, 3, 4]);
            assert_ne!(magic, [1, 2, 3, 4]);
        }
        let magic = {
            line.waits();
            line.packets(LCP)[0].2.clone()
        };
        line.hears(LCP, 10, 1, &magic);
        for _ in 0..2 {
            line.waits();
            assert_eq!(line.packets(LCP)[0].0, 9, "what comes back from ourselves is no answer");
        }
        line.waits();
        line.is_told("no longer there");
        assert_eq!((line.session.fault, line.session.agreed().is_none()), (Fault::NoAnswer, true));
        // It answers theirs, with its own number and what they sent.
        let mut line = Line::connected();
        line.hears(LCP, 9, 77, &[1, 2, 3, 4, 5, 6]);
        let (code, id, data) = line.packets(LCP).remove(0);
        assert_eq!((code, id, &data[4..]), (10, 77, &[5, 6][..]));
    }

    #[test]
    fn a_provider_can_end_it() {
        // At once, with a frame. Only the one that it is with can.
        let mut line = Line::connected();
        for (from, number, ends) in [(US, 7, false), (THEM, 8, false), (THEM, 7, true)] {
            line.said = line.session.found(&Frame::end(from, US, number).write(), line.now);
            assert_eq!(line.said.contains(&Act::Leave), ends);
        }
        assert_eq!((line.session.fault, line.session.phase()), (Fault::Ended, Phase::Waiting));
        // With a word, which is answered. The address goes at once.
        let mut line = Line::connected();
        line.now += Duration::from_secs(3600);
        line.hears(LCP, 5, 4, b"");
        assert_eq!(line.packets(LCP), [(6, 4, vec![])]);
        assert!(line.session.agreed().unwrap().3.is_none());
        assert_eq!(line.waits(), Duration::from_secs(3));
        line.is_told("ended the connection");
        assert!(line.waits() < Duration::from_secs(2), "one that held is soon tried again");
    }

    /// The power was cut, and the provider goes on as if nothing had been.
    #[test]
    fn a_session_from_before_is_ended() {
        let packet = |to: Mac| [&to[..], &THEM, &[0x88, 0x64, 0x11, 0, 0, 44, 0, 6, 0xc0, 0x21, 9, 1, 0, 4]].concat();
        let mut line = Line::new(settings());
        line.said = line.session.left_over(&packet(US));
        assert_eq!(line.frame(), Frame::end(US, THEM, 44).write());
        assert_eq!(line.session.left_over(&packet(THEM)), [], "of somebody else");
        assert_eq!(Line::connected().session.left_over(&packet(US)), [], "the kernel has ours");
    }

    /// They begin again without ending it, as some do when a user moves to another machine.
    #[test]
    fn a_link_can_be_agreed_on_anew() {
        let mut line = Line::connected();
        line.hears(LCP, 1, 20, &[5, 6, 4, 3, 2, 1]);
        let said = line.packets(LCP);
        assert_eq!(said.iter().map(|(code, ..)| *code).collect::<Vec<_>>(), [1, 2]);
        assert!(line.session.agreed().unwrap().3.is_none());
        let (_, id, ours) = said[0].clone();
        line.hears(LCP, 2, id, &ours);
        line.addressed();
    }

    #[test]
    fn what_nobody_knows_is_said_so() {
        let mut line = Line::connected();
        // Compression (RFC 1661, 5.7), with the whole message, and a code of the link itself (5.6).
        line.hears(0x80fd, 1, 1, &[1, 10, 0, 0, 0, 0, 0, 0, 0, 1]);
        let (code, _, data) = line.packets(LCP).remove(0);
        assert_eq!((code, &data[..4]), (8, &[0x80, 0xfd, 1, 1][..]));
        line.hears(LCP, 12, 3, &[1, 2, 3, 4]);
        assert_eq!(line.packets(LCP)[0].0, 7);
        line.hears(LCP, 8, 9, &[0x80, 0x21, 1, 1, 0, 4]);
        line.is_told("no agreement on an address");
        assert_eq!(line.session.fault, Fault::NoAddress);
    }

    /// RFC 7084, WLL-3. The provider has IPv6 and no IPv4, and the other way round.
    #[test]
    fn the_two_networks_know_nothing_of_each_other() {
        const SIX: u16 = 0x8057;
        let both = || Settings { six: true, ..settings() };
        let mut line = Line::linked(both(), &[]);
        let (code, id, ours) = line.packets(SIX).remove(0);
        assert_eq!((code, &ours[..]), (1, &[1, 10, 0, 0xd1, 5, 0xff, 0xfe, 0, 0, 1][..]), "made of the port's own");
        let refused = line.packets(IPCP)[0].clone();
        line.hears(SIX, 1, 1, &ours);
        let (code, _, better) = line.packets(SIX).remove(0);
        assert!(code == 3 && better != ours, "both cannot have the same one");
        line.hears(SIX, 1, 2, &[1, 10, 0, 0, 0, 0, 0, 0, 0, 9]);
        line.hears(SIX, 2, id, &ours);
        assert_eq!((line.session.phase(), line.session.agreed6().unwrap().theirs), (Phase::Connected, Some(9)));
        let whole = [&[0x80, 0x21, 1, refused.1, 0, 4 + refused.2.len() as u8][..], &refused.2].concat();
        line.hears(LCP, 8, 9, &whole);
        assert_eq!(line.session.phase(), Phase::Connected, "IPv6 goes on");
        assert!(line.session.agreed().unwrap().3.is_none());

        let mut line = Line::linked(both(), &[]);
        let six = line.packets(SIX)[0].clone();
        line.addressed();
        line.hears(LCP, 8, 9, &[&[0x80, 0x57, 1, six.1, 0, 4 + six.2.len() as u8][..], &six.2].concat());
        assert!(line.session.agreed6().is_none() && line.session.agreed().unwrap().3.is_some());
    }

    #[test]
    fn it_says_goodbye() {
        let mut line = Line::connected();
        line.said = line.session.stop(Fault::None, line.now);
        assert_eq!(line.packets(LCP)[0].0, 5);
        assert!(matches!(&line.said[1..], [Act::Leave, Act::Discover(frame)] if frame[15..18] == [TERMINATION, 0, 7]));
        assert_eq!(line.session.due(), None);
    }

    #[test]
    fn repeated_login_refusal_collapses_and_hides_credentials() {
        let mut line = Line::new(Settings {
            name: "secret-user-name".into(),
            password: "super-secret-password".into(),
            ..Settings::default()
        });
        let mut acts = Vec::new();
        line.session.fail(Fault::LoginRefused, "bad secret-user-name super-secret-password", line.now, &mut acts);
        line.session.fail(Fault::LoginRefused, "bad secret-user-name super-secret-password", line.now, &mut acts);
        assert_eq!(line.session.auth_failure_count, 2);
        let faults: Vec<_> = line.session.faults.entries().collect();
        assert_eq!(faults.len(), 1);
        assert_eq!((faults[0].Code.0.as_str(), faults[0].Count), ("AuthFailed", 2));
        for rec in faults {
            assert!(!rec.Code.0.contains("secret"));
            assert!(!rec.Detail.0.contains("secret"));
        }
    }

    #[test]
    fn discovery_timeout_records_no_provider_fault() {
        let mut line = Line::new(Settings::default());
        let mut acts = Vec::new();
        line.session.look(TRIES, line.now, &mut acts);
        assert_eq!(line.session.timeout_count, 1);
        let faults: Vec<_> = line.session.faults.entries().collect();
        assert_eq!(faults.len(), 1);
        assert_eq!(faults[0].Code.0.as_str(), "NoProvider");
    }

    #[test]
    fn any_bytes_are_safe_to_hear() {
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as u8
        };
        for _ in 0..20_000 {
            let mut bytes = Vec::new();
            for _ in 0..12 {
                let protocol = [LCP, PAP, CHAP, IPCP, 0x8057][usize::from(next() % 5)].to_be_bytes();
                let data = (0..next() % 12).map(|_| next() % 12).collect::<Vec<_>>();
                let packet = [&protocol[..], &[next() % 12, next() % 4, 0, 4 + data.len() as u8], &data].concat();
                bytes.extend([next(), packet.len() as u8]);
                bytes.extend(packet);
            }
            fuzz(&bytes);
        }
    }
}
