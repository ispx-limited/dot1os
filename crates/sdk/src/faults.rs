//! Bounded, collapsing in-memory fault records shared across managers.
//!
//! Each fault table keeps at most `MAX_FAULTS` rows. Repeated identical faults
//! within the last `COLLAPSE_WINDOW` entries collapse in place by incrementing
//! `Count` and updating `LastTime` so one noisy fault cannot evict earlier
//! distinct causes. Callers must pass only typed static descriptions or safe
//! protocol identifiers, never secrets or subscriber browsing activity.

use crate::{Def, Object, Picture, Text, Time, choice, event, object};
use std::collections::VecDeque;

pub const MAX_FAULTS: usize = 16;
const COLLAPSE_WINDOW: usize = 4;

choice!(
    /// Severity level for a causal fault record.
    Severity { Info, Warning, Error }
);

object! {
    /// A typed diagnostic transition or fault record.
    pub status struct FaultRecord in "" by Sequence {
        Sequence: u32,
        FirstTime: Time,
        LastTime: Time,
        Count: u32,
        Severity: Severity,
        Code: Text<64>,
        Detail: Text<128>,
    }
}

/// Builds TR-181 definitions for a fault table (`...X_ISPX-CO_Fault.{i}.`) and
/// its companion event (`...X_ISPX-CO_Fault!`).
pub fn fault_defs(table: &str, event_path: &str) -> Vec<Def> {
    let mut defs: Vec<Def> = FaultRecord::FIELDS
        .iter()
        .map(|field| Def {
            key: field.name == "Sequence",
            ..Def::status(&format!("{table}{}", field.name), (field.kind)())
        })
        .collect();
    defs.push(event(event_path, &[FaultRecord::FIELDS]));
    defs
}

/// Bounded in-memory ring of `FaultRecord` rows with in-place deduplication.
#[derive(Debug, Default, Clone)]
pub struct FaultLog {
    next_seq: u32,
    entries: VecDeque<FaultRecord>,
    pending: VecDeque<FaultRecord>,
}

impl FaultLog {
    /// Records a fault or transition. Identical entries inside the collapse
    /// window increment `Count` and update `LastTime` without queueing a new event.
    pub fn record(&mut self, severity: Severity, code: &str, detail: &str) {
        let now = Time::now();
        let skip = self.entries.len().saturating_sub(COLLAPSE_WINDOW);
        if let Some(prev) = self
            .entries
            .iter_mut()
            .skip(skip)
            .find(|e| e.Severity == severity && e.Code.0 == code && e.Detail.0 == detail)
        {
            prev.Count = prev.Count.saturating_add(1);
            prev.LastTime = now;
            return;
        }
        self.next_seq = self.next_seq.saturating_add(1);
        let rec = FaultRecord {
            Sequence: self.next_seq,
            FirstTime: now,
            LastTime: now,
            Count: 1,
            Severity: severity,
            Code: code.into(),
            Detail: detail.into(),
        };
        if self.entries.len() >= MAX_FAULTS {
            self.entries.pop_front();
        }
        self.entries.push_back(rec.clone());
        if self.pending.len() >= MAX_FAULTS {
            self.pending.pop_front();
        }
        self.pending.push_back(rec);
    }

    /// Publishes retained records under `table` (must end with `.`).
    pub fn show(&self, table: &str, picture: &mut Picture) {
        for entry in &self.entries {
            picture.say(&format!("{table}{}.", entry.Sequence), entry);
        }
    }

    /// Drains newly added (uncollapsed) fault events to emit over the bus.
    pub fn drain_events(&mut self) -> Vec<FaultRecord> {
        self.pending.drain(..).collect()
    }

    /// Iterates retained records oldest first.
    pub fn entries(&self) -> impl Iterator<Item = &FaultRecord> {
        self.entries.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_faults_collapse_and_preserve_earlier_distinct_causes() {
        let mut log = FaultLog::default();
        log.record(Severity::Error, "AuthFailed", "authentication refused");
        log.record(Severity::Warning, "Timeout", "peer did not answer");
        for _ in 0..25 {
            log.record(Severity::Warning, "Timeout", "peer did not answer");
        }
        let entries: Vec<&FaultRecord> = log.entries().collect();
        assert_eq!(entries.len(), 2, "noisy repeat must not evict AuthFailed");
        assert_eq!((entries[0].Sequence, entries[0].Code.0.as_str(), entries[0].Count), (1, "AuthFailed", 1));
        assert_eq!((entries[1].Sequence, entries[1].Code.0.as_str(), entries[1].Count), (2, "Timeout", 26));
        assert_eq!(log.drain_events().len(), 2, "collapsed repeats do not flood events");

        let mut pic = Picture::default();
        log.show("Device.X.Fault.", &mut pic);
        assert_eq!(pic.get("Device.X.Fault.1.Code"), Some("AuthFailed"));
        assert_eq!(pic.get("Device.X.Fault.2.Count"), Some("26"));

        for i in 0..(MAX_FAULTS + 4) {
            log.record(Severity::Error, "Other", &format!("e{i}"));
        }
        assert_eq!(log.entries().count(), MAX_FAULTS);
        assert_eq!(log.drain_events().len(), MAX_FAULTS);
    }
}
