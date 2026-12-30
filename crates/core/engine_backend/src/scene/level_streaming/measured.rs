//! How far a component matters whose class reads that from files
//! ([`super::StreamingClassRegistration::reach_assets`],
//! [`super::SolidClassRegistration::reach_assets`]), for a tick, which must
//! not wait for the disk.
//!
//! The worker that splits a level measures every component of it, and keeps
//! what it found with the component's record ([`REACH_KEY`]). That is enough for
//! what play only moved. A component that play gave another value is measured
//! again in the background, and its unit stays in the world until that is done.

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

use super::plan::{measure, own_reaches};
use super::{HowFar, ReachAssets, SolidClassRegistration, StreamingClassRegistration};
use crate::scene::runtime_level::ComponentRecord;

/// Where the record of a component in a cell says how far it was measured to
/// go. Only what the streaming made for itself has it, never a level's file.
pub(in crate::scene) const REACH_KEY: &str = "reach";

/// The classes whose reach is read from files, and which files.
pub(super) fn reach_assets() -> HashMap<&'static str, ReachAssets> {
    let seen = pulsar_plugins::registered::<StreamingClassRegistration>()
        .map(|class| (class.class_name, class.reach_assets));
    let solid = pulsar_plugins::registered::<SolidClassRegistration>()
        .map(|class| (class.class_name, class.reach_assets));
    let all = seen.chain(solid);
    all.filter_map(|(class, assets)| Some((class, assets?)))
        .collect()
}

/// The classes whose reach is read from files.
pub(super) fn read_from_files() -> HashSet<&'static str> {
    reach_assets().into_keys().collect()
}

/// Components that are measured in the background.
pub(super) struct Measuring {
    of: Arc<Vec<ComponentRecord>>,
    found: Arc<OnceLock<Vec<Option<HowFar>>>>,
}

impl Measuring {
    /// Measure `records`. Files are read on a thread that lets all others go
    /// first.
    pub(super) fn start(records: Vec<ComponentRecord>) -> Self {
        let of = Arc::new(records);
        let found = Arc::new(OnceLock::new());
        let measuring = Self {
            of: Arc::clone(&of),
            found: Arc::clone(&found),
        };
        editor_task_queue::pools::spawn_background(move || {
            profiling::profile_scope!("level_streaming::measure");
            let reaches = own_reaches();
            let all = of.iter().map(|record| {
                // A class that panics does not know its reach. The others here have
                // an answer all the same.
                let measure = AssertUnwindSafe(|| {
                    let declared = reaches.get(record.class_name.as_str())?;
                    measure(record, *declared)
                });
                catch_unwind(measure).unwrap_or_default()
            });
            let _ = found.set(all.collect());
        });
        measuring
    }

    /// Whether it is of components with these values.
    pub(super) fn is_of(&self, records: &[ComponentRecord]) -> bool {
        self.of.len() == records.len()
            && self
                .of
                .iter()
                .zip(records)
                .all(|(of, record)| of.class_name == record.class_name && of.data == record.data)
    }

    /// How far each goes, `None` for one that does not say; `None` while that is
    /// not known.
    pub(super) fn found(&self) -> Option<&[Option<HowFar>]> {
        self.found.get().map(Vec::as_slice)
    }
}
