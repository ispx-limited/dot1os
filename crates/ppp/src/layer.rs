//! How two ends of a link agree on something (RFC 1661, 4). PPP does this for the link itself
//! and then for each network on it, in the same way, so it is here once. What is agreed on
//! is in `options`.

use std::time::{Duration, Instant};

const ASK: u8 = 1;
const ACK: u8 = 2;
const NAK: u8 = 3;
const REJECT: u8 = 4;
const END: u8 = 5;
const ENDED: u8 = 6;
const UNKNOWN: u8 = 7;

/// The numbers that RFC 1661 has in 4.6.
const RESTART: Duration = Duration::from_secs(3);
const MOST_ASKED: u32 = 10;
const MOST_ENDED: u32 = 2;
const MOST_REFUSED: u32 = 5;

pub type Entry = (u8, Vec<u8>);

/// What we think of an option of the other end.
#[derive(Debug, Clone, PartialEq)]
pub enum Judged {
    Good,
    /// This value would be good.
    Rather(Vec<u8>),
    /// We do not know it, or do not want it at all.
    No,
}

pub trait Options {
    /// The number of the protocol.
    const PROTOCOL: u16;
    /// What we ask for now.
    fn ours(&self) -> Vec<Entry>;
    /// The other end begins a new list.
    fn begin(&mut self);
    fn judge(&mut self, kind: u8, value: &[u8]) -> Judged;
    /// The other end would rather have this from us, or nothing of the kind.
    fn rather(&mut self, kind: u8, value: &[u8]);
    fn without(&mut self, kind: u8);
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// Nobody has begun.
    Closed,
    Asked,
    /// Our request was accepted, or theirs was.
    AckReceived,
    AckSent,
    Opened,
    /// We asked to end it, or they did.
    Closing,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Happened {
    Nothing,
    /// Both agree.
    Up,
    /// They no longer do, and begin again.
    Down,
    /// It is over, or came to nothing.
    Over,
    /// A message that is not about this. The layer above may know it.
    Other,
}

pub struct Layer<O> {
    pub options: O,
    pub state: State,
    id: u8,
    left: u32,
    refused: u32,
    pub due: Option<Instant>,
}

/// A message: the protocol, what kind, its number, how long it is, and what it says.
pub fn message(protocol: u16, code: u8, id: u8, data: &[u8]) -> Vec<u8> {
    let mut out = protocol.to_be_bytes().to_vec();
    out.extend([code, id]);
    out.extend((4 + data.len() as u16).to_be_bytes());
    out.extend(data);
    out
}

/// Reads what follows the protocol. There may be more bytes than it says, which fill it up.
pub fn read(bytes: &[u8]) -> Option<(u8, u8, &[u8])> {
    let length = usize::from(u16::from_be_bytes([*bytes.get(2)?, *bytes.get(3)?]));
    Some((bytes[0], bytes[1], bytes.get(4..length)?))
}

fn write(options: &[Entry]) -> Vec<u8> {
    options.iter().flat_map(|(kind, value)| [&[*kind, 2 + value.len() as u8], &value[..]].concat()).collect()
}

fn options(mut rest: &[u8]) -> Option<Vec<Entry>> {
    let mut all = Vec::new();
    while let [kind, length, ..] = rest {
        let value = rest.get(2..usize::from(*length))?;
        all.push((*kind, value.to_vec()));
        rest = &rest[usize::from(*length)..];
    }
    rest.is_empty().then_some(all)
}

impl<O: Options> Layer<O> {
    pub fn new(options: O) -> Layer<O> {
        Layer { options, state: State::Closed, id: 0, left: 0, refused: 0, due: None }
    }

    fn say(&self, code: u8, id: u8, data: &[u8]) -> Vec<u8> {
        message(O::PROTOCOL, code, id, data)
    }

    /// A number for the next question.
    pub fn next_id(&mut self) -> u8 {
        self.id = self.id.wrapping_add(1);
        self.id
    }

    fn ask(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        let id = self.next_id();
        self.left = self.left.saturating_sub(1);
        self.due = Some(now + RESTART);
        out.push(self.say(ASK, id, &write(&self.options.ours())));
    }

    pub fn open(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        (self.left, self.refused) = (MOST_ASKED, 0);
        self.state = State::Asked;
        self.ask(now, out);
    }

    /// Asks the other end to end it. What is agreed on no longer counts.
    pub fn close(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        if !matches!(self.state, State::Closed | State::Closing | State::Stopping) {
            self.state = State::Closing;
            self.left = MOST_ENDED;
            self.end(now, out);
        }
    }

    fn end(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        let id = self.next_id();
        self.left -= 1;
        self.due = Some(now + RESTART);
        out.push(self.say(END, id, &[]));
    }

    fn over(&mut self) -> Happened {
        self.state = State::Closed;
        self.due = None;
        Happened::Over
    }

    /// No answer came in time.
    pub fn time(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) -> Happened {
        if self.due.is_none_or(|due| due > now) {
            return Happened::Nothing;
        }
        match self.state {
            State::Closed | State::Opened => self.due = None,
            _ if self.left == 0 => return self.over(),
            State::Closing => self.end(now, out),
            State::Stopping => return self.over(),
            State::Asked | State::AckReceived | State::AckSent => {
                if self.state == State::AckReceived {
                    self.state = State::Asked;
                }
                self.ask(now, out);
            }
        }
        Happened::Nothing
    }

