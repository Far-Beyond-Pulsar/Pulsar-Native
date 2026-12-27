//! Which regions of a split level are open in the editor.
//!
//! A region that is closed is only in its files. It closes only when the level
//! is saved, so what is closed always equals its file; an edit that needs it
//! (an undo, a Play) opens it first.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::SceneWorldExt as _;
use engine_fs::virtual_fs;
use level_files::Region;

use super::scene::SceneDomain;
use crate::scene_edit::level_io::{self, PreparedLevel};
use crate::scene_edit::{classes, split_files, split_files::Handle, ObjectId};

/// Why regions do not open or close now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionsBusy {
    /// There are changes that are in no file.
    Unsaved,
    /// Others edit the level too, or a game plays in it.
    InUse,
    /// The level is being written.
    Saving,
}

impl RegionsBusy {
    pub fn text(self) -> String {
        match self {
            Self::Unsaved => rust_i18n::t!("LevelEditor.RegionsPanel.SaveFirst"),
            Self::InUse => rust_i18n::t!("LevelEditor.RegionsPanel.InUse"),
            Self::Saving => rust_i18n::t!("LevelEditor.RegionsPanel.Saving"),
        }
        .into_owned()
    }
}

impl SceneDomain {
    pub fn regions(&self) -> Vec<split_files::RegionInfo> {
        split_files::regions(&self.world())
    }

    /// Why no region opens or closes now, if so.
    pub(super) fn regions_busy(&self) -> Option<RegionsBusy> {
        if self.collab.is_some() || self.is_play_mode() || self.is_loading() {
            Some(RegionsBusy::InUse)
        } else {
            self.is_saving().then_some(RegionsBusy::Saving)
        }
    }

    /// A snapshot of the level is not written yet.
    pub(crate) fn is_saving(&self) -> bool {
        Arc::strong_count(&self.saving) > 1
    }

    /// Whether an undo has to wait: it may have to open a region, and a save
    /// is running. The person is told.
    pub(super) fn waits_for_a_save(&mut self) -> bool {
        let waits = self.is_saving() && !split_files::closed_regions(&self.world()).is_empty();
        if waits {
            self.pending_notice = Some(RegionsBusy::Saving.text());
        }
        waits
    }

    /// Put what was read of closed regions into the level. `files` is what it was
    /// read from: when another level is open by now, nothing happens. `false`, and
    /// nothing happens: they have to be read again, because a change in the files
    /// was followed since. That is for a worker, so it is not done here.
    pub(crate) fn open_regions(
        &mut self,
        files: &Handle,
        prepared: PreparedLevel,
    ) -> Result<bool, RegionsBusy> {
        if let Some(busy) = self.regions_busy() {
            return Err(busy);
        }
        let now = split_files::files_of(&self.world());
        if !now.is_some_and(|now| Arc::ptr_eq(&now, files)) {
            return Ok(true);
        }
        if !level_io::is_up_to_date(files, &prepared) {
            return Ok(false);
        }
        self.bring_regions(files, prepared);
        self.regions_changed();
        Ok(true)
    }

    /// Put `prepared`, just read from `files`, into the level, and what another
    /// program had changed in it into the undo history. That must not be locked.
    fn bring_regions(&mut self, files: &Handle, mut prepared: PreparedLevel) {
        let changed = level_io::know_read(files, &mut prepared);
        if !changed.is_empty() {
            // Before they open: only what is closed is noted as the history has it.
            let before = self.note_for_history(&changed);
            self.unfollowed.extend(before);
        }
        level_io::open_regions(&mut self.world_mut(), prepared);
        self.bring_history_up_to_date();
    }

    /// Take `regions` out of the editor. The level has to be saved.
    pub fn close_regions(&mut self, regions: &BTreeSet<Region>) -> Result<(), RegionsBusy> {
        if let Some(busy) = self.regions_busy() {
            return Err(busy);
        }
        if self.has_unsaved_changes {
            return Err(RegionsBusy::Unsaved);
        }
        let selected = self.selected_objects();
        level_io::close_regions(&mut self.world_mut(), regions);
        self.keep_selected(&selected);
        self.regions_changed();
        Ok(())
    }

    /// Select what is left of `selected`, after others went.
    pub(super) fn keep_selected(&mut self, selected: &[ObjectId]) {
        let left: Vec<ObjectId> = {
            let world = self.world();
            let is_here = |id: &ObjectId| world.entity_for(id).is_some();
            selected.iter().filter(|id| is_here(id)).cloned().collect()
        };
        if left.len() != selected.len() {
            self.select_objects(&left);
        }
    }

    pub(super) fn regions_changed(&mut self) {
        self.construct_pump.request_rescan();
        self.bump_revision(false);
    }

    /// Open the closed regions that the objects `ids` are in, now: an edit is
    /// about to change them. `false` when they cannot be read. The undo history
    /// must not be locked, here and in [`Self::open_all_regions`]: what opens may
    /// change it.
    pub(super) fn open_regions_of(&mut self, ids: &[ObjectId]) -> bool {
        let regions = split_files::closed_regions_of(&self.world(), ids);
        self.read_and_open(&regions)
    }

