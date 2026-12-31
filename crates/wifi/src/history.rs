//! What became of each move of a device, for whoever asks later why it lost its connection.
//!
//! It has the place that TR-181 gives it, which is under the device, and the device is under the
//! name that it is connected to. What TR-181 does not have is how loud the device was before and
//! after, and why it did not work, and without these nobody can tell whether it was a good move.

use crate::steer::{Outcome, Record};
use dot1os_sdk::{Def, Mac, Number, Object, Picture, Text, Time, event, object};
use std::collections::VecDeque;

/// It happened just now. The history is kept until a restart, and a controller can keep this longer.
pub const STEERED: &str = "Device.WiFi.DataElements.Network.X_ISPX-CO_Steered!";

/// How many moves of a device are kept, and of how many devices.
const KEPT: usize = 16;
const DEVICES: usize = 256;

object! {
    /// A device that is connected.
    pub status struct Station in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}."
        by MACAddress { MACAddress: Mac }
}
object! {
    pub status struct Past
        in "Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}." {
        Time: Time,
        APOrigin: Text<17>,
        TriggerEvent: Text<32>,
        SteeringApproach: Text<16>,
        /// Empty if it did not work.
        APDestination: Text<17>,
        /// In seconds.
        SteeringDuration: u32,
        /// How long the gateway had been on. It may not know the time.
        UpTime as "X_ISPX-CO_UpTime": u32,
        Outcome as "X_ISPX-CO_Outcome": Outcome,
        SignalBefore as "X_ISPX-CO_SignalBefore": Number<-200, 0>,
        SignalAfter as "X_ISPX-CO_SignalAfter": Option<Number<-200, 0>>,
    }
}

pub fn defs() -> Vec<Def> {
    vec![event(STEERED, &[Station::FIELDS, Past::FIELDS])]
}

struct Device {
    who: Mac,
    last: u32,
    past: VecDeque<(u32, Past)>,
}

#[derive(Default)]
pub struct History {
    devices: Vec<Device>,
}

impl History {
    fn device(&mut self, who: Mac) -> &mut Device {
        let at = self.devices.iter().position(|device| device.who == who).unwrap_or_else(|| {
            // The one that was not heard of for the longest time makes room.
            if self.devices.len() >= DEVICES {
                self.devices.remove(0);
            }
            self.devices.push(Device { who, last: 0, past: VecDeque::new() });
            self.devices.len() - 1
        });
        &mut self.devices[at]
    }

    /// Keeps it, and returns what to tell of it now.
    pub fn add(&mut self, record: &Record, uptime: u32) -> Picture {
        let past = Past {
            Time: Time::now(),
            APOrigin: Mac(record.from).to_string().as_str().into(),
            TriggerEvent: "Wi-Fi Link Quality".into(),
            SteeringApproach: if record.forced { "Blacklist" } else { "BTM Request" }.into(),
            APDestination: record.to.map(|to| Mac(to).to_string()).unwrap_or_default().as_str().into(),
            SteeringDuration: record.to.map_or(0, |_| record.took.as_secs_f32().round() as u32),
            UpTime: uptime,
            Outcome: record.outcome,
            SignalBefore: Number(record.before.into()),
            SignalAfter: record.after.map(|signal| Number(signal.into())),
        };
        let mut told = Picture::default();
        told.say("", &Station { MACAddress: record.who });
        told.say("", &past);
        let device = self.device(record.who);
        device.last += 1;
        device.past.push_back((device.last, past));
        if device.past.len() > KEPT {
            device.past.pop_front();
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_device_takes_its_history_along() {
        let who = Mac([2, 0, 0, 0, 0, 9]);
        let mut record = Record {
            who,
            from: [2, 0, 0, 0, 1, 0],
            to: Some([2, 0, 0, 0, 2, 0]),
            forced: true,
            took: Duration::from_millis(5600),
            before: -78,
            after: Some(-61),
            outcome: Outcome::Moved,
        };
        let mut history = History::default();
        let told = history.add(&record, 300);
        assert_eq!((told.get("MACAddress"), told.get("SteeringDuration")), (Some("02:00:00:00:00:09"), Some("6")));
        assert_eq!(told.get("X_ISPX-CO_SignalAfter"), Some("-61"));
        (record.to, record.after, record.outcome) = (None, None, Outcome::CouldNotJoin);
        for _ in 0..KEPT {
            history.add(&record, 400);
        }
        assert_eq!(history.device(who).past.len(), KEPT);
        assert_eq!(history.device(who).past.back().unwrap().1.Outcome, Outcome::CouldNotJoin);
        for one in 0..=DEVICES as u32 {
            let [a, b, c, d] = one.to_be_bytes();
            history.device(Mac([4, 0, a, b, c, d]));
        }
        assert_eq!(history.devices.len(), DEVICES);
    }
}
