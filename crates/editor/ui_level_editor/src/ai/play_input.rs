//! `level_editor_play_input`: keys, mouse moves and text with times for the
//! game that Play runs in the level viewport.
//!
//! The call turns its steps into the [`InputEvent`]s that a person's input
//! becomes, leaves them in the play state as a [`PlayInput`] under one short
//! write lock and waits on a channel with a limit. The Game tab plays them
//! frame by frame (`ui::viewport::game_viewport::playback`) and answers.
//! A game in its own window has no Game tab, and is not covered.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use pulsar_pie_abi::{input_kind, InputEvent};
use serde::Deserialize;
use serde_json::{json, Value};

use super::screenshot_tool::EditorState;
use crate::state::{PlayInput, PlayInputOutcome, PlayStep};

/// The most steps in one call.
const MAX_STEPS: usize = 256;
/// The latest time a step may have.
const MAX_SECONDS: f64 = 30.0;
/// The most characters of text in one call, all its steps together.
const MAX_CHARACTERS: usize = 1000;
/// How long past the last step's time a call waits for the game, beside
/// [`PER_STEP`].
const GRACE: Duration = Duration::from_secs(10);
/// Waited for each step too: quick changes of one key are played one after
/// another, each for its moment.
const PER_STEP: Duration = Duration::from_millis(75);
/// How long a caller that gave up waits to hear that the keys are let go.
const RELEASE_WAIT: Duration = Duration::from_secs(5);

/// The mouse buttons, in the order the game numbers them.
const BUTTONS: [&str; 5] = ["left", "right", "middle", "back", "forward"];

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Arguments {
    steps: Vec<Step>,
    #[serde(default)]
    viewport: Option<PathBuf>,
}

/// One step as the caller writes it.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Step {
    seconds: f64,
    action: Action,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    button: Option<String>,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    KeyDown,
    KeyUp,
    MouseDown,
    MouseUp,
    MouseMove,
    Text,
}

/// The code of the key `name` says, by the engine's name for it (`KeyW`,
/// `ArrowUp`) or the short one (`w`, `up`, `space`), ignoring case.
fn key_code(name: &str) -> Option<u32> {
    use pulsar_events::keycodes;
    keycodes::KEYS
        .iter()
        .find(|key| key.name.eq_ignore_ascii_case(name))
        .map(|key| key.code)
        .or_else(|| keycodes::code_for_gpui_name(name))
        .map(|code| code as u32)
}

fn event(kind: u32, button_or_key: u32, pressed: bool) -> InputEvent {
    InputEvent {
        kind,
        x: 0.0,
        y: 0.0,
        button_or_key,
        pressed: u32::from(pressed),
        delta: 0.0,
    }
}

impl Step {
    /// What reaches the game for this step.
    fn events(&self) -> Result<Vec<InputEvent>, String> {
        let action = self.action;
        let takes: &[&str] = match action {
            Action::KeyDown | Action::KeyUp => &["key"],
            Action::MouseDown | Action::MouseUp => &["button"],
            Action::MouseMove => &["x", "y"],
            Action::Text => &["text"],
        };
        let given = [
            ("key", self.key.is_some()),
            ("button", self.button.is_some()),
            ("x", self.x.is_some()),
            ("y", self.y.is_some()),
            ("text", self.text.is_some()),
        ];
        for (field, is_given) in given {
            if is_given != takes.contains(&field) {
                let what = if is_given { "takes no" } else { "needs" };
                return Err(format!("this action {what} `{field}`"));
            }
        }
        Ok(match action {
            Action::KeyDown | Action::KeyUp => {
                let name = self.key.as_deref().unwrap_or_default();
                let code = key_code(name).ok_or_else(|| {
                    format!(
                        "unknown key `{name}`; use a name such as w, space, up, KeyW, ShiftLeft \
                         or Digit1"
                    )
                })?;
                vec![event(input_kind::KEY, code, action == Action::KeyDown)]
            }
            Action::MouseDown | Action::MouseUp => {
                let name = self.button.as_deref().unwrap_or_default();
                let button = BUTTONS.iter().position(|b| *b == name).ok_or_else(|| {
                    format!("unknown button `{name}`; use {}", BUTTONS.join(", "))
                })?;
                vec![event(
                    input_kind::MOUSE_BUTTON,
                    button as u32,
                    action == Action::MouseDown,
                )]
            }
            Action::MouseMove => {
                let (x, y) = (self.x.unwrap_or_default(), self.y.unwrap_or_default());
                if !((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)) {
                    return Err("`x` and `y` are fractions of the game's picture, 0 to 1".into());
                }
                vec![InputEvent {
                    x,
                    y,
                    ..event(input_kind::MOUSE_MOVE, 0, false)
                }]
            }
            Action::Text => self
                .text
                .as_deref()
                .unwrap_or_default()
                .chars()
                .map(|c| event(input_kind::TEXT, u32::from(c), false))
                .collect(),
        })
    }
}

