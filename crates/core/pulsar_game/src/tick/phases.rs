//! The phases of one [`TickLoop`] tick, in the order `run_tick` runs them.
//!
//! Each takes the store's lock for its own short stretch and drops it before
//! returning, per the locking protocol on [`TickLoop`]. Those that run over all
//! of a kind (animation, physics, the components, the scripts with what plugins
//! do among them, the notifies) or have a budget of time (streaming) take a turn
//! with the scene for it (`engine_backend::scene::lock`), so a frame that is
//! reading the scene does not wait for one after the other.

use super::{TickLoop, MAX_KEPT_PROBLEMS};
use engine_backend::scene::frames::{self, FrameError, FrameTime, KeptFrames};
use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_core::GameTime;
use std::sync::Arc;

/// [`TickLoop::start_frame_time`] was called for a level that is not there yet.
pub(super) struct FramesStarted {
    /// The time it was.
    before: FrameTime,
    /// Whether the host had kept poses.
    has_kept: bool,
}

fn say(problems: Vec<FrameError>) {
    for problem in problems {
        tracing::warn!("{problem}");
    }
}

impl TickLoop {
    /// Starts watching for moves of fixed objects, once per loop.
    pub(super) fn ensure_static_move_watch(&mut self) {
        if self.static_moves.is_none() {
            let store = self.scene_store.read_traced();
            self.static_moves = Some(helio_component::StaticMoveWatch::new(&store.world));
        }
    }

    /// This loop plays a new game: the frames of its world stay where they are,
    /// and it is time 0. Before anything of the game is set up.
    pub(crate) fn begin_new_game(&mut self) {
        frames::restart_time(&mut self.scene_store.write_traced().world);
    }

    /// The game goes on at `time`, with the frames as `kept` has them: for a
    /// saved world, and for a server or client that joins a world whose clock is
    /// further on. A time given before with
    /// [`set_frame_time`](Self::set_frame_time) counts no more.
    ///
    /// Before the level is loaded, while it is, or after: the frames get their
    /// poses when they are all there, before what is around them is brought in.
    /// Poses that came from the machine that leads a frame, and later ones, are
    /// not touched (`engine_backend::scene::frames::put_back_frames`).
    ///
    /// When a level is played, ask for the next one first: without that, this is
    /// for the level that is played. When the load fails, what was said here is
    /// over: say it again for the next one.
    pub fn start_frame_time(&mut self, time: FrameTime, kept: Option<KeptFrames>) {
        (self.frame_time, self.frames_to_come) = (None, None);
        if self.levels.is_before_another() {
            // The level that will be left has its own time until then.
            self.frames_to_come = Some((time, kept));
            return;
        }
        if !self.levels.has_level() {
            let before = frames::frame_time(&self.scene_store.read_traced().world);
            let started = self.frames_started.get_or_insert(FramesStarted {
                before,
                has_kept: false,
            });
            started.has_kept |= kept.is_some();
        }
        self.go_on_at(time, kept);
    }

    fn go_on_at(&mut self, time: FrameTime, kept: Option<KeptFrames>) {
        let world = &mut self.scene_store.write_traced().world;
        frames::set_time(world, time);
        if let Some(kept) = kept {
            say(frames::put_back_frames(world, kept));
        }
    }

    /// The last level has gone, and the objects of the next one come: poses wait
    /// until [`settle_frames`](Self::settle_frames). `saved`: what the save that
    /// is loaded has of them. What the host said for this level goes before it,
    /// and a time it gave for this tick still counts.
    pub(super) fn expect_frames(&mut self, saved: Option<KeptFrames>) {
        if let Some((time, kept)) = self.frames_to_come.take() {
            self.go_on_at(time, kept.or(saved));
        } else if let Some(saved) = saved {
            match self.frames_started.as_ref().map(|it| it.has_kept) {
                None => self.go_on_at(saved.time, Some(saved)),
                Some(false) => {
                    let world = &mut self.scene_store.write_traced().world;
                    say(frames::put_back_frames(world, saved));
                }
                Some(true) => {}
            }
        }
        frames::hold_poses(&self.scene_store.read_traced().world);
    }

