//! `viewport_screenshot` with `camera: "play"`: the frame of the game Play is
//! running, as its Game tab shows it.
//!
//! The call leaves a [`GameScreenshotRequest`] in the play state under one
//! short write lock and waits on a channel. The Game tab takes the request on
//! the game's next tick, which it runs also while the tab is hidden (see
//! `ui::viewport::game_viewport`), and answers from an editor task.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};

use pulsar_mcp::ToolResult;
use serde_json::json;

use super::screenshot_tool::{format_name, EditorState, ScreenshotPlan};
use crate::state::build::McpScreenshotOutcome;
use crate::state::GameScreenshotRequest;

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Take the screenshot `plan` asks for and say what was written.
pub(super) fn screenshot(state: &EditorState, plan: &ScreenshotPlan) -> ToolResult {
    match request_game_screenshot(state, plan) {
        Ok(done) => ToolResult::json(&json!({
            "camera": "play",
            "path": done.path.display().to_string(),
            "format": format_name(done.format),
            "width": done.width,
            "height": done.height,
            "bytes": done.bytes,
            "milliseconds": done.millis,
        })),
        Err(message) => ToolResult::error(format!("screenshot failed: {message}")),
    }
}

/// Hand the request to the Game tab and wait for its answer.
fn request_game_screenshot(
    state: &EditorState,
    plan: &ScreenshotPlan,
) -> Result<McpScreenshotOutcome, String> {
    let (reply, answer) = mpsc::channel();
    let id = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
    {
        let mut state = state.write();
        let pie = &mut state.play.pie;
        if !pie.active {
            return Err(if pie.building || pie.pending_start.is_some() {
                "the game is still being built or started; try again when \
                 level_editor_query_scene says `play.running`"
                    .into()
            } else {
                "no game is running in this level: start Play first \
                 (level_editor_play_control), or leave `camera` out for the editor's view"
                    .into()
            });
        }
        if pie.pending_screenshot.is_some() {
            return Err(
                "a screenshot of the game is already waiting to be taken; try again when it \
                 finishes"
                    .into(),
            );
        }
        pie.pending_screenshot = Some(GameScreenshotRequest {
            id,
            destination: plan.destination.clone(),
            format: plan.format,
            reply,
        });
    }
    match answer.recv_timeout(plan.timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => {
            let seconds = plan.timeout.as_secs();
            let mut state = state.write();
            let pending = &mut state.play.pie.pending_screenshot;
            // Another call's request may be waiting there by now.
            if pending.as_ref().is_some_and(|request| request.id == id) {
                *pending = None;
                Err(format!(
                    "the Game tab did not pick the request up within {seconds} s: the game does \
                     not tick (is the editor busy, or its GPU device lost?)"
                ))
            } else {
                Err(format!(
                    "the screenshot was started but not finished after {seconds} s; {} may \
                     appear later",
                    plan.destination.display()
                ))
            }
        }
        Err(RecvTimeoutError::Disconnected) => {
            Err("the screenshot was dropped before it was finished".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::state::build::ScreenshotFormat;
    use crate::LevelEditorState;

    fn editor(playing: bool) -> EditorState {
        let state: EditorState = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().play.pie.active = playing;
        state
    }

    fn play_plan(timeout_seconds: u64) -> ScreenshotPlan {
        let arguments = json!({
            "camera": "play", "path": "shots/game.png", "timeout_seconds": timeout_seconds,
        });
        super::super::screenshot_tool::plan(&arguments, Some(Path::new("project")), 1).unwrap()
    }

    fn take(state: &EditorState) -> GameScreenshotRequest {
        loop {
            if let Some(request) = state.write().play.pie.pending_screenshot.take() {
                return request;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn no_running_game_is_an_error_not_a_wait() {
        let state = editor(false);
        let started = Instant::now();
        let error = request_game_screenshot(&state, &play_plan(30)).unwrap_err();
        assert!(error.contains("no game is running"), "{error}");
        state.write().play.pie.building = true;
        let error = request_game_screenshot(&state, &play_plan(30)).unwrap_err();
        assert!(error.contains("still being built"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(state.read().play.pie.pending_screenshot.is_none());
    }

    #[test]
    fn the_game_tab_takes_the_request_and_answers_it() {
        // No editor viewport has drawn: the game's frame does not need one.
        let state = editor(true);
        assert_eq!(state.read().build.viewport_size, (0, 0));
        let tab = {
            let state = state.clone();
            std::thread::spawn(move || {
                let request = take(&state);
                let _ = request.reply.send(Ok(McpScreenshotOutcome {
                    path: request.destination.clone(),
                    width: 1280,
                    height: 720,
                    format: request.format,
                    bytes: 10,
                    tiles: 1,
                    millis: 3,
                }));
            })
        };
        let done = request_game_screenshot(&state, &play_plan(30)).unwrap();
        tab.join().unwrap();
        assert_eq!(done.path, PathBuf::from("project").join("shots/game.png"));
        assert_eq!((done.width, done.height), (1280, 720));
        assert_eq!(done.format, ScreenshotFormat::Png);
    }

    #[test]
    fn a_game_that_never_ticks_times_out_and_clears_the_request() {
        let state = editor(true);
        let error = request_game_screenshot(&state, &play_plan(1)).unwrap_err();
        assert!(error.contains("did not pick the request up"), "{error}");
        assert!(state.read().play.pie.pending_screenshot.is_none());
    }

    #[test]
    fn a_second_request_is_refused_and_a_timeout_leaves_another_calls_request() {
        let state = editor(true);
        let tab = {
            let state = state.clone();
            std::thread::spawn(move || {
                // Taken and never finished; meanwhile another call asks.
                let taken = take(&state);
                let other = GameScreenshotRequest {
                    id: 0,
                    ..taken.clone()
                };
                state.write().play.pie.pending_screenshot = Some(other);
                taken
            })
        };
        let error = request_game_screenshot(&state, &play_plan(1)).unwrap_err();
        drop(tab.join().unwrap());
        assert!(error.contains("started but not finished"), "{error}");
        let waiting = state
            .read()
            .play
            .pie
            .pending_screenshot
            .as_ref()
            .map(|r| r.id);
        assert_eq!(waiting, Some(0));
        let error = request_game_screenshot(&state, &play_plan(1)).unwrap_err();
        assert!(error.contains("already waiting"), "{error}");
    }
}
