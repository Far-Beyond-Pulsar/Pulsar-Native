//! The tick loop under the editor: its script debugger (a stop pauses the
//! game, and going on from it resumes), and its pause, step and events panel.

use engine_backend::scene::debug_tables;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::services::game_line::EditorLine;
use engine_backend::services::game_play;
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
        self.continue_if_resumed();
        let scene = self.scene_store.clone();
        line.answer_with(&scene, |name, about| match name {
            QUESTION => Some(answer(about, |request| self.debug_request(request))),
            game_play::QUESTION => Some(answer(about, |request| self.play_request(request))),
            _ => None,
        });
        // A resume just asked for, before this tick runs.
        self.continue_if_resumed();
        if line.is_gone() {
            self.with_scripts(|driver, world| driver.detach_debugger(world));
            self.debug_stopped = false;
            self.resume_if_stopped_here();
        } else {
            self.editor_line = Some(line);
        }
    }

    /// Resumed by the host while stopped: the stopped calls go on too.
    fn continue_if_resumed(&mut self) {
        if self.debug_stopped && !self.paused {
            self.debug_stopped = false;
            self.debug_paused = false;
            self.with_scripts(|driver, world| driver.continue_stopped(world));
        }
    }

    /// The latest events, and the level's streaming and coordinate frames: what the
    /// editor shows of a running game.
    pub(crate) fn debug_snapshot(&self) -> pulsar_events::EventsSnapshot {
        let mut snapshot = self.events.snapshot();
        let cells = self.level_streaming().map(debug_tables::cells);
        let frames = debug_tables::frames_of(&self.scene_store.read_traced().world);
        snapshot.tables = cells.into_iter().chain(frames).collect();
        snapshot
    }

    fn play_request(&mut self, request: game_play::Request) -> game_play::Reply {
        let mut events = None;
        match request {
            game_play::Request::Status => {}
            game_play::Request::Pause => self.set_paused(true),
            game_play::Request::Resume => self.set_paused(false),
            game_play::Request::Step { frames } => self.step(frames),
            game_play::Request::Events => events = Some(self.debug_snapshot()),
        }
        game_play::Reply {
            paused: self.paused,
            events,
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

/// Read the question `about` as a request, and reply with what `handle` says.
fn answer<Q: serde::de::DeserializeOwned, R: serde::Serialize>(
    about: &serde_json::Value,
    handle: impl FnOnce(Q) -> R,
) -> Result<serde_json::Value, String> {
    let request = serde_json::from_value(about.clone()).map_err(|error| error.to_string())?;
    serde_json::to_value(handle(request)).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use engine_backend::services::game_line::{self, EditorLine};
    use engine_backend::services::game_play::{self, Reply, Request};
    use pulsar_core::TickMode;

    use super::TickLoop;

    #[test]
    fn the_editor_pauses_steps_and_resumes_a_game_over_its_line() {
        let line = game_line::open_for_play("Steps").unwrap();
        let connected = EditorLine::connect_to(&line.variable().1).unwrap();
        let mut game = TickLoop::new(
            TickMode::Fixed {
                dt: Duration::from_millis(10),
            },
            1,
        );
        game.attach_editor_line(connected);
        let started = Instant::now();
        let id = loop {
            let games = game_line::play_games();
            if let Some(found) = games.iter().find(|it| it.name == "Steps") {
                break found.id;
            }
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        };
        // Tick until the answer is here; how many ticks ran meanwhile.
        let ask = |game: &mut TickLoop, request: Request| {
            let (tell, told) = std::sync::mpsc::channel();
            let about = serde_json::to_value(request).unwrap();
            game_line::ask(id, game_play::QUESTION, about, move |answer| {
                tell.send(answer).unwrap();
            });
            let before = game.ticks();
            let started = Instant::now();
            loop {
                game.tick_once();
                if let Ok(answer) = told.try_recv() {
                    let reply: Reply = serde_json::from_value(answer.unwrap()).unwrap();
                    return (reply, game.ticks() - before);
                }
                assert!(started.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(1));
            }
        };

        assert!(ask(&mut game, Request::Pause).0.paused);
        assert_eq!(ask(&mut game, Request::Status).1, 0);
        assert_eq!(ask(&mut game, Request::Step { frames: 1 }).1, 1);
        assert!(ask(&mut game, Request::Events).0.events.is_some());
        assert!(!ask(&mut game, Request::Resume).0.paused);
    }
}