    /// The objects of a level are there, with their parents and saved values:
    /// its frames go to where they are now, before what is around them is
    /// chosen. The shared clock went on while the level was loaded.
    pub(super) fn settle_frames(&mut self) {
        self.frames_started = None;
        let world = &mut self.scene_store.write_traced().world;
        // Not a time for the level after this one.
        let now = self.frame_time.filter(|_| self.frames_to_come.is_none());
        if let Some(now) = now.filter(|now| *now > frames::frame_time(world)) {
            frames::set_time(world, now);
        }
        say(frames::let_poses_in(world));
    }

    /// The level that was asked for does not come, and there is no other: it is
    /// as before [`start_frame_time`](Self::start_frame_time).
    pub(super) fn forget_start(&mut self) {
        let world = &mut self.scene_store.write_traced().world;
        frames::forget_kept(world);
        if let Some(started) = self.frames_started.take() {
            self.frame_time = None;
            frames::set_time(world, started.before);
        }
    }

    /// The next tick is at `time`: for a host whose clock is shared with others.
    /// Every server gives the time that is corrected by the shared clock, and a
    /// client the time it shows. Without it, and when it is not called again
    /// before a tick, time goes on by that tick's length. It never goes back.
    pub fn set_frame_time(&mut self, time: FrameTime) {
        self.frame_time = Some(time);
    }

    /// Game time goes on by `step`, or to what the host said, and with it the
    /// frames that move by themselves (`engine_backend::scene::frames::pose`).
    /// Not while the game is paused or a level is partly in the world: no tick
    /// gets here then.
    pub(super) fn pass_frame_time(&mut self, step: std::time::Duration) {
        profiling::profile_scope!("TickLoop::pass_frame_time");
        // While the next level is loaded, the host may give that one's time.
        let told = match self.frames_to_come {
            Some(_) => None,
            None => self.frame_time.take(),
        };
        let (to, at_rest) = {
            let world = &self.scene_store.read_traced().world;
            let to = told.unwrap_or_else(|| frames::frame_time(world).after(step));
            (to, frames::pass_time_to_at_rest(world, to))
        };
        if at_rest {
            return;
        }
        let world = &mut self.scene_store.write_in_turn().world;
        say(frames::pass_time_to(world, to));
    }

    /// The input sample point: the mouse motion the OS thread accumulated
    /// since the last tick becomes one `MouseMoved`, queued ahead of the
    /// input flush that delivers it.
    pub(super) fn sample_pointer(&self) {
        let Some(sample) = self.pointer.as_ref().and_then(|p| p.drain()) else {
            return;
        };
        self.events.publish(
            pulsar_events::gamma::Channel::Global,
            pulsar_events::builtin::MouseMoved {
                x: sample.x,
                y: sample.y,
                dx: sample.dx,
                dy: sample.dy,
            },
        );
    }

    /// Flush 1 (after input): input published since the last tick
    /// (`publish_input`, PIE input forwarding) and anything else queued
    /// between ticks.
    pub(super) fn flush_after_input(&self) {
        profiling::profile_scope!("TickLoop::flush_after_input");
        self.events.flush(pulsar_events::FlushPoint::AfterInput);
    }

    /// Animation. Every live skeletal mesh component advances its
    /// animation instance and publishes its pose and GPU palettes *before* the
    /// schedule, so physics (which runs inside it) reads this frame's pose.
    /// Parameters and Montage commands written by scripts later in the frame
    /// apply at the next frame's animation phase.
    ///
    /// A frame that waits for the scene is drawn between two pieces of it
    /// (`game_hooks::Pieces`).
    pub(super) fn run_before_systems(&self, time: GameTime) {
        profiling::profile_scope!("TickLoop::before_systems");
        let mut store = self.scene_store.write_in_turn();
        for phase in engine_backend::scene::game_hooks::tick_phases() {
            if let Some(before_systems) = phase.before_systems {
                let mut pieces = before_systems(time.delta.as_secs_f32());
                while pieces(&mut store.world).is_continue() {
                    store = store.give_way();
                }
            }
        }
    }

    /// ECS systems. Short write scope -- the renderer takes this
    /// same lock every frame to step the scene and flush its GPU mirror, so
    /// nothing here may hold it across phases.
    pub(super) fn run_schedule(&mut self, time: pulsar_scenedb::GameTime) {
        profiling::profile_scope!("TickLoop::schedule");
        let mut store = self.scene_store.write_in_turn();
        self.schedule.run(&mut store.world, time);
    }

