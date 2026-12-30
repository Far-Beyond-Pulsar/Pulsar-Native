//! The tick loop under the editor's script debugger: a stop pauses the game,
//! and going on from it resumes.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::services::game_line::EditorLine;
use engine_backend::services::script_debug::{Reply, Request, QUESTION};

use super::TickLoop;

impl TickLoop {
    /// Answer the editor over `line`, between ticks.
    pub(crate) fn attach_editor_line(&mut self, mut line: EditorLine) {
        // Before anything else runs, so `begin_play` can stop too.
        if let Some(greeting) = line.take_greeting() {
            match serde_json::from_value::<Request>(greeting) {
                Ok(request) => {
                    self.debug_request(request);
                }
                Err(error) => tracing::warn!("Debugger greeting not understood: {error}"),
            }
        }
        self.editor_line = Some(line);
    }

    /// What was asked since the last tick.
    pub(super) fn answer_editor(&mut self) {
        let Some(line) = self.editor_line.take() else {
            return;
        };
        // Resumed by the host while stopped: the stopped calls go on too.
        if self.debug_stopped && !self.paused {
            self.debug_stopped = false;
            self.debug_paused = false;
            self.with_scripts(|driver, world| driver.continue_stopped(world));
        }
        let scene = self.scene_store.clone();
        line.answer_with(&scene, |name, about| {
            (name == QUESTION).then(|| {
                let request = serde_json::from_value::<Request>(about.clone())
                    .map_err(|error| error.to_string())?;
                serde_json::to_value(self.debug_request(request)).map_err(|error| error.to_string())
            })
        });
        if line.is_gone() {
            self.with_scripts(|driver, world| driver.detach_debugger(world));
            self.debug_stopped = false;
            self.resume_if_stopped_here();
        } else {
            self.editor_line = Some(line);
        }
    }

    /// Pause when a script stopped at a breakpoint or a step.
    pub(super) fn pause_on_debug_stop(&mut self) {
        let stopped = self.scripts.as_ref().is_some_and(|driver| {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take_new_stops()
        });
        if !stopped {
            return;
        }
        // Also while the game is paused already (a stepped frame): resuming it
        // has to continue the stopped call.
        self.debug_stopped = true;
        if !self.paused {
            self.set_paused(true);
            self.debug_paused = true;
        }
    }

    fn debug_request(&mut self, request: Request) -> Reply {
        let reply = self
            .with_scripts(|driver, world| driver.debug_request(world, request))
            .unwrap_or_default();
        // A step or a continue may have stopped elsewhere.
        self.pause_on_debug_stop();
        if reply.stop.is_none() {
            self.debug_stopped = false;
            self.resume_if_stopped_here();
        }
        reply
    }

    /// Resume, if it was the debugger that paused.
    fn resume_if_stopped_here(&mut self) {
        if std::mem::take(&mut self.debug_paused) {
            self.set_paused(false);
        }
    }

    fn with_scripts<R>(
        &mut self,
        run: impl FnOnce(&mut crate::scripting::ScriptDriver, &mut pulsar_scenedb::World) -> R,
    ) -> Option<R> {
        let driver = self.scripts.clone()?;
        let mut driver = driver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut store = self.scene_store.write_traced();
        Some(run(&mut driver, &mut store.world))
    }
}
