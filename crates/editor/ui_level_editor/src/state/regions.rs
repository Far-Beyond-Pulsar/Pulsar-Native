//! Which regions of a split level are open in the editor.
//!
//! A region that is closed is only in its files. It closes only when the level
//! is saved, so what is closed always equals its file; an edit that needs it
//! (an undo, a Play) opens it first.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::{SceneLockExt as _, SceneWriteGuard};
use engine_backend::scene::sublevel_display::{self, Choice, DisplayRegions};
use engine_backend::scene::SceneWorldExt as _;
use engine_fs::virtual_fs;
use level_files::{ClosedRegions, Region, RegionSize};
use parking_lot::RwLock;
use plugin_editor_api::undo::lock;
use serde::{Deserialize, Serialize};

use super::scene::{SceneDomain, SceneEdit};
use super::{EditorLoadingTask, LevelEditorState};
use crate::scene_edit::arrival::Arriving;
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
    /// The level has to stay as it is: it is being converted, or regions open.
    Held,
    /// It was converted, and has to open again first.
    Converted,
    /// This copy of a multi-user project is not synced with its session.
    NotSynced,
    /// The host of the session lets this person only look.
    ViewOnly,
}

impl RegionsBusy {
    /// For the person, in the editor's language.
    pub fn text(self) -> String {
        match self {
            Self::Unsaved => rust_i18n::t!("LevelEditor.RegionsPanel.SaveFirst"),
            Self::InUse => rust_i18n::t!("LevelEditor.RegionsPanel.InUse"),
            Self::Saving => rust_i18n::t!("LevelEditor.RegionsPanel.Saving"),
            Self::Held => rust_i18n::t!("LevelEditor.Regions.Held"),
            Self::Converted => rust_i18n::t!("LevelEditor.Regions.Converted"),
            Self::NotSynced => rust_i18n::t!("LevelEditor.NotSynced"),
            Self::ViewOnly => rust_i18n::t!("LevelEditor.ViewOnly"),
        }
        .into_owned()
    }
}

impl SceneDomain {
    /// The regions with something in them. Goes through every object: not for
    /// each frame.
    pub fn regions(&self) -> Vec<split_files::RegionInfo> {
        split_files::regions(&self.world())
    }

    /// The regions of the sublevels that are shown from split levels. Goes
    /// through every object of theirs: not for each frame.
    pub fn sublevel_regions(&self) -> Vec<DisplayRegions> {
        sublevel_display::displays_in_regions(&self.world())
    }

    /// Leave the regions `closed` of the sublevel that the object `display`
    /// shows closed, and every other one open. Its objects are never saved with
    /// this level, so nothing has to be saved first. What opens is read by a
    /// worker and comes in with a later frame.
    pub fn choose_sublevel_regions(
        &mut self,
        display: &DisplayRegions,
        closed: BTreeSet<Region>,
    ) -> Result<(), RegionsBusy> {
        if let Some(busy) = self.regions_busy() {
            return Err(busy);
        }
        let selected = self.selected_objects();
        {
            let mut world = self.world_mut();
            let closed = Some(ClosedRegions {
                size: display.size,
                regions: closed,
            });
            sublevel_display::choose_closed(&world, &display.owner, &display.level, closed);
            sublevel_display::sync_level_instances_deferred(&mut world);
        }
        self.keep_selected(&selected);
        self.regions_changed();
        self.remember_sublevel_choices();
        Ok(())
    }

