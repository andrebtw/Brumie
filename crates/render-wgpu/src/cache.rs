// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-capacity LRU cache of prepared tiles.

use brumie_core::geo::TileId;

/// Hard bound on cached tiles (matches the visible-tile bound).
pub const MAX_CACHED_TILES: usize = 256;

/// A tile prepared for one style generation at one style zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub tile: TileId,
    pub generation: u64,
    pub style_zoom: u8,
}

/// Least-recently-used cache holding at most [`MAX_CACHED_TILES`] entries.
///
/// Storage is allocated once, at construction. Lookups and evictions scan the
/// entries linearly, which is cheap at this size.
pub struct TileCache<V> {
    entries: Vec<Entry<V>>,
    tick: u64,
}

struct Entry<V> {
    key: CacheKey,
    last_used: u64,
    value: V,
}

impl<V> Default for TileCache<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> TileCache<V> {
    pub fn new() -> Self {
        TileCache {
            entries: Vec::with_capacity(MAX_CACHED_TILES),
            tick: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    /// Returns the value for `key` and marks it as most recently used.
    pub fn get(&mut self, key: &CacheKey) -> Option<&V> {
        let now = self.next_tick();
        let e = self.entries.iter_mut().find(|e| e.key == *key)?;
        e.last_used = now;
        Some(&e.value)
    }

    /// Marks `key` as most recently used, like [`TileCache::get`] without
    /// returning the value. Does nothing for a missing key.
    pub fn touch(&mut self, key: &CacheKey) {
        let now = self.next_tick();
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == *key) {
            e.last_used = now;
        }
    }

    /// Returns the value for `key` without touching its recency.
    pub fn peek(&self, key: &CacheKey) -> Option<&V> {
        self.entries
            .iter()
            .find(|e| e.key == *key)
            .map(|e| &e.value)
    }

    /// Every entry, in no particular order, without touching recency.
    pub fn iter(&self) -> impl Iterator<Item = (&CacheKey, &V)> {
        self.entries.iter().map(|e| (&e.key, &e.value))
    }

    /// Inserts or replaces `key`, evicting the least recently used entry when full.
    pub fn insert(&mut self, key: CacheKey, value: V) {
        let now = self.next_tick();
        let entry = Entry {
            key,
            last_used: now,
            value,
        };
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            *e = entry;
        } else if self.entries.len() < MAX_CACHED_TILES {
            self.entries.push(entry);
        } else if let Some(oldest) = self.entries.iter_mut().min_by_key(|e| e.last_used) {
            *oldest = entry;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: u32) -> CacheKey {
        CacheKey {
            tile: TileId { z: 14, x: i, y: 0 },
            generation: 0,
            style_zoom: 14,
        }
    }

    #[test]
    fn cache_is_bounded() {
        let mut c = TileCache::new();
        for i in 0..1000 {
            c.insert(key(i), i);
        }
        assert_eq!(c.len(), MAX_CACHED_TILES);
    }

    #[test]
    fn cache_evicts_least_recently_used() {
        let mut c = TileCache::new();
        for i in 0..MAX_CACHED_TILES as u32 {
            c.insert(key(i), i);
        }
        // Touch tile 0, then insert one more: tile 1 is the oldest.
        assert_eq!(c.get(&key(0)), Some(&0));
        c.insert(key(9999), 9999);
        assert_eq!(c.get(&key(0)), Some(&0));
        assert_eq!(c.get(&key(1)), None);
        assert_eq!(c.get(&key(9999)), Some(&9999));
        // Re-inserting an existing key replaces it without growing.
        c.insert(key(0), 7);
        assert_eq!(c.get(&key(0)), Some(&7));
        assert_eq!(c.len(), MAX_CACHED_TILES);
    }

    #[test]
    fn touched_keys_survive_eviction() {
        let mut c = TileCache::new();
        for i in 0..MAX_CACHED_TILES as u32 {
            c.insert(key(i), i);
        }
        c.touch(&key(0));
        c.insert(key(9999), 9999);
        assert_eq!(c.peek(&key(0)), Some(&0));
        assert_eq!(c.peek(&key(1)), None);
        assert_eq!(c.peek(&key(9999)), Some(&9999));
        // Touching a missing key does nothing.
        c.touch(&key(5000));
        assert_eq!(c.len(), MAX_CACHED_TILES);
    }

    #[test]
    fn iter_does_not_touch_recency() {
        let mut c = TileCache::new();
        for i in 0..MAX_CACHED_TILES as u32 {
            c.insert(key(i), i);
        }
        assert_eq!(c.iter().count(), MAX_CACHED_TILES);
        assert!(c.iter().any(|(k, v)| *k == key(0) && *v == 0));
        // Tile 0 is still the oldest: the next insert evicts it.
        c.insert(key(9999), 9999);
        assert_eq!(c.get(&key(0)), None);
    }

    #[test]
    fn generation_is_part_of_the_key() {
        let mut c = TileCache::new();
        c.insert(key(1), 1);
        let other = CacheKey {
            generation: 1,
            ..key(1)
        };
        assert_eq!(c.get(&other), None);
    }
}
