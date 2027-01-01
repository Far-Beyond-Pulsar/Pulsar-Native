//! The open level follows what another program changed in its files.

use std::collections::HashSet;
use std::path::Path;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_fs::watchers::Touched;
use parking_lot::RwLock;
use plugin_editor_api::undo::lock;

use super::scene::{SceneDomain, SceneEdit};
use super::LevelEditorState;
use crate::scene_edit::history::followed::{Before, Outside};
use crate::scene_edit::outside::{self, Choice, Plan, Report};
use crate::scene_edit::{classes, one_file, split_files, ObjectId, SceneHistoryDelta};

const DROPPED_NOTICE: &str = "Another program changed what some of your edits had changed. \
     Those edits are gone from the undo history.";

/// What is left to the level's panel when another program changed the file of a
/// level in one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Ask whether a save, which found that, writes over the file.
    SaveOver,
    /// Open the level again: the person chose the file's version, or has no edits of
    /// their own.
    OpenAgain,
}

/// The step, if it holds states of objects.
fn steps(edit: &SceneEdit) -> Option<&SceneHistoryDelta> {
    match edit {
        SceneEdit::Scene(step) => Some(step),
        SceneEdit::Extension(_) | SceneEdit::Settings(_) => None,
    }
}

impl SceneDomain {
    /// Whether the open level has to stay as it is for now: a game plays in it,
    /// others edit it too, or it is being loaded or saved.
    pub(crate) fn cannot_follow(&self) -> bool {
        self.regions_busy().is_some() || self.has_play_snapshot()
    }

    /// What the undo history needs to know of `ids` before they change.
    pub(super) fn note_for_history(&self, ids: &HashSet<ObjectId>) -> Before {
        let history = lock(&self.history);
        let world = self.world();
        Before::of(
            &world,
            ids,
            &split_files::closed_objects(&world),
            history.undo_entries().rev().filter_map(steps),
            history.redo_entries().filter_map(steps),
        )
    }

    /// Put what another program changed into the undo history, so that no step
    /// takes it back. The objects of a closed region follow when it opens: only
    /// then their values are read. The history must not be locked.
    pub(super) fn bring_history_up_to_date(&mut self) {
        if self.unfollowed.is_empty() {
            return;
        }
        let before = std::mem::take(&mut self.unfollowed);
        let (outside, unfollowed) = {
            let world = self.world();
            Outside::of(before, &world, &split_files::closed_objects(&world))
        };
        self.unfollowed = unfollowed;
        if outside.is_empty() {
            return;
        }
        let dropped = lock(&self.history).retain_mut(|edit| match edit {
            SceneEdit::Scene(step) => outside.put_into(step),
            // They hold no state of an object.
            SceneEdit::Extension(_) | SceneEdit::Settings(_) => true,
        });
        if dropped > 0 && self.pending_notice.is_none() {
            self.pending_notice = Some(DROPPED_NOTICE.to_owned());
        }
    }

    /// `false`, and nothing is done, when the level is not as it was when
    /// `plan` was made.
    fn follow(&mut self, plan: Plan) -> bool {
        if self.cannot_follow() {
            return false;
        }
        let selected = self.selected_objects();
        let before = self.note_for_history(&plan.touched());
        if !outside::apply(&mut self.world_mut(), plan) {
            return false;
        }
        self.unfollowed.extend(before);
        self.bring_history_up_to_date();
        self.keep_selected(&selected);
        self.pending_selection_sync = true;
        self.regions_changed();
        true
    }
}

