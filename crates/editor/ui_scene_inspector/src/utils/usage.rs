//! How much the scene stores and how much it is read and written: the numbers
//! in the status line.

use std::sync::Weak;
use std::time::Instant;

use parking_lot::RwLock;
use pulsar_scenedb::{SceneDb, WorldStats};

use super::format;

/// The last reading, and how fast the counts went up before it.
#[derive(Default)]
pub struct Usage {
    last: Option<(WorldStats, Instant)>,
    /// Queries and changes per second.
    rates: Option<(f64, f64)>,
    counting: Option<Counting>,
}

impl Usage {
    /// Take a reading of `scene`, made at `at`.
    pub fn read(&mut self, scene: &Weak<RwLock<SceneDb>>, stats: WorldStats, at: Instant) {
        if self.counting.is_none() {
            self.counting = Some(Counting(scene.clone()));
        }
        self.rates = self.last.and_then(|(before, then)| {
            let seconds = at.saturating_duration_since(then).as_secs_f64();
            let up = |now: Option<u64>, before: Option<u64>| {
                // A count that started over tells nothing about the time before.
                let count = now?.checked_sub(before?)?;
                (seconds > 0.0).then(|| count as f64 / seconds)
            };
            Some((
                up(stats.queries, before.queries)?,
                up(stats.changes, before.changes)?,
            ))
        });
        self.last = Some((stats, at));
    }

    /// Bytes stored, of those that are reserved.
    pub fn storage(&self) -> Option<String> {
        let (stats, _) = self.last.as_ref()?;
        let bytes = |bytes: usize| format::bytes(bytes as u64);
        Some(format!(
            "{} of {} stored",
            bytes(stats.used_bytes),
            bytes(stats.reserved_bytes)
        ))
    }

    pub fn rates(&self) -> Option<String> {
        let (queries, changes) = self.rates?;
        let count = |rate: f64| format::count(rate.round() as usize);
        Some(format!(
            "{} queries/s · {} changes/s",
            count(queries),
            count(changes)
        ))
    }
}

/// Have the scene count its queries, as [`Counting`] ends.
pub fn count(scene: &SceneDb) {
    scene.world.count_queries(true);
}

/// Ends the counting of queries when the window turns to another scene or
/// closes.
struct Counting(Weak<RwLock<SceneDb>>);

impl Drop for Counting {
    fn drop(&mut self) {
        let Some(scene) = self.0.upgrade() else {
            return;
        };
        // The interface thread does not wait for the scene. If it is being
        // written just now it goes on counting, which costs next to nothing.
        let read = scene.try_read();
        if let Some(scene) = read {
            scene.world.count_queries(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn queries_are_counted_for_as_long_as_they_are_shown() {
        let scene = std::sync::Arc::new(RwLock::new(engine_backend::scene::new_scene()));
        let mut usage = Usage::default();
        assert_eq!(scene.read().world.stats().queries, None);
        count(&scene.read());
        let stats = scene.read().world.stats();
        assert_eq!(stats.queries, Some(0));
        usage.read(&std::sync::Arc::downgrade(&scene), stats, Instant::now());
        drop(usage);
        assert_eq!(scene.read().world.stats().queries, None);
    }

    #[test]
    fn rates_are_per_second_and_start_over_with_the_count() {
        let scene = Weak::new();
        let start = Instant::now();
        let mut usage = Usage::default();
        let stats = |queries, changes| WorldStats {
            used_bytes: 1024,
            reserved_bytes: 2048,
            queries: Some(queries),
            changes: Some(changes),
            ..WorldStats::default()
        };
        assert_eq!((usage.storage(), usage.rates()), (None, None));
        usage.read(&scene, stats(100, 10), start);
        assert_eq!(usage.storage().unwrap(), "1.0 KiB of 2.0 KiB stored");
        assert_eq!(usage.rates(), None, "one reading is no rate");
        usage.read(&scene, stats(1_100, 12), start + Duration::from_millis(500));
        assert_eq!(usage.rates().unwrap(), "2,000 queries/s · 4 changes/s");
        usage.read(&scene, stats(5, 12), start + Duration::from_secs(1));
        assert_eq!(usage.rates(), None);
    }
}