    /// The sublevels of the level open like this the next time. It writes to the
    /// disk on another thread.
    fn remember_sublevel_choices(&self) {
        let project = engine_state::get_project_path();
        let (Some(level), Some(project)) = (self.current_scene.clone(), project) else {
            return;
        };
        let shared = self.shared_scene();
        let write = move || {
            // Read here, so that of two quick changes the later one is kept
            // whichever thread writes last.
            let _order = REMEMBERS_SUBLEVELS.lock();
            let choices = sublevel_display::choices(&shared.read_traced().world);
            if let Err(error) = remember_sublevels(project.as_ref(), &level, choices) {
                tracing::warn!(
                    "Which regions of sublevels are closed is not remembered: {error:#}"
                );
            }
        };
        let thread = editor_task_queue::ThreadSpec::new(
            "sublevel-regions",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("ui_level_editor");
        if let Err(error) = editor_task_queue::spawn_thread(thread, write) {
            tracing::warn!("Which regions of sublevels are closed is not remembered: {error}");
        }
    }

    /// Why no region opens or closes now, if so.
    pub(crate) fn regions_busy(&self) -> Option<RegionsBusy> {
        if self.collab.is_some() || self.is_play_mode() || self.is_loading() {
            Some(RegionsBusy::InUse)
        } else {
            let saving = self.is_saving().then_some(RegionsBusy::Saving);
            self.why_held().or(saving)
        }
    }

    /// A snapshot of the level is not written yet.
    pub(crate) fn is_saving(&self) -> bool {
        Arc::strong_count(&self.saving) > 1
    }

    /// Whether an undo has to wait: the level loads or is held, or a save is
    /// running and the undo may have to open a region. The person is told.
    pub(super) fn history_waits(&mut self) -> bool {
        if self.refuses_edits() {
            return true;
        }
        let waits = self.is_saving() && !split_files::closed_regions(&self.world()).is_empty();
        if waits {
            self.pending_notice = Some(RegionsBusy::Saving.text());
        }
        waits
    }

    /// Put `prepared`, just read from `files`, into the level in one go. The undo
    /// history must not be locked.
    fn bring_regions(&mut self, files: &Handle, prepared: PreparedLevel) {
        self.note_what_differs(files, &prepared);
        level_io::open_regions(&mut self.world_mut(), prepared);
        self.bring_history_up_to_date();
    }

    /// Note for the undo history what another program had changed in `prepared`,
    /// read from `files`, before any of it comes in: only what is closed is noted
    /// as the history has it. [`Self::bring_history_up_to_date`] uses it once the
    /// regions are open; if they do not open, it waits for the next time.
    fn note_what_differs(&mut self, files: &Handle, prepared: &PreparedLevel) {
        let changed = level_io::changed_in(files, prepared);
        if !changed.is_empty() {
            let before = self.note_for_history(&changed);
            self.unfollowed.extend(before);
        }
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

    /// The closed regions that have to be open before the next undo, or with
    /// `redo` the next redo. Every one for a plugin's edit, which does not say
    /// what it changes.
    pub(crate) fn regions_of_next_step(&self, redo: bool) -> BTreeSet<Region> {
        let needs = {
            let history = lock(self.history());
            let next = if redo {
                history.redo_entries().next()
            } else {
                history.undo_entries().next_back()
            };
            match next {
                None => return BTreeSet::new(),
                Some(SceneEdit::Extension(_)) => None,
                Some(SceneEdit::Scene(delta)) => Some(delta.needs()),
            }
        };
        match needs {
            None => split_files::closed_regions(&self.world()),
            Some(ids) => split_files::closed_regions_of(&self.world(), &ids),
        }
    }

    /// Open what the next step needs, now. `false` when it cannot be read: the
    /// step has to stay in the history, as it may be read later. The history must
    /// not be locked: what opens may change the step, or drop it.
    pub(super) fn open_for_next_step(&mut self, redo: bool) -> bool {
        loop {
            let revision = lock(&self.history).revision();
            let regions = self.regions_of_next_step(redo);
            let is_open = self.read_and_open(&regions);
            // Another step is next when this one was dropped.
            if !is_open || lock(&self.history).revision() == revision {
                return is_open;
            }
        }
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
                let error = format!("{error:#}");
                tracing::error!("{error}");
                self.pending_notice = Some(error);
                return false;
            }
        }
        self.construct_pump.request_rescan();
        true
    }
}

/// How long the scene is held before others get at it, while regions come in. As
/// long as a load holds it.
pub(crate) const SLICE: Duration = Duration::from_millis(8);

/// Held while regions come in, in any editor: who opens another one in the
/// meantime waits, without a thread. It is taken before the state, never under it.
static ONE_AT_A_TIME: smol::lock::Mutex<()> = smol::lock::Mutex::new(());

/// Whether the level whose files these are is still the one in the world.
fn is_open(scene: &SceneDomain, files: &Handle) -> bool {
    let now = split_files::files_of(&scene.world());
    !scene.is_loading() && now.is_some_and(|now| Arc::ptr_eq(&now, files))
}

