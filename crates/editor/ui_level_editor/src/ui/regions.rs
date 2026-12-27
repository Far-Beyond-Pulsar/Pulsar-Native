//! Opening and closing regions of a split level, for the Regions tab and the
//! Hierarchy.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{App, Window};
use level_files::Region;
use ui::{notification::Notification, ContextModal as _};

use crate::scene_edit::{classes, level_io, split_files};
use crate::state::{regions, LevelEditorState};

type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;

/// Open `regions`: their files are read on another thread.
pub(crate) fn open(state: StateArc, regions: BTreeSet<Region>, window: &mut Window, cx: &mut App) {
    let files = split_files::files_of(&state.read().scene.world());
    let Some(files) = files.filter(|_| !regions.is_empty()) else {
        return;
    };
    let read_from = Arc::clone(&files);
    let read = cx.background_executor().spawn(async move {
        level_io::prepare_regions(&read_from, &regions, &classes::project_registry())
    });
    window
        .spawn(cx, async move |cx| {
            let read = read.await;
            let _ = cx.update(|window, cx| {
                let opened = read.and_then(|prepared| {
                    let opened = state.write().scene.open_regions(&files, prepared);
                    opened.map_err(regions::RegionsBusy::text)
                });
                match opened {
                    Ok(()) => remember(&state, cx),
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                window.refresh();
            });
        })
        .detach();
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
        let closed = split_files::closed_in(&files);
        if let Err(error) = regions::remember(project.as_ref(), &level, closed) {
            tracing::warn!("Which regions are closed is not remembered: {error:#}");
        }
    };
    cx.background_executor().spawn(write).detach();
}
