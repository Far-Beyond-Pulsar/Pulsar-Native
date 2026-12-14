//! Noticing that a project settings owner changed, for a reader that applies
//! its values while running (a simulation, an audio system): it asks once a
//! frame and reads the values only after a change.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use pulsar_config::{ConfigManager, ListenerId};

/// Watches one project settings owner. It reports a change the first time it
/// is asked, so a reader starts from the saved values.
pub struct Watch {
    changed: Arc<AtomicBool>,
    _listener: ListenerId,
}

impl Watch {
    /// Watch `owner` of the `project` namespace in `config`.
    pub fn new(config: &ConfigManager, owner: &'static str) -> Self {
        let changed = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&changed);
        let listener = config.on_any_change(move |event| {
            if event.namespace == super::NS && event.owner.len() == 1 && event.owner[0] == owner {
                flag.store(true, Ordering::Release);
            }
        });
        Self {
            changed,
            _listener: listener,
        }
    }

    /// Whether the owner changed since the last call. Read the values after
    /// this returns: a change made meanwhile is reported again.
    pub fn take(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    /// Whether the owner changed since the last [`Self::take`], without
    /// clearing it: one atomic load, for a reader that checks every frame and
    /// only reads the values (with `take`) when this says so.
    pub fn is_changed(&self) -> bool {
        self.changed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_config::{NamespaceSchema, SchemaEntry};

    #[test]
    fn reports_the_start_and_then_only_its_owners_changes() {
        let config = ConfigManager::new();
        let register = |owner: &str| {
            config
                .register(
                    super::super::NS,
                    owner,
                    NamespaceSchema::new("Test", "")
                        .setting("value", SchemaEntry::new("Value", 1_i64)),
                )
                .unwrap()
        };
        let mine = register("mine");
        let other = register("other");
        let watch = Watch::new(&config, "mine");
        assert!(
            watch.is_changed() && watch.is_changed(),
            "looking clears nothing"
        );
        assert!(watch.take(), "the saved values are read at the start");
        assert!(!watch.take() && !watch.is_changed());
        other.set("value", 2_i64).unwrap();
        assert!(!watch.take());
        mine.set("value", 2_i64).unwrap();
        assert!(watch.take() && !watch.take());
    }
}
