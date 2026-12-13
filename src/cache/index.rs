//! All operations here are in memory. Callers never hold the index lock
//! while waiting for disk I/O.
use super::CacheMeta;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub(super) struct Index {
    entries: HashMap<String, CacheMeta>,
    by_use: BTreeSet<(u64, String)>,
    by_age: BTreeSet<(u64, String)>,
    dirty: HashSet<String>,
    bytes: u64,
    clock: u64,
}

impl Index {
    pub fn totals(&self) -> (usize, u64) {
        (self.entries.len(), self.bytes)
    }

    pub fn get(&self, key: &str) -> Option<&CacheMeta> {
        self.entries.get(key)
    }

    // Break ties even on coarse clocks and preserve that order across restarts.
    pub fn timestamp(&mut self, now: u64) -> u64 {
        self.clock = now
            .saturating_mul(1_000_000)
            .max(self.clock.saturating_add(1));
        self.clock
    }

    pub fn insert(&mut self, meta: CacheMeta) {
        self.remove(&meta.key);
        self.clock = self.clock.max(meta.last_used);
        self.bytes += meta.size;
        self.by_use.insert((meta.last_used, meta.key.clone()));
        self.by_age.insert((meta.created, meta.key.clone()));
        self.entries.insert(meta.key.clone(), meta);
    }

    // A hit on another key can race a publication while metadata is staged.
    // The newly committed object must still be newest when enforcing the budget.
    pub fn publish(&mut self, mut meta: CacheMeta) {
        let reorder = self.clock > meta.last_used;
        if reorder {
            meta.last_used = self.timestamp(meta.created);
        }
        let key = meta.key.clone();
        self.insert(meta);
        if reorder {
            self.dirty.insert(key);
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<CacheMeta> {
        let meta = self.entries.remove(key)?;
        self.bytes -= meta.size;
        self.by_use.remove(&(meta.last_used, meta.key.clone()));
        self.by_age.remove(&(meta.created, meta.key.clone()));
        self.dirty.remove(key);
        Some(meta)
    }

    pub fn touch(&mut self, key: &str, now: u64) {
        let timestamp = self.timestamp(now);
        if let Some(meta) = self.entries.get_mut(key) {
            self.by_use.remove(&(meta.last_used, meta.key.clone()));
            meta.last_used = timestamp;
            self.by_use.insert((timestamp, meta.key.clone()));
            self.dirty.insert(meta.key.clone());
        }
    }

    pub fn take_dirty(&mut self) -> HashSet<String> {
        std::mem::take(&mut self.dirty)
    }

    pub fn retry(&mut self, key: String) {
        self.dirty.insert(key);
    }

    pub fn victim(&self, now: u64, ttl: Option<u64>, limit: Option<u64>) -> Option<String> {
        if let (Some(ttl), Some((created, key))) = (ttl, self.by_age.first()) {
            if now.saturating_sub(*created) > ttl {
                return Some(key.clone());
            }
        }
        if limit.is_some_and(|max| self.bytes > max) {
            return self.by_use.first().map(|(_, key)| key.clone());
        }
        None
    }

    pub fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
}
