//! `level_editor_play_call`: the methods a component of a running object
//! offers to scripts, and one call of one of them, in the game that Play runs
//! in the level viewport.
//!
//! It goes the way of `level_editor_play_inspect` (`super::play_inspect`): a
//! [`PlayCall`] in the play state, passed by the Game tab to the game's thread,
//! which runs it between two frames (`pulsar_game::play_call`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use pulsar_game::play_call::Call;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde::Deserialize;
use serde_json::Value;

use super::play_inspect::{admit, GRACE};
use super::screenshot_tool::EditorState;
use crate::state::PlayCall;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Arguments {
    object: String,
    #[serde(default)]
    component: Option<String>,
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    args: Vec<Value>,
    #[serde(default)]
    viewport: Option<PathBuf>,
}

/// Hand the call to the Game tab and wait at most `grace` for the game's
/// answer.
fn ask(state: &EditorState, call: Call, grace: Duration) -> Result<Value, String> {
    let calls_a_method = call.method.is_some();
    let (reply, answer) = mpsc::channel();
    let taken = Arc::new(AtomicBool::new(false));
    {
        let mut state = state.write();
        let pie = &mut state.play.pie;
        admit(pie, &taken)?;
        pie.pending_calls.push(PlayCall {
            call,
            taken: taken.clone(),
            reply,
        });
    }
    let failure = match answer.recv_timeout(grace) {
        Ok(result) => return result,
        Err(RecvTimeoutError::Disconnected) => {
            "the game ended before it answered (Play stopped, restarted or failed)".to_owned()
        }
        Err(RecvTimeoutError::Timeout) => format!(
            "the game did not answer within {} s (is it still loading, stuck in a frame, or the \
             editor busy?)",
            grace.as_secs()
        ),
    };
    // Taking it here keeps a game that has not begun it from ever doing so.
    let began = taken.swap(true, Ordering::SeqCst);
    // The game may have answered since the wait ended.
    if let Ok(result) = answer.try_recv() {
        return result;
    }
    state
        .write()
        .play
        .pie
        .pending_calls
        .retain(|call| !Arc::ptr_eq(&call.taken, &taken));
    Err(match (calls_a_method, began) {
        (false, _) => failure,
        (true, true) => format!("{failure}. The method may have run"),
        (true, false) => format!("{failure}. The method was not run, and will not be"),
    })
}

fn run(arguments: &str) -> Result<Value, String> {
    let arguments: Arguments = serde_json::from_str(arguments)
        .map_err(|e| format!("the arguments are not understood: {e}"))?;
    let call = Call {
        object: arguments.object,
        component: arguments.component,
        index: arguments.index,
        method: arguments.method,
        args: arguments.args,
    };
    call.check()?;
    let state = super::sessions::find_editor(arguments.viewport.as_deref())?;
    ask(&state, call, GRACE)
}

fn level_editor_play_call(arguments: &str) -> ToolResult {
    match run(arguments) {
        Ok(answer) => ToolResult::json(&answer),
        Err(message) => ToolResult::error(format!("level_editor_play_call: {message}")),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level_editor_play_call",
        title: "Call a method in the running game",
        description: "Call a method of a component of an object in the game that Play runs in the level viewport (start it with level_editor_play_control), as a script would, between two of its frames. Without `method` it calls nothing and lists the object's components (`class_name`, `index`, `enabled`) with the methods scripts can call, their parameters (`name`, `type`) and what they return; `component` narrows the list. With `component` and `method` it calls that method with `args` in the order of its parameters, and answers with what it `returned` (nothing for a method that returns nothing). An argument is written as a script value in a level file is: a number, string or boolean, an array for a list or a tuple, [key, value] pairs for a map, an object's id or null for an object. A wrong object, component, method or argument is refused before anything runs, and the message names what there is. A method that panics is reported and the game goes on; it may have changed things before that. A paused game (`paused`), also one stopped at a breakpoint (`stopped_at_breakpoint`), runs the call at once and no frame with it. The effect of a method is not known: treat it as changing the game. Stopping Play restores the level, and nothing reaches the saved level. Lists and maps past 50 entries and strings past 500 characters are cut (`cut`), and a value over 32 KiB reads `<left out for size>`. Methods that a component offers only through SceneDB's own method list are not covered, nor is a component that is not in the object's component list, nor is a game in its own window (multiplayer, or a project whose code the editor cannot load).",
        input_schema: r#"{"type":"object","additionalProperties":false,"required":["object"],"properties":{"object":{"type":"string","description":"The object's id or name."},"component":{"type":"string","description":"A component class of the object. Needed to call a method."},"index":{"type":"integer","minimum":0,"description":"Which of the object's components of that class, from 0. Default 0 for a call."},"method":{"type":"string","description":"The method to call. Omitted: list the methods."},"args":{"type":"array","description":"The method's arguments, in the order of its parameters."},"viewport":{"type":"string","description":"Which level's game: the path of an open .level file. Omitted: the only open level."}}}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: level_editor_play_call,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LevelEditorState;

    fn editor(playing: bool) -> EditorState {
        let state: EditorState = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().play.pie.active = playing;
        state
    }

    fn method() -> Call {
        Call {
            object: "door".into(),
            component: Some("Door".into()),
            method: Some("open".into()),
            ..Default::default()
        }
    }

    fn take(state: &EditorState) -> PlayCall {
        loop {
            if let Some(call) = state.write().play.pie.pending_calls.pop() {
                return call;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn outside_play_a_call_is_refused_and_nothing_waits() {
        let state = editor(false);
        let error = ask(&state, method(), GRACE).unwrap_err();
        assert!(error.contains("no game is running"), "{error}");
        assert!(state.read().play.pie.pending_calls.is_empty());
    }

    #[test]
    fn a_call_given_up_says_whether_it_may_have_run() {
        let state = editor(true);
        let error = ask(&state, method(), Duration::from_millis(20)).unwrap_err();
        assert!(error.contains("was not run"), "{error}");
        assert!(state.read().play.pie.pending_calls.is_empty());

        // The game takes it, and ends before it answers.
        let game = {
            let state = state.clone();
            std::thread::spawn(move || {
                let call = take(&state);
                call.taken.store(true, Ordering::SeqCst);
            })
        };
        let error = ask(&state, method(), GRACE).unwrap_err();
        assert!(error.contains("ended before it answered"), "{error}");
        assert!(error.contains("may have run"), "{error}");
        game.join().unwrap();
    }

    #[test]
    fn the_tool_is_registered_as_destructive() {
        let tool = pulsar_plugins::registered::<McpToolRegistration>()
            .find(|tool| tool.name == "level_editor_play_call")
            .unwrap();
        assert!(!tool.annotations.read_only && tool.annotations.destructive);
        let schema: Value = serde_json::from_str(tool.input_schema).unwrap();
        assert_eq!(schema["required"][0], "object");
    }
}
