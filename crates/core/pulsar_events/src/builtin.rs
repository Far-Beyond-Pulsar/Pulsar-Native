//! Built-in engine events.
//!
//! Every type here is a `#[pulsar_event(dynamic)]` Gamma event, so Rust
//! code publishes and subscribes to it as a struct while scripts, Blueprint
//! and plugins see its [`EventDescriptor`] and receive it as a `DynEvent`.
//! [`EventHub::new`](crate::EventHub::new) registers all of them.
//!
//! # Conventions
//!
//! - Names are plain `PascalCase` (`Hit`, `LevelLoaded`); script-declared
//!   events are named by their frontend (the Blueprint compiler uses
//!   `<Class>.<Event>`), so they cannot collide with these.
//! - A `u64` field is always an **entity handle** (`Entity::bits()`);
//!   scripts see it as `entity`. Integers that are not entities (key codes,
//!   timer ids) are `i64`.
//! - Events about one object are published on that object's entity
//!   channel ([`entity_channel`](crate::entity_channel)); world-wide ones on
//!   the global channel. The table lists each event's channel.
//!
//! | Event | Channel | Published by |
//! |---|---|---|
//! | [`LevelLoaded`] | global | the script driver, once, after the level's instances started |
//! | [`BeginPlay`] / [`EndPlay`] | the instance's entity | the script driver, after an instance's `begin_play` / `end_play` |
//! | [`EntitySpawned`] / [`EntityDestroyed`] | global | the script driver (`world::spawn` / `world::destroy`, objects removed from the world) |
//! | [`KeyDown`] / [`KeyUp`], [`MouseButtonDown`] / [`MouseButtonUp`] | global | the game window / Play-in-Editor input forwarding |
//! | [`PointerClaimedDown`] / [`PointerClaimedUp`] | global | the same, for a press something on screen claimed |
//! | [`Hit`], [`BeginOverlap`], [`EndOverlap`] | the entity hit / overlapping | physics (see below) |
//! | [`TimerFired`] | the timer owner's entity (global for unbound scripts) | `timer::set` timers |
//! | [`Damage`] | the damaged entity | `game::apply_damage` |
//! | [`HealthChanged`] | the entity whose health changed | the gameplay plugin's `HealthComponent` |
//! | [`Died`] | the dead entity, and global | `HealthComponent`, when health reaches 0 |
//! | [`MatchEnded`] | global | `game::end_match`, once per level |
//! | [`ScoreChanged`] | the entity whose score changed, and global | the gameplay plugin's `ScoreComponent` |
//! | [`InteractionFocusChanged`] | the one looking, and global | the gameplay plugin's `InteractorComponent` |
//! | [`Interacted`] | the object used, and global | `InteractorComponent`, when `interact` was called |
//! | [`GameBegan`] / [`GameEnded`] | global | the script driver, when play starts (after the roles spawned) and when it ends (before the roles go) |
//! | [`RoleSpawned`] | global | the script driver, for each role entity it spawns (any registered role, the engine's or a plugin's) |
//! | [`GameSaved`] / [`GameLoaded`] | global | the tick loop, when a save is on disk or failed / the script driver, when a saved game is back (the tick loop when it failed) |
//! | [`PossessionChanged`] | global | the script driver, when the local player's controller takes or releases its pawn |
//!
//! Physics: nothing publishes `Hit` / `BeginOverlap` / `EndOverlap` today;
//! the physics plugin publishes its own contact events
//! (`physics::ColliderComponent.collision_enter`, ...). TODO(#924): publish
//! one set of contact events, on the entity channel of each body involved.

use gamma::{Event, EventDescriptor, pulsar_event};

use crate::hub::EventCategory;

/// The level finished loading and its objects' scripts have started.
#[pulsar_event(dynamic, name = "LevelLoaded", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct LevelLoaded {
    /// The level file (empty when unknown, e.g. a world built in code).
    pub level: String,
}

/// An instance's `begin_play` ran.
#[pulsar_event(dynamic, name = "BeginPlay", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeginPlay {
    pub entity: u64,
}

/// An instance's `end_play` ran (it is being destroyed or the game stops).
#[pulsar_event(dynamic, name = "EndPlay", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndPlay {
    pub entity: u64,
}

/// An object was spawned at runtime.
#[pulsar_event(dynamic, name = "EntitySpawned", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntitySpawned {
    pub entity: u64,
}

/// An object was removed from the world.
#[pulsar_event(dynamic, name = "EntityDestroyed", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityDestroyed {
    pub entity: u64,
}

