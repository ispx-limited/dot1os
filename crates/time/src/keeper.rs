//! Whom to believe, and what to do with the clock. It is worked out here from what was heard and
//! what time it is, and nothing is touched, so that a day can be tested in no time.

use crate::packet::Sample;
use std::time::{Duration, Instant};

const SECOND: i64 = 1_000_000_000;
/// At the start the clock is set at once if it is wrong by more than this.
const JUMP: i64 = SECOND / 10;
/// More than this is left to creep, because the kernel would learn a wrong speed from it.
const STEER: i64 = SECOND / 2;
/// A clock that was right is never this wrong by itself. Somebody lies, now or at the start, and nobody here
/// can tell which.
const NEVER: i64 = 60 * SECOND;
/// Two that are right can be this far apart, when the way there is slower than the way back.
const APART: i64 = SECOND / 20;
/// How much an ordinary clock can go wrong in a second (RFC 5905, 7.2), in parts of a billion.
const DRIFT: u64 = 15_000;
/// While the time is not known: from 2 to 64 seconds, as a power of two.
const FIRST: u8 = 0;
const LAST: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Nothing,
    /// By so many nanoseconds, at once.
    Jump(i64),
    /// Little by little.
    Steer(i64),
    Creep(i64),
    /// Nothing was heard for so long that it may be wrong by a second.
    Lose,
}

/// How the clock is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Unknown,
    Right,
    /// It was set, and is on its way.
    Creeping,
    /// Those who answer say something that cannot be.
    Doubt,
}

pub struct Keeper {
    pub state: State,
    /// Whether it was set since the start. It jumps only once.
    set: bool,
    /// Whether anybody has answered yet. Until then it is asked often.
    answered: bool,
    /// When to ask next, as a power of two in seconds.
    pub every: u8,
    /// When it was last heard to be right, and how wrong that could be.
    heard: Option<(Instant, Duration)>,
}

impl Keeper {
    /// `is_right` is whether the clock is right already, because only this process started again.
    pub fn new(is_right: bool, now: Instant) -> Keeper {
        let heard = is_right.then_some((now, Duration::ZERO));
        Keeper {
            state: if is_right { State::Right } else { State::Unknown },
            set: is_right,
            answered: false,
            every: FIRST,
            heard,
        }
    }

    /// What to do after everybody was asked. `polls` are the shortest and the longest time between two rounds.
    pub fn round(&mut self, chosen: Option<Sample>, polls: (u8, u8), now: Instant) -> Act {
        let (least, most) = (polls.0, polls.1.max(polls.0));
        let Some(Sample { offset, error }) = chosen else {
            if self.answered {
                self.every = (self.every + 1).clamp(least.min(LAST), most);
            } else {
                self.every = (self.every + 1).min(LAST);
            }
            if self.state != State::Unknown && self.error(now).is_none_or(|error| error > Duration::from_secs(1)) {
                self.state = State::Unknown;
                return Act::Lose;
            }
            return Act::Nothing;
        };
        self.answered = true;
        if self.set && offset.abs() > NEVER {
            (self.state, self.every) = (State::Doubt, most);
            return Act::Nothing;
        }
        self.heard = Some((now, Duration::from_nanos(error.unsigned_abs())));
        let first = !std::mem::replace(&mut self.set, true);
        self.every = if first || offset.abs() > JUMP { least } else { (self.every + 1).clamp(least, most) };
        self.state = if first || offset.abs() < SECOND { State::Right } else { State::Creeping };
        match offset.abs() {
            wrong if first && wrong > JUMP => Act::Jump(offset),
            wrong if wrong > STEER => Act::Creep(offset),
            _ => Act::Steer(offset),
        }
    }

    /// Whether it was set since the start.
    pub fn is_set(&self) -> bool {
        self.set
    }

    /// How wrong the clock can be by now.
    pub fn error(&self, now: Instant) -> Option<Duration> {
        let (heard, error) = self.heard?;
        Some(error + Duration::from_nanos(now.saturating_duration_since(heard).as_secs() * DRIFT))
    }
}

