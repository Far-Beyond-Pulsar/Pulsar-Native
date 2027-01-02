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
//! | [`TextTyped`] | global | the same, for the characters the keys typed |
//! | [`PointerClaimedDown`] / [`PointerClaimedUp`] | global | the same, for a press something on screen claimed |
//! | [`TouchDown`] / [`TouchMoved`] / [`TouchUp`] | global | a game on a touch screen, for every finger |
//! | [`VirtualKey`] | global | on-screen sticks and buttons |
//! | [`GamepadChanged`] | global | a game in a headset, for its controllers |
//! | [`ControllerChanged`] | global | the input runtime, for controllers a pad library reads |
//! | [`Hit`], [`BeginOverlap`], [`EndOverlap`] | the entity hit / overlapping | contact producers (see below) |
//! | [`TimerFired`] | the timer owner's entity (global for unbound scripts) | `timer::set` timers |
//! | [`Damage`] | the damaged entity | `game::apply_damage` |
//! | [`MatchEnded`] | global | `game::end_match`, once per level |
//! | [`MatchPhaseChanged`] | global | `game::set_match_phase` and `game::end_match`; on a client, the server's phase |
//! | [`TraitReplied`] | the caller's entity | the script driver, when a trait call a script made got a reply |
//! | [`GameBegan`] / [`GameEnded`] | global | the script driver, when play starts (after the roles spawned) and when it ends (before the roles go) |
//! | [`RoleSpawned`] | global | the script driver, for each role entity it spawns (any registered role, the engine's or a plugin's) |
//! | [`GameSaved`] / [`GameLoaded`] | global | the tick loop, when a save is on disk or failed / the script driver, when a saved game is back (the tick loop when it failed) |
//! | [`LanguageChanged`] | global | the tick loop, when a script chose another language |
//! | [`SessionStarted`] / [`SessionEnded`] | global | the tick loop, when a multiplayer session this game asked for began or failed / is over |
//! | [`ServerAnswered`] | global | the tick loop, when a server asked about itself answered or did not |
//! | [`JoinCodeChanged`] | global | the tick loop, when players can join the game hosted here by a code, or no longer |
//! | [`GamesFound`] | global | the tick loop, when a search for games is answered |
//! | [`InvitationAccepted`] | global | the tick loop, when the player accepted an invitation outside the game |
//! | [`PlayerJoined`] / [`PlayerLeft`] | global | the script driver, when a player starts to play the level, before their character is there / when they are gone, before it goes |
//! | [`PossessionChanged`] | global | the script driver, when the local player's controller takes or releases its pawn |
//!
//! Contacts: [`Hit`], [`BeginOverlap`] and [`EndOverlap`] are raised only by
//! contact producers, the plugins that simulate
//! ([`crate::contacts`]); without one they never fire.

use gamma::{Event, EventDescriptor, pulsar_event};

use crate::hub::EventCategory;

/// A game controller's control changed, where the host reads it and not a pad
/// library (a headset's controllers). `control` is the id input files store
/// (`Gamepad.FaceBottom`); buttons read 0 or 1, triggers 0 to 1, sticks -1 to
/// 1 with right and up positive.
#[pulsar_event(dynamic, name = "GamepadChanged", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct GamepadChanged {
    pub control: String,
    pub value: f64,
}

/// A game controller's control changed, as a controller library read it: the
/// same `control` ids and values as [`GamepadChanged`]. The input runtime
/// publishes it in every input mode, also while gameplay input is not read, so
/// that what is not a gameplay action (moving through a menu) hears the pad.
/// Controls a host reads itself arrive as [`GamepadChanged`] only.
#[pulsar_event(dynamic, name = "ControllerChanged", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct ControllerChanged {
    pub control: String,
    pub value: f64,
}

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

/// The player typed `text`: what the keyboard layout makes of the keys, with
/// Shift and dead keys applied and once more for each repeat of a held key.
/// Published after the [`KeyDown`] that typed it. A key that types nothing
/// (Enter, an arrow) has none.
#[pulsar_event(dynamic, name = "TextTyped", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct TextTyped {
    pub text: String,
}

