//! `level_editor_play_inspect`: what the game that Play runs in the level
//! viewport holds, without stopping it.
//!
//! The call leaves a [`PlayInspect`] in the play state under one short write
//! lock and waits on a channel with a limit. The Game tab passes it to the
//! game's thread, which answers between two frames and holds a call that waits
//! for a condition (`ui::viewport::game_viewport::inspecting`). A game in its
//! own window has no Game tab, and is not covered.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use pulsar_game_link::query::{Condition, Inspect, MAX_DETAILED, MAX_LISTED};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde::Deserialize;
use serde_json::Value;

use super::screenshot_tool::EditorState;
use crate::state::{PieControl, PlayInspect};

/// How long a wait is when the call names no limit, and the longest.
const DEFAULT_WAIT: f64 = 10.0;
const MAX_WAIT: f64 = 60.0;
/// How long past its wait a call waits to hear from the game.
pub(super) const GRACE: Duration = Duration::from_secs(10);
/// The most calls waiting for the game at once.
pub(super) const MAX_CALLS: usize = 4;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Arguments {
    #[serde(default)]
    objects: Vec<String>,
    #[serde(default)]
    name_contains: Option<String>,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    wait_for: Option<Condition>,
    #[serde(default)]
    wait_seconds: Option<f64>,
    #[serde(default)]
    viewport: Option<PathBuf>,
}

/// The query and the wait the arguments ask for.
fn plan(mut arguments: Arguments) -> Result<(Inspect, Duration), String> {
    if arguments.objects.len() > MAX_DETAILED {
        return Err(format!(
            "`objects` takes at most {MAX_DETAILED} (got {})",
            arguments.objects.len()
        ));
    }
    if let Some(limit) = arguments.limit {
        if limit == 0 || limit > MAX_LISTED {
            return Err(format!("`limit` must be 1 to {MAX_LISTED}"));
        }
    }
    if let Some(condition) = &mut arguments.wait_for {
        condition.check().map_err(|e| format!("`wait_for`: {e}"))?;
        // Found by the game, not named by a caller.
        condition.pinned = None;
    }
    let wait = match arguments.wait_seconds {
        Some(_) if arguments.wait_for.is_none() => {
            return Err("`wait_seconds` is the limit of `wait_for`, which is not given".into())
        }
        Some(seconds) if !(0.0..=MAX_WAIT).contains(&seconds) => {
            return Err(format!("`wait_seconds` must be 0 to {MAX_WAIT}"))
        }
        seconds => Duration::from_secs_f64(seconds.unwrap_or(DEFAULT_WAIT)),
    };
    let query = Inspect {
        objects: arguments.objects,
        name_contains: arguments.name_contains,
        class: arguments.class,
        offset: arguments.offset,
        limit: arguments.limit.unwrap_or(0),
        condition: arguments.wait_for,
        only_when_met: false,
    };
    let wait = if query.condition.is_some() {
        wait
    } else {
        Duration::ZERO
    };
    Ok((query, wait))
}

/// Refuse without a running game, or when too many wait for it; else count the
/// call that `held` stands for until it is dropped.
pub(super) fn admit(pie: &mut PieControl, held: &Arc<AtomicBool>) -> Result<(), String> {
    if !pie.active || pie.stop_requested || pie.restore_after_stop {
        return Err(if pie.building || pie.pending_start.is_some() {
            "the game is still being built or started; try again when \
             level_editor_query_scene says `play.running`"
        } else {
            "no game is running in this level's viewport; start Play first \
             (level_editor_play_control). A game in its own window is not covered by this tool"
        }
        .into());
    }
    pie.inspect_calls.retain(|call| call.strong_count() > 0);
    if pie.inspect_calls.len() >= MAX_CALLS {
        return Err("too many calls wait for the game; try again when they answer".into());
    }
    pie.inspect_calls.push(Arc::downgrade(held));
    Ok(())
}

