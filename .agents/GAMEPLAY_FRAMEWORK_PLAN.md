# Gameplay framework for Blueprint-only projects (Pulsar-Native#2542)

What somebody with Blueprints only can and cannot build, what phase 1 added, and what is next.
The roles and trait machinery is `TRAITS.md`, running and level switching `GAMEPLAY.md`, saves
`SAVE_GAMES.md`, networking `MULTIPLAYER_GAME_PLAN.md`.

## Audit (from the code, before phase 1)

Much of a framework existed; most of the gap was a few missing pieces that stop a loop from closing,
plus discoverability.

| Need | Before | How, or what was missing |
|---|---|---|
| Death and respawn | **No** | Nothing to die from; a destroyed pawn stayed destroyed. A class spawned with `world::spawn` is not possessed |
| Health and damage | Half | `game::apply_damage` and `On Damage` existed; every class kept its own number and death check |
| Win, lose, restart | **No** | No match result. Restart was `Load Level` with the level's path typed in |
| Talking to the rules (score, game mode) | Hard | `game::instance` existed; nothing found the game mode, game state, controller or character. Only `Send <Event> to Class` or global events |
| Player spawn position | Level file only | `world_settings.player_start`, no editor field; no checkpoint |
| Game rules and match state | Yes | Game Mode and Game State roles with variables; `on_game_start`, `on_player_joined`, `on_game_end` |
| Score | Yes | A Game State variable and a custom event sent to it (once it could be found) |
| Player state across levels | Yes | The game instance's variables (`Get Game Instance`), and levels are remembered as left |
| Spawning and destroying | Yes | `world::spawn`, `spawn_child`, `destroy`; `EntitySpawned` / `EntityDestroyed` |
| Timers | Yes | `delay`, `retriggerable_delay`, `timer::set` with `On TimerFired`, `schedule::*`, `wait::*` |
| Talking between objects | Partly | `Send <Event> to` an entity with another class's custom events, broadcasts, traits for engine hooks. No node calls a trait method on another object, none reads another object's variables, none asks whether it implements a trait |
| Trigger volumes | Yes, hidden | The collider's `trigger_enter` / `trigger_exit` component events. The palette also lists `On BeginOverlap`, `EndOverlap` and `Hit`, which **nothing publishes** (#924) |
| Interaction ("press E") | By hand | A project input action, a `physics::raycast` or `overlap_sphere`, an event to what was hit |
| Widgets showing state | Yes, push | `WidgetComponent` `set_number` / `set_text` / ... when something changes; button events. No binding of a parameter to a value |
| Save and load | Yes | `save::*` |

## Design

One system: components report with engine events, rules are Blueprints on the roles, and the engine
offers script nodes for what only the session can do. No new trait methods (so no contract version
change and no existing Blueprint breaks).

For server authority later: health changes from damage in one place (the component), and respawn
and the match result are requests a script makes that the driver refuses on a client.

## Phase 1: the loop (built)

| Piece | What |
|---|---|
| `HealthComponent` (gameplay plugin) | `max_health`, `health`, `can_be_damaged`; `damage`, `heal`, `revive`, `is_alive`. Hears `Damage` on its object. No instance: no cost |
| `On HealthChanged` (entity, health, max_health) | The object's channel, on any change. For HUDs and hit reactions |
| `On Died` (entity, instigator) | The object's channel and global: the object reacts `Self`-scoped, the rules globally |
| `Get Game Mode` / `Game State` / `Player Controller` / `Player Character` | `game::mode`, `state`, `controller`, `player` |
| `Respawn Player`, `Set Spawn Point` | New character of the level's class, possessed, at the checkpoint or start |
| `End Match` (won), `On MatchEnded` (won) | First result counts until the level loads again |
| `Restart Level` | The current level from its file |

A loop: the Game Mode starts in `on_game_start`; hazards `apply_damage`; pickups send a custom
score event to `Get Game State`, which sets its HUD widget; the Game Mode hears `On Died`, delays,
`Respawn Player` or `End Match`; `On MatchEnded` shows a screen whose button calls `Restart Level`.

Put the delay before a respawn in the Game Mode: the dying character's script ends with it.
`health` reaching the HUD the first time is read with the component's getter in `begin_play`; the
event reports changes only.

Tests: `plugins/installed/tests/game_loop.rs` (packaged, headless, Blueprints only), unit tests in
`plugins/vendor/gameplay/src/health.rs`.

## Phase 2: score, finding objects, interaction, match time (built)

| Piece | What |
|---|---|
| `ScoreComponent` (gameplay plugin) | `score`, `add_points`, `reset_score`. A Blueprint variable cannot be read from another object; this can (`Get Game State` -> component -> `score`). Put it on the Game State (team) or a controller or character (their own) |
| `On ScoreChanged` (entity, score, delta) | The object's channel and global, for HUDs and win conditions |
| `Find All Objects of Class`, `Count Objects of Class`, `Find Nearest Object of Class` | `world::find_all_of_class`, `count_of_class`, `nearest_of_class`: the doors to open, the enemies left. An object destroyed this frame is left out; one spawned this frame appears next frame |
| `InteractableComponent` (`prompt`, `enabled`, `extra_reach`) | Marks what can be used |
| `InteractorComponent` (`reach`, `half_angle_deg`, `interact`) | On who acts. Focus is the nearest one in reach and in front, by the camera's control yaw when the camera follows it, else the object's -Z |
| `On InteractionFocusChanged` (entity, target, prompt) | For the "press E" text; empty prompt when nothing is in reach |
| `On Interacted` (entity, instigator) | What was used (`Self`-scoped on it) and global |
| `Get Match Time`, `Is Match Over`, `Was Match Won` | The clock starts with the game mode and stops at End Match. A time limit is `Get Match Time` or a `delay` in the game mode |