/// The best of those that agree, if they are more than half of all, and which they are. Each says a time and how
/// wrong it may be, so the right one is where most of them overlap (RFC 5905, 11.2.1).
pub fn choose(samples: &[Sample]) -> Option<(Sample, Vec<bool>)> {
    let covers = |sample: &Sample, at: i64| {
        let error = sample.error.saturating_add(APART);
        sample.offset.saturating_sub(error) <= at && at <= sample.offset.saturating_add(error)
    };
    let starts = samples.iter().map(|sample| sample.offset.saturating_sub(sample.error.saturating_add(APART)));
    let agree = |at: i64| samples.iter().map(|sample| covers(sample, at)).collect::<Vec<_>>();
    let count = |agree: &Vec<bool>| agree.iter().filter(|one| **one).count();
    let most = starts.map(agree).max_by_key(count)?;
    if count(&most) * 2 <= samples.len() {
        return None;
    }
    let best = samples.iter().zip(&most).filter(|(_, agrees)| **agrees).min_by_key(|(sample, _)| sample.error)?.0;
    Some((*best, most))
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLLS: (u8, u8) = (6, 10);

    fn says(seconds: f64) -> Sample {
        Sample { offset: (seconds * 1e9) as i64, error: SECOND / 100 }
    }

    #[test]
    fn a_server_that_lies_is_left_out() {
        let better = Sample { error: SECOND / 200, ..says(5.001) };
        let (best, agree) = choose(&[says(5.0), says(-9000.0), better]).unwrap();
        assert_eq!((best, agree), (better, vec![true, false, true]));
        assert_eq!(choose(&[says(5.0), says(9.0)]), None, "one of the two is wrong, and nobody knows which");
        assert_eq!(choose(&[says(5.0), says(9.0), says(5.0), says(9.0)]), None);
        assert_eq!(choose(&[says(5.0)]).unwrap().0, says(5.0), "with one there is nobody to compare it with");
        assert_eq!(choose(&[]), None);
        // Whoever says that it may be wrong by a lot agrees with everybody, and is not taken for that.
        let vague = Sample { offset: 0, error: i64::MAX };
        assert_eq!(choose(&[vague, says(5.0), says(5.0)]).unwrap().0, says(5.0));
    }

    #[test]
    fn it_jumps_at_the_start_and_never_again() {
        let now = Instant::now();
        let mut keeper = Keeper::new(false, now);
        assert_eq!(keeper.round(Some(says(1e9)), POLLS, now), Act::Jump(SECOND * 1_000_000_000));
        assert_eq!((keeper.state, keeper.every), (State::Right, 6));
        assert_eq!(keeper.round(Some(says(0.004)), POLLS, now), Act::Steer(4_000_000));
        assert_eq!(keeper.every, 7, "asked less often while it is right");
        assert_eq!(keeper.round(Some(says(-3.0)), POLLS, now), Act::Creep(-3 * SECOND));
        assert_eq!((keeper.state, keeper.every), (State::Creeping, 6));
        assert_eq!(keeper.round(Some(says(61.0)), POLLS, now), Act::Nothing);
        assert_eq!(keeper.state, State::Doubt);
        assert_eq!(keeper.round(Some(says(0.0)), POLLS, now), Act::Steer(0));
        assert_eq!(keeper.state, State::Right, "and it is over when they come to their senses");
    }

    /// The process died, and the clock went on.
    #[test]
    fn a_clock_that_is_right_is_not_set_again() {
        let now = Instant::now();
        assert_eq!(Keeper::new(true, now).round(Some(says(0.3)), POLLS, now), Act::Steer(300_000_000));
        assert_eq!(Keeper::new(true, now).round(Some(says(3e8)), POLLS, now), Act::Nothing);
    }

    /// Also where the clock is right already, because only this process or the network is new.
    #[test]
    fn it_asks_often_until_it_knows_and_then_rarely() {
        let now = Instant::now();
        let mut keeper = Keeper::new(false, now);
        for one in [&mut keeper, &mut Keeper::new(true, now)] {
            let waits = (0..8).map(|_| {
                assert_eq!(one.round(None, POLLS, now), Act::Nothing);
                one.every
            });
            assert_eq!(waits.collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 6, 6]);
        }
        for _ in 0..8 {
            keeper.round(Some(says(0.0)), POLLS, now);
        }
        assert_eq!(keeper.every, 10);
    }

    /// 15 millionths of a day are more than a second.
    #[test]
    fn without_an_answer_it_is_right_for_some_hours() {
        let now = Instant::now();
        let mut keeper = Keeper::new(false, now);
        keeper.round(Some(says(0.0)), POLLS, now);
        let hours = |hours: u64| now + Duration::from_secs(hours * 3600);
        assert_eq!(keeper.round(None, POLLS, hours(18)), Act::Nothing);
        assert_eq!(keeper.round(None, POLLS, hours(19)), Act::Lose);
        assert_eq!(keeper.round(None, POLLS, hours(20)), Act::Nothing, "once");
        assert_eq!(keeper.state, State::Unknown);
        assert_eq!(keeper.round(Some(says(2.0)), POLLS, hours(21)), Act::Creep(2 * SECOND), "it still does not jump");
    }
}
