//! What a plugin's runtime adds to the game's tick, its session and its
//! headless report: a phase before the game's systems (the skeletal meshes'
//! animation), a publication after the scripts (the animation notifies they
//! collected), its part in a session and a possession (the player's input),
//! a line in the headless run's report (how many meshes bound), and
//! scripts it runs itself ([`ScriptPhaseRegistration`]). The
//! plugin's root crate submits a [`TickPhaseRegistration`], a
//! [`GameSessionRegistration`], a [`ContentReportRegistration`] or an
//! [`AssetChangedRegistration`] (or, for resolved asset links, an
//! [`AssetLinksChangedRegistration`]); the game loop names no kind.
//!
//! How others do it: another engine's tick groups (`TG_PrePhysics`, ...) that
//! components register into; Bevy's schedule labels plugins add systems
//! to. Ours names the two points the game loop has.

use std::ops::ControlFlow;

use pulsar_events::EventHub;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_script_vm::Value as ScriptValue;
use rayon::prelude::*;

/// Maps a script instance's entity variable: the entity `owner`'s script
/// holds in its variable `variable`, if any.
pub type ScriptVariableResolver<'a> = &'a dyn Fn(Entity, &str) -> Option<Entity>;

/// Work over all of a kind, done a piece at a time: each call does the next
/// piece, and `Break` says it was the last. Between two of them a frame that
/// waits for the scene is drawn, so a piece is short (a millisecond of a large
/// crowd), leaves nothing half done that a frame shows, and expects that
/// entities may be gone in the next.
pub type Pieces = Box<dyn FnMut(&mut World) -> ControlFlow<()>>;

/// A plugin's work at the game tick's fixed points.
pub struct TickPhaseRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// For diagnostics; phases run in name order.
    pub name: &'static str,
    /// Before the game's systems (and so before physics), with the frame's
    /// delta in seconds.
    pub before_systems: Option<fn(delta_seconds: f32) -> Pieces>,
    /// After the scripts released the world: publish what the tick
    /// collected on `hub`.
    pub after_scripts:
        Option<fn(world: &mut World, hub: &EventHub, resolve: ScriptVariableResolver)>,
}

impl pulsar_plugins::Contribution for TickPhaseRegistration {
    const CATEGORY: &'static str = "game.tick_phase";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(TickPhaseRegistration);

/// Every enabled tick phase, in name order.
pub fn tick_phases() -> Vec<&'static TickPhaseRegistration> {
    let mut phases: Vec<_> = pulsar_plugins::registered::<TickPhaseRegistration>().collect();
    phases.sort_by_key(|phase| phase.name);
    phases
}

/// A plugin that simulates contact and reports it
/// (`pulsar_events::EventHub::report_contacts`). While none is enabled, the
/// events only a producer raises (`pulsar_events::contacts::EVENT_NAMES`)
/// are not offered to scripts.
pub struct ContactProducerRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    pub name: &'static str,
}

impl pulsar_plugins::Contribution for ContactProducerRegistration {
    const CATEGORY: &'static str = "game.contact_producer";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ContactProducerRegistration);

/// Whether an enabled plugin reports contacts.
pub fn contacts_produced() -> bool {
    pulsar_plugins::registered::<ContactProducerRegistration>()
        .next()
        .is_some()
}

/// The game's script runtime, as a plugin that runs scripts of its own sees
/// it: a compiled module started on an object, read, and ended by the plugin,
/// beside the scripts the object has itself.
///
/// An instance lives until `end`: its waits resume and its `tick` runs as any
/// script's do.
pub trait ScriptHost {
    /// Make a compiled module known; loaded again, running instances move to
    /// the new one. `path` names it in errors.
    fn load(&mut self, module: &[u8], path: &std::path::Path) -> Result<(), String>;
    /// Start class `class` as `id` on `object` and run its `begin_play`, with
    /// these variables set. After an `Err` nothing of it is left.
    fn start(
        &mut self,
        world: &mut World,
        id: &str,
        class: &str,
        object: Entity,
        variables: &[(String, ScriptValue)],
    ) -> Result<(), String>;
    /// Run an exported function, if the class has it.
    fn call(&mut self, world: &mut World, id: &str, function: &str);
    fn read(&self, id: &str, variable: &str) -> Option<ScriptValue>;
    /// Whether a script error stopped something of it since it started.
    fn has_failed(&self, id: &str) -> bool;
    fn end(&mut self, world: &mut World, id: &str);
}

/// A plugin's work in the script phase of a frame, with the scripts at hand:
/// after `begin_play` and queued events, before scripts tick. It runs only
/// where the game decides (alone, or on the server), never on a client.
pub struct ScriptPhaseRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// For diagnostics; phases run in name order.
    pub name: &'static str,
    /// What it finds out by reading alone, at the start of the script phase.
    /// Others may read the world meanwhile, the frame being drawn first of all,
    /// so work over all of a kind belongs here as far as it can: `run` keeps
    /// everyone waiting. It leaves what it found where only `run` looks for it.
    pub look: Option<fn(world: &World, delta_seconds: f32)>,
    pub run: fn(world: &mut World, scripts: &mut dyn ScriptHost, delta_seconds: f32),
}