The events are the plugin's (`plugins/vendor/gameplay/src/events.rs`), each offered by a
`ComponentEventRegistration` of the component that raises it, the engine's seam for a plugin's
events: a name without a `Class.` part gets `On` / `Send` / `Broadcast` nodes like a built-in one.
With the plugin disabled they are on no hub and in no palette, and a Blueprint that names one fails
to compile saying which plugin it needs (`explain_disabled_plugin`;
`plugins/installed/tests/disabled_plugin_events.rs`). `MatchEnded` and the match clock are the
core's: the match result and the game mode role live in the core game loop.

Interaction wiring: an input action of the project, `On <action>` on the character, then
`InteractorComponent.interact`. The default character does not have the component or the action.

Tests: `plugins/installed/tests/gameplay_framework.rs` (one packaged, headless Blueprint project per
node group), unit tests in the plugin's `score.rs` and `interaction.rs`.

Talking between objects otherwise: `Send <Event> to` an entity found by the nodes above, and
component getters and methods on it.

Timers and spawning need nothing new: `delay`, `timer::set`, `schedule::*`, `world::spawn` and
`destroy` cover them.

## Phase 3: trait calls, HUD values (built)

**Calling a trait on another object.** Two nodes, for every trait of the project (its own, the
engine's, enabled plugins'):

- `trait::call::<trait id>::<method>` ("Call <method>", category `Traits/<Trait>`): inputs
  `target` (this object when unwired) and the method's parameters. The compiler imports
  `trait::call@<id>.<method>`, a polymorphic native that queues a `WorldCommand::CallTrait`; the
  driver applies it at the end of the script phase through the one dispatcher, so Blueprint events
  and native implementers both run. No return value (trait events have none). An object that does
  not implement the trait, or is gone, is left alone. One spawned this frame has no script yet.
- `trait::implements` (`entity`, trait id, path or name) -> bool.

A call of a trait or method that is not there, or with other parameters than the trait has now, is a
compile error naming the node. A scope that discards commands (a level ending, the game instance
shutting down) discards trait calls made in it too, as it does spawns.

**HUD values.** No new node: `ScoreChanged` / `HealthChanged` handlers set widget parameters with
`WidgetComponent`'s setters, and the clock is `game::match_time` set on tick (the run is tested in
`plugins/installed/tests/gameplay_framework.rs`). The UI and gameplay plugins know nothing of each
other: the Blueprint joins them.

**Declarative widget binding: decided against (#1176).** A widget showing a game value with no
script is not wanted. Values reach widgets through a script, as above; #1176's other half (a
widget's exposed parameters and functions as typed Blueprint nodes) is that issue's work.

## Phase 6, part: the match and checkpoint in saves (built)

Written 2026-12-25; not yet verified by a build or run.

A save, a level left and entered again, and a kept world hold the level's checkpoint
(`game::set_spawn_point`), the match clock and the match result (`SaveData::rules`). They are set
before anything of the level begins and again after `begin_play`, so `begin_play` setting a new game
up does not undo them (its `set_spawn_point` is dropped when the save has a checkpoint).
`MatchEnded` is not announced again: a HUD that shows the result reads `Is Match Over` / `Was Match
Won` in `begin_play` or on `GameLoaded`. A kept world writes the clock in 10 second steps.

Test: `pulsar_game/src/save/tests/left.rs`
(`the_checkpoint_and_the_match_come_back_with_their_level`).

## Phase 7: talking to objects, protection, sight, players (built)

Written 2026-12-25; not yet verified by a build or run.

| Piece | What |
|---|---|
| Player Start | A World Settings field (`ui_level_editor`, `world_settings.player_start`, `pulsar_traits::roles::PLAYER_START_KEY`) |
| Respawn protection | `HealthComponent.spawn_protection` (seconds, 0 is off): no damage for that long after `begin_play` and `revive`; `protect` and `is_protected` methods |
| Line of sight | `InteractorComponent.blocked_by_walls` (off by default): a solid collider between hides the object, by the physics plugin's `raycast_all` (`gameplay/src/sight.rs`; an optional dependency) |
| Another object's variables | `object::get_bool` / `get_int` / `get_float` / `get_string` / `get_entity` / `has_variable` (`Objects` category). A read sees the value as of the scripts' start in this frame; the driver copies variables only while a loaded class imports one (`scripting/object_natives.rs`) |
| Trait replies | In a trait method's event, `trait::reply_number` / `flag` / `text` / `object`; a component's method return value counts too. The caller hears `TraitReplied` (from, method, value) on its own channel; the first reply counts. It is an event, not a value pin: the call runs at the end of the script phase |
| Players | `game::set_player_spawn_point` (a player's own checkpoint, before the level's; only the local player's is saved), `game::player_count`, `game::player_at` |

Per-player respawn is `game::respawn`; per-player state is on their controller (it outlives a
respawn), found with `game::controller_of`.

## Next, largest gap first

- **P3, finding things that already work**: a template project (or a shipped example) that is a whole
  loop with a HUD.
- **P4, object to object**: running a trait method's default body when a class places no node; a
  trait return value as a pin of the call node (needs the VM to call into another instance).
- **P5, interaction**: `Interactor` and an Interact action on the default character; a ready-made
  prompt widget.
- **P6, state**: a match phase; a multiplayer client gets no match clock or result.
- **P7, several players**: other players' own checkpoints in saves.