impl TextTyped {
    /// The event of a key that produced `text`; `None` when no character of it
    /// is one to read (Backspace and Escape produce control characters).
    pub fn of(text: &str) -> Option<Self> {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        (!text.is_empty()).then_some(Self { text })
    }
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
///
/// Later fields are added at the end, so a handler of the first ones keeps
/// working.
#[pulsar_event(dynamic, name = "Hit", crate = gamma)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub entity: u64,
    pub other: u64,
    /// Magnitude of the contact impulse.
    pub impulse: f64,
    /// Where they touched, in the world.
    pub point_x: f64,
    pub point_y: f64,
    pub point_z: f64,
    /// Unit normal of the surface hit, pointing from `other` into `entity`.
    pub normal_x: f64,
    pub normal_y: f64,
    pub normal_z: f64,
    /// Metres per second at which they came together, along the normal.
    pub speed: f64,
    /// The surface that the physics material of `entity`'s shape names
    /// (`wood`); empty when the simulation has no such names.
    pub surface: String,
    /// That of `other`'s.
    pub other_surface: String,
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

/// A trait call the object `entity` made (`trait::call`) got a reply from
/// `from`, at the end of the script phase. Only the value the method replied
/// is set: `number` (also integers), `text`, `flag` or `object`.
#[pulsar_event(dynamic, name = "TraitReplied", crate = gamma)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TraitReplied {
    pub entity: u64,
    pub from: u64,
    /// The method that was called.
    pub method: String,
    pub number: f64,
    pub text: String,
    pub flag: bool,
    pub object: u64,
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

/// The level's match was won or lost (`game::end_match`); the first result
/// counts until the level is loaded again.
#[pulsar_event(dynamic, name = "MatchEnded", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatchEnded {
    pub won: bool,
}

/// The match moved to another phase (`game::set_match_phase`, or `over` from
/// `game::end_match`). A client hears the server's phase, with `previous`
/// empty for the first one it is told.
#[pulsar_event(dynamic, name = "MatchPhaseChanged", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct MatchPhaseChanged {
    pub phase: String,
    pub previous: String,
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

/// A player starts to play the level: the one at this machine, or in a
/// multiplayer game one on another (published on the server). Their character
/// spawns next.
#[pulsar_event(dynamic, name = "PlayerJoined", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerJoined {
    pub player: i64,
}

/// A player on another machine left. Their character goes next.
#[pulsar_event(dynamic, name = "PlayerLeft", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerLeft {
    pub player: i64,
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

/// A session this game asked for began (`error` is empty) or could not.
/// `hosting` says whether this game is the server.
#[pulsar_event(dynamic, name = "SessionStarted", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct SessionStarted {
    pub hosting: bool,
    pub error: String,
    /// What kind of thing went wrong (`pulsar_game::net::FailureKind::word`),
    /// empty when nothing did.
    pub kind: String,
}

/// Players who don't know its address can join the game hosted here by giving
/// `code` to Join Game. When it is empty they cannot, and `error` says why; the
/// session goes on for others.
#[pulsar_event(dynamic, name = "JoinCodeChanged", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct JoinCodeChanged {
    pub code: String,
    pub error: String,
}

/// A search for games to join is answered: it found `count`. `error` says why
/// it could not search, and is empty when it did.
#[pulsar_event(dynamic, name = "GamesFound", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct GamesFound {
    pub count: i64,
    pub error: String,
}

/// The server at `address` answered a question about itself, or did not:
/// `error` says why, and is empty when it did. `compatible` is whether this
/// build can play with it. `version` is the server's build, empty when it says
/// none.
#[pulsar_event(dynamic, name = "ServerAnswered", crate = gamma)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerAnswered {
    pub address: String,
    pub game: String,
    pub version: String,
    pub compatible: bool,
    pub players: i64,
    pub max_players: i64,
    pub password: bool,
    pub ping_ms: i64,
    pub error: String,
}

/// The player accepted an invitation outside the game. The game decides when to
/// give `address` to Join Game.
#[pulsar_event(dynamic, name = "InvitationAccepted", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct InvitationAccepted {
    pub address: String,
}

/// The session is over: `reason` says why, and is empty when this game left
/// it.
#[pulsar_event(dynamic, name = "SessionEnded", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct SessionEnded {
    pub reason: String,
    /// What kind of thing ended it (`pulsar_game::net::FailureKind::word`),
    /// empty when this game left.
    pub kind: String,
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

/// A finger went down on a touch screen, at window pixel `(x, y)`. `finger` is
/// the number it keeps until it lifts, from 0; `claimed` says that something on
/// screen takes it (`engine_backend::scene::game_hooks::PointerClaimRegistration`).
/// The first finger down is also the pointer, with the mouse's events.
#[pulsar_event(dynamic, name = "TouchDown", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchDown {
    pub finger: i64,
    pub x: f64,
    pub y: f64,
    pub claimed: bool,
}

/// A finger that is down moved to window pixel `(x, y)`.
#[pulsar_event(dynamic, name = "TouchMoved", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchMoved {
    pub finger: i64,
    pub x: f64,
    pub y: f64,
}

