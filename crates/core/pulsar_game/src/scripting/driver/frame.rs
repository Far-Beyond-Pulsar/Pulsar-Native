//! The script phase of the driver: one frame's ordered steps (reloads,
//! reconcile, begin_play, events, tick, world commands). Entry points:
//! [`ScriptDriver::run_frame`] and `run_frame_shared`.

use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_scenedb::World;

use super::world_commands::discard_commands;
use super::{DriverReport, LockTimes, ScriptDriver, MAX_COMMAND_ROUNDS};
use crate::scripting::commands::CommandScope;
use crate::scripting::object_natives;
use crate::scripting::traits::ViewGuard;
use pulsar_events::builtin::BeginPlay;
use pulsar_events::entity_channel;

impl ScriptDriver {
    /// Run one script phase against `world`. See the module doc.
    pub fn run_frame(&mut self, world: &mut World, delta_time: f64) -> DriverReport {
        profiling::profile_scope!("Script::run_frame");
        let mut report = DriverReport::default();
        self.frame_delta = delta_time;
        self.look_for_scripts(world);
        let scope = self.frame_start(world, &mut report);
        {
            profiling::profile_scope!("Script::tick");
            report
                .script_errors
                .extend(self.runtime.tick_all(world, delta_time));
        }
        self.frame_finish(world, scope, &mut report);
        report
    }

    /// Run one script phase against a shared scene, holding its lock as
    /// briefly and as shared as the phase allows. Same result as
    /// [`run_frame`](Self::run_frame) except for the order the runtime
    /// ticks instances in (see `pulsar_script_runtime::phase`), and
    /// `report.locks` says how long each lock was waited for and held:
    ///
    /// 1. **Read lock**: what plugins find out by reading alone (whom NPCs see).
    /// 2. **Write lock**: reconcile instances with the world, `begin_play`,
    ///    queued event handlers, plugins' own scripts.
    /// 3. **Read lock**: the read stage. Instances of read-only classes run
    ///    concurrently; the renderer's own readers are not blocked.
    /// 4. **Write lock**: every other instance, then the commands scripts
    ///    queued (spawns, destroys).
    ///
    /// The exclusive stretches take a turn with the scene
    /// (`engine_backend::scene::lock`): plugins' work over all of a kind (NPCs
    /// that decide) is part of the first, so it is as long as they are many.
    pub fn run_frame_shared(
        &mut self,
        scene: &engine_backend::scene::SharedScene,
        delta_time: f64,
    ) -> DriverReport {
        profiling::profile_scope!("Script::run_frame");
        use crate::clock::Instant;
        let mut report = DriverReport::default();
        let mut locks = LockTimes::default();
        self.frame_delta = delta_time;

        let asked = Instant::now();
        let store = scene.read_traced();
        let held = Instant::now();
        locks.read_wait = held - asked;
        self.look_for_scripts(&store.world);
        locks.read_hold = held.elapsed();
        drop(store);

        let asked = Instant::now();
        let mut store = scene.write_in_turn();
        let held = Instant::now();
        locks.write_wait += held - asked;
        let scope = self.frame_start(&mut store.world, &mut report);
        self.runtime.begin_tick(delta_time);
        locks.write_hold += held.elapsed();
        drop(store);

        let asked = Instant::now();
        let store = scene.read_traced();
        let held = Instant::now();
        locks.read_wait += held - asked;
        {
            profiling::profile_scope!("Script::tick_read");
            report
                .script_errors
                .extend(self.runtime.run_read_stage(&store.world, delta_time));
        }
        locks.read_hold += held.elapsed();
        drop(store);

        let asked = Instant::now();
        let mut store = scene.write_in_turn();
        let held = Instant::now();
        locks.write_wait += held - asked;
        {
            profiling::profile_scope!("Script::tick_write");
            report
                .script_errors
                .extend(self.runtime.run_write_stage(&mut store.world, delta_time));
        }
        self.frame_finish(&mut store.world, scope, &mut report);
        locks.write_hold += held.elapsed();
        drop(store);

        locks.phase = self.runtime.phase_stats();
        report.locks = Some(locks);
        report
    }

