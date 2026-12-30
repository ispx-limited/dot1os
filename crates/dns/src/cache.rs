//! Bounded in-memory DNS response cache respecting record TTLs.

use std::time::{Duration, Instant};

pub const MAX_ENTRIES: usize = 512;
pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_TTL: u32 = 86_400;
const MAX_ENTRY_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheKey {
    pub qname_lower: String,
    pub qtype: u16,
    pub qclass: u16,
    pub cd: bool,
    pub do_bit: bool,
}

struct Entry {
    key: CacheKey,
    bytes: Vec<u8>,
    inserted_at: Instant,
    expires_at: Instant,
    last_used: Instant,
}

#[derive(Default)]
pub struct DnsCache {
    entries: Vec<Entry>,
    total_bytes: usize,
}

impl DnsCache {
    pub fn get(&mut self, key: &CacheKey, now: Instant) -> Option<(Vec<u8>, u32)> {
        let idx = self.entries.iter().position(|e| &e.key == key)?;
        if now >= self.entries[idx].expires_at {
            self.remove_at(idx);
            return None;
        }
        let entry = &mut self.entries[idx];
        entry.last_used = now;
        let elapsed = now.saturating_duration_since(entry.inserted_at).as_secs().min(u32::MAX as u64) as u32;
        Some((entry.bytes.clone(), elapsed))
    }

    pub fn insert(&mut self, key: CacheKey, bytes: Vec<u8>, ttl: u32, now: Instant) {
        let ttl = ttl.min(MAX_TTL);
        if ttl == 0 || bytes.len() > MAX_ENTRY_BYTES {
            return;
        }
        if let Some(idx) = self.entries.iter().position(|e| e.key == key) {
            self.remove_at(idx);
        }
        let mut i = 0;
        while i < self.entries.len() {
            if now >= self.entries[i].expires_at {
                self.remove_at(i);
            } else {
                i += 1;
            }
        }
        while self.entries.len() >= MAX_ENTRIES || self.total_bytes + bytes.len() > MAX_BYTES {
            let Some((oldest, _)) = self.entries.iter().enumerate().min_by_key(|(_, e)| e.last_used) else {
                break;
            };
            self.remove_at(oldest);
        }
        self.total_bytes += bytes.len();
        self.entries.push(Entry {
            key,
            bytes,
            inserted_at: now,
            expires_at: now + Duration::from_secs(u64::from(ttl)),
            last_used: now,
        });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    fn remove_at(&mut self, idx: usize) {
        let removed = self.entries.swap_remove(idx);
        self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, cd: bool, do_bit: bool) -> CacheKey {
        CacheKey { qname_lower: name.into(), qtype: 1, qclass: 1, cd, do_bit }
    }

    #[test]
    fn respects_ttl_and_cd_do_separation() {
        let mut cache = DnsCache::default();
        let now = Instant::now();
        cache.insert(key("a.test", false, false), vec![1, 2, 3], 10, now);
        assert!(cache.get(&key("a.test", true, false), now).is_none());
        assert!(cache.get(&key("a.test", false, true), now).is_none());
        assert_eq!(cache.get(&key("a.test", false, false), now + Duration::from_secs(4)), Some((vec![1, 2, 3], 4)));
        assert!(cache.get(&key("a.test", false, false), now + Duration::from_secs(10)).is_none());
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
    }

    #[test]
    fn evicts_oldest_when_bounded() {
        let mut cache = DnsCache::default();
        let now = Instant::now();
        for i in 0..(MAX_ENTRIES + 5) {
            cache.insert(
                key(&format!("h{i}.test"), false, false),
                vec![0; 16],
                60,
                now + Duration::from_millis(i as u64),
            );
        }
        assert_eq!(cache.len(), MAX_ENTRIES);
        assert!(cache.get(&key("h0.test", false, false), now).is_none());
        assert!(cache.get(&key(&format!("h{}.test", MAX_ENTRIES + 4), false, false), now).is_some());
    }
}