    /// Macro-registered native component callbacks. The
    /// registry resolves each component through a typed SceneDB query and
    /// calls it while borrowing the authoritative row in place. This is
    /// deliberately separate from renderer synchronization and owns no
    /// component copies. The callback contract forbids re-entering World
    /// while its component borrow is held.
    pub(super) fn run_component_phase(&mut self, time: GameTime) {
        profiling::profile_scope!("TickLoop::component_phase");
        let scene_identity = Arc::as_ptr(&self.scene_store) as usize;
        self.ensure_actor_bank();
        self.publish_player_folder();
        if let Some(inbox) = &self.class_inbox {
            if self
                .component_runtime
                .scope()
                .resource::<pulsar_class::ClassInbox>()
                .is_none()
            {
                self.component_runtime
                    .scope_mut()
                    .insert_resource(inbox.clone());
            }
        }
        let mut store = self.scene_store.write_in_turn();
        self.view_targets
            .advance(&store.world, time.delta.as_secs_f32());
        let looks = self.view_targets.local_view();
        let player = looks.target();
        // The player flew off and is back in the character, here now.
        if let Some(position) = self.control.take_landing() {
            use engine_backend::scene::Transform;
            if let Some(transform) =
                player.and_then(|player| store.world.get_mut::<Transform>(player))
            {
                { transform }.get_mut().position = position.to_array();
            }
        }
        let ejected = self.control.is_ejected();
        // The point of view this tick's component systems see (none while the
        // host's free camera shows the game).
        let seen = || {
            self.head_view.get().or_else(|| {
                let camera = crate::camera_selection::select_world_camera(&store, looks)?;
                Some(pulsar_component_lifecycle::ViewPose {
                    position: camera.position.to_array(),
                    forward: camera.forward.to_array(),
                    up: camera.up.to_array(),
                })
            })
        };
        let view = (!ejected).then(seen).flatten();
        let scope = self.component_runtime.scope_mut();
        // For Rust classes (`Cx::set_view_target`).
        scope.insert_resource(self.view_targets.clone());
        // For Rust classes (`Cx::save_game`, `Cx::load_game`).
        scope.insert_resource(self.control.clone());
        match view {
            Some(view) => {
                scope.insert_resource(view);
            }
            None => {
                scope.remove_resource::<pulsar_component_lifecycle::ViewPose>();
            }
        }
        // In a menu (`InputMode::Ui`), or while the player flies the free
        // camera, the input runtime reads no device. While something stages the
        // game it reads only what that lets through.
        let held = if ejected || self.control.input_mode() == crate::game_control::InputMode::Ui {
            Some(Vec::new())
        } else {
            pulsar_world_registry::pulsar_scene_model::presentation::get(&store.world)
                .and_then(|presentation| presentation.input_passthrough())
        };
        self.control.set_input_locked(
            pulsar_world_registry::pulsar_scene_model::presentation::get(&store.world).is_some_and(
                |presentation| presentation.input_locked() || presentation.game_paused(),
            ),
        );
        match held {
            Some(passthrough) => {
                scope.insert_resource(pulsar_world_registry::GameplayInputSuppressed {
                    passthrough,
                });
            }
            None => {
                scope.remove_resource::<pulsar_world_registry::GameplayInputSuppressed>();
            }
        }
        pulsar_world_registry::tick_live_components(
            &mut store.world,
            &self.events,
            time.delta.as_secs_f32(),
            scene_identity,
            &mut self.component_runtime,
        );
    }

    /// Native script actors tick through the component
    /// lifecycle (`crate::lifecycle`), as every component does. This phase is
    /// what remains of the old actor registry's: flush what the actors and
    /// components queued. Separate lock acquisition from the ECS systems on purpose.
    pub(super) fn flush_component_events(&mut self) {
        profiling::profile_scope!("TickLoop::flush_component_events");
        let mut store = self.scene_store.write_traced();
        // World-mutating component methods append to per-owner outboxes.
        // Move them onto Gamma's deferred queue only after actors have
        // released their component/World borrows; the following flush
        // invokes subscribers outside the World lock.
        pulsar_world_registry::flush_component_events(&mut store.world, &self.events);
    }

    /// Ends the lifecycle of the components removed or disabled since the
    /// last drain, before SceneDB's end-of-window cleanup drains the
    /// independent removal journal.
    pub(super) fn process_component_removals(&mut self) {
        let mut store = self.scene_store.write_traced();
        pulsar_world_registry::process_component_removals_mut(
            &mut store.world,
            &self.events,
            &mut self.component_runtime,
        );
    }