/// The steps as the game hears them, checked as a whole before any is played.
fn plan(steps: &[Step]) -> Result<Vec<PlayStep>, String> {
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(format!(
            "`steps` must have 1 to {MAX_STEPS} steps (got {})",
            steps.len()
        ));
    }
    let mut planned: Vec<PlayStep> = Vec::with_capacity(steps.len());
    let mut characters = 0;
    for (index, step) in steps.iter().enumerate() {
        let at = |error: String| format!("step {}: {error}", index + 1);
        if !(0.0..=MAX_SECONDS).contains(&step.seconds) {
            return Err(at(format!("`seconds` must be 0 to {MAX_SECONDS}")));
        }
        let time = Duration::from_secs_f64(step.seconds);
        if planned.last().is_some_and(|before| time < before.at) {
            return Err(at(
                "`seconds` goes backwards; list the steps in the order of their times".into(),
            ));
        }
        let events = step.events().map_err(at)?;
        if step.action == Action::Text {
            characters += events.len();
        }
        if characters > MAX_CHARACTERS {
            return Err(at(format!(
                "more than {MAX_CHARACTERS} characters of text in one call"
            )));
        }
        planned.push(PlayStep { at: time, events });
    }
    Ok(planned)
}

/// Hand `steps` to the Game tab and wait for its answer, `grace` longer than
/// they last.
fn play(
    state: &EditorState,
    steps: Vec<PlayStep>,
    grace: Duration,
) -> Result<PlayInputOutcome, String> {
    let (reply, answer) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let patience =
        steps.last().map_or(Duration::ZERO, |step| step.at) + PER_STEP * steps.len() as u32 + grace;
    {
        let mut state = state.write();
        let pie = &mut state.play.pie;
        if !pie.active || pie.stop_requested || pie.restore_after_stop {
            return Err(if pie.building || pie.pending_start.is_some() {
                "nothing was played: the game is still being built or started; try again when \
                 level_editor_query_scene says `play.running`"
            } else {
                "nothing was played: no game is running in this level's viewport; start Play first \
                 (level_editor_play_control). A game in its own window is not covered by this tool"
            }
            .into());
        }
        if pie.input_call.upgrade().is_some() {
            return Err(
                "nothing was played: another call's input is being played; try again when it \
                 answers"
                    .into(),
            );
        }
        pie.input_call = Arc::downgrade(&cancel);
        pie.pending_input = Some(PlayInput {
            steps: Arc::new(steps),
            cancel: cancel.clone(),
            reply,
        });
    }
    let closed =
        || "the Game tab closed before the input was played; the game ended with it".to_string();
    match answer.recv_timeout(patience) {
        Ok(result) => result,
        Err(RecvTimeoutError::Disconnected) => Err(closed()),
        Err(RecvTimeoutError::Timeout) => {
            cancel.store(true, Ordering::Relaxed);
            let withdrawn = {
                let mut state = state.write();
                let pending = &mut state.play.pie.pending_input;
                pending
                    .take_if(|call| Arc::ptr_eq(&call.cancel, &cancel))
                    .is_some()
            };
            if withdrawn {
                return Err(format!(
                    "the Game tab did not take the input within {} s, so nothing was played and \
                     nothing will be (is the editor busy, or its GPU device lost?)",
                    patience.as_secs()
                ));
            }
            // The tab has it: its next frame lets go and says how far it got.
            match answer.recv_timeout(RELEASE_WAIT) {
                Ok(result) => result,
                Err(RecvTimeoutError::Disconnected) => Err(closed()),
                Err(RecvTimeoutError::Timeout) => Err(format!(
                    "the input was not played to its end within {} s; what it holds down is let \
                     go on the Game tab's next frame",
                    patience.as_secs()
                )),
            }
        }
    }
}

fn run(arguments: &str) -> Result<Value, String> {
    let arguments: Arguments = serde_json::from_str(arguments)
        .map_err(|e| format!("nothing was played: the arguments do not describe input: {e}"))?;
    let steps = plan(&arguments.steps).map_err(|e| format!("nothing was played: {e}"))?;
    let state = super::sessions::find_editor(arguments.viewport.as_deref())
        .map_err(|e| format!("nothing was played: {e}"))?;
    let done = play(&state, steps, GRACE)?;
    let mut answer = json!({
        "steps_played": done.played,
        "steps": done.total,
        "game_frames": done.frames,
        "seconds": (done.seconds * 1000.0).round() / 1000.0,
    });
    if done.paused {
        answer["paused"] = true.into();
    }
    if done.game_stopped {
        answer["game_stopped"] = true.into();
    }
    Ok(answer)
}