/// Open the regions `regions` of the level whose files are `files`. Nothing
/// happens when another level is open by now. The error is for the person.
///
/// It reads the files, which may take long: not for the UI thread. The level can
/// be edited meanwhile, and follow what another program changes in its files;
/// what was read may be too old then, and is read again. Then it is held while the
/// objects come in, a slice at a time.
pub(crate) async fn open_in_steps(
    state: &RwLock<LevelEditorState>,
    files: &Handle,
    regions: &BTreeSet<Region>,
) -> Result<(), String> {
    loop {
        // Before the files are read: they change while a region is open.
        let closings = split_files::closings(files);
        let prepared = level_io::prepare_regions(files, regions, &classes::project_registry())
            .map_err(|error| format!("{error:#}"))?;
        if open_prepared(state, files, prepared, closings, SLICE).await? {
            return Ok(());
        }
    }
}

/// [`open_in_steps`] with what was read of `files` when they had these
/// [`split_files::closings`]. `false` when there were more since, or a change in
/// the files was followed: nothing has opened, and they have to be read again.
pub(crate) async fn open_prepared(
    state: &RwLock<LevelEditorState>,
    files: &Handle,
    prepared: PreparedLevel,
    closings: u64,
    slice: Duration,
) -> Result<bool, String> {
    let _one = ONE_AT_A_TIME.lock().await;
    let (_held, loading) = {
        // Nobody else finds the level free between the question and the hold.
        let mut state = state.write();
        if let Some(busy) = state.scene.regions_busy() {
            return Err(busy.text());
        }
        // No region closes from here on, and nothing is followed.
        let is_same = split_files::closings(files) == closings;
        if !is_same || !level_io::is_up_to_date(files, &prepared) {
            return Ok(false);
        }
        if is_open(&state.scene, files) {
            state.scene.note_what_differs(files, &prepared);
        }
        (state.scene.hold(), begin_loading(&state))
    };
    let stays = |scene: &SceneDomain| {
        is_open(scene, files) && !scene.is_play_mode() && scene.collab.is_none()
    };
    let arriving = bring_in(state, prepared, slice, &loading, &stays);
    let Some(arriving) = arriving else {
        return Ok(true);
    };
    let mut state = state.write();
    if !stays(&state.scene) {
        arriving.take_back(&mut state.scene.world_mut());
        return Ok(true);
    }
    arriving.have_opened(&state.scene.world());
    state.scene.bring_history_up_to_date();
    state.scene.regions_changed();
    Ok(true)
}

fn begin_loading(state: &LevelEditorState) -> EditorLoadingTask {
    state.editor_loading.begin("Opening regions…")
}

