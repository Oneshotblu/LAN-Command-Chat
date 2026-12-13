//! A tiny least-recently-used cache for textures.

use std::collections::HashMap;

/// Keeps at most `cap` entries: storing one more drops the least recently used.
pub(crate) struct Lru<V> {
    cap: usize,
    tick: u64,
    map: HashMap<String, (u64, V)>,
}

impl<V> Lru<V> {
    pub(crate) fn new(cap: usize) -> Lru<V> {
        Lru { cap: cap.max(1), tick: 0, map: HashMap::new() }
    }

    /// The entry for `key`, remembered as just used.
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.tick += 1;
        let (used, value) = self.map.get_mut(key)?;
        *used = self.tick;
        Some(value)
    }

    /// Stores `value`, dropping the least recently used entry when the cache is full.
    pub(crate) fn insert(&mut self, key: String, value: V) {
        self.tick += 1;
        self.map.insert(key, (self.tick, value));
        if self.map.len() > self.cap
            && let Some(oldest) = self.map.iter().min_by_key(|(_, (used, _))| *used).map(|(k, _)| k.clone())
        {
            self.map.remove(&oldest);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::Lru;

    #[test]
    fn drops_the_least_recently_used_beyond_the_limit() {
        let mut lru = Lru::new(2);
        lru.insert("a".into(), 1);
        lru.insert("b".into(), 2);
        // Using "a" again makes "b" the oldest.
        assert_eq!(lru.get_mut("a"), Some(&mut 1));
        lru.insert("c".into(), 3);
        assert_eq!(lru.map.len(), 2);
        assert!(lru.map.contains_key("a"));
        assert!(lru.map.contains_key("c"));
        assert!(!lru.map.contains_key("b"), "the least recently used entry should have gone");
        assert!(lru.get_mut("b").is_none());
    }

    #[test]
    fn replacing_a_key_does_not_grow_the_cache() {
        let mut lru = Lru::new(2);
        lru.insert("a".into(), 1);
        lru.insert("a".into(), 2);
        lru.insert("b".into(), 3);
        assert_eq!(lru.map.len(), 2);
        assert_eq!(lru.get_mut("a"), Some(&mut 2));
    }
}
