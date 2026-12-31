//! Opening and closing regions of a split level, for the Regions tab and the
//! Hierarchy.

use std::collections::BTreeSet;
use std::sync::Arc;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::sublevel_display::{self, DisplayRegions};
use gpui::{App, BackgroundExecutor, Window};
use level_files::Region;
use plugin_editor_api::undo::lock;
use ui::{notification::Notification, ContextModal as _};

use crate::scene_edit::split_files;
use crate::state::{regions, LevelEditorState};

type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;

/// Open `regions`, on another thread.
pub(crate) fn open(state: StateArc, regions: BTreeSet<Region>, window: &mut Window, cx: &mut App) {
    let files = split_files::files_of(&state.read().scene.world());
    let Some(files) = files.filter(|_| !regions.is_empty()) else {
        return;
    };
    let work_state = Arc::clone(&state);
    let work = cx
        .background_executor()
        .spawn(async move { regions::open_in_steps(&work_state, &files, &regions).await });
    window
        .spawn(cx, async move |cx| {
            let opened = work.await;
            let _ = cx.update(|window, cx| {
                match opened {
                    Ok(()) => remember(&state, cx),
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                window.refresh();
            });
        })
        .detach();
}

/// Undo, or with `redo` redo, the last edit, and whether that changed anything.
/// When the edit is in closed regions they open first, on another thread, and the
/// step follows there: this is then `false`, and the panel hears of the step from
/// `pending_selection_sync`. It is left when there is another edit by then, or when
/// another program's changes in these regions took it out of the history, which the
/// person is told.
pub(crate) fn step_history(state: &StateArc, redo: bool, executor: &BackgroundExecutor) -> bool {
    let mut open = state.write();
    if !redo {
        // A plugin's interaction still open is the newest edit.
        crate::extend::finish_interactions(&mut open, true);
    }
    let regions = open.scene.regions_of_next_step(redo);
    let files = split_files::files_of(&open.scene.world());
    // When it has to wait, the step itself says for what.
    let files = files.filter(|_| !regions.is_empty() && open.scene.regions_busy().is_none());
    let Some(files) = files else {
        return crate::ui::panel::step_history(&mut open, redo);
    };
    let history = Arc::clone(open.scene.history());
    let revision = lock(&history).revision();
    drop(open);
    let state = Arc::clone(state);
    let step = async move {
        let opened = regions::open_in_steps(&state, &files, &regions).await;
        let mut state = state.write();
        if let Err(error) = opened {
            state.scene.pending_notice = Some(error);
            return;
        }
        let is_same =
            Arc::ptr_eq(&history, state.scene.history()) && lock(&history).revision() == revision;
        if is_same && crate::ui::panel::step_history(&mut state, redo) {
            state.scene.pending_selection_sync = true;
        }
    };
    executor.spawn(step).detach();
    false
}

/// Close `regions`, or say why not.
pub(crate) fn close(
    state: &StateArc,
    regions: &BTreeSet<Region>,
    window: &mut Window,
    cx: &mut App,
) {
    let closed = state.write().scene.close_regions(regions);
    match closed {
        Ok(()) => remember(state, cx),
        Err(busy) => window.push_notification(Notification::warning(busy.text()), cx),
    }
    window.refresh();
}

/// Leave the regions `closed` of the sublevel `display` closed, or say why not,
/// and remember that.
pub(crate) fn choose_sublevel(
    state: &StateArc,
    display: &DisplayRegions,
    closed: BTreeSet<Region>,
    window: &mut Window,
    cx: &mut App,
) {
    let chosen = state.write().scene.choose_sublevel_regions(display, closed);
    match chosen {
        Ok(()) => remember_sublevels(state, cx),
        Err(busy) => window.push_notification(Notification::warning(busy.text()), cx),
    }
    window.refresh();
}

/// The sublevels of the level open like this the next time.
fn remember_sublevels(state: &StateArc, cx: &mut App) {
    let state = state.read();
    let project = engine_state::get_project_path();
    let (Some(level), Some(project)) = (state.scene.current_scene.clone(), project) else {
        return;
    };
    let shared = state.scene.shared_scene();
    let write = async move {
        let _remembers = REMEMBERS.lock();
        let choices = sublevel_display::choices(&shared.read_traced().world);
        if let Err(error) = regions::remember_sublevels(project.as_ref(), &level, choices) {
            tracing::warn!("Which regions of sublevels are closed is not remembered: {error:#}");
        }
    };
    cx.background_executor().spawn(write).detach();
}

/// Held while what is closed is read and remembered. Of two quick clicks the
/// later one is then remembered last.
static REMEMBERS: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// The level opens like this the next time.
fn remember(state: &StateArc, cx: &mut App) {
    let state = state.read();
    let project = engine_state::get_project_path();
    let (Some(level), Some(project)) = (state.scene.current_scene.clone(), project) else {
        return;
    };
    let Some(files) = split_files::files_of(&state.scene.world()) else {
        return;
    };
    let write = async move {
        let _remembers = REMEMBERS.lock();
        let closed = Some(split_files::closed_in(&files));
        if let Err(error) = regions::remember(project.as_ref(), &level, closed) {
            tracing::warn!("Which regions are closed is not remembered: {error:#}");
        }
    };
    cx.background_executor().spawn(write).detach();
}