    /// Flush 2 (after the systems): the component systems (a physics
    /// plugin among them) run in the ECS schedule; their
    /// hits and overlaps (and whatever systems and actors published)
    /// are delivered before the script phase, which runs the script
    /// handlers they queued.
    pub(super) fn flush_after_systems(&self) {
        profiling::profile_scope!("TickLoop::flush_after_systems");
        self.events.flush(pulsar_events::FlushPoint::AfterSystems);
    }

    /// The script phase, AFTER ECS + actor updates: the driver
    /// starts/stops script instances to match the world's class
    /// instances, runs `begin_play` for the ones it started, `tick` for
    /// all, then applies the spawns/destroys scripts queued. Deferring
    /// `begin_play` to here (rather than firing it at registration during
    /// level setup) means it observes a fully initialised window/world/
    /// scene: `tick_once` only runs after `spawn_ecs_thread`, once the
    /// window is ready. Errors are per instance and logged.
    pub(super) fn run_script_phase(&mut self, time: GameTime) {
        if let Some(driver) = &self.scripts {
            profiling::profile_scope!("TickLoop::script_phase");
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Locks the scene itself, in short exclusive stretches around a
            // shared one (see `ScriptDriver::run_frame_shared`).
            let kind = self.component_runtime.kind();
            let components = std::mem::replace(
                &mut self.component_runtime,
                pulsar_world_registry::Session::new(kind),
            );
            driver.lend_components(components, self.events.clone());
            let report = driver.run_frame_shared(&self.scene_store, time.delta.as_secs_f64());
            if let Some(components) = driver.take_components() {
                self.component_runtime = components;
            }
            self.script_stats.absorb(&report);
            if self.collect_problems && report.has_problems() {
                for mut problem in driver.problems(&report) {
                    problem.frame = Some(time.tick);
                    self.script_problems.push(problem);
                }
                let excess = self.script_problems.len().saturating_sub(MAX_KEPT_PROBLEMS);
                self.script_problems.drain(..excess);
            }
        }
    }

    /// Animation notifies the animation phase collected are published now that
    /// scripts have released the world. A notify aimed at a class variable
    /// resolves it from the owner's current script instance.
    pub(super) fn publish_animation_notifies(&self) {
        profiling::profile_scope!("TickLoop::after_scripts");
        let mut store = self.scene_store.write_in_turn();
        let driver = self
            .scripts
            .as_ref()
            .map(|d| d.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let resolve = |owner, variable: &str| {
            driver
                .as_ref()
                .and_then(|d| d.entity_variable(owner, variable))
        };
        for phase in engine_backend::scene::game_hooks::tick_phases() {
            if let Some(after_scripts) = phase.after_scripts {
                after_scripts(&mut store.world, &self.events, &resolve);
            }
        }
    }

    /// Flush 3 (after scripts): what scripts sent (`event::*`,
    /// BeginPlay, LevelLoaded, spawns...). Neither the world nor the
    /// driver is locked, so host subscribers may use both; script
    /// handlers are queued for the next script phase. Flush 4 (end of
    /// frame) delivers anything published after that, e.g. by host
    /// handlers of flush 3 on another thread.
    pub(super) fn flush_after_scripts(&self) {
        profiling::profile_scope!("TickLoop::flush_after_scripts");
        self.events.flush(pulsar_events::FlushPoint::AfterScripts);
        self.events.flush(pulsar_events::FlushPoint::EndOfFrame);
    }

    /// Assets this tick referenced (a spawned actor's mesh) start loading,
    /// and the finished ones bind, also in a headless run with no render
    /// loop to do it. An already-loaded mesh binds here. With a render loop
    /// (`render_loop_pumps_assets`) the frame does it, not the tick.
    pub(super) fn pump_assets(&self) {
        if self.render_loop_pumps_assets {
            return;
        }
        profiling::profile_scope!("TickLoop::pump_assets");
        engine_backend::scene::pump_assets(&self.scene_store);
    }

    /// Anything this tick moved that is authored fixed is a bug (it is logged
    /// once).
    pub(super) fn check_static_moves(&mut self) {
        if let Some(watch) = &mut self.static_moves {
            profiling::profile_scope!("TickLoop::check_static_moves");
            watch.poll(&self.scene_store.read_traced().world);
        }
    }
}