fn level_editor_play_input(arguments: &str) -> ToolResult {
    match run(arguments) {
        Ok(answer) => ToolResult::json(&answer),
        Err(message) => ToolResult::error(format!("level_editor_play_input: {message}")),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level_editor_play_input",
        title: "Send input to the running game",
        description: "Press keys and mouse buttons, move the mouse and type text in the game that Play runs in the level viewport (start it with level_editor_play_control), as a person at its Game tab would. `steps` is a list in the order of their times; `seconds` counts from the first frame the running game computes after the call. The steps are played frame by frame, a key or button stays down, or up, for at least 2 frames and 34 ms, so quicker changes are played later, and every key and button the steps hold is let go when the call ends, also when it fails or the game stops, so hold a key across two steps of one call. At most 256 steps, times up to 30 seconds and 1000 characters of text; one call at a time; the call waits up to 10 seconds, and 75 ms a step, longer than its last time. `text` reaches the game's text boxes and presses no key. The first mouse_move since the game started tells it where the pointer is; each later one moves it by the difference. A paused game reads none of the input until it is resumed or stepped; the answer then says `paused`. A game in its own window (multiplayer, or a project whose code the editor cannot load) is not covered. Returns how many steps reached the game, how many frames and seconds it took, and `game_stopped` when the game ended after the last step. To see the result, use viewport_screenshot with camera \"play\" or logs_query.",
        input_schema: r#"{"type":"object","required":["steps"],"properties":{"steps":{"type":"array","minItems":1,"maxItems":256,"description":"What to do, in the order of `seconds`.","items":{"type":"object","required":["seconds","action"],"additionalProperties":false,"properties":{"seconds":{"type":"number","minimum":0,"maximum":30,"description":"When, from the start of the playback. Equal times are sent in one frame."},"action":{"type":"string","enum":["key_down","key_up","mouse_down","mouse_up","mouse_move","text"],"description":"What the step does."},"key":{"type":"string","description":"For key_down and key_up: w, space, up, enter, KeyW, ShiftLeft, ControlLeft, Digit1, F1 and so on."},"button":{"type":"string","enum":["left","right","middle","back","forward"],"description":"For mouse_down and mouse_up. It happens where the last mouse_move put the pointer."},"x":{"type":"number","minimum":0,"maximum":1,"description":"For mouse_move: across the game's picture, 0 left to 1 right."},"y":{"type":"number","minimum":0,"maximum":1,"description":"For mouse_move: down the game's picture, 0 top to 1 bottom."},"text":{"type":"string","description":"For text: what is typed."}}}},"viewport":{"type":"string","description":"Which level's game: the path of an open .level file. Omitted: the only open level."}}}"#,
        annotations: Annotations::WRITES,
        call: level_editor_play_input,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LevelEditorState;

    fn steps(json: Value) -> Result<Vec<PlayStep>, String> {
        let arguments: Arguments =
            serde_json::from_value(json!({ "steps": json })).map_err(|e| e.to_string())?;
        plan(&arguments.steps)
    }

    fn key_w(seconds: f64) -> Value {
        json!({ "seconds": seconds, "action": "key_down", "key": "w" })
    }

    fn one_step() -> Vec<PlayStep> {
        steps(json!([key_w(0.0)])).unwrap()
    }

    fn editor(playing: bool) -> EditorState {
        let state: EditorState = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().play.pie.active = playing;
        state
    }

    fn take(state: &EditorState) -> PlayInput {
        loop {
            if let Some(call) = state.write().play.pie.pending_input.take() {
                return call;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn each_step_becomes_the_events_a_persons_input_does() {
        let planned = steps(json!([
            key_w(0.0),
            { "seconds": 0.5, "action": "key_up", "key": "KeyW" },
            { "seconds": 0.5, "action": "mouse_move", "x": 0.25, "y": 1 },
            { "seconds": 1, "action": "mouse_down", "button": "right" },
            { "seconds": 1, "action": "text", "text": "hé" },
        ]))
        .unwrap();
        let sent: Vec<(u64, u32, u32, u32)> = planned
            .iter()
            .flat_map(|step| {
                step.events.iter().map(|e| {
                    let at = step.at.as_millis() as u64;
                    (at, e.kind, e.button_or_key, e.pressed)
                })
            })
            .collect();
        assert_eq!(
            sent,
            [
                (0, input_kind::KEY, 41, 1),
                (500, input_kind::KEY, 41, 0),
                (500, input_kind::MOUSE_MOVE, 0, 0),
                (1000, input_kind::MOUSE_BUTTON, 1, 1),
                (1000, input_kind::TEXT, u32::from('h'), 0),
                (1000, input_kind::TEXT, u32::from('é'), 0),
            ]
        );
        let moved = planned[2].events[0];
        assert_eq!((moved.x, moved.y), (0.25, 1.0));
    }

    #[test]
    fn key_names_are_the_engines_or_the_short_ones() {
        for (name, code) in [("w", 41), ("KeyW", 41), ("SPACE", 62), ("shiftright", 61)] {
            assert_eq!(key_code(name), Some(code), "{name}");
        }
        assert_eq!(key_code("jump"), None);
        assert_eq!(key_code(""), None);
    }

    #[test]
    fn bad_steps_are_refused_with_the_step_and_the_reason() {
        let refused = [
            (json!([]), "1 to 256"),
            (Value::Array(vec![key_w(0.0); MAX_STEPS + 1]), "1 to 256"),
            (
                json!([key_w(1.0), key_w(0.5)]),
                "step 2: `seconds` goes backwards",
            ),
            (json!([key_w(30.5)]), "0 to 30"),
            (json!([key_w(-1.0)]), "0 to 30"),
            (
                json!([{"seconds": 0, "action": "key_down", "key": "jump"}]),
                "unknown key",
            ),
            (json!([{"seconds": 0, "action": "key_down"}]), "needs `key`"),
            (
                json!([{"seconds": 0, "action": "text", "text": "a", "key": "w"}]),
                "takes no `key`",
            ),
            (
                json!([{"seconds": 0, "action": "mouse_up", "button": "wheel"}]),
                "unknown button",
            ),
            (
                json!([{"seconds": 0, "action": "mouse_move", "x": 2, "y": 0}]),
                "0 to 1",
            ),
            (
                json!([{"seconds": 0, "action": "text", "text": "a".repeat(MAX_CHARACTERS + 1)}]),
                "characters",
            ),
            (
                json!([{"seconds": 0, "action": "wheel"}]),
                "unknown variant",
            ),
        ];
        for (input, reason) in refused {
            let error = steps(input).unwrap_err();
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }

    #[test]
    fn no_running_game_is_an_error_not_a_wait() {
        let state = editor(false);
        let error = play(&state, one_step(), GRACE).unwrap_err();
        assert!(error.contains("no game is running"), "{error}");
        assert!(error.contains("own window"), "{error}");
        state.write().play.pie.building = true;
        let error = play(&state, one_step(), GRACE).unwrap_err();
        assert!(error.contains("still being built"), "{error}");
        let stopping = editor(true);
        stopping.write().play.pie.stop_requested = true;
        assert!(play(&stopping, one_step(), GRACE).is_err());
        assert!(state.read().play.pie.pending_input.is_none());
    }

    #[test]
    fn a_second_call_is_refused_while_one_plays() {
        let state = editor(true);
        let first = {
            let state = state.clone();
            std::thread::spawn(move || play(&state, one_step(), Duration::from_secs(60)))
        };
        let call = take(&state);
        let error = play(&state, one_step(), GRACE).unwrap_err();
        assert!(error.contains("another call"), "{error}");
        let done = PlayInputOutcome {
            played: 1,
            total: 1,
            frames: 2,
            seconds: 0.03,
            paused: false,
            game_stopped: false,
        };
        call.reply.send(Ok(done)).unwrap();
        assert_eq!(first.join().unwrap().unwrap().frames, 2);
        // Once the tab has let the call go, the next one is taken.
        drop(call);
        let error = play(&state, one_step(), Duration::from_millis(20)).unwrap_err();
        assert!(error.contains("did not take the input"), "{error}");
    }

    #[test]
    fn a_tab_that_never_takes_the_input_gets_it_withdrawn() {
        let state = editor(true);
        let error = play(&state, one_step(), Duration::from_millis(20)).unwrap_err();
        assert!(error.contains("nothing was played"), "{error}");
        assert!(state.read().play.pie.pending_input.is_none());
    }

    #[test]
    fn a_caller_that_gives_up_tells_the_tab_and_passes_on_its_answer() {
        let state = editor(true);
        let tab = {
            let state = state.clone();
            std::thread::spawn(move || {
                let call = take(&state);
                while !call.cancel.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                call.reply.send(Err("let go after 0 of 1".into())).unwrap();
            })
        };
        let error = play(&state, one_step(), Duration::from_millis(500)).unwrap_err();
        tab.join().unwrap();
        assert_eq!(error, "let go after 0 of 1");
    }

    #[test]
    fn the_tool_is_registered_with_a_schema_of_its_arguments() {
        let tool = pulsar_plugins::registered::<McpToolRegistration>()
            .find(|tool| tool.name == "level_editor_play_input")
            .unwrap();
        let schema: Value = serde_json::from_str(tool.input_schema).unwrap();
        let steps = &schema["properties"]["steps"];
        assert_eq!(steps["maxItems"], MAX_STEPS);
        assert_eq!(
            steps["items"]["properties"]["seconds"]["maximum"].as_f64(),
            Some(MAX_SECONDS)
        );
    }
}