    /// Open every region: a plugin's edit does not say what it changes. `false`
    /// when they cannot be read.
    pub(super) fn open_all_regions(&mut self) -> bool {
        let regions = split_files::closed_regions(&self.world());
        self.read_and_open(&regions)
    }

    fn read_and_open(&mut self, regions: &BTreeSet<Region>) -> bool {
        if regions.is_empty() {
            return true;
        }
        let files = split_files::files_of(&self.world());
        let Some(files) = files else {
            return true;
        };
        let registry = classes::project_registry();
        match level_io::prepare_regions(&files, regions, &registry) {
            Ok(prepared) => self.bring_regions(&files, prepared),
            Err(error) => {
                tracing::error!("{error}");
                self.pending_notice = Some(error);
                return false;
            }
        }
        self.construct_pump.request_rescan();
        true
    }
}

/// Every closed region into the world, for a game to play in. They are still
/// closed for the editor, which takes them out with the rest of what the game
/// leaves. Runs on a worker, once for each time Play starts; it does nothing
/// when Play stopped meanwhile.
pub(crate) fn bring_closed_regions(
    state: &parking_lot::RwLock<crate::state::LevelEditorState>,
) -> Result<(), String> {
    let closed = |scene: &SceneDomain| {
        let world = scene.world();
        (
            split_files::files_of(&world),
            split_files::closed_regions(&world),
        )
    };
    let (files, regions) = {
        let state = state.read();
        if !state.scene.lacks_closed_regions {
            return Ok(());
        }
        closed(&state.scene)
    };
    let prepared = match &files {
        Some(files) if !regions.is_empty() => {
            let registry = classes::project_registry();
            Some(level_io::prepare_regions(files, &regions, &registry)?)
        }
        _ => None,
    };
    let mut state = state.write();
    let scene = &mut state.scene;
    let now = closed(scene);
    let same_files = match (&files, &now.0) {
        (Some(files), Some(now)) => Arc::ptr_eq(files, now),
        (files, now) => files.is_none() && now.is_none(),
    };
    if !scene.lacks_closed_regions || !same_files || now.1 != regions {
        return Ok(());
    }
    scene.lacks_closed_regions = false;
    if let Some(mut prepared) = prepared {
        level_io::bring(&mut scene.world_mut(), &mut prepared);
    }
    Ok(())
}

/// The most levels whose closed regions are remembered.
const MOST_LEVELS: usize = 64;

/// By level, project-relative.
type Remembered = BTreeMap<String, BTreeSet<Region>>;

fn file(project: &Path) -> PathBuf {
    project
        .join(".pulsar")
        .join("cache")
        .join("level_regions.json")
}

fn read(project: &Path) -> Remembered {
    let bytes = virtual_fs::read_file(&file(project)).ok();
    let remembered = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    remembered.unwrap_or_default()
}

fn key(project: &Path, level: &Path) -> Option<String> {
    let level = level.strip_prefix(project).ok()?;
    Some(level.to_string_lossy().replace('\\', "/"))
}

/// Where the heads of a level's files are kept, so that the next open need not
/// read those of closed regions. `engine_fs::disk_budget` limits the folder.
pub(crate) fn heads_cache(project: &Path, level: &Path) -> Option<PathBuf> {
    let name = key(project, level)?.replace('/', "__");
    let folder = project.join(".pulsar").join("cache").join("level_heads");
    Some(folder.join(name).with_extension("json"))
}

/// The regions that were closed in this level when it was open last. It reads
/// the disk.
pub(crate) fn remembered(project: &Path, level: &Path) -> BTreeSet<Region> {
    let key = key(project, level);
    key.and_then(|key| read(project).remove(&key))
        .unwrap_or_default()
}

/// Remember, for this user, that `closed` are closed in `level`. It writes to
/// the disk.
pub(crate) fn remember(
    project: &Path,
    level: &Path,
    closed: BTreeSet<Region>,
) -> anyhow::Result<()> {
    let Some(key) = key(project, level) else {
        return Ok(());
    };
    let mut all = read(project);
    all.remove(&key);
    while all.len() >= MOST_LEVELS {
        all.pop_first();
    }
    if !closed.is_empty() {
        all.insert(key, closed);
    }
    let file = file(project);
    if let Some(folder) = file.parent() {
        virtual_fs::create_dir_all(folder)?;
    }
    virtual_fs::write_file_atomically(&file, &serde_json::to_vec(&all)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_regions_are_remembered_by_level() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let (town, sea) = (project.join("scene/town.level"), project.join("sea.level"));
        let closed = BTreeSet::from([Region { x: 1, z: -2 }]);
        remember(project, &town, closed.clone()).unwrap();
        assert_eq!(remembered(project, &town), closed);
        assert!(remembered(project, &sea).is_empty());
        remember(project, &town, BTreeSet::new()).unwrap();
        assert!(remembered(project, &town).is_empty());
        for number in 0..100 {
            let level = project.join(format!("{number}.level"));
            remember(project, &level, closed.clone()).unwrap();
        }
        assert_eq!(read(project).len(), MOST_LEVELS);
    }
}
