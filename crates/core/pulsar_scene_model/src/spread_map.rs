//! A hash map without a slow insert.
//!
//! A hash map that is full moves every entry into a table twice as large, in
//! the one insert that found it full. That is cheap on average and not for the
//! frame it happens in: at 100,000 objects one insert took over 10 ms. A
//! [`SpreadMap`] is many small tables. Its hash spreads the entries evenly, so
//! each table grows at its own time and moves only its own share.

use std::borrow::Borrow;
use std::hash::{BuildHasher, Hash};

use hashbrown::{DefaultHashBuilder, HashTable};

/// How many tables, a power of two. At a million entries one holds 4,000.
const TABLES: usize = 256;

pub(crate) struct SpreadMap<K, V> {
    hasher: DefaultHashBuilder,
    /// Empty until the first insert, then [`TABLES`] of them.
    tables: Vec<HashTable<(K, V)>>,
}

impl<K, V> Default for SpreadMap<K, V> {
    fn default() -> Self {
        Self {
            hasher: DefaultHashBuilder::default(),
            tables: Vec::new(),
        }
    }
}

/// Which table `hash` belongs to. A table uses the lowest bits and the highest
/// seven itself, so this takes the ones below those.
fn table_of(hash: u64) -> usize {
    (hash >> 48) as usize % TABLES
}

impl<K: Eq + Hash, V> SpreadMap<K, V> {
    pub(crate) fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let hash = self.hasher.hash_one(key);
        let table = self.tables.get(table_of(hash))?;
        let (_, value) = table.find(hash, |(held, _)| held.borrow() == key)?;
        Some(value)
    }

    pub(crate) fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let hash = self.hasher.hash_one(key);
        let table = self.tables.get_mut(table_of(hash))?;
        let (_, value) = table.find_mut(hash, |(held, _)| held.borrow() == key)?;
        Some(value)
    }

    /// The value of `key`, put there by `new` when there is none.
    pub(crate) fn get_or_insert_with(&mut self, key: K, new: impl FnOnce() -> V) -> &mut V {
        let Self { hasher, tables } = self;
        if tables.is_empty() {
            tables.resize_with(TABLES, HashTable::new);
        }
        let hash = hasher.hash_one(&key);
        let entry = tables[table_of(hash)].entry(
            hash,
            |(held, _)| *held == key,
            |(held, _)| hasher.hash_one(held),
        );
        &mut entry.or_insert_with(|| (key, new())).into_mut().1
    }

    /// Put `value` under `key`; what was there before.
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        let mut value = Some(value);
        let held = self.get_or_insert_with(key, || value.take().expect("taken once"));
        value.map(|value| std::mem::replace(held, value))
    }

    pub(crate) fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let hash = self.hasher.hash_one(key);
        let table = self.tables.get_mut(table_of(hash))?;
        let found = table.find_entry(hash, |(held, _)| held.borrow() == key);
        let ((_, value), _) = found.ok()?.remove();
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn agrees_with_a_hash_map() {
        let mut map = SpreadMap::<String, usize>::default();
        let mut expected = HashMap::new();
        assert_eq!(map.get("0"), None, "no table yet");
        assert_eq!(map.remove("0"), None);
        for step in 0..20_000_usize {
            // The same keys come back, some of them after they were removed.
            let key = (step * 7919 % 3001).to_string();
            if step % 3 == 0 {
                assert_eq!(map.remove(&key), expected.remove(&key));
            } else {
                assert_eq!(map.insert(key.clone(), step), expected.insert(key, step));
            }
        }
        for key in (0..3001).map(|key| key.to_string()) {
            assert_eq!(map.get(&key), expected.get(&key));
            assert_eq!(map.get_mut(&key), expected.get_mut(&key));
        }
    }

    /// What the map is for: an insert that makes room does so for a small part
    /// of the entries.
    #[test]
    fn no_insert_moves_many_entries() {
        let mut map = SpreadMap::default();
        let room = |map: &SpreadMap<usize, ()>| -> Vec<usize> {
            map.tables.iter().map(HashTable::capacity).collect()
        };
        let mut before = Vec::new();
        for held in 0..60_000 {
            map.insert(held, ());
            let now = room(&map);
            if held >= 10_000 {
                let grown = before.iter().zip(&now).filter(|(was, is)| was != is);
                let moved: usize = grown.map(|(was, _)| was).sum();
                assert!(moved <= held / 50, "{moved} of {held} moved");
            }
            before = now;
        }
    }
}