    /// The table of RFC 1661, 4.1.
    pub fn hears(&mut self, bytes: &[u8], now: Instant, out: &mut Vec<Vec<u8>>) -> Happened {
        let Some((code, id, data)) = read(bytes) else { return Happened::Nothing };
        if self.state == State::Closed {
            // Whoever is still there is told that nobody is here.
            if !matches!(code, END | ENDED) && (ASK..=UNKNOWN).contains(&code) {
                out.push(self.say(ENDED, id, &[]));
            }
            return Happened::Nothing;
        }
        let ending = matches!(self.state, State::Closing | State::Stopping);
        let was_open = self.state == State::Opened;
        let mut happened = if was_open { Happened::Down } else { Happened::Nothing };
        match code {
            ASK if ending => return Happened::Nothing,
            ASK => {
                let Some(asked) = options(data) else { return Happened::Nothing };
                if was_open {
                    self.open(now, out);
                }
                let (answer, list) = self.judge(asked);
                out.push(self.say(answer, id, &write(&list)));
                self.state = match (answer, self.state) {
                    (ACK, State::AckReceived) => {
                        self.due = None;
                        happened = Happened::Up;
                        State::Opened
                    }
                    (ACK, _) => State::AckSent,
                    (_, State::AckReceived) => State::AckReceived,
                    _ => State::Asked,
                };
            }
            ACK | NAK | REJECT if ending || id != self.id => return Happened::Nothing,
            ACK | NAK | REJECT => {
                let Some(said) = options(data) else { return Happened::Nothing };
                // They repeat what they accept or reject. Anything else is no answer to us.
                let ours = self.options.ours();
                let good = match code {
                    ACK => said == ours,
                    REJECT => !said.is_empty() && said.iter().all(|one| ours.contains(one)),
                    _ => true,
                };
                if !good {
                    return Happened::Nothing;
                }
                for (kind, value) in &said {
                    match code {
                        NAK => self.options.rather(*kind, value),
                        REJECT => self.options.without(*kind),
                        _ => {}
                    }
                }
                match (code, self.state) {
                    (ACK, State::Asked) => {
                        self.left = MOST_ASKED;
                        self.state = State::AckReceived;
                    }
                    (ACK, State::AckSent) => {
                        self.due = None;
                        self.state = State::Opened;
                        return Happened::Up;
                    }
                    // They do not end what we ask for, and we do not go on for ever.
                    (_, State::Asked | State::AckSent) if self.left == 0 => return self.over(),
                    (_, State::Asked | State::AckSent) => self.ask(now, out),
                    // An answer to what was answered already: both began again at once.
                    _ => {
                        if was_open {
                            self.left = MOST_ASKED;
                        }
                        self.state = State::Asked;
                        self.ask(now, out);
                    }
                }
            }
            END => {
                out.push(self.say(ENDED, id, &[]));
                if was_open {
                    self.state = State::Stopping;
                    self.left = 1;
                    // Time for that to get there.
                    self.due = Some(now + RESTART);
                } else if !ending {
                    self.state = State::Asked;
                }
            }
            ENDED => match self.state {
                State::Closing | State::Stopping => return self.over(),
                State::Opened => self.open(now, out),
                State::AckReceived => self.state = State::Asked,
                _ => {}
            },
            // They do not know something that nobody can do without.
            UNKNOWN => {
                if data.first().is_some_and(|code| (ASK..=UNKNOWN).contains(code)) {
                    return self.over();
                }
                return Happened::Nothing;
            }
            _ => return Happened::Other,
        }
        happened
    }

    /// The message was of no kind that anybody here knows.
    pub fn unknown(&mut self, bytes: &[u8], largest: usize) -> Vec<u8> {
        let id = self.next_id();
        let whole = read(bytes).map_or(0, |(_, _, data)| 4 + data.len());
        self.say(UNKNOWN, id, &bytes[..whole.min(largest.saturating_sub(4))])
    }

    /// The same for a whole protocol, with its number.
    pub fn no_protocol(&mut self, bytes: &[u8], largest: usize) -> Vec<u8> {
        let id = self.next_id();
        self.say(8, id, &bytes[..bytes.len().min(largest.saturating_sub(4))])
    }

    /// What to say to a list, and about which of it. First what we do not want at all, then what
    /// we want otherwise, and only then yes to all of it.
    fn judge(&mut self, asked: Vec<Entry>) -> (u8, Vec<Entry>) {
        self.options.begin();
        let (mut no, mut rather) = (Vec::new(), Vec::new());
        for (kind, value) in &asked {
            match self.options.judge(*kind, value) {
                Judged::Good => {}
                Judged::Rather(better) => rather.push((*kind, better)),
                Judged::No => no.push((*kind, value.clone())),
            }
        }
        if no.is_empty() && !rather.is_empty() {
            self.refused += 1;
            if self.refused > MOST_REFUSED {
                // They will not come round. Without it we may still agree.
                let kinds = rather.iter().map(|(kind, _)| *kind).collect::<Vec<_>>();
                no = asked.iter().filter(|(kind, _)| kinds.contains(kind)).cloned().collect();
            }
        }
        match (no.is_empty(), rather.is_empty()) {
            (false, _) => (REJECT, no),
            (true, false) => (NAK, rather),
            (true, true) => (ACK, asked),
        }
    }
}