    /// A command scope that also answers `trait::implements`.
    pub(super) fn command_scope(&mut self) -> CommandScope {
        let mut scope = CommandScope::begin();
        let view = self.traits.view(&self.project_root, &self.registry);
        scope.set_traits(ViewGuard::install(view));
        self.snapshot_variables(&mut scope);
        scope
    }

    /// Copy the scripted objects' variables for the `object::*` natives, when
    /// some loaded class reads them.
    fn snapshot_variables(&self, scope: &mut CommandScope) {
        if !self.runtime.imports_native(object_natives::PREFIX) {
            return;
        }
        let snapshot: object_natives::Snapshot = self
            .tracked
            .iter()
            .filter_map(|(entity, tracked)| {
                let id = tracked.instance.as_deref()?;
                let variables = self
                    .runtime
                    .variables(id)
                    .filter(|(name, value)| object_natives::readable(name, value))
                    .map(|(name, value)| (name.to_owned(), value.clone()))
                    .collect();
                Some((*entity, variables))
            })
            .collect();
        scope.set_variables(snapshot);
    }

    /// The first part of a frame, with exclusive access: reload native
    /// libraries, reconcile instances with the world, run `begin_play`
    /// and queued event handlers. Returns the scope that collects the
    /// commands scripts queue for [`frame_finish`](Self::frame_finish).
    pub(super) fn frame_start(
        &mut self,
        world: &mut World,
        report: &mut DriverReport,
    ) -> CommandScope {
        self.reload_changed_native_libraries();
        let mut scope = self.command_scope();
        if let Some(events) = &self.events {
            events.bridge().set_time(self.runtime.time());
        }
        {
            profiling::profile_scope!("Script::reconcile");
            self.reconcile_into(world, report);
        }
        self.restore_variables(world);
        self.take_mirrored(world);
        if !report.started.is_empty() {
            tracing::info!(
                instances = report.started.len(),
                "Starting script instances (begin_play)"
            );
        }
        {
            profiling::profile_scope!("Script::begin_play");
            report
                .script_errors
                .extend(self.runtime.dispatch_pending_begin_play(world));
        }
        self.run_returns(world, report);
        self.overrule_mirrored();
        self.run_arrived(world, report);
        for id in &report.started {
            if let Some(entity) = self.by_instance.get(id) {
                self.publish(
                    entity_channel(entity.bits()),
                    BeginPlay {
                        entity: entity.bits(),
                    },
                );
            }
        }
        self.run_role_hooks(world, report);
        self.mark_player_spawns(world, &mut scope);
        if let Some(events) = self.events.as_mut() {
            if !self.roles_held {
                events.announce_level(&self.level);
            }
        }
        self.notify_level_loaded(world, report);
        self.finish_restore(world, &mut scope);
        self.finish_returning(world, &mut scope);
        // After the level's objects subscribed, and before their handlers run.
        self.run_match_state(world);
        if let Some(events) = self.events.as_mut() {
            for failure in events.reconcile_component_subscriptions(&self.runtime, world) {
                tracing::warn!("{failure}");
                report.failures.push(failure);
            }
            report
                .script_errors
                .extend(events.run_calls(&mut self.runtime, world));
        }
        self.run_script_phases(world, report);
        // Again, for the objects that started and changed in the frame so far.
        self.snapshot_variables(&mut scope);
        scope
    }

    /// The last part of a frame, with exclusive access: fire hub timers and
    /// apply the commands scripts queued.
    pub(super) fn frame_finish(
        &mut self,
        world: &mut World,
        mut scope: CommandScope,
        report: &mut DriverReport,
    ) {
        report
            .script_errors
            .extend(self.runtime.run_change_handlers(world));
        self.plugin_scripts.note_failures(&report.script_errors);
        if let Some(events) = &self.events {
            events.bridge().fire_timers(self.runtime.time());
        }
        for _ in 0..MAX_COMMAND_ROUNDS {
            let commands = scope.take();
            if commands.is_empty() {
                break;
            }
            self.apply_commands(world, commands, report);
        }
        let left = scope.finish();
        if !left.is_empty() {
            tracing::warn!(
                dropped = left.len(),
                "Script world commands kept queueing more; dropping the rest"
            );
            discard_commands(world, left);
        }
    }
}
