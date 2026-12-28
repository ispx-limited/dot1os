//! The last ones who could not join, for a controller that asks later, and what it is told at
//! once. Anybody nearby can cause them, so there are limits.

use crate::hardware::Refused;
use crate::plan::Values;
use dot1os_bus::{Def, Kind};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The event of TR-181, and the table that it had for the same before.
pub const FAILED: &str = "Device.WiFi.DataElements.FailedConnectionEvent.FailedConnection!";
pub const REFUSED: &str = "Device.WiFi.DataElements.FailedConnectionEvent.FailedConnectionEventData.";
const COUNT: &str = "Device.WiFi.DataElements.FailedConnectionEvent.FailedConnectionEventDataNumberOfEntries";

/// How many can be read.
const KEPT: usize = 16;
/// The same device with the same trouble counts once in this time, and so do more than a few.
const WHILE: Duration = Duration::from_secs(60);
const IN_A_WHILE: usize = 20;
/// Before this a clock is not set. It is a day in 2023.
const SET: u64 = 1_700_000_000;

pub fn defs() -> Vec<Def> {
    let field = |name: &str, kind| Def::status(&format!("{REFUSED}{{i}}.{name}"), kind);
    let fields = ["BSSID", "MACAddress", "ReasonCode", "StatusCode", "TimeStamp"];
    vec![
        Def::status(FAILED, Kind::Event(fields.map(String::from).into())),
        Def::status(COUNT, Kind::Uint),
        field("BSSID", Kind::Mac),
        field("MACAddress", Kind::Mac),
        field("StatusCode", Kind::Uint),
        field("ReasonCode", Kind::Uint),
        field("TimeStamp", Kind::DateTime),
    ]
}

#[derive(Default)]
pub struct Refusals {
    last: u32,
    kept: VecDeque<(u32, Values)>,
    lately: VecDeque<(Instant, [u8; 6], Refused)>,
}

impl Refusals {
    /// Takes in one, and returns what to tell about it, if it is new.
    pub fn add(&mut self, network: &[u8; 6], refused: &Refused, now: Instant, clock: SystemTime) -> Option<Values> {
        while self.lately.front().is_some_and(|(at, ..)| now.saturating_duration_since(*at) > WHILE) {
            self.lately.pop_front();
        }
        let same = self.lately.iter().any(|(_, at, other)| at == network && other == refused);
        if same || self.lately.len() >= IN_A_WHILE {
            return None;
        }
        self.lately.push_back((now, *network, refused.clone()));
        let values = BTreeMap::from([
            ("BSSID".to_string(), network.map(|byte| format!("{byte:02x}")).join(":")),
            ("MACAddress".into(), refused.mac.clone()),
            ("StatusCode".into(), refused.status.to_string()),
            ("ReasonCode".into(), refused.reason.to_string()),
            ("TimeStamp".into(), date(clock)),
        ]);
        self.last += 1;
        self.kept.push_back((self.last, values.clone()));
        if self.kept.len() > KEPT {
            self.kept.pop_front();
        }
        Some(values)
    }

    pub fn rows(&self) -> impl Iterator<Item = (String, String)> {
        let row = |(number, values): &(u32, Values)| {
            let number = *number;
            values.clone().into_iter().map(move |(name, value)| (format!("{REFUSED}{number}.{name}"), value))
        };
        self.kept.iter().flat_map(row).chain([(COUNT.to_string(), self.kept.len().to_string())])
    }
}

/// A time as TR-181 writes it. If the clock has not been set, it says that the time is not known.
fn date(clock: SystemTime) -> String {
    let seconds = clock.duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    if seconds < SET {
        return "0001-01-01T00:00:00Z".into();
    }
    // The days since the first of March in the year 0, in eras of 400 years, as calendars repeat.
    let days = seconds / 86400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    format!("{:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z", era * 400 + year + next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_as_the_standard_has_it() {
        let at = |seconds| date(UNIX_EPOCH + Duration::from_secs(seconds));
        // Made with `date -u`.
        assert_eq!(at(1_798_472_096), "2026-12-28T15:34:56Z");
        assert_eq!(at(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(at(1_735_689_599), "2024-12-31T23:59:59Z");
        assert_eq!(at(1_735_689_600), "2025-01-01T00:00:00Z");
        assert_eq!(at(120), "0001-01-01T00:00:00Z", "nobody has set the clock");
    }

    #[test]
    fn a_crowd_does_not_flood_the_controller() {
        let (mut refusals, start) = (Refusals::default(), Instant::now());
        let who = |number: usize| Refused { mac: format!("02:00:00:00:00:{number:02x}"), ..Refused::default() };
        let mut told = |from: usize, at| {
            let mut add = |number| refusals.add(&[2, 0, 0, 0, 0, 1], &who(number), start + at, UNIX_EPOCH).is_some();
            (from..from + 100).filter(|number| add(*number)).count()
        };
        assert_eq!((told(0, Duration::ZERO), told(0, WHILE * 2)), (IN_A_WHILE, IN_A_WHILE));
        let rows = refusals.rows().collect::<BTreeMap<_, _>>();
        assert_eq!((rows[COUNT].as_str(), rows.len()), ("16", KEPT * 5 + 1));
        assert!(rows.contains_key(&format!("{REFUSED}40.MACAddress")), "numbers are not used twice");
    }
}
