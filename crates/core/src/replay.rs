//! Central bounded in-memory ring buffer for typed TR-181 events.
//!
//! Keeps recent events strictly in RAM so normal event capture never writes to
//! flash. Repeated identical events from the same source within a short window
//! collapse in place, and eviction always removes the oldest event from the
//! noisiest source first so one flapping domain cannot crowd out earlier faults.

use dot1os_bus::ReplayedEvent;
use std::collections::{BTreeMap, VecDeque};

pub const MAX_EVENTS: usize = 256;
pub const MAX_PER_SOURCE: usize = 32;
const COLLAPSE_WINDOW: usize = 4;
const MAX_VALUE_BYTES: usize = 256;

struct Buffered {
    source: String,
    event: ReplayedEvent,
}

pub struct EventRing {
    created: u64,
    evicted: bool,
    next_seq: u64,
    entries: VecDeque<Buffered>,
}

impl EventRing {
    pub fn new(now: u64) -> EventRing {
        EventRing { created: now, evicted: false, next_seq: 1, entries: VecDeque::new() }
    }

    pub fn push(&mut self, source: &str, time: u64, path: String, mut values: BTreeMap<String, String>) {
        for value in values.values_mut() {
            truncate_utf8(value, MAX_VALUE_BYTES);
        }
        if let Some(prev) = self
            .entries
            .iter_mut()
            .rev()
            .filter(|entry| entry.source == source)
            .take(COLLAPSE_WINDOW)
            .find(|entry| entry.event.path == path && entry.event.values == values)
        {
            prev.event.count = prev.event.count.saturating_add(1);
            prev.event.last_time = time;
            return;
        }
        while self.entries.iter().filter(|entry| entry.source == source).count() >= MAX_PER_SOURCE {
            if let Some(at) = self.entries.iter().position(|entry| entry.source == source) {
                self.entries.remove(at);
                self.evicted = true;
            } else {
                break;
            }
        }
        while self.entries.len() >= MAX_EVENTS {
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for entry in &self.entries {
                *counts.entry(entry.source.as_str()).or_insert(0) += 1;
            }
            let max_count = counts.values().copied().max().unwrap_or(0);
            if let Some(at) =
                self.entries.iter().position(|entry| counts.get(entry.source.as_str()) == Some(&max_count))
            {
                self.entries.remove(at);
                self.evicted = true;
            } else {
                break;
            }
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.entries.push_back(Buffered {
            source: source.to_string(),
            event: ReplayedEvent { seq, first_time: time, last_time: time, count: 1, path, values },
        });
    }

    pub fn buffer_start(&self) -> u64 {
        if !self.evicted {
            return self.created;
        }
        self.entries.front().map_or(self.created, |entry| entry.event.first_time)
    }

    pub fn query(&self, since: Option<u64>, until: Option<u64>) -> (u64, Vec<ReplayedEvent>) {
        let matched = self
            .entries
            .iter()
            .filter(|entry| {
                since.is_none_or(|start| entry.event.last_time >= start)
                    && until.is_none_or(|end| entry.event.first_time <= end)
            })
            .map(|entry| entry.event.clone())
            .collect();
        (self.buffer_start(), matched)
    }
}

fn truncate_utf8(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (k, v) in pairs {
            out.insert((*k).into(), (*v).into());
        }
        out
    }

    #[test]
    fn sequence_numbers_and_time_window_filtering() {
        let mut ring = EventRing::new(100);
        ring.push("wan", 110, "Device.PPP.Drop!".into(), vals(&[("Code", "1")]));
        ring.push("wan", 120, "Device.PPP.Drop!".into(), vals(&[("Code", "1")]));
        ring.push("wifi", 150, "Device.WiFi.Down!".into(), vals(&[("Radio", "5G")]));
        ring.push("dns", 200, "Device.DNS.Fail!".into(), vals(&[]));

        let (start, all) = ring.query(None, None);
        assert_eq!(start, 100);
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(all[0].first_time, 110);
        assert_eq!(all[0].last_time, 120);
        assert_eq!(all[0].count, 2);

        // A collapsed event whose last_time falls inside [since, until] is returned.
        let (_, window) = ring.query(Some(115), Some(150));
        assert_eq!(window.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);

        let (_, late) = ring.query(Some(190), None);
        assert_eq!(late.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["Device.DNS.Fail!"]);

        let (_, early) = ring.query(None, Some(109));
        assert!(early.is_empty());
    }