impl pulsar_plugins::Contribution for ScriptPhaseRegistration {
    const CATEGORY: &'static str = "game.script_phase";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ScriptPhaseRegistration);

/// Every enabled script phase, in name order.
pub fn script_phases() -> Vec<&'static ScriptPhaseRegistration> {
    let mut phases: Vec<_> = pulsar_plugins::registered::<ScriptPhaseRegistration>().collect();
    phases.sort_by_key(|phase| phase.name);
    phases
}

/// Something of a plugin's that takes pointer presses for itself (an
/// on-screen button), so the game does not act on them too.
///
/// The host asks before it publishes a press: a claimed press, and its
/// release, are published as `PointerClaimedDown`/`PointerClaimedUp` instead
/// of the mouse button events, and do not capture the cursor. Whoever claims
/// subscribes to the claimed events. How others do it: Slate and UI Toolkit
/// mark a UI-handled click so the player controller never sees it; Bevy's UI
/// `Interaction` is checked by gameplay by hand, which this avoids.
pub struct PointerClaimRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// For diagnostics.
    pub name: &'static str,
    /// Whether a press at window pixel `(x, y)` is taken. Read only: it runs
    /// on the host's input path.
    pub claims: fn(world: &World, x: f64, y: f64) -> bool,
}

impl pulsar_plugins::Contribution for PointerClaimRegistration {
    const CATEGORY: &'static str = "game.pointer_claim";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(PointerClaimRegistration);

/// Whether anything enabled claims a press at `(x, y)`.
pub fn pointer_claimed(world: &World, x: f64, y: f64) -> bool {
    pulsar_plugins::registered::<PointerClaimRegistration>()
        .any(|claim| (claim.claims)(world, x, y))
}

/// Which pressed mouse buttons a host's input path found claimed, so each
/// release goes the way its press went.
#[derive(Default)]
pub struct ClaimedButtons(u64);

impl ClaimedButtons {
    fn bit(button: i64) -> u64 {
        1 << button.clamp(0, 63)
    }

    /// Record how `button`'s press went.
    pub fn pressed(&mut self, button: i64, claimed: bool) {
        if claimed {
            self.0 |= Self::bit(button);
        } else {
            self.0 &= !Self::bit(button);
        }
    }

    /// Whether the press `button` now releases was claimed.
    pub fn released(&mut self, button: i64) -> bool {
        let claimed = self.0 & Self::bit(button) != 0;
        self.0 &= !Self::bit(button);
        claimed
    }
}

/// A line of a headless run's report: `key` with what `report` says about
/// the world (the meshes': how many mesh components, how many bound).
pub struct ContentReportRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    pub key: &'static str,
    pub report: fn(world: &World) -> serde_json::Value,
}

impl pulsar_plugins::Contribution for ContentReportRegistration {
    const CATEGORY: &'static str = "game.content_report";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.key.to_string()
    }
}

pulsar_plugins::registration!(ContentReportRegistration);

/// Every enabled content report about `world`, by key.
pub fn content_reports(world: &World) -> std::collections::BTreeMap<String, serde_json::Value> {
    pulsar_plugins::registered::<ContentReportRegistration>()
        .map(|registration| (registration.key.to_string(), (registration.report)(world)))
        .collect()
}

/// A plugin's reaction to a changed asset file that is not itself a world
/// asset: the animation plugin recompiles every running graph that depends on
/// the file (a sequence, Blend Space, rig or Montage the graph names), which no
/// per-file world asset reload reaches. `reload_updated_asset` runs every
/// enabled hook after the world assets the file is or feeds were queued.
pub struct AssetChangedRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// The file at the absolute `path` changed; returns how many things the
    /// hook updated.
    pub on_changed: fn(world: &mut World, path: &std::path::Path) -> usize,
}