/// Compare the open level `path` with its files and follow what can be followed.
/// It looks at the files that `touched` names and at those that differed before.
/// Runs on a worker: it reads the files. `None`: something else goes on with
/// the level or its files, or another level is open, so look again later.
pub(crate) fn look(
    state: &RwLock<LevelEditorState>,
    path: &Path,
    touched: &Touched,
    choices: &[Choice],
) -> Result<Option<Report>, String> {
    let looked = compare(state, path, touched, choices)?;
    let keeps = |choice: &Choice| {
        matches!(
            choice,
            Choice::Keep(_) | Choice::KeepHeader | Choice::KeepFile
        )
    };
    if looked.is_some() && choices.iter().any(keeps) {
        // The file has the other version until the next save.
        let mut state = state.write();
        if state.scene.current_scene.as_deref() == Some(path) {
            state.scene.bump_revision(true);
        }
    }
    Ok(looked)
}

/// [`look`], but for what a choice leaves to be saved.
fn compare(
    state: &RwLock<LevelEditorState>,
    path: &Path,
    touched: &Touched,
    choices: &[Choice],
) -> Result<Option<Report>, String> {
    let (files, file, scene, unsaved) = {
        let state = state.read();
        let is_open = state.scene.current_scene.as_deref() == Some(path);
        if !is_open || state.scene.cannot_follow() {
            return Ok(None);
        }
        let (files, file) = {
            let world = state.scene.world();
            (split_files::files_of(&world), one_file::of(&world))
        };
        let unsaved = state.scene.has_unsaved_changes;
        (files, file, state.scene.shared_scene(), unsaved)
    };
    let Some(files) = files else {
        return compare_file(state, path, &file, choices);
    };
    let scan = outside::scan(&files, touched, choices)?;
    // What a save writes meanwhile looks like a change.
    let settled = |report| {
        let busy = state.read().scene.cannot_follow();
        (!busy && scan.is_current()).then_some(report)
    };
    if !scan.needs_plan() {
        return Ok(settled(scan.report()));
    }
    let registry = classes::project_registry();
    let here = {
        let scene = scene.read_traced();
        outside::look_here(&scene.world, &scan, unsaved, &registry)
    };
    let Some(here) = here else {
        return Ok(None);
    };
    {
        // The first edit may have come between the two, or a part of a region that
        // is on its way in, which is not open yet.
        let state = state.read();
        if state.scene.has_unsaved_changes != unsaved || state.scene.cannot_follow() {
            return Ok(None);
        }
    }
    let Some((report, plan)) = outside::plan(&scan, here, choices, &registry)? else {
        return Ok(None);
    };
    let Some(plan) = plan else {
        return Ok(settled(report));
    };
    let objects = plan.objects();
    if !state.write().scene.follow(plan) {
        return Ok(None);
    }
    tracing::info!(objects, "The open level follows what changed in its files");
    Ok(Some(report))
}

/// [`compare`] for a level in one file, which is not followed in place: it is opened again,
/// and with unsaved edits the person chooses between the editor's and the file's.
fn compare_file(
    state: &RwLock<LevelEditorState>,
    path: &Path,
    file: &one_file::Handle,
    choices: &[Choice],
) -> Result<Option<Report>, String> {
    let keep = choices.iter().any(|it| matches!(it, Choice::KeepFile));
    if keep {
        one_file::keep_editors(file, path)?;
    } else if choices.iter().any(|it| matches!(it, Choice::TakeFile)) {
        state.write().scene.pending_ask = Some(Ask::OpenAgain);
        return Ok(Some(Report::default()));
    }
    let file_changed = one_file::is_changed(file, path)?;
    // Nothing is lost: the level has no edits of its own. A file that is still being
    // written, or is damaged, does not take its place.
    let whole = file_changed && level_files::read(path).is_ok();
    let mut state = state.write();
    // What a save writes meanwhile looks like a change.
    let busy = state.scene.cannot_follow();
    let is_open = state.scene.current_scene.as_deref() == Some(path);
    if whole && !busy && is_open && !state.scene.has_unsaved_changes {
        state.scene.pending_ask = Some(Ask::OpenAgain);
        return Ok(Some(Report::default()));
    }
    Ok((!busy).then(|| Report {
        file_changed,
        ..Report::default()
    }))
}
