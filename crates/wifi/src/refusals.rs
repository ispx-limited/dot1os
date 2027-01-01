//! The last ones who could not join, for a controller that asks later, and what it is told at
//! once. Anybody nearby can cause them, so there are limits.

use crate::hardware::Refused;
use dot1os_sdk::{Def, Mac, Object, Picture, Time, event, object};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The event of TR-181, and the table that it had for the same before.
pub const FAILED: &str = "Device.WiFi.DataElements.FailedConnectionEvent.FailedConnection!";
const TABLE: &str = "Device.WiFi.DataElements.FailedConnectionEvent.X_ISPX-CO_Recent.";

object! {
    /// TR-181 2.22 removed `FailedConnectionEventData.{i}.`; keep a bounded replayable table under `X_ISPX-CO_`.
    pub status struct Failure in "Device.WiFi.DataElements.FailedConnectionEvent.X_ISPX-CO_Recent.{i}." {
        BSSID: Mac,
        MACAddress: Mac,
        StatusCode: u32,
        ReasonCode: u32,
        TimeStamp: Time,
    }
}

pub fn defs() -> Vec<Def> {
    [Failure::defs(), vec![event(FAILED, &[Failure::FIELDS])]].concat()
}

/// How many can be read.
const KEPT: usize = 16;
/// The same device with the same trouble counts once in this time, and so do more than a few.
const WHILE: Duration = Duration::from_secs(60);
const IN_A_WHILE: usize = 20;
#[derive(Default)]
pub struct Refusals {
    last: u32,
    kept: VecDeque<(u32, Failure)>,
    lately: VecDeque<(Instant, Mac, Refused)>,
}

impl Refusals {
    /// Takes in one, and returns what to tell about it, if it is new.
    pub fn add(&mut self, network: Mac, refused: &Refused, now: Instant) -> Option<Failure> {
        while self.lately.front().is_some_and(|(at, ..)| now.saturating_duration_since(*at) > WHILE) {
            self.lately.pop_front();
        }
        let same = self.lately.iter().any(|(_, at, other)| *at == network && other == refused);
        if same || self.lately.len() >= IN_A_WHILE {
            return None;
        }
        self.lately.push_back((now, network, refused.clone()));
        let failure = Failure {
            BSSID: network,
            MACAddress: refused.mac,
            StatusCode: refused.status,
            ReasonCode: refused.reason,
            TimeStamp: Time::now(),
        };
        self.last += 1;
        self.kept.push_back((self.last, failure.clone()));
        if self.kept.len() > KEPT {
            self.kept.pop_front();
        }
        Some(failure)
    }

    pub fn show(&self, picture: &mut Picture) {
        self.kept.iter().for_each(|(number, failure)| picture.say(&format!("{TABLE}{number}."), failure));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crowd_does_not_flood_the_controller() {
        let (mut refusals, start) = (Refusals::default(), Instant::now());
        let who = |number: usize| Refused { mac: Mac([2, 0, 0, 0, 0, number as u8]), ..Refused::default() };
        let mut told = |from: usize, at| {
            let mut add = |number| refusals.add(Mac::default(), &who(number), start + at).is_some();
            (from..from + 100).filter(|number| add(*number)).count()
        };
        assert_eq!((told(0, Duration::ZERO), told(0, WHILE * 2)), (IN_A_WHILE, IN_A_WHILE));
        let mut picture = Picture::default();
        refusals.show(&mut picture);
        assert_eq!(picture.len(), KEPT * 5);
        assert!(picture.get(&format!("{TABLE}40.MACAddress")).is_some(), "numbers are not used twice");
    }
}