/// Hand the read to the Game tab and wait for the game's answer, `grace`
/// longer than the wait it asks for.
fn inspect(
    state: &EditorState,
    query: Inspect,
    wait: Duration,
    grace: Duration,
) -> Result<Value, String> {
    let (reply, answer) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut state = state.write();
        let pie = &mut state.play.pie;
        admit(pie, &cancel)?;
        pie.pending_inspects.push(PlayInspect {
            query,
            wait,
            cancel: cancel.clone(),
            reply,
        });
    }
    match answer.recv_timeout(wait + grace) {
        Ok(result) => result,
        Err(RecvTimeoutError::Disconnected) => {
            Err("the game ended before it answered (Play stopped, restarted or failed)".into())
        }
        Err(RecvTimeoutError::Timeout) => {
            cancel.store(true, Ordering::Relaxed);
            state
                .write()
                .play
                .pie
                .pending_inspects
                .retain(|call| !Arc::ptr_eq(&call.cancel, &cancel));
            Err(format!(
                "the game did not answer within {} s (is it still loading, stuck in a frame, or \
                 the editor busy?)",
                (wait + grace).as_secs()
            ))
        }
    }
}

fn run(arguments: &str) -> Result<Value, String> {
    let arguments: Arguments = serde_json::from_str(arguments)
        .map_err(|e| format!("the arguments are not understood: {e}"))?;
    let viewport = arguments.viewport.clone();
    let (query, wait) = plan(arguments)?;
    let state = super::sessions::find_editor(viewport.as_deref())?;
    inspect(&state, query, wait, GRACE)
}

