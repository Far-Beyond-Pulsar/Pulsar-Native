//! When the level editor writes recovery copies, and asking about one
//! ([`crate::recovery`]).

use super::*;
use crate::recovery;
use rust_i18n::t;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use ui::confirm::Confirmation;

/// How often the settings and the level are looked at.
const TICK: Duration = Duration::from_secs(5);

/// `editor/autosave`: how often to write a copy, `None` when turned off.
fn interval() -> Option<Duration> {
    let config = engine_state::settings::global_config();
    let get = |key| config.get(engine_state::settings::NS_EDITOR, "autosave", key);
    let enabled = get("enabled")
        .ok()
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(true);
    let seconds = get("interval_seconds")
        .ok()
        .and_then(|value| value.as_int().ok())
        .unwrap_or(120);
    enabled.then(|| Duration::from_secs(seconds.clamp(30, 3600) as u64))
}

/// Write a recovery copy for a Play that has just started: a game that crashes
/// takes the editor with it. Not on the UI thread, and before the world is
/// changed for the game.
pub(super) fn keep_before_play(
    state: &Arc<parking_lot::RwLock<LevelEditorState>>,
    camera: Option<LevelEditorCameraState>,
) {
    let Some(root) = recovery::folder().filter(|_| interval().is_some()) else {
        return;
    };
    if let Err(reason) = recovery::write_before_play(&root, state, camera) {
        tracing::warn!("No recovery copy before Play: {reason}");
    }
}

/// The copy to ask about now that the level at `path` is loaded: its own, or
/// else that of a level that was never saved.
pub(super) async fn offer_for(path: Option<PathBuf>) -> Option<recovery::Offer> {
    let root = recovery::folder()?;
    offer_in(root, path, recovery::session_start()).await
}

/// [`offer_for`] in the recovery folder `root`, of a copy written before
/// `before`. It reads and moves files, on a thread of its own whoever asks.
async fn offer_in(root: PathBuf, path: Option<PathBuf>, before: u64) -> Option<recovery::Offer> {
    smol::unblock(move || {
        recovery::offer(&root, path.as_deref(), before)
            .or_else(|| recovery::offer(&root, None, before))
    })
    .await
}

/// Delete the copy of the level in `state` when the person throws its changes
/// away.
pub(super) fn discard_unsaved(state: &parking_lot::RwLock<LevelEditorState>) {
    let (unsaved, path) = {
        let state = state.read();
        let path = state.scene.tab_file().map(Path::to_owned);
        (state.scene.is_unsaved(), path)
    };
    if let Some(root) = recovery::folder().filter(|_| unsaved) {
        recovery::discard(&root, path.as_deref());
    }
}

impl LevelEditorPanel {
    /// Write a recovery copy when the level has changes and the last copy is
    /// older than the setting says. It ends with the panel.
    pub(super) fn spawn_autosave(window: &mut Window, cx: &mut Context<Self>) {
        recovery::session_start();
        // Changes thrown away with the window are not offered again.
        let panel = cx.weak_entity();
        ui_common::close_hooks::on_discard(
            window,
            move |cx| {
                panel
                    .update(cx, |panel, _| discard_unsaved(&panel.shared_state))
                    .is_ok()
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            // The level and its revision as last copied.
            let mut copied = None;
            loop {
                cx.background_executor().timer(TICK).await;
                let due = interval().is_some_and(|interval| last.elapsed() >= interval);
                let mut job = None;
                let alive = cx.update(|cx| {
                    this.update(cx, |panel, _| {
                        if !due {
                            return;
                        }
                        let state = panel.shared_state.read();
                        let now = (state.scene.level_epoch, state.scene.revision);
                        if !state.scene.is_unsaved() || copied == Some(now) {
                            return;
                        }
                        drop(state);
                        let camera = panel.current_editor_camera_state();
                        job = Some((panel.shared_state.clone(), camera, now));
                    })
                    .is_ok()
                });
                if !alive {
                    break;
                }
                let (Some((state, camera, now)), Some(root)) = (job, recovery::folder()) else {
                    continue;
                };
                last = Instant::now();
                let written = cx
                    .background_executor()
                    .spawn(async move { recovery::write(&root, &state, camera) })
                    .await;
                match written {
                    Ok(true) => copied = Some(now),
                    Ok(false) => {}
                    // While Play runs, or a level loads: the next one gets it.
                    Err(reason) => tracing::debug!("No recovery copy now: {reason}"),
                }
            }
        })
        .detach();
    }

    /// Ask whether to take the changes of `offer` back.
    pub(super) fn ask_to_restore(
        &mut self,
        offer: recovery::Offer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = offer
            .level
            .path()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| t!("LevelEditor.UntitledLevel").to_string());
        let minutes = (offer.age.as_secs() / 60).max(1);
        let what = Confirmation::new(t!("LevelEditor.Recovery.Title").to_string())
            .message(
                t!(
                    "LevelEditor.Recovery.Message",
                    name = name,
                    minutes = minutes
                )
                .to_string(),
            )
            .ok_text(t!("LevelEditor.Recovery.Restore").to_string());
        let level = offer.level;
        self.confirm.ask(what, window, cx, move |panel, _, cx| {
            let path = level.path().map(Path::to_owned);
            crate::hand_over::give(level);
            panel.begin_scene_load_from(path, None, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::offer_in;
    use editor_task_queue::{blocking_snapshots, spawn_named, ThreadRole, ThreadSpec};

    #[test]
    fn looking_for_a_copy_does_not_block_the_ui_thread() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().to_owned();
        let level = root.join("town.level");
        spawn_named(
            ThreadSpec::new("recovery offer", ThreadRole::Main),
            move || smol::block_on(offer_in(root, Some(level), u64::MAX)).is_none(),
        )
        .join()
        .map(|nothing| assert!(nothing))
        .unwrap();
        let blocked: Vec<_> = blocking_snapshots()
            .into_iter()
            .filter(|site| site.location.file().ends_with("recovery.rs"))
            .collect();
        assert!(blocked.is_empty(), "{blocked:?}");
    }
}