impl pulsar_plugins::Contribution for AssetChangedRegistration {
    const CATEGORY: &'static str = "game.asset_changed";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(AssetChangedRegistration);

/// Tell every enabled [`AssetChangedRegistration`] that the file at `path`
/// changed. Returns the sum of what they updated.
pub fn notify_asset_changed(world: &mut World, path: &std::path::Path) -> usize {
    pulsar_plugins::registered::<AssetChangedRegistration>()
        .map(|registration| (registration.on_changed)(world, path))
        .sum()
}

/// A plugin's components that keep resolved asset links: the file index
/// changed what carries an asset id (a rename, a removal, an asset indexed
/// late), so each resolves its links again and writes the ones that differ.
/// Run by [`pump_assets`](super::pump_assets) when [`super::asset_links`]
/// sees a change, never for an ordinary frame or write.
pub struct AssetLinksChangedRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// Returns how many components changed.
    pub relink: fn(world: &mut World) -> usize,
}

impl pulsar_plugins::Contribution for AssetLinksChangedRegistration {
    const CATEGORY: &'static str = "game.asset_links";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(AssetLinksChangedRegistration);

/// Run every enabled [`AssetLinksChangedRegistration`]. Returns how many
/// components changed.
pub fn relink_assets(world: &mut World) -> usize {
    pulsar_plugins::registered::<AssetLinksChangedRegistration>()
        .map(|registration| (registration.relink)(world))
        .sum()
}

/// What a plugin's components ask about their assets while a level comes in,
/// asked first on the thread that loads it, so that the thread that writes the
/// world does not wait for the disk.
pub struct AssetReadAheadRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// Given a component record of any class, ask what attaching it would
    /// about its assets, with the functions that attaching it calls: they
    /// keep what they find ([`engine_fs::read_ahead`],
    /// [`engine_fs::asset_path_for_id`]). Runs on workers, several at once,
    /// with no world. A record it does not know, or an asset it cannot find,
    /// is left for the attach.
    pub read: fn(class_name: &str, data: &serde_json::Value),
}

impl pulsar_plugins::Contribution for AssetReadAheadRegistration {
    const CATEGORY: &'static str = "game.asset_read_ahead";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(AssetReadAheadRegistration);

/// Run every enabled [`AssetReadAheadRegistration`] over `records` (each a
/// class name and its data), keeping the answers in `ahead`. It asks the
/// disk: call it off the UI thread, holding no lock on a world.
pub fn read_assets_ahead<'a>(
    ahead: &engine_fs::read_ahead::ReadAhead,
    records: impl IntoIterator<Item = (&'a str, &'a serde_json::Value)>,
) {
    profiling::profile_scope!("scene::read_assets_ahead");
    let readers: Vec<&AssetReadAheadRegistration> =
        pulsar_plugins::registered::<AssetReadAheadRegistration>().collect();
    if readers.is_empty() {
        return;
    }
    let records: Vec<_> = records.into_iter().collect();
    records.into_par_iter().for_each(|(class_name, data)| {
        ahead.during(|| {
            for reader in &readers {
                (reader.read)(class_name, data);
            }
        });
    });
}

/// What a game session needs to know about a possession: the project it
/// plays and the roles its level chose.
pub struct PossessionContext<'a> {
    /// The project's root directory.
    pub project_root: &'a std::path::Path,
    /// The level's roles and its `world_settings` (`pulsar_traits::WorldRoles`),
    /// where a plugin reads its own settings (`WorldRoles::setting`).
    pub roles: &'a pulsar_traits::WorldRoles,
}