/// A finger lifted, or the system took it (then `(x, y)` may be off the
/// screen).
#[pulsar_event(dynamic, name = "TouchUp", crate = gamma)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchUp {
    pub finger: i64,
    pub x: f64,
    pub y: f64,
}

/// An on-screen control drives the input key `key` (`Touch.LeftStick`): `x` is
/// its value (1 down and 0 up for a button), and `y` the second axis of a
/// stick, positive up.
#[pulsar_event(dynamic, name = "VirtualKey", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct VirtualKey {
    pub key: String,
    pub x: f64,
    pub y: f64,
}

/// The game is shown in another language from now on; `language` is its code
/// (`de`). A text put together from translated parts is put together again here.
#[pulsar_event(dynamic, name = "LanguageChanged", crate = gamma)]
#[derive(Clone, Debug, PartialEq)]
pub struct LanguageChanged {
    pub language: String,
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
        d::<TextTyped>(C::Input),
        d::<MouseButtonDown>(C::Input),
        d::<MouseButtonUp>(C::Input),
        d::<MouseMoved>(C::Input),
        d::<MouseWheel>(C::Input),
        d::<GamepadChanged>(C::Input),
        d::<ControllerChanged>(C::Input),
        d::<PointerClaimedDown>(C::Input),
        d::<PointerClaimedUp>(C::Input),
        d::<TouchDown>(C::Input),
        d::<TouchMoved>(C::Input),
        d::<TouchUp>(C::Input),
        d::<VirtualKey>(C::Input),
        d::<Hit>(C::Simulation),
        d::<BeginOverlap>(C::Simulation),
        d::<EndOverlap>(C::Simulation),
        d::<TimerFired>(C::Gameplay),
        d::<Damage>(C::Gameplay),
        d::<MatchEnded>(C::Gameplay),
        d::<MatchPhaseChanged>(C::Gameplay),
        d::<TraitReplied>(C::Gameplay),
        d::<GameBegan>(C::Lifecycle),
        d::<GameEnded>(C::Lifecycle),
        d::<RoleSpawned>(C::Gameplay),
        d::<PlayerJoined>(C::Gameplay),
        d::<PlayerLeft>(C::Gameplay),
        d::<PossessionChanged>(C::Gameplay),
        d::<GameSaved>(C::Lifecycle),
        d::<GameLoaded>(C::Lifecycle),
        d::<LanguageChanged>(C::Gameplay),
        d::<SessionStarted>(C::Lifecycle),
        d::<SessionEnded>(C::Lifecycle),
        d::<JoinCodeChanged>(C::Lifecycle),
        d::<GamesFound>(C::Lifecycle),
        d::<InvitationAccepted>(C::Lifecycle),
        d::<ServerAnswered>(C::Lifecycle),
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
        // (GameSaved, GameLoaded), MatchEnded, GamepadChanged,
        // ControllerChanged, the two of players who come and go (PlayerJoined,
        // PlayerLeft), TraitReplied, SessionStarted, SessionEnded and
        // JoinCodeChanged, GamesFound, InvitationAccepted, LanguageChanged and TextTyped,
        // MatchPhaseChanged, the three of fingers and VirtualKey, and
        // ServerAnswered.
        assert_eq!(events.len(), 43);
        let hit = &events.iter().find(|(d, _)| d.name == "Hit").unwrap().0;
        assert_eq!(hit.id, Hit::stable_type_id());
        assert_eq!(
            hit.fields,
            vec![
                ("entity".to_owned(), FieldType::U64),
                ("other".to_owned(), FieldType::U64),
                ("impulse".to_owned(), FieldType::F64),
                ("point_x".to_owned(), FieldType::F64),
                ("point_y".to_owned(), FieldType::F64),
                ("point_z".to_owned(), FieldType::F64),
                ("normal_x".to_owned(), FieldType::F64),
                ("normal_y".to_owned(), FieldType::F64),
                ("normal_z".to_owned(), FieldType::F64),
                ("speed".to_owned(), FieldType::F64),
                ("surface".to_owned(), FieldType::Str),
                ("other_surface".to_owned(), FieldType::Str)
            ]
        );
        let names: std::collections::HashSet<_> = events.iter().map(|(d, _)| &d.name).collect();
        assert_eq!(names.len(), events.len(), "names are unique");
    }

    #[test]
    fn only_characters_to_read_are_typed() {
        let typed = |text: &str| TextTyped::of(text).map(|e| e.text);
        assert_eq!(typed("é").as_deref(), Some("é"));
        assert_eq!(typed(" ").as_deref(), Some(" "));
        assert_eq!(typed("\u{8}"), None);
        assert_eq!(typed("\r"), None);
        assert_eq!(typed(""), None);
    }
}