/// A key went down. `key` is the platform-independent key code the input
/// source forwards (the Play-in-Editor ABI's virtual key code, or winit's
/// `KeyCode` discriminant in a standalone window).
#[pulsar_event(dynamic, name = "KeyDown", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyDown {
    pub key: i64,
}

/// A key went up.
#[pulsar_event(dynamic, name = "KeyUp", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyUp {
    pub key: i64,
}

/// A mouse button went down (0 = left, 1 = right, 2 = middle).
#[pulsar_event(dynamic, name = "MouseButtonDown", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseButtonDown {
    pub button: i64,
}

/// A mouse button went up.
#[pulsar_event(dynamic, name = "MouseButtonUp", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseButtonUp {
    pub button: i64,
}

/// The mouse moved. `x` and `y` are the cursor in window pixels; `dx` and
/// `dy` are how far it moved since the last report (raw motion while the
/// cursor is captured).
#[pulsar_event(dynamic, name = "MouseMoved", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseMoved {
    pub x: f64,
    pub y: f64,
    pub dx: f64,
    pub dy: f64,
}

/// The mouse wheel turned. Positive `y` scrolls up (away from the user),
/// positive `x` scrolls right; one notch of a wheel is 1.0.
#[pulsar_event(dynamic, name = "MouseWheel", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseWheel {
    pub x: f64,
    pub y: f64,
}

/// `entity` hit `other` (blocking contact). Published on `entity`'s channel.
#[pulsar_event(dynamic, name = "Hit", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub entity: u64,
    pub other: u64,
    /// Magnitude of the contact impulse.
    pub impulse: f64,
}

/// `entity` started overlapping `other`. Published on `entity`'s channel.
#[pulsar_event(dynamic, name = "BeginOverlap", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeginOverlap {
    pub entity: u64,
    pub other: u64,
}

/// `entity` stopped overlapping `other`. Published on `entity`'s channel.
#[pulsar_event(dynamic, name = "EndOverlap", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndOverlap {
    pub entity: u64,
    pub other: u64,
}

/// A timer set with `timer::set` elapsed.
#[pulsar_event(dynamic, name = "TimerFired", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimerFired {
    /// The id `timer::set` returned.
    pub timer: i64,
}

/// `target` took `amount` damage from `instigator` (0 when unknown).
/// Published on `target`'s channel.
#[pulsar_event(dynamic, name = "Damage", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    pub target: u64,
    pub amount: f64,
    pub instigator: u64,
}

/// `entity`'s health changed, for any reason. Published on `entity`'s channel.
#[pulsar_event(dynamic, name = "HealthChanged", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HealthChanged {
    pub entity: u64,
    pub health: f64,
    pub max_health: f64,
}

/// `entity`'s health reached 0. `instigator` is who dealt the last damage (0
/// when unknown). Published on `entity`'s channel and on the global channel, so
/// the object reacts with a `Self`-scoped handler and the game's rules with a
/// global one.
#[pulsar_event(dynamic, name = "Died", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Died {
    pub entity: u64,
    pub instigator: u64,
}

/// `entity`'s score is now `score`, `delta` more than before. Published on
/// `entity`'s channel and on the global one.
#[pulsar_event(dynamic, name = "ScoreChanged", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScoreChanged {
    pub entity: u64,
    pub score: i64,
    pub delta: i64,
}

/// What `entity` can use changed: `target` is the object, none (with an empty
/// `prompt`) when nothing is in reach. Published on `entity`'s channel and on
/// the global one.
#[pulsar_event(dynamic, name = "InteractionFocusChanged", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct InteractionFocusChanged {
    pub entity: u64,
    pub target: u64,
    pub prompt: String,
}

/// `instigator` used `entity`. Published on `entity`'s channel and on the
/// global one.
#[pulsar_event(dynamic, name = "Interacted", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interacted {
    pub entity: u64,
    pub instigator: u64,
}

/// The level's match was won or lost (`game::end_match`); the first result
/// counts until the level is loaded again.
#[pulsar_event(dynamic, name = "MatchEnded", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatchEnded {
    pub won: bool,
}

/// Play started: every role the level selected was spawned (the player's
/// character from the next frame) and the game mode heard
/// `on_game_start`.
#[pulsar_event(dynamic, name = "GameBegan", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct GameBegan {
    /// The level file (empty when unknown).
    pub level: String,
}

/// Play is ending: possession ended and the game mode heard `on_game_end`;
/// the role entities go next.
#[pulsar_event(dynamic, name = "GameEnded", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct GameEnded {
    pub level: String,
}