    #[test]
    fn repeat_collapsing_respects_window_and_payload() {
        let mut ring = EventRing::new(10);
        ring.push("wifi", 10, "Device.WiFi.A!".into(), vals(&[("N", "1")]));
        ring.push("wifi", 11, "Device.WiFi.B!".into(), vals(&[("N", "1")]));
        ring.push("wifi", 12, "Device.WiFi.A!".into(), vals(&[("N", "1")]));
        ring.push("wifi", 13, "Device.WiFi.B!".into(), vals(&[("N", "1")]));
        ring.push("wifi", 14, "Device.WiFi.A!".into(), vals(&[("N", "2")]));
        // Distinct events within window stay separate; A(1) and B(1) collapsed in place.
        let (_, all) = ring.query(None, None);
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].count, all[1].count, all[2].count), (2, 2, 1));

        // Push 4 more distinct events from the same source so A(1) falls outside the 4-entry window.
        for i in 0..4 {
            ring.push("wifi", 20 + i, format!("Device.WiFi.U{i}!"), vals(&[]));
        }
        ring.push("wifi", 30, "Device.WiFi.A!".into(), vals(&[("N", "1")]));
        let (_, all) = ring.query(None, None);
        assert_eq!(all.len(), 8);
        assert_eq!(all[0].count, 2);
        assert_eq!(all[7].count, 1);

        // Long values are truncated safely on UTF-8 char boundaries.
        let long = "a".repeat(255) + "é";
        ring.push("wifi", 31, "Device.WiFi.Long!".into(), vals(&[("Text", &long)]));
        let (_, all) = ring.query(Some(31), None);
        assert_eq!(all[0].values["Text"].len(), 255);
    }

    #[test]
    fn per_source_quota_protects_quiet_sources() {
        let mut ring = EventRing::new(50);
        ring.push("wan", 60, "Device.PPP.Drop!".into(), vals(&[]));
        for i in 0..100 {
            ring.push("wifi", 100 + i, format!("Device.WiFi.Noise{i}!"), vals(&[]));
        }
        let (start, all) = ring.query(None, None);
        assert_eq!(all.len(), 1 + MAX_PER_SOURCE);
        assert_eq!(all[0].path, "Device.PPP.Drop!");
        assert_eq!(all[1].path, "Device.WiFi.Noise68!");
        // Buffer start stays at the oldest retained timestamp once eviction occurs.
        assert_eq!(start, 60);
    }

    #[test]
    fn global_cap_evicts_noisiest_source_and_advances_buffer_start() {
        let mut ring = EventRing::new(1);
        ring.push("quiet", 10, "Device.Quiet.One!".into(), vals(&[]));
        // 9 sources * 32 events = 288 > 256, forcing global eviction after per-source quotas fill.
        for src in 0..9 {
            for i in 0..MAX_PER_SOURCE {
                ring.push(&format!("noisy-{src}"), 100 + (src * 100 + i) as u64, format!("Device.N.E{i}!"), vals(&[]));
            }
        }
        let (start, all) = ring.query(None, None);
        assert_eq!(all.len(), MAX_EVENTS);
        assert!(all.iter().any(|e| e.path == "Device.Quiet.One!"), "quiet source must survive global eviction");
        assert_eq!(start, 10);

        // When only noisy sources exist, buffer_start advances past the evicted oldest entry.
        let mut only_noisy = EventRing::new(1);
        for i in 0..(MAX_PER_SOURCE + 5) {
            only_noisy.push("noisy", 50 + i as u64, format!("Device.N.E{i}!"), vals(&[]));
        }
        let (start, all) = only_noisy.query(None, None);
        assert_eq!(all.len(), MAX_PER_SOURCE);
        assert_eq!(start, 55);
    }
}
