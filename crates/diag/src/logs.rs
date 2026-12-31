//! Bounded in-memory ring buffers for manager and app log lines.
//!
//! Each source has its own ring (max 16 KiB formatted) so one noisy source
//! cannot evict another. Repeated identical faults within the last four
//! entries collapse in place with a count and last-seen timestamp.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write;

pub const MAX_FILES: usize = 64;
pub const MAX_BYTES: usize = 16_384;
const COLLAPSE_WINDOW: usize = 4;

struct Entry {
    first_time: u64,
    last_time: u64,
    line: String,
    count: u64,
}

impl Entry {
    fn format_into(&self, out: &mut String) {
        let _ = write!(out, "{} {}", format_utc(self.first_time), self.line);
        if self.count > 1 {
            let _ = write!(out, " (repeated {} times, last {})", self.count, format_utc(self.last_time));
        }
        out.push('\n');
    }
}

pub struct Ring {
    pub index: u32,
    pub alias: String,
    pub name: String,
    entries: VecDeque<Entry>,
    pub dirty: bool,
    pub is_new: bool,
}

impl Ring {
    fn push(&mut self, time: u64, line: String) {
        let clean = redact_url_userinfo(&line);
        let skip = self.entries.len().saturating_sub(COLLAPSE_WINDOW);
        if let Some(prev) = self.entries.iter_mut().skip(skip).find(|e| e.line == clean) {
            prev.count = prev.count.saturating_add(1);
            prev.last_time = time;
            self.dirty = true;
            return;
        }
        self.entries.push_back(Entry { first_time: time, last_time: time, line: clean, count: 1 });
        while self.entries.len() > 1 && self.render().len() > MAX_BYTES {
            self.entries.pop_front();
        }
        self.dirty = true;
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            entry.format_into(&mut out);
        }
        if out.len() > MAX_BYTES {
            let mut start = out.len() - MAX_BYTES;
            while !out.is_char_boundary(start) {
                start += 1;
            }
            out.drain(..start);
        }
        out
    }
}

#[derive(Default)]
pub struct LogStore {
    next_index: u32,
    rings: BTreeMap<String, Ring>,
}

impl LogStore {
    pub fn push(&mut self, source: &str, time: u64, line: &str) {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return;
        }
        let alias = safe_alias(source);
        if !self.rings.contains_key(&alias) {
            if self.rings.len() >= MAX_FILES {
                return;
            }
            self.next_index += 1;
            self.rings.insert(
                alias.clone(),
                Ring {
                    index: self.next_index,
                    alias: alias.clone(),
                    name: source.to_string(),
                    entries: VecDeque::new(),
                    dirty: true,
                    is_new: true,
                },
            );
        }
        if let Some(ring) = self.rings.get_mut(&alias) {
            ring.push(time, line.to_string());
        }
    }

    pub fn has_new(&self) -> bool {
        self.rings.values().any(|r| r.is_new)
    }

    pub fn has_dirty(&self) -> bool {
        self.rings.values().any(|r| r.dirty)
    }

    pub fn take_dirty(&mut self) -> Vec<(u32, String, String, String)> {
        let mut out = Vec::new();
        for ring in self.rings.values_mut() {
            if ring.dirty {
                ring.dirty = false;
                ring.is_new = false;
                out.push((ring.index, ring.alias.clone(), ring.name.clone(), ring.render()));
            }
        }
        out
    }

    pub fn content_by_index(&self, index: u32) -> Option<(String, String)> {
        self.rings.values().find(|r| r.index == index).map(|r| (r.alias.clone(), r.render()))
    }
}

fn safe_alias(source: &str) -> String {
    let mut out = String::with_capacity(source.len().min(64));
    for ch in source.chars().take(64) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() { "unknown".into() } else { out }
}

/// Redacts `scheme://user:pass@host` credentials defensively.
pub fn redact_url_userinfo(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(pos) = rest.find("://") {
        let after = pos + 3;
        out.push_str(&rest[..after]);
        let tail = &rest[after..];
        let end = tail.find(['/', ' ', '\t', '"', '\'']).unwrap_or(tail.len());
        let authority = &tail[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("[redacted]@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Formats seconds since Unix epoch as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_utc(secs: u64) -> String {
    let (year, month, day, hour, min, sec) = civil_from_unix(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Howard Hinnant's civil-from-days conversion (proleptic Gregorian calendar).
pub fn civil_from_unix(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3600) as u32;
    let min = ((rem % 3600) / 60) as u32;
    let sec = (rem % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32, hour, min, sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_faults_collapse_without_evicting_history() {
        let mut store = LogStore::default();
        store.push("usp", 1000, "started");
        for i in 0..500 {
            store.push("usp", 1001 + i, "broker unreachable");
        }
        store.push("usp", 2000, "alt-a");
        store.push("usp", 2001, "alt-b");
        for i in 0..50 {
            store.push("usp", 2002 + i * 2, "alt-a");
            store.push("usp", 2003 + i * 2, "alt-b");
        }
        let (_, text) = store.content_by_index(1).unwrap();
        assert!(text.contains("started"), "initial entry must survive:\n{text}");
        assert!(text.contains("broker unreachable (repeated 500 times,"), "{text}");
        assert!(text.contains("alt-a (repeated 51 times,"), "{text}");
        assert!(text.contains("alt-b (repeated 51 times,"), "{text}");
    }

    #[test]
    fn noisy_source_cannot_evict_another_source() {
        let mut store = LogStore::default();
        store.push("wifi", 100, "radio up");
        for i in 0..600 {
            store.push("app:chatty", 200 + i, &format!("unique noise line {i:04} padding payload text"));
        }
        let (_, wifi) = store.content_by_index(1).unwrap();
        assert!(wifi.contains("radio up"));
        let (_, noisy) = store.content_by_index(2).unwrap();
        assert!(noisy.len() <= MAX_BYTES);
    }

    #[test]
    fn url_userinfo_is_redacted() {
        let line = "upload failed: https://alice:supersecret@logs.example/put ok";
        assert_eq!(redact_url_userinfo(line), "upload failed: https://[redacted]@logs.example/put ok");
    }

    #[test]
    fn unix_epoch_formats_as_rfc3339() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_735_689_600), "2025-01-01T00:00:00Z");
    }
}