#[cfg(test)]
thread_local! {
    /// What the person does after this thread's next slice that is not the last.
    pub(crate) static AFTER_SLICE: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Bring `prepared` into the world. The scene and the state are free for others
/// after each `slice`, of one step at least. The spaces and the shown levels are
/// brought up to date in one step, which in a large level takes longer than a
/// slice. `None`: `stays` said that this is no longer wanted, and what had come in
/// is out again.
fn bring_in(
    state: &RwLock<LevelEditorState>,
    prepared: PreparedLevel,
    slice: Duration,
    loading: &EditorLoadingTask,
    stays: &dyn Fn(&SceneDomain) -> bool,
) -> Option<Arriving> {
    // It looks at every object: the state is free meanwhile. `stays` is asked
    // before the first step, so another level by then is no harm.
    let shared = state.read().scene.shared_scene();
    let mut arriving = Arriving::new(&shared.read_traced().world, prepared);
    loop {
        // Nobody opens, plays or stops while this is held.
        let open = state.read();
        // Before the write lock: it reads the world.
        let stays = stays(&open.scene);
        let mut scene = shared.write_traced();
        if !stays {
            arriving.take_back(&mut scene.world);
            return None;
        }
        let start = Instant::now();
        let mut is_more = arriving.step(&mut scene.world);
        while is_more && start.elapsed() < slice {
            is_more = arriving.step(&mut scene.world);
        }
        SceneWriteGuard::unlock_fair(scene);
        loading.set_progress(arriving.progress());
        if !is_more {
            return Some(arriving);
        }
        drop(open);
        #[cfg(test)]
        if let Some(then) = AFTER_SLICE.take() {
            then();
        }
    }
}

/// Every closed region into the world, for a game to play in. They are still
/// closed for the editor, which takes them out with the rest of what the game
/// leaves. Runs on a worker, in slices as [`open_in_steps`]. It is done once for
/// each time Play starts, and not at all when Play stops meanwhile.
pub(crate) async fn bring_closed_regions(
    state: &RwLock<LevelEditorState>,
    slice: Duration,
) -> Result<(), String> {
    // A Play that was stopped may still be reading: the next one waits until it
    // has seen that.
    let _one = ONE_AT_A_TIME.lock().await;
    let (files, regions, epoch) = {
        let state = state.read();
        if !state.scene.lacks_closed_regions {
            return Ok(());
        }
        let world = state.scene.world();
        let files = split_files::files_of(&world);
        let regions = split_files::closed_regions(&world);
        (files, regions, state.scene.rebuild_epoch)
    };
    if let Some(files) = files.filter(|_| !regions.is_empty()) {
        let registry = classes::project_registry();
        let prepared = level_io::prepare_regions(&files, &regions, &registry)
            .map_err(|error| format!("{error:#}"))?;
        let (_held, loading) = {
            let state = state.read();
            (state.scene.hold(), begin_loading(&state))
        };
        // Stop gives the world another epoch; Play may have started again since.
        let stays = |scene: &SceneDomain| {
            scene.lacks_closed_regions && scene.rebuild_epoch == epoch && is_open(scene, &files)
        };
        if bring_in(state, prepared, slice, &loading, &stays).is_none() {
            return Ok(());
        }
    }
    open_sublevels(state, epoch);
    let mut state = state.write();
    if state.scene.rebuild_epoch == epoch {
        state.scene.lacks_closed_regions = false;
    }
    Ok(())
}

/// The closed regions of shown sublevels into the world too, for a game to play
/// in. They close again on Stop, as what is chosen for them stays.
fn open_sublevels(state: &RwLock<LevelEditorState>, epoch: u64) {
    let openings = sublevel_display::openings(&state.read().scene.world());
    for opening in openings {
        // Away from the world's lock: it reads files. One that cannot be read
        // does not keep Play from starting: the game shows what it can.
        let opened = match opening.read() {
            Ok(opened) => opened,
            Err(error) => {
                tracing::warn!("A region of a sublevel is not there for Play: {error}");
                continue;
            }
        };
        let state = state.read();
        // Stop came meanwhile.
        if !state.scene.is_play_mode() || state.scene.rebuild_epoch != epoch {
            return;
        }
        let mut world = state.scene.world_mut();
        if let Err(error) = opening.apply(&mut world, &opened) {
            tracing::warn!("A region of a sublevel is not there for Play: {error}");
        }
        engine_backend::scene::frames::sync_spaces(&mut world);
    }
}

/// The most levels whose closed regions are remembered, so that the file stays
/// small. A guess.
const MOST_LEVELS: usize = 64;

/// By level, project-relative.
type Remembered = BTreeMap<String, Closed>;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Closed {
    /// From when all regions had the size that is the default now.
    WithoutSize(BTreeSet<Region>),
    WithSize(ClosedRegions),
}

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

/// What a level is remembered by. `None` for one outside the project.
pub(super) fn key(project: &Path, level: &Path) -> Option<String> {
    let level = level.strip_prefix(project).ok()?;
    Some(level.to_string_lossy().replace('\\', "/"))
}

pub(crate) use level_files::heads_cache;

/// The regions that were closed in this level when it was open last. `None` when
/// none was closed, or nothing is remembered. It reads the disk.
pub(crate) fn remembered(project: &Path, level: &Path) -> Option<ClosedRegions> {
    let closed = read(project).remove(&key(project, level)?)?;
    Some(match closed {
        Closed::WithoutSize(regions) => ClosedRegions {
            size: RegionSize::DEFAULT,
            regions,
        },
        Closed::WithSize(closed) => closed,
    })
}

/// Held from reading the file to writing it, so that no other level's regions
/// are lost. Another window is not kept out: of two that write at once one level
/// may be forgotten, which then opens whole.
static WRITES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Remember, for this user, that `closed` are closed in `level`; `None`:
/// nothing is. It writes to the disk.
pub(crate) fn remember(
    project: &Path,
    level: &Path,
    closed: Option<ClosedRegions>,
) -> anyhow::Result<()> {
    let Some(key) = key(project, level) else {
        return Ok(());
    };
    let _writes = WRITES.lock();
    let mut all = read(project);
    all.remove(&key);
    while all.len() >= MOST_LEVELS {
        all.pop_first();
    }
    if let Some(closed) = closed.filter(|it| !it.regions.is_empty()) {
        all.insert(key, Closed::WithSize(closed));
    }
    let file = file(project);
    if let Some(folder) = file.parent() {
        virtual_fs::create_dir_all(folder)?;
    }
    virtual_fs::write_file_atomically(&file, &serde_json::to_vec(&all)?)
}

/// By level, project-relative: what is chosen for its sublevels, by the id of
/// the object that shows each.
type Sublevels = BTreeMap<String, BTreeMap<String, Choice>>;

fn sublevel_file(project: &Path) -> PathBuf {
    file(project).with_file_name("sublevel_regions.json")
}

fn read_sublevels(project: &Path) -> Sublevels {
    let bytes = virtual_fs::read_file(&sublevel_file(project)).ok();
    let remembered = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    remembered.unwrap_or_default()
}

/// The regions that were closed in the sublevels of `level` when it was open
/// last. It reads the disk.
pub(crate) fn remembered_sublevels(project: &Path, level: &Path) -> BTreeMap<String, Choice> {
    let remembered = key(project, level).and_then(|key| read_sublevels(project).remove(&key));
    remembered.unwrap_or_default()
}

static REMEMBERS_SUBLEVELS: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Remember, for this user, that `choices` are closed in the sublevels of
/// `level`. It writes to the disk.
fn remember_sublevels(
    project: &Path,
    level: &Path,
    choices: BTreeMap<String, Choice>,
) -> anyhow::Result<()> {
    let Some(key) = key(project, level) else {
        return Ok(());
    };
    let _writes = WRITES.lock();
    let mut all = read_sublevels(project);
    all.remove(&key);
    while all.len() >= MOST_LEVELS {
        all.pop_first();
    }
    if !choices.is_empty() {
        all.insert(key, choices);
    }
    let file = sublevel_file(project);
    if let Some(folder) = file.parent() {
        virtual_fs::create_dir_all(folder)?;
    }
    virtual_fs::write_file_atomically(&file, &serde_json::to_vec(&all)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_regions_of_sublevels_are_remembered_by_level_and_object() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let (town, sea) = (project.join("scene/town.level"), project.join("sea.level"));
        let choice = Choice {
            level: "scene/isle.level".into(),
            closed: ClosedRegions {
                size: RegionSize::LOWEST,
                regions: BTreeSet::from([Region { x: 1, z: -2 }]),
            },
        };
        let choices = BTreeMap::from([("object_3".to_owned(), choice)]);
        remember_sublevels(project, &town, choices.clone()).unwrap();
        assert_eq!(remembered_sublevels(project, &town), choices);
        assert!(remembered_sublevels(project, &sea).is_empty());
        remember_sublevels(project, &town, BTreeMap::new()).unwrap();
        assert!(remembered_sublevels(project, &town).is_empty());
    }

    #[test]
    fn closed_regions_are_remembered_by_level() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let (town, sea) = (project.join("scene/town.level"), project.join("sea.level"));
        let closed = Some(ClosedRegions {
            size: RegionSize::LOWEST,
            regions: BTreeSet::from([Region { x: 1, z: -2 }]),
        });
        remember(project, &town, closed.clone()).unwrap();
        assert_eq!(remembered(project, &town), closed);
        assert_eq!(remembered(project, &sea), None);
        remember(project, &town, None).unwrap();
        assert_eq!(remembered(project, &town), None);
        for number in 0..100 {
            let level = project.join(format!("{number}.level"));
            remember(project, &level, closed.clone()).unwrap();
        }
        assert_eq!(read(project).len(), MOST_LEVELS);
    }

    #[test]
    fn what_was_remembered_without_a_size_still_counts() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let (town, sea) = (project.join("town.level"), project.join("sea.level"));
        std::fs::create_dir_all(file(project).parent().unwrap()).unwrap();
        std::fs::write(file(project), r#"{"town.level":[{"x":1,"z":-2}]}"#).unwrap();
        let closed = Some(ClosedRegions {
            size: RegionSize::DEFAULT,
            regions: BTreeSet::from([Region { x: 1, z: -2 }]),
        });
        assert_eq!(remembered(project, &town), closed);
        // It stays when another level is remembered.
        remember(project, &sea, closed.clone()).unwrap();
        assert_eq!(remembered(project, &town), closed);
    }

    #[test]
    fn levels_that_are_remembered_at_once_are_all_kept() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let closed = Some(ClosedRegions {
            size: RegionSize::DEFAULT,
            regions: BTreeSet::from([Region { x: 1, z: -2 }]),
        });
        std::thread::scope(|scope| {
            for number in 0..32 {
                let (level, closed) = (project.join(format!("{number}.level")), closed.clone());
                scope.spawn(move || remember(project, &level, closed).unwrap());
            }
        });
        assert_eq!(read(project).len(), 32);
    }
}
