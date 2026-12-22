//! Which saved files still exist. Asking can block (a slow or remote file
//! system), so restoring a layout and waking a tab ask from an editor task and
//! build from the answers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ui::dock::PanelState;

#[derive(Clone, Default)]
pub(crate) struct Probed(Arc<Mutex<HashMap<PathBuf, bool>>>);

impl Probed {
    /// Ask about `path` and remember the answer. Call off the UI thread.
    pub fn probe(&self, path: &Path) {
        let exists = engine_fs::virtual_fs::exists(path).unwrap_or(false);
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        known.insert(path.to_path_buf(), exists);
    }

    /// Ask about every file `state`'s tree names. Call off the UI thread.
    pub fn probe_tree(&self, state: &PanelState) {
        for file in files_of(state) {
            self.probe(&file);
        }
    }

    /// The remembered answer; asked now if `path` was not probed.
    pub fn exists(&self, path: &Path) -> bool {
        let known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        known
            .get(path)
            .copied()
            .unwrap_or_else(|| engine_fs::virtual_fs::exists(path).unwrap_or(false))
    }
}

/// The files the tabs of `state`'s tree show or belong to.
fn files_of(state: &PanelState) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = state
        .file()
        .into_iter()
        .chain(state.owner().map(|(owner, _)| owner))
        .map(PathBuf::from)
        .collect();
    files.extend(state.children.iter().flat_map(files_of));
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_of_a_tree_is_probed_and_the_answer_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().join("here.rs");
        let gone = dir.path().join("gone.rs");
        std::fs::write(&here, "").unwrap();
        let tree = PanelState {
            panel_name: "TabPanel".into(),
            children: vec![
                PanelState::default().with_file(here.to_string_lossy()),
                PanelState::default().with_file(gone.to_string_lossy()),
            ],
            ..Default::default()
        };
        let probed = Probed::default();
        probed.probe_tree(&tree);
        std::fs::remove_file(&here).unwrap();
        std::fs::write(&gone, "").unwrap();
        assert!(probed.exists(&here));
        assert!(!probed.exists(&gone));
    }
}