fn level_editor_play_inspect(arguments: &str) -> ToolResult {
    match run(arguments) {
        Ok(answer) => ToolResult::json(&answer),
        Err(message) => ToolResult::error(format!("level_editor_play_inspect: {message}")),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level_editor_play_inspect",
        title: "Read the running game",
        description: "Read the game that Play runs in the level viewport (start it with level_editor_play_control) without stopping it, between two of its frames. Without `objects` it lists the game's objects with id, name, class, world position and rotation (100 a call, at most 200; `offset` for the rest; `name_contains` and `class` narrow the list). With `objects` (ids or names, at most 16) it gives those objects' script variables and component fields, and no list unless `name_contains`, `class`, `limit` or an `offset` above 0 is given; a name that several objects have reads each of them (16 objects a call at most, `objects_not_read` counts the rest), a name with none is in `missing`. With `wait_for`, a variable or a component field of one object compared with `value`, the call waits until it holds, looking after every frame (for an object that is not in the game yet, every 100 ms), at most `wait_seconds` (10 if not given, at most 60), and then answers as above with `condition.met` (true or false), `condition.current` and, unless `wait_seconds` is 0, `waited_seconds`. A wait goes on while the object, the component or an entry deeper in a field path is not there yet; a variable or a component's field that does not exist fails at once. `equals` is exact, so compare a number with a fraction by `greater` or `less`. A value that is an object is its id. When Play stops or the game quits during a wait, the answer has `game_ended`. A paused game (`paused`) does not change until it is resumed or stepped. Lists, maps and a component's fields past 50 entries and strings past 500 characters are cut (`cut`). The variables and fields in `details` take at most 32 KiB together, and `condition.current` as much; a value that does not fit reads `<left out for size>` (`left_out_for_size` counts them: name fewer objects). A value too big by itself is not shown; `wait_for` with a deeper `field` path reads part of a component's field. The list of objects is not counted. Variables are those of an object's script; what compiled code keeps outside a component's fields is not read. A game in its own window (multiplayer, or a project whose code the editor cannot load) is not covered. It changes nothing.",
        input_schema: r#"{"type":"object","additionalProperties":false,"properties":{"objects":{"type":"array","maxItems":16,"description":"Ids or names of the objects whose variables and component fields are wanted.","items":{"type":"string"}},"name_contains":{"type":"string","description":"List only objects whose name contains this, case ignored."},"class":{"type":"string","description":"List only objects of this class."},"offset":{"type":"integer","minimum":0,"description":"Skip this many objects of the list."},"limit":{"type":"integer","minimum":1,"maximum":200,"description":"The most objects listed. Default 100."},"wait_for":{"type":"object","description":"Wait until this holds. Give `variable`, or `component` and `field`.","required":["object","op","value"],"additionalProperties":false,"properties":{"object":{"type":"string","description":"The object's id or name."},"variable":{"type":"string","description":"A script variable of the object."},"component":{"type":"string","description":"A component class of the object, e.g. from `details`."},"field":{"type":"string","description":"A field of that component; dots reach into it, e.g. color.0."},"op":{"type":"string","enum":["equals","not_equals","greater","greater_or_equal","less","less_or_equal"],"description":"How the value now is compared with `value`."},"value":{"description":"What to compare with. A number for greater and less."}}},"wait_seconds":{"type":"number","minimum":0,"maximum":60,"description":"How long `wait_for` waits at most. Default 10."},"viewport":{"type":"string","description":"Which level's game: the path of an open .level file. Omitted: the only open level."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: level_editor_play_inspect,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::LevelEditorState;

    fn planned(arguments: Value) -> Result<(Inspect, Duration), String> {
        plan(serde_json::from_value(arguments).map_err(|e| e.to_string())?)
    }

    fn editor(playing: bool) -> EditorState {
        let state: EditorState = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().play.pie.active = playing;
        state
    }

    fn take(state: &EditorState) -> PlayInspect {
        loop {
            if let Some(call) = state.write().play.pie.pending_inspects.pop() {
                return call;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_wait_has_a_limit_and_belongs_to_a_condition() {
        let condition = json!({ "object": "a", "variable": "n", "op": "equals", "value": 1 });
        let (query, wait) = planned(json!({ "wait_for": condition })).unwrap();
        assert!(query.condition.is_some());
        assert_eq!(wait, Duration::from_secs(10));
        assert_eq!(planned(json!({})).unwrap().1, Duration::ZERO);
        for (arguments, reason) in [
            (json!({ "wait_seconds": 1 }), "not given"),
            (
                json!({ "wait_for": condition, "wait_seconds": 61 }),
                "0 to 60",
            ),
            (json!({ "limit": 0 }), "1 to 200"),
            (json!({ "objects": vec!["a"; 17] }), "at most 16"),
            (
                json!({ "wait_for": { "object": "a", "op": "equals", "value": 1 } }),
                "`variable`",
            ),
            (json!({ "write": true }), "unknown field"),
        ] {
            let error = planned(arguments).unwrap_err();
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }

    #[test]
    fn no_running_game_is_an_error_not_a_wait() {
        let state = editor(false);
        let error = inspect(&state, Inspect::default(), Duration::ZERO, GRACE).unwrap_err();
        assert!(error.contains("no game is running"), "{error}");
        assert!(error.contains("own window"), "{error}");
        state.write().play.pie.building = true;
        let error = inspect(&state, Inspect::default(), Duration::ZERO, GRACE).unwrap_err();
        assert!(error.contains("still being built"), "{error}");
        assert!(state.read().play.pie.pending_inspects.is_empty());
    }

    #[test]
    fn a_game_that_drops_the_call_ends_it_and_a_silent_one_gets_it_withdrawn() {
        let state = editor(true);
        let game = {
            let state = state.clone();
            std::thread::spawn(move || drop(take(&state)))
        };
        let error = inspect(&state, Inspect::default(), Duration::ZERO, GRACE).unwrap_err();
        assert!(error.contains("ended before it answered"), "{error}");
        game.join().unwrap();

        let error = inspect(
            &state,
            Inspect::default(),
            Duration::ZERO,
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert!(error.contains("did not answer"), "{error}");
        assert!(state.read().play.pie.pending_inspects.is_empty());
    }

    #[test]
    fn reads_past_the_limit_are_refused_until_one_is_answered() {
        let state = editor(true);
        let mut held: Vec<Arc<AtomicBool>> = (0..MAX_CALLS).map(|_| Default::default()).collect();
        state.write().play.pie.inspect_calls = held.iter().map(Arc::downgrade).collect();
        let short = Duration::from_millis(20);
        let error = inspect(&state, Inspect::default(), Duration::ZERO, short).unwrap_err();
        assert!(error.contains("too many"), "{error}");
        held.pop();
        let error = inspect(&state, Inspect::default(), Duration::ZERO, short).unwrap_err();
        assert!(error.contains("did not answer"), "{error}");
    }

    #[test]
    fn the_tool_is_registered_as_reading_only_with_its_limits() {
        let tool = pulsar_plugins::registered::<McpToolRegistration>()
            .find(|tool| tool.name == "level_editor_play_inspect")
            .unwrap();
        assert!(tool.annotations.read_only && !tool.annotations.destructive);
        let schema: Value = serde_json::from_str(tool.input_schema).unwrap();
        let properties = &schema["properties"];
        assert_eq!(properties["objects"]["maxItems"], MAX_DETAILED);
        assert_eq!(properties["limit"]["maximum"], MAX_LISTED);
        assert_eq!(
            properties["wait_seconds"]["maximum"].as_f64(),
            Some(MAX_WAIT)
        );
    }
}
