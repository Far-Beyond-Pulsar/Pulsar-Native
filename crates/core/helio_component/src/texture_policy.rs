//! The streaming settings, read once and kept: how much asset work a frame may
//! do, and how textures stream.
//!
//! Every tuning value of the texture path (the demand delay and margin, the
//! dead band of the budget, eviction, slot reporting, the per-frame limits, the
//! retries) is a project setting of the `streaming` owner
//! (`pulsar_settings::project::streaming`, listed in `docs/public/docs/engine-dev/foundations/settings.md`,
//! "Texture streaming settings"). Nothing on a frame reads the settings
//! database for them: [`current`] hands out an `Arc` of the typed values and
//! reads the database again only after the owner changed, which a
//! [`pulsar_settings::project::Watch`] notices (a listener sets one atomic).
//!
//! - a reader that runs once per delivery, bind or scan calls [`current`]
//!   (a mutex and an atomic swap, no database read unless something changed);
//! - the per-frame idle check of [`crate::texture_assets::reconcile_detail`]
//!   calls [`changed`] only: one atomic load, so a change of a setting reaches
//!   a store whose work is done and the frame costs what it did;
//! - a change that alters the values moves the detail generation, which makes
//!   every store look at its textures again: a setting applies at once, with
//!   no restart, to the textures already bound.
//!
//! A change of another key of the owner (a cache size) is read here too and
//! found to alter nothing: it moves no generation.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use engine_state::settings::ConfigManager;
use pulsar_settings::project::{StreamingPolicy, Watch};

/// The values and what notices their owner changing.
struct Source {
    config: &'static ConfigManager,
    watch: Arc<Watch>,
    policy: Arc<StreamingPolicy>,
    /// Reads of the database this source made.
    reads: u64,
}

impl Source {
    fn new(config: &'static ConfigManager) -> Self {
        Self {
            config,
            // Reports its start: the first `refresh` reads the saved values.
            watch: Arc::new(Watch::new(
                config,
                pulsar_settings::project::streaming::OWNER,
            )),
            policy: Arc::new(StreamingPolicy::default()),
            reads: 0,
        }
    }

    /// The values again, although the owner did not change: what bounds them
    /// did (a low-memory report). True when they differ.
    fn reread(&mut self) -> bool {
        READS.fetch_add(1, Ordering::Relaxed);
        self.reads += 1;
        let next = crate::device_memory::apply(StreamingPolicy::from_config(self.config));
        let moved = next != *self.policy;
        if moved {
            self.policy = Arc::new(next);
        }
        moved
    }

    /// The values now: read again from the database only when the owner changed
    /// since the last call. True in the second place when they differ.
    fn refresh(&mut self) -> (Arc<StreamingPolicy>, bool) {
        let mut moved = false;
        if self.watch.take() {
            READS.fetch_add(1, Ordering::Relaxed);
            self.reads += 1;
            let next = crate::device_memory::apply(StreamingPolicy::from_config(self.config));
            if next != *self.policy {
                self.policy = Arc::new(next);
                moved = true;
            }
        }
        (Arc::clone(&self.policy), moved)
    }
}

static GLOBAL: OnceLock<Mutex<Source>> = OnceLock::new();
/// The global source's watch, for [`changed`] without the lock.
static PEEK: OnceLock<Arc<Watch>> = OnceLock::new();
/// How many times the values differed after a read: what the stores compare.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// How many times the settings database was read for the policy.
static READS: AtomicU64 = AtomicU64::new(0);

fn global() -> &'static Mutex<Source> {
    GLOBAL.get_or_init(|| {
        let source = Source::new(engine_state::settings::global_config());
        let _ = PEEK.set(Arc::clone(&source.watch));
        Mutex::new(source)
    })
}

/// The settings now. Reads the database only if the `streaming` owner changed
/// since the last call; a read that finds other values moves the detail
/// generation, so every store looks at its textures again.
pub fn current() -> Arc<StreamingPolicy> {
    let Ok(mut source) = global().lock() else {
        return Arc::new(crate::device_memory::apply(StreamingPolicy::from_config(
            engine_state::settings::global_config(),
        )));
    };
    let (policy, moved) = source.refresh();
    drop(source);
    if moved {
        note_moved();
    }
    policy
}

/// Read the settings again and hold them to what the device can carry now
/// ([`crate::device_memory`]); every store looks at its textures again if the
/// values moved.
pub(crate) fn reapply() {
    let moved = global().lock().is_ok_and(|mut source| source.reread());
    if moved {
        note_moved();
    }
}

/// The values differ now: every texture store looks at its textures again.
fn note_moved() {
    GENERATION.fetch_add(1, Ordering::Release);
    #[cfg(feature = "gpu")]
    crate::texture_detail::bump_generation();
}

/// Whether the `streaming` owner changed since [`current`] last read it: one
/// atomic load, false before anything has asked for the policy. A caller that
/// sees it calls [`current`] and compares.
pub fn changed() -> bool {
    PEEK.get().is_some_and(|watch| watch.is_changed())
}

/// How many times a read of the settings database found other values.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// How many times the settings database has been read for the policy (once at
/// the start, then once per change of the owner). A test or a diagnostic uses
/// it to show a hot path reads none.
pub fn database_reads() -> u64 {
    READS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_settings::project::streaming::{self, keys};

    fn manager() -> &'static ConfigManager {
        let manager: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        streaming::register(manager);
        manager
    }

    fn set(manager: &ConfigManager, key: &str, value: i64) {
        manager
            .owner_handle("project", streaming::OWNER)
            .expect("registered")
            .set(key, value)
            .expect("in range");
    }

    #[test]
    fn the_database_is_read_at_the_start_and_after_a_change_and_never_per_call() {
        let config = manager();
        let mut source = Source::new(config);
        let before = source.reads;
        let (first, _) = source.refresh();
        assert_eq!(
            *first,
            StreamingPolicy::default(),
            "no saved keys: today's constants"
        );
        assert_eq!(source.reads - before, 1);
        // A frame's worth of calls, and of the idle check, read nothing.
        for _ in 0..10_000 {
            let (again, moved) = source.refresh();
            assert!(Arc::ptr_eq(&first, &again) && !moved);
            assert!(!source.watch.is_changed());
        }
        assert_eq!(source.reads - before, 1, "no read per call");

        set(config, keys::DEMAND_SHRINK_DELAY_MS, 9_000);
        assert!(source.watch.is_changed(), "the idle check sees the change");
        let (next, moved) = source.refresh();
        assert!(moved);
        assert_eq!(next.demand_shrink_delay_ms, 9_000);
        assert_eq!(source.reads - before, 2);
        for _ in 0..1_000 {
            source.refresh();
        }
        assert_eq!(source.reads - before, 2);
    }

    #[test]
    fn another_key_of_the_owner_is_read_but_moves_nothing() {
        let config = manager();
        let mut source = Source::new(config);
        source.refresh();
        let before = source.reads;
        set(config, "cpu_cache_mb", 2048);
        let (_, moved) = source.refresh();
        assert!(!moved, "the policy does not read a cache size");
        assert_eq!(source.reads - before, 1);
    }
}
