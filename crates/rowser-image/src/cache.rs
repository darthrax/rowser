//! Bounded LRU cache of decoded images keyed on encoded source bytes.

use std::collections::HashMap;

use crate::pixels::Image;

/// One cache entry: the decoded image plus its last-used tick.
#[derive(Debug)]
struct Entry {
    image: Image,
    last_used: u64,
}

/// Bounded least-recently-used cache of decoded images keyed on the encoded
/// source bytes.
///
/// v1 semantics: keys are the full encoded bytes (exact identity, no collision
/// risk); eviction scans for the least-recently-used entry, which is O(capacity)
/// per insert — bounded because capacity is. A capacity of `0` disables caching
/// (every insert is evicted immediately).
#[derive(Debug)]
pub struct ImageCache {
    capacity: usize,
    next_use: u64,
    entries: HashMap<Vec<u8>, Entry>,
}

impl ImageCache {
    /// Create a cache holding at most `capacity` entries (`0` disables caching).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            next_use: 0,
            entries: HashMap::new(),
        }
    }

    /// Configured capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of entries currently held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when no entries are held.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Fetch a decoded image, marking it most-recently-used. `None` when absent.
    pub fn get(&mut self, key: &[u8]) -> Option<&Image> {
        let entry = self.entries.get_mut(key)?;
        self.next_use += 1;
        entry.last_used = self.next_use;
        Some(&entry.image)
    }

    /// Insert (or replace) an entry, evicting least-recently-used entries until
    /// the cache is within capacity.
    pub fn insert(&mut self, key: Vec<u8>, image: Image) {
        self.next_use += 1;
        self.entries.insert(
            key,
            Entry {
                image,
                last_used: self.next_use,
            },
        );
        while self.entries.len() > self.capacity {
            // Bounded scan: capacity is small, and every entry has a unique tick.
            let lru_key = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone());
            match lru_key {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_with(tag: u8) -> Image {
        Image::from_raw(1, 1, vec![tag, tag, tag, 255]).expect("valid 1x1")
    }

    #[test]
    fn should_store_and_fetch() {
        let mut cache = ImageCache::new(2);
        cache.insert(b"one".to_vec(), image_with(1));
        assert_eq!(cache.len(), 1);
        assert!(!cache.is_empty());
        assert_eq!(cache.get(b"one"), Some(&image_with(1)));
        assert_eq!(cache.get(b"missing"), None);
    }

    #[test]
    fn should_replace_same_key() {
        let mut cache = ImageCache::new(2);
        cache.insert(b"k".to_vec(), image_with(1));
        cache.insert(b"k".to_vec(), image_with(2));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(b"k"), Some(&image_with(2)));
    }

    #[test]
    fn should_evict_least_recently_used_over_capacity() {
        let mut cache = ImageCache::new(2);
        cache.insert(b"one".to_vec(), image_with(1));
        cache.insert(b"two".to_vec(), image_with(2));
        // Touch "one" so "two" becomes the least-recently-used entry.
        assert!(cache.get(b"one").is_some());
        cache.insert(b"three".to_vec(), image_with(3));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(b"one"), Some(&image_with(1)));
        assert_eq!(cache.get(b"two"), None);
        assert_eq!(cache.get(b"three"), Some(&image_with(3)));
    }

    #[test]
    fn should_evict_immediately_at_zero_capacity() {
        let mut cache = ImageCache::new(0);
        cache.insert(b"k".to_vec(), image_with(1));
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
        assert_eq!(cache.get(b"k"), None);
        assert_eq!(cache.capacity(), 0);
    }

    #[test]
    fn should_report_capacity() {
        assert_eq!(ImageCache::new(7).capacity(), 7);
    }
}