/// A plugin's part in a game session and in the local player's possession of
/// a pawn: the input plugin declares the project's action events when the
/// session starts, puts the player's mapping to work on the possessed pawn
/// and releases its devices when the session ends. The game loop
/// (`pulsar_game`'s script driver) runs every enabled one and names none.
///
/// How others do it: another engine's `APlayerController::SetupInputComponent`, which
/// the Enhanced Input plugin implements; Bevy's `OnEnter`/`OnExit` state
/// schedules plugins add systems to.
pub struct GameSessionRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`); hooks run in
    /// name order.
    pub name: &'static str,
    /// The session's scripts go on `hub` for the project at the path, before
    /// any class links: declare the events scripts may handle.
    pub begin: Option<fn(hub: &EventHub, project_root: &std::path::Path)>,
    /// The local player's controller possessed `pawn`. Returns the component
    /// instance the plugin attached to the pawn for the possession, if any;
    /// the driver detaches it when the possession ends (or, left by a session
    /// that never shut down, when the next one possesses the pawn). An error
    /// is reported once and the possession carries on without it.
    pub possess: Option<
        fn(
            world: &mut World,
            pawn: Entity,
            context: &PossessionContext<'_>,
        ) -> Result<Option<Entity>, String>,
    >,
    /// The session over `world` ended: release what it held.
    pub end: Option<fn(world: &World)>,
}

impl pulsar_plugins::Contribution for GameSessionRegistration {
    const CATEGORY: &'static str = "game.session";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(GameSessionRegistration);

/// What a plugin's [`GameSessionRegistration::begin`] reads from the project,
/// read ahead: a host that builds its session on a thread that must not block
/// (Play in the editor) calls this in a task first, and `begin` takes what it
/// kept.
pub struct GameSessionPrepare {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog.
    pub name: &'static str,
    /// Read what a session of the project at `project_root` will need.
    pub prepare: fn(project_root: &std::path::Path),
}

impl pulsar_plugins::Contribution for GameSessionPrepare {
    const CATEGORY: &'static str = "game.session_prepare";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(GameSessionPrepare);

/// Every enabled [`GameSessionPrepare`].
pub fn game_session_prepares() -> Vec<&'static GameSessionPrepare> {
    pulsar_plugins::registered::<GameSessionPrepare>().collect()
}

/// Every enabled game session hook, in name order.
pub fn game_sessions() -> Vec<&'static GameSessionRegistration> {
    let mut hooks: Vec<_> = pulsar_plugins::registered::<GameSessionRegistration>().collect();
    hooks.sort_by_key(|hook| hook.name);
    hooks
}

/// What a plugin does when the game leaves a level for another one (the game
/// session goes on, `GameSessionRegistration::end` does not run): the level's
/// objects are already gone from the world, their components' `end_play`
/// delivered. A plugin that keeps level-wide state of its own in the session
/// (a simulation built with the level's settings, sounds the level's objects
/// started) drops or rebuilds it here. Objects that persist (the game
/// instance's) keep their state. The new level's settings are not set yet.
///
/// How others do it: another engine's `UWorld` teardown on `OpenLevel` destroys the
/// per-world subsystems while the `UGameInstance` lives on.
pub struct LevelEndRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`); hooks run in
    /// name order.
    pub name: &'static str,
    pub level_ended: fn(world: &mut World, scope: &mut pulsar_world_registry::SessionScope),
}

impl pulsar_plugins::Contribution for LevelEndRegistration {
    const CATEGORY: &'static str = "game.level_end";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(LevelEndRegistration);

/// Every enabled level-end hook, in name order.
pub fn level_end_hooks() -> Vec<&'static LevelEndRegistration> {
    let mut hooks: Vec<_> = pulsar_plugins::registered::<LevelEndRegistration>().collect();
    hooks.sort_by_key(|hook| hook.name);
    hooks
}

/// What a plugin does right before the game is saved, a level is left or a
/// server writes the world it keeps: components are what is saved, so one that
/// keeps state somewhere else (a simulation on a thread of its own) writes it
/// into its components here. On the tick, so it copies and encodes nothing.
/// It finds the state in its components again when they begin play.
///
/// Not called in a world that several servers share: what is made in play goes
/// from one to the other there.
///
/// How others do it: another engine's `UObject::PreSave` and SPUD's
/// `ISpudObjectCallback::SpudPreStore` are the same moment, an object each.
pub struct BeforeSaveRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`); hooks run in
    /// name order.
    pub name: &'static str,
    pub before_save: fn(world: &mut World, scope: &mut pulsar_world_registry::SessionScope),
}

impl pulsar_plugins::Contribution for BeforeSaveRegistration {
    const CATEGORY: &'static str = "game.before_save";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(BeforeSaveRegistration);

/// Every enabled before-save hook, in name order.
pub fn before_save_hooks() -> Vec<&'static BeforeSaveRegistration> {
    let mut hooks: Vec<_> = pulsar_plugins::registered::<BeforeSaveRegistration>().collect();
    hooks.sort_by_key(|hook| hook.name);
    hooks
}

/// What a plugin does when the game is paused (Play-in-Editor's pause button,
/// a suspended app): nothing ticks until it goes on, so what runs on a clock
/// of its own (sounds) is stopped here. There is no hook for going on: the
/// next tick says so.
///
/// How others do it: another engine's `UGameplayStatics::SetGamePaused` pauses
/// the audio device with the world; Unity's `OnApplicationPause`.
pub struct PauseRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`); hooks run in
    /// name order.
    pub name: &'static str,
    pub paused: fn(scope: &mut pulsar_world_registry::SessionScope),
}

