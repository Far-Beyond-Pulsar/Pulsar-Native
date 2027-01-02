//! What several builds are parts of. A Build & Run compiles scripts, cooks,
//! packs and runs cargo, each a build of its own; while it holds
//! [`name_builds`], whoever shows builds can show them as one.

use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;

/// One piece of work that builds are parts of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Work {
    /// Another for each [`name_builds`], also of the same name.
    pub id: u64,
    pub name: String,
}

static WORK: RwLock<Option<Work>> = RwLock::new(None);
static NEXT: AtomicU64 = AtomicU64::new(0);

/// What a build that begins now is part of, if that was said.
pub fn work() -> Option<Work> {
    WORK.read().clone()
}

/// Say that the builds from now on are parts of `name`, until the guard is
/// dropped.
#[must_use = "the name lasts as long as the guard"]
pub fn name_builds(name: impl Into<String>) -> WorkGuard {
    let work = Work {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        name: name.into(),
    };
    WorkGuard {
        before: WORK.write().replace(work),
    }
}

/// Puts back what [`name_builds`] replaced.
pub struct WorkGuard {
    before: Option<Work>,
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        *WORK.write() = self.before.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_lasts_as_long_as_its_guard_and_each_is_another_work() {
        let outer = name_builds("Build & Run");
        let first = work().unwrap();
        assert_eq!(first.name, "Build & Run");
        let inner = name_builds("Build & Run");
        assert_ne!(work().unwrap().id, first.id);
        drop(inner);
        assert_eq!(work(), Some(first));
        drop(outer);
        assert_eq!(work(), None);
    }
}
