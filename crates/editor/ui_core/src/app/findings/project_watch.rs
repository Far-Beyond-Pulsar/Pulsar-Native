//! When the project's findings are read again. Their collectors read the whole
//! plugin catalog and several files, so they run when the project, the plugin
//! set or a project file changed, and now and then for what none of those
//! tell, such as a project plugin that finished building.

use std::path::PathBuf;

use crate::app::class_problems::{project_files_changed, FileEvents};

/// How many ticks pass at most between two readings.
const FALLBACK: u32 = 30;

/// What the last reading was made of.
type Seen = (u64, Option<PathBuf>);

pub(super) struct ProjectWatch {
    files: FileEvents,
    seen: Option<Seen>,
    /// Ticks since the last reading.
    ticks: u32,
}

impl ProjectWatch {
    pub(super) fn new() -> Self {
        Self {
            files: engine_fs::events::subscribe(),
            seen: None,
            ticks: 0,
        }
    }

    /// Whether to read again. Asked once a tick.
    pub(super) fn due(&mut self) -> bool {
        let project = engine_state::get_project_path().map(PathBuf::from);
        let changed = project
            .as_deref()
            .is_some_and(|project| project_files_changed(&mut self.files, project));
        self.decide((pulsar_plugins::generation(), project), changed)
    }

    fn decide(&mut self, now: Seen, files_changed: bool) -> bool {
        self.ticks += 1;
        let due = files_changed || self.ticks >= FALLBACK || self.seen.as_ref() != Some(&now);
        if due {
            self.seen = Some(now);
            self.ticks = 0;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_on_a_change_and_now_and_then() {
        let mut watch = ProjectWatch::new();
        let project = Some(PathBuf::from("/proj"));
        assert!(watch.decide((1, project.clone()), false), "the first time");
        assert!(!watch.decide((1, project.clone()), false));
        assert!(watch.decide((2, project.clone()), false), "the plugin set");
        assert!(watch.decide((2, project.clone()), true), "a file");
        assert!(watch.decide((2, None), false), "the project");
        for _ in 1..FALLBACK {
            assert!(!watch.decide((2, None), false));
        }
        assert!(watch.decide((2, None), false), "the fallback");
    }
}