impl pulsar_plugins::Contribution for PauseRegistration {
    const CATEGORY: &'static str = "game.pause";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(PauseRegistration);

/// Run every enabled pause hook, in name order.
pub fn pause(scope: &mut pulsar_world_registry::SessionScope) {
    let mut hooks: Vec<_> = pulsar_plugins::registered::<PauseRegistration>().collect();
    hooks.sort_by_key(|hook| hook.name);
    for hook in hooks {
        (hook.paused)(scope);
    }
}

// ── The look the frame applies late ─────────────────────────────────────────

/// How far one look input turns a pawn's view: degrees of yaw (positive turns
/// left) and of pitch (positive looks up) to add, and the pitch limits the
/// view holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewTurn {
    pub yaw_degrees: f32,
    pub pitch_degrees: f32,
    pub pitch_min: f32,
    pub pitch_max: f32,
}

impl ViewTurn {
    /// `pitch` (degrees) turned by this look, held between the limits: the one
    /// rule the tick and the frame's late look share.
    pub fn pitched(&self, pitch: f32) -> f32 {
        (pitch + self.pitch_degrees).clamp(self.pitch_min, self.pitch_max)
    }
}

/// Who owns the control rotation of a pawn, and how a look input turns it.
///
/// The frame applies the newest mouse motion to the view right before the
/// camera goes into the frame's uniforms, as a rotation over what the last tick
/// wrote, and the next tick applies the same motion to the simulation, so it is
/// never counted twice. The frame knows no plugin: the plugin that owns the
/// control rotation (the character's) says here which input action turns it and
/// how far an action's value turns the view, from the same state the tick's own
/// look path reads. A plugin whose pawn turns another way registers nothing and
/// its view shows what the tick wrote.
///
/// How others do it: another engine's `APlayerController::AddYawInput` /
/// `ControlRotation` with the late `PlayerCameraManager` update, and the VR
/// runtimes' late-latched head pose (the pose is read at the last moment before
/// the GPU consumes it).
pub struct ControlRotationRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// The name of the input action whose value turns `pawn`'s control
    /// rotation, if it has one that is turned by that action alone.
    pub look_action: fn(world: &World, pawn: Entity) -> Option<String>,
    /// What `look` (the value that action takes) turns `pawn`'s view by.
    pub turn: fn(world: &World, pawn: Entity, look: [f32; 2]) -> Option<ViewTurn>,
}

impl pulsar_plugins::Contribution for ControlRotationRegistration {
    const CATEGORY: &'static str = "game.control_rotation";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ControlRotationRegistration);

/// Where a look input comes from: the plugin that maps devices to actions says
/// what value an action takes for some raw pointer motion.
pub struct LookSourceRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// The value the player's input action `action` takes on `pawn` for `motion`
    /// (device counts, x right and y down) and nothing else: only when the
    /// action's value is that motion through a mapping that keeps no state (no
    /// smoothing, no trigger) and no other device is moving it. `None`
    /// otherwise: the tick's value then cannot be told ahead.
    pub look_value:
        fn(world: &World, pawn: Entity, action: &str, motion: [f32; 2]) -> Option<[f32; 2]>,
}

impl pulsar_plugins::Contribution for LookSourceRegistration {
    const CATEGORY: &'static str = "game.look_source";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(LookSourceRegistration);

/// What `motion` (device counts of pointer motion not yet consumed by a tick,
/// x right and y down) will turn `pawn`'s view by, once the next tick applies
/// it: the control rotation's plugin and the input plugin's answers composed.
/// `None` when no enabled plugin can tell (the frame then shows the tick's
/// view).
pub fn pending_view_turn(world: &World, pawn: Entity, motion: [f32; 2]) -> Option<ViewTurn> {
    for control in pulsar_plugins::registered::<ControlRotationRegistration>() {
        let Some(action) = (control.look_action)(world, pawn) else {
            continue;
        };
        for source in pulsar_plugins::registered::<LookSourceRegistration>() {
            if let Some(look) = (source.look_value)(world, pawn, &action, motion) {
                return (control.turn)(world, pawn, look);
            }
        }
    }
    None
}
