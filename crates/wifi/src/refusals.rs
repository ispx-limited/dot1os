//! Rate-limited TR-181 `FailedConnection!` events for stations that could not join.

use crate::hardware::Refused;
use dot1os_sdk::{Def, Mac, Object, Time, event, object};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const FAILED: &str = "Device.WiFi.DataElements.FailedConnectionEvent.FailedConnection!";

object! {
    pub status struct Failure in "" {
        BSSID: Mac,
        MACAddress: Mac,
        StatusCode: u32,
        ReasonCode: u32,
        TimeStamp: Time,
    }
}

pub fn defs() -> Vec<Def> {
    vec![event(FAILED, &[Failure::FIELDS])]
}

/// The same device with the same trouble counts once in this time, and so do more than a few.
const WHILE: Duration = Duration::from_secs(60);
const IN_A_WHILE: usize = 20;

#[derive(Default)]
pub struct Refusals {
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
        Some(Failure {
            BSSID: network,
            MACAddress: refused.mac,
            StatusCode: refused.status,
            ReasonCode: refused.reason,
            TimeStamp: Time::now(),
        })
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
        assert_eq!(defs().len(), 1);
    }
}
