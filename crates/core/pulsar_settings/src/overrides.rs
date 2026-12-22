//! Settings that something in the open scene takes the place of, so the
//! settings window can say that a value has no effect and why.
//!
//! Whoever applies the override publishes it (a renderer whose view's optics
//! set the field of view); the window only reads. Like the findings store,
//! each source publishes its complete set and an unchanged one costs nothing.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// A setting's place in the settings database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingRef {
    pub namespace: &'static str,
    pub owner: &'static str,
    pub key: &'static str,
}

/// One setting in effect replaced by something in the scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingOverride {
    pub setting: SettingRef,
    /// The name of the scene object that overrides it.
    pub object: String,
    /// What is in effect instead, as shown (`"39.6°"`).
    pub value: String,
}

static STORE: Mutex<BTreeMap<u64, SettingOverride>> = Mutex::new(BTreeMap::new());
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// One source's override; withdrawn when dropped.
#[derive(Debug)]
pub struct Publisher {
    source: u64,
}

impl Default for Publisher {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            source: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl Publisher {
    /// Replace what this source overrides (`None`: nothing).
    pub fn publish(&self, current: Option<SettingOverride>) {
        let mut store = STORE.lock().unwrap_or_else(|error| error.into_inner());
        if store.get(&self.source) == current.as_ref() {
            return;
        }
        match current {
            Some(current) => store.insert(self.source, current),
            None => store.remove(&self.source),
        };
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.publish(None);
    }
}

/// What overrides the setting now, one entry per overriding object.
pub fn of(namespace: &str, owner: &str, key: &str) -> Vec<SettingOverride> {
    let store = STORE.lock().unwrap_or_else(|error| error.into_inner());
    let mut found: Vec<SettingOverride> = Vec::new();
    for entry in store.values().filter(|entry| {
        let setting = entry.setting;
        setting.namespace == namespace && setting.owner == owner && setting.key == key
    }) {
        if !found.iter().any(|seen| seen.object == entry.object) {
            found.push(entry.clone());
        }
    }
    found
}

/// Moves whenever an override changes.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTING: SettingRef = SettingRef {
        namespace: "test",
        owner: "overrides",
        key: "value",
    };

    fn by(object: &str) -> Option<SettingOverride> {
        Some(SettingOverride {
            setting: SETTING,
            object: object.to_owned(),
            value: "1".to_owned(),
        })
    }

    fn names() -> Vec<String> {
        of("test", "overrides", "value")
            .into_iter()
            .map(|entry| entry.object)
            .collect()
    }

    // One test: the store is process-wide.
    #[test]
    fn an_override_is_listed_until_withdrawn_or_its_source_dropped() {
        let (first, second) = (Publisher::default(), Publisher::default());
        first.publish(by("Lens"));
        second.publish(by("Lens"));
        assert_eq!(names(), ["Lens"], "one object is listed once");
        assert!(of("test", "overrides", "other").is_empty());
        first.publish(None);
        assert_eq!(names(), ["Lens"]);
        drop(second);
        assert!(names().is_empty());
    }
}
