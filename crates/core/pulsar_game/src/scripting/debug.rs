//! The script debugger's end in a game: breakpoints by class and graph node,
//! the call the game is stopped in, and going on from it
//! (`engine_backend::services::script_debug`).

use engine_backend::services::script_debug::{
    ClassNodes, Frame, Object, Pin, Ran, Reply, Request, Step, Stop,
};
use pulsar_scenedb::World;
use pulsar_script_runtime::ClassBreakpoints;
use pulsar_script_vm::{DebugCommand, DebugSnapshot, Value};

use super::driver::ScriptDriver;

/// Objects listed in one reply at most.
const MAX_OBJECTS: usize = 256;
/// Characters of a value shown at most.
const MAX_VALUE: usize = 120;

/// Which stop the debugger is shown.
#[derive(Default)]
pub(crate) struct DebugCursor {
    object: Option<String>,
    serial: u64,
}

impl ScriptDriver {
    /// Set the editor's breakpoints.
    pub fn set_debug_classes(&mut self, classes: Vec<ClassNodes>) {
        let config = classes
            .into_iter()
            .map(|class| ClassBreakpoints {
                class: class.class,
                nodes: class.nodes,
                object: class.object,
                watch: class.watch,
            })
            .collect();
        self.runtime_mut().set_class_breakpoints(config);
    }

    /// Whether a call stopped since the last time this was asked.
    pub fn take_new_stops(&mut self) -> bool {
        !self.runtime_mut().take_debug_events().is_empty()
    }

    /// Answer the editor's debugger.
    pub fn debug_request(&mut self, world: &mut World, request: Request) -> Reply {
        let names: Vec<String> = request.classes.iter().map(|c| c.class.clone()).collect();
        let closed: Vec<String> = self
            .debug_classes
            .iter()
            .filter(|class| !names.contains(class))
            .cloned()
            .collect();
        self.debug_classes = names.clone();
        self.set_debug_classes(request.classes);
        self.release_classes(world, &closed);
        if let Some(command) = request.command {
            let current = self.current_stop().map(|(object, _)| object);
            if let Some(object) = current.filter(|_| command.serial == self.debug_cursor.serial) {
                let step = match command.step {
                    Step::Continue => DebugCommand::Continue,
                    Step::Into => DebugCommand::StepInto,
                    Step::Over => DebugCommand::StepOver,
                    Step::Out => DebugCommand::StepOut,
                };
                if let Err(error) = self.resume_paused(&object, 0, step, world) {
                    tracing::error!("Debugger: {error}");
                }
                // What it stops at next is another stop.
                self.debug_cursor.serial += 1;
            }
        }
        let stop = self.current_stop().map(|(object, snapshot)| {
            stop(self.debug_cursor.serial, self.object(object), snapshot)
        });
        let objects = self
            .runtime_stats()
            .into_iter()
            .map(|stats| Object {
                id: stats.object_id,
                class: bare(&stats.class),
            })
            .filter(|object| names.contains(&object.class))
            .take(MAX_OBJECTS)
            .collect();
        let ran = self
            .runtime_mut()
            .take_ran_nodes()
            .into_iter()
            .map(|(class, nodes)| Ran {
                class,
                nodes: nodes.into_iter().collect(),
            })
            .collect();
        Reply { objects, stop, ran }
    }

    /// Let the objects of `classes` go on: the debugger does not look at them
    /// any more (their Blueprint editor closed), so nobody could continue
    /// them.
    fn release_classes(&mut self, world: &mut World, classes: &[String]) {
        if classes.is_empty() {
            return;
        }
        let gone: Vec<_> = self
            .runtime_stats()
            .into_iter()
            .filter(|stats| classes.contains(&bare(&stats.class)))
            .map(|stats| (stats.object_id, stats.paused_calls))
            .collect();
        for (object, paused_calls) in gone {
            // A step in progress would stop it again later.
            self.runtime_mut().reset_debugger(&object);
            // Last first: a call keeps its place when it stops again.
            for index in (0..paused_calls).rev() {
                let resumed = self.resume_paused(&object, index, DebugCommand::Continue, world);
                if let Err(error) = resumed {
                    tracing::error!("Debugger: {error}");
                }
            }
        }
        self.debug_cursor.serial += 1;
    }

    /// Continue every stopped call: the game was resumed past them. One that
    /// stops again stays stopped, and pauses the game at the next tick's end.
    pub fn continue_stopped(&mut self, world: &mut World) {
        for stats in self.runtime_stats() {
            // Last first: a call keeps its place when it stops again.
            for index in (0..stats.paused_calls).rev() {
                let resumed =
                    self.resume_paused(&stats.object_id, index, DebugCommand::Continue, world);
                if let Err(error) = resumed {
                    tracing::error!("Debugger: {error}");
                }
            }
        }
        self.debug_cursor.serial += 1;
    }

    /// The editor is gone: drop its breakpoints and let stopped calls finish.
    pub fn detach_debugger(&mut self, world: &mut World) {
        let stopped = self.runtime_mut().clear_debugging();
        for object in stopped {
            if let Err(error) = self.resume_paused(&object, 0, DebugCommand::Continue, world) {
                tracing::error!("Debugger: {error}");
            }
        }
    }

    /// The stopped call the debugger is shown: the same object's while it has
    /// one, so stepping stays with it.
    fn current_stop(&mut self) -> Option<(String, DebugSnapshot)> {
        if let Some(object) = &self.debug_cursor.object {
            if let Some(snapshot) = self.debug_snapshot(object, 0) {
                return Some((object.clone(), snapshot.clone()));
            }
        }
        let next = self
            .runtime_stats()
            .into_iter()
            .find(|s| s.paused_calls > 0)?;
        let snapshot = self.debug_snapshot(&next.object_id, 0)?.clone();
        self.debug_cursor.object = Some(next.object_id.clone());
        self.debug_cursor.serial += 1;
        Some((next.object_id, snapshot))
    }

    fn object(&self, id: String) -> Object {
        let class = self.runtime().class_of(&id).map(bare).unwrap_or_default();
        Object { id, class }
    }
}

fn bare(class: &str) -> String {
    class.strip_suffix(".class").unwrap_or(class).to_owned()
}

fn shown(value: &Value) -> String {
    let text = match value {
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
        Value::Str(value) => format!("\"{value}\""),
        other => format!("{other:?}"),
    };
    match text.char_indices().nth(MAX_VALUE) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

fn stop(serial: u64, object: Object, snapshot: DebugSnapshot) -> Stop {
    let pins = snapshot
        .call_stack
        .last()
        .map(|frame| {
            frame
                .output_values
                .iter()
                .map(|output| Pin {
                    node: output.node.clone(),
                    pin: output.pin.clone(),
                    value: shown(&output.value),
                })
                .collect()
        })
        .unwrap_or_default();
    Stop {
        serial,
        object,
        frames: snapshot
            .call_stack
            .into_iter()
            .map(|frame| Frame {
                function: frame.function,
                node: frame
                    .location
                    .and_then(|l| (!l.node.is_empty()).then_some(l.node)),
            })
            .collect(),
        pins,
        variables: snapshot
            .instance_variables
            .iter()
            .map(|(name, value)| (name.clone(), shown(value)))
            .collect(),
    }
}
