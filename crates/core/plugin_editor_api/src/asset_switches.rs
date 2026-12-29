//! Switches on assets: a plugin's setting of the assets it owns that a host
//! offers on a whole selection (the file manager's context menu), with no
//! knowledge of what the asset is.
//!
//! A plugin registers an [`AssetSwitch`] with [`AssetSwitchRegistration`]. The
//! host applies a choice with [`SwitchEdit::apply`], which keeps what each
//! asset had so that the change is one undo step.

use std::path::{Path, PathBuf};

use crate::undo::UndoEntry;

/// A setting with a few named states that each asset it handles is in.
pub trait AssetSwitch: Send + Sync {
    /// Stable id.
    fn id(&self) -> &'static str;
    /// The switch's name, in the user's language.
    fn title(&self) -> String;
    /// The names of its states, in the user's language; a state is its index.
    fn choices(&self) -> Vec<String>;
    /// Whether the asset at `path` has this switch.
    fn handles(&self, path: &Path) -> bool;
    /// The state the asset at `path` is in.
    fn get(&self, path: &Path) -> Result<usize, String>;
    /// Put the asset at `path` in state `choice`, on disk.
    fn set(&self, path: &Path, choice: usize) -> Result<(), String>;
}

/// A plugin's switch.
pub struct AssetSwitchRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub switch: &'static dyn AssetSwitch,
}

impl pulsar_plugins::Contribution for AssetSwitchRegistration {
    const CATEGORY: &'static str = "asset.switch";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.switch.id().to_string()
    }
}

pulsar_plugins::registration!(AssetSwitchRegistration);

fn switches() -> impl Iterator<Item = &'static dyn AssetSwitch> {
    pulsar_plugins::registered::<AssetSwitchRegistration>().map(|registration| registration.switch)
}

/// The switches the asset at `path` has.
pub fn asset_switches_for(path: &Path) -> Vec<&'static dyn AssetSwitch> {
    switches().filter(|switch| switch.handles(path)).collect()
}

/// Look a switch up by its [`AssetSwitch::id`].
pub fn asset_switch_by_id(id: &str) -> Option<&'static dyn AssetSwitch> {
    switches().find(|switch| switch.id() == id)
}

/// The assets a change could not be made to, with why.
pub type SwitchFailures = Vec<(PathBuf, String)>;

/// One change of a switch over several assets: one undo step.
pub struct SwitchEdit {
    switch: &'static dyn AssetSwitch,
    /// Each changed asset and the state it had.
    before: Vec<(PathBuf, usize)>,
    after: usize,
}

impl SwitchEdit {
    /// Put every one of `paths` in state `choice`. The edit is `None` when
    /// nothing changed; assets already in that state are left alone.
    pub fn apply(
        switch: &'static dyn AssetSwitch,
        paths: &[PathBuf],
        choice: usize,
    ) -> (Option<Self>, SwitchFailures) {
        let mut before = Vec::new();
        let mut failures = Vec::new();
        for path in paths {
            let changed = switch.get(path).and_then(|was| {
                if was == choice {
                    return Ok(None);
                }
                switch.set(path, choice).map(|()| Some(was))
            });
            match changed {
                Ok(Some(was)) => before.push((path.clone(), was)),
                Ok(None) => {}
                Err(error) => failures.push((path.clone(), error)),
            }
        }
        let edit = (!before.is_empty()).then_some(Self {
            switch,
            before,
            after: choice,
        });
        (edit, failures)
    }

    /// Give every changed asset the state it had.
    pub fn revert(&self) -> SwitchFailures {
        self.set_each(|was| was)
    }

    /// Make the change again.
    pub fn reapply(&self) -> SwitchFailures {
        self.set_each(|_| self.after)
    }

    /// How many assets the edit changed.
    pub fn len(&self) -> usize {
        self.before.len()
    }

    pub fn is_empty(&self) -> bool {
        self.before.is_empty()
    }

    fn set_each(&self, state: impl Fn(usize) -> usize) -> SwitchFailures {
        self.before
            .iter()
            .filter_map(|(path, was)| {
                self.switch
                    .set(path, state(*was))
                    .err()
                    .map(|error| (path.clone(), error))
            })
            .collect()
    }
}

impl UndoEntry for SwitchEdit {
    fn label(&self) -> String {
        self.switch.title()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;
    use crate::undo::History;

    #[derive(Default)]
    struct Fake(Mutex<HashMap<PathBuf, usize>>);

    impl AssetSwitch for Fake {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn title(&self) -> String {
            "Fake".into()
        }
        fn choices(&self) -> Vec<String> {
            vec!["a".into(), "b".into(), "c".into()]
        }
        fn handles(&self, _: &Path) -> bool {
            true
        }
        fn get(&self, path: &Path) -> Result<usize, String> {
            self.0
                .lock()
                .unwrap()
                .get(path)
                .copied()
                .ok_or_else(|| "missing".to_string())
        }
        fn set(&self, path: &Path, choice: usize) -> Result<(), String> {
            self.0.lock().unwrap().insert(path.to_path_buf(), choice);
            Ok(())
        }
    }

    /// A change over several assets is one step: undo gives each what it had,
    /// redo applies it again, and an asset that cannot be read is reported.
    #[test]
    fn a_change_of_several_assets_is_one_undo_step() {
        let fake: &'static Fake = Box::leak(Box::default());
        let paths = ["x", "y", "z", "gone"].map(PathBuf::from);
        for (path, state) in paths.iter().zip([0, 1, 2]) {
            fake.set(path, state).unwrap();
        }
        let states = || {
            paths[..3]
                .iter()
                .map(|p| fake.get(p).unwrap())
                .collect::<Vec<_>>()
        };

        let (edit, failures) = SwitchEdit::apply(fake, &paths, 1);
        assert_eq!(states(), [1, 1, 1]);
        assert_eq!(failures.len(), 1);
        let edit = edit.expect("two changed");
        assert_eq!(edit.len(), 2);

        let mut history = History::default();
        history.push(edit);
        history.undo(|edit| edit.revert().is_empty());
        assert_eq!(states(), [0, 1, 2]);
        history.redo(|edit| edit.reapply().is_empty());
        assert_eq!(states(), [1, 1, 1]);

        assert!(SwitchEdit::apply(fake, &paths[..3], 1).0.is_none());
    }
}