/// The session spawned `entity` for the role `role` (a registered role's id,
/// `pulsar.game_mode` or a plugin's).
#[pulsar_event(dynamic, name = "RoleSpawned", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct RoleSpawned {
    pub role: String,
    pub entity: u64,
}

/// The local player's controller took (`possessed`) or released its pawn.
/// `controller` is 0 when the level has no controller role.
#[pulsar_event(dynamic, name = "PossessionChanged", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PossessionChanged {
    pub controller: u64,
    pub pawn: u64,
    pub possessed: bool,
}

/// The game was saved to `slot`, or could not be: `error` says why, and is
/// empty when it worked.
#[pulsar_event(dynamic, name = "GameSaved", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct GameSaved {
    pub slot: String,
    pub error: String,
}

/// The saved game `slot` is running again, or could not be loaded: `error`
/// says why (the game being played goes on), and is empty when it worked.
#[pulsar_event(dynamic, name = "GameLoaded", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct GameLoaded {
    pub slot: String,
    pub error: String,
}

/// A mouse button went down on something that takes the pointer for itself
/// (`engine_backend::scene::game_hooks::PointerClaimRegistration`: an
/// on-screen button), at window pixel `(x, y)`. Published instead of
/// [`MouseButtonDown`], so gameplay does not act on the same press.
#[pulsar_event(dynamic, name = "PointerClaimedDown", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerClaimedDown {
    pub button: i64,
    pub x: f64,
    pub y: f64,
}

/// The release of a press published as [`PointerClaimedDown`], wherever the
/// pointer is by then; published instead of [`MouseButtonUp`].
#[pulsar_event(dynamic, name = "PointerClaimedUp", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerClaimedUp {
    pub button: i64,
    pub x: f64,
    pub y: f64,
}

/// Every built-in event with its palette category, in a stable order.
pub fn builtin_events() -> Vec<(EventDescriptor, EventCategory)> {
    fn d<T: Event>(category: EventCategory) -> (EventDescriptor, EventCategory) {
        (
            T::descriptor().expect("built-in events are reflected"),
            category,
        )
    }
    use EventCategory as C;
    vec![
        d::<LevelLoaded>(C::Lifecycle),
        d::<BeginPlay>(C::Lifecycle),
        d::<EndPlay>(C::Lifecycle),
        d::<EntitySpawned>(C::World),
        d::<EntityDestroyed>(C::World),
        d::<KeyDown>(C::Input),
        d::<KeyUp>(C::Input),
        d::<MouseButtonDown>(C::Input),
        d::<MouseButtonUp>(C::Input),
        d::<MouseMoved>(C::Input),
        d::<MouseWheel>(C::Input),
        d::<PointerClaimedDown>(C::Input),
        d::<PointerClaimedUp>(C::Input),
        d::<Hit>(C::Physics),
        d::<BeginOverlap>(C::Physics),
        d::<EndOverlap>(C::Physics),
        d::<TimerFired>(C::Gameplay),
        d::<Damage>(C::Gameplay),
        d::<HealthChanged>(C::Gameplay),
        d::<Died>(C::Gameplay),
        d::<MatchEnded>(C::Gameplay),
        d::<ScoreChanged>(C::Gameplay),
        d::<InteractionFocusChanged>(C::Gameplay),
        d::<Interacted>(C::Gameplay),
        d::<GameBegan>(C::Lifecycle),
        d::<GameEnded>(C::Lifecycle),
        d::<RoleSpawned>(C::Gameplay),
        d::<PossessionChanged>(C::Gameplay),
        d::<GameSaved>(C::Lifecycle),
        d::<GameLoaded>(C::Lifecycle),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use gamma::FieldType;

    #[test]
    fn descriptors_use_script_friendly_fields() {
        let events = builtin_events();
        // 18 plus the four session events (GameBegan, GameEnded,
        // RoleSpawned, PossessionChanged) and the two of saved games
        // (GameSaved, GameLoaded), and HealthChanged, Died, MatchEnded, ScoreChanged, InteractionFocusChanged and Interacted.
        assert_eq!(events.len(), 30);
        let hit = &events.iter().find(|(d, _)| d.name == "Hit").unwrap().0;
        assert_eq!(hit.id, Hit::stable_type_id());
        assert_eq!(
            hit.fields,
            vec![
                ("entity".to_owned(), FieldType::U64),
                ("other".to_owned(), FieldType::U64),
                ("impulse".to_owned(), FieldType::F64)
            ]
        );
        let names: std::collections::HashSet<_> = events.iter().map(|(d, _)| &d.name).collect();
        assert_eq!(names.len(), events.len(), "names are unique");
    }
}
