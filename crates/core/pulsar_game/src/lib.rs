//! # pulsar_game
//!
//! The Pulsar game runtime crate.  Provides:
//!
//! - **Archetypal ECS** — `World`, `Entity`, `Component`, queries.
//! - **Component lifecycle** — [`lifecycle::Actor`] / [`lifecycle::WorldActor`]
//!   with `construct` / `begin_play` / `tick` / `end_play`, and
//!   [`lifecycle::NativeActor`] for boxed script actors.
//! - **System schedule** — ordered `Schedule` of ECS `SystemFn`s.
//! - **Tick loop** — `TickLoop` with fixed or variable timestep.
//! - **Async task pool** — smol-backed `TaskPool` for background work.
//! - **Event channels** — `EventWriter<T>` / `EventReader<T>`.
//! - **Game time** — `GameTime` and `DeltaTime`.

//!
//! The window, the renderer, the free camera and Play-in-Editor are the
//! `client` feature, on by default. A dedicated server's build leaves it out:
//! the same game, with no wgpu, Helio or winit in it.

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![warn(clippy::undocumented_unsafe_blocks)]

pub use pulsar_core::{EventBuffer, EventReader, EventWriter, GameTime, TaskPool, TickMode};
/// The engine's events and key codes, for [`class::Cx::listen`].
pub use pulsar_events as events;

// Generated actors address the live world through `pulsar_world_registry`'s
// dispatcher.
//
// `Actor` is the component lifecycle's trait (`lifecycle::Actor`); SceneDB no
// longer has an actor trait of its own.
pub use lifecycle::Actor;
pub use pulsar_scenedb::{
    Archetype, ArchetypeId, ArchetypeKey, Component, Entity, QueryIter, Schedule, World, WorldQuery,
};

/// The clock: `std::time`, except in a browser, where reading it panics.
pub(crate) mod clock {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::{Instant, SystemTime, UNIX_EPOCH};
    #[cfg(target_arch = "wasm32")]
    pub use web_time::{Instant, SystemTime, UNIX_EPOCH};
}

// The component lifecycle traits and the native script actors that run
// through it (`docs/public/docs/engine-dev/scene-data/component-lifecycle.md`).
pub mod capabilities;
pub mod class;
pub mod frame_pacer;
#[cfg(feature = "client")]
pub mod frame_stats;
#[cfg(feature = "client")]
pub mod frame_turn;
#[cfg(feature = "client")]
pub mod late_look;
pub mod latency;
pub mod lifecycle;
#[cfg_attr(target_arch = "wasm32", path = "log_web.rs")]
pub mod log;
mod log_sinks;
mod logs;
pub mod pointer;
mod stage_times;
mod tick_stats;
// A touch screen as the pointer (Android, iOS).
#[cfg(feature = "client")]
mod touch;

// Script classes on the engine script VM (module.json builds).
pub mod scripting;

// Multiplayer: the server, the client and what replicates.
pub mod net;

// Window / rendering integration
pub mod camera_selection;
#[cfg(feature = "client")]
pub mod freecam;
pub mod level_pipeline;
pub mod play_content;
pub mod render_camera;
#[cfg(feature = "client")]
pub mod window;
#[cfg(feature = "client")]
pub mod windowed_app;

// The movie render process (`--render-movie`).
#[cfg(feature = "client")]
pub mod movie;

// Play In Editor — host-driven embedding
#[cfg(feature = "client")]
pub mod embed;
#[cfg(feature = "client")]
mod game_view;
#[cfg(feature = "client")]
mod host_pacing;
// What the editor reads of that game (`level_editor_play_inspect`).
#[cfg(feature = "client")]
pub mod inspect;
// What the editor calls in it (`level_editor_play_call`).
#[cfg(feature = "client")]
pub mod play_call;

// The game in a headset (OpenXR), for hosts on the platforms that have one.
#[cfg(all(
    feature = "client",
    any(windows, target_os = "linux", target_os = "android")
))]
pub mod headset;

// A generated game on Android: what its `android_main` calls.
#[cfg(all(target_os = "android", feature = "client"))]
pub mod android;

// Standalone entry point: content discovery, headless runs
#[cfg(feature = "alloc-profile")]
pub mod alloc_profile;
/// The log and the crash reports of a released game.
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    path = "crash_report/none.rs"
)]
mod crash_report;
#[cfg(feature = "hot-reload")]
mod hot_reload;
pub mod standalone;

// A dedicated server: what a generated server's `main` calls.
#[cfg(not(target_arch = "wasm32"))]
pub mod server;

// One world on several servers.
pub mod zones;

// Legacy tick loop (uses extracted primitives)
pub mod tick;

// The Blueprints a level assigns to the engine roles, resolved for the spawn step.
pub mod roles;

#[cfg(not(target_arch = "wasm32"))]
mod stop_signal;

// Saved games: what play changed in a level, on disk, and back.
pub mod save;

// The language the game is shown in, and the player's choice of it.
pub(crate) mod localization;

// What a running game asks of its host (input mode, quit), and the level
// events a host follows.
pub mod game_control;
/// A player's graphics options over the project's settings.
pub mod player_graphics;

// Whether the local player possesses a pawn: the gate that keeps the free
// camera off the keys the pawn listens to. What a possession attaches to the
// pawn is the plugins' (`engine_backend::scene::game_hooks`).
pub mod possession;

// The entity the local player's view follows (set by possession, read by the
// hosts' camera selection).
pub mod view_target;

// Where the player looks from, when only the host knows it.
pub mod host_view;

// The one pulsar_core::GameTime <-> pulsar_scenedb::GameTime seam
pub mod time;

// Gameplay script-crate actors: identity-tagged registration + native hot
// reload. Generated projects and scripts/ crates register through
// `TickLoop::register_native_actor`.
pub mod scripts;

// `NativeScriptComponent`: actors of a script crate that a level places.
pub mod placed_actors;

// Cross-object reference resolution for blueprint graphs: the one
// implementation BOTH compile targets call (VM trampolines + generated Rust).
pub mod script_refs;

/// Component vocabulary gameplay scripts attach most often.
///
/// User script crates depend only on `pulsar_game`; this module is their
/// single import surface for making entities visible — a mesh plus its
/// placement. Re-exports, not wrappers: these are the SAME types the
/// renderer's maintainers subscribe to, so mutations made through them are
/// visible on the next frame exactly like editor edits.
pub mod scene {
    pub use engine_backend::scene::{Name, Transform, TransformValue, Visibility};
    /// Objects are made with `world.spawn_object(SpawnObject::new("name"))`:
    /// one a level holds, a save keeps and a script can find, unlike a bare
    /// `world.spawn()`.
    pub use engine_backend::scene::{SceneWorldExt, SpawnObject};
    /// Components attach to objects as instance entities:
    /// `attach_value` adds one, `attachments` finds and edits them.
    pub use pulsar_world_registry::pulsar_scene_model::attachments;
    pub use pulsar_world_registry::{attach_value, AttachError};

    /// Attach a component of the class `class_name` to `owner` and set its
    /// reflected `properties` by name (each value as JSON text), as the
    /// editor's property edits do: the path every kind takes from a script
    /// that does not link the kind's crate (a mesh:
    /// `attach_class(world, cube, "StaticMeshComponent",
    /// &[("mesh_asset", "\"meshes/primitives/SM_Cube.fbx\"")])`).
    /// Refused when no enabled plugin registers the class or a property does
    /// not take its value; the instance is removed again then, with those that
    /// came because it requires them.
    pub fn attach_class(
        world: &mut pulsar_scenedb::World,
        owner: pulsar_scenedb::Entity,
        class_name: &str,
        properties: &[(&str, &str)],
    ) -> Result<pulsar_scenedb::Entity, String> {
        // The new instance is the last of its class on the owner.
        let index = pulsar_world_registry::component_records(world, owner)
            .iter()
            .filter(|record| record.class_name == class_name)
            .count() as u32;
        // Placed as the editor's Add Component places it: the classes it
        // requires come with it.
        let placed = pulsar_world_registry::instances::place_with_required(
            world,
            owner,
            pulsar_world_registry::pulsar_scene_model::NewInstance::new(class_name),
            pulsar_world_registry::ComponentPayload::Default,
        )
        .map_err(|error| error.to_string())?;
        for (property, value) in properties {
            let set = serde_json::from_str(value)
                .map_err(|error| format!("{class_name}.{property}: invalid value: {error}"))
                .and_then(|value| {
                    pulsar_world_registry::set_component_property(
                        world, owner, class_name, index, property, value,
                    )
                    .map_err(|error| error.to_string())
                });
            if let Err(error) = set {
                pulsar_world_registry::instances::unplace(world, &placed);
                return Err(error);
            }
        }
        Ok(placed[0])
    }

    /// Whether `owner` has an enabled component of the class `class_name`.
    pub fn has_component(
        world: &pulsar_scenedb::World,
        owner: pulsar_scenedb::Entity,
        class_name: &str,
    ) -> bool {
        pulsar_world_registry::component_records(world, owner)
            .iter()
            .any(|record| record.enabled && record.class_name == class_name)
    }
}

// Exported (generated) actors name this crate as `pulsar_game`; inside it,
// that path is this crate.
extern crate self as pulsar_game;

// No object kind's plugin is linked here: a game built for a project links
// the project's enabled plugins' root crates
// (`pulsar_project`), and their components,
// scene subsystems, payload publishers, render features and settings register
// through `inventory`.

// Compile-time drift guard: exported actors must match the pinned crates
#[cfg(test)]
mod blueprint_codegen_drift;

// The always-compiled probe: the checked-in generated actor
#[cfg(test)]
mod export_probe;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod test_probe;

/// The process's content root (`pulsar_content::current`) is a global: tests
/// that install it or read it hold this lock for their whole duration, so two
/// of them never read each other's project.
#[cfg(test)]
pub(crate) static CONTENT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// What game code writes as `pulsar::..` (the generated crate names this one
// `pulsar`): `#[pulsar::class]`, `#[pulsar::methods]`.
pub use class::{Class, Cx, Heard};
pub use pulsar_macros::class;
pub use pulsar_scenedb::component_methods as methods;

/// Convenience prelude — glob-import this to get the whole public API.
pub mod prelude {
    pub use crate::class::{Class, Cx, Heard};
    pub use crate::lifecycle::Actor;
    #[cfg(feature = "client")]
    pub use crate::{
        freecam::FreeCam,
        window::{WindowDescriptor, WindowHandle, WindowManager},
    };
    pub use crate::{
        render_camera::RenderCamera,
        scripting::ScriptRuntime,
        tick::{ScriptStats, SharedTickLoop, TickLoop},
        view_target::{BlendCurve, ViewBlend},
    };
    pub use pulsar_core::{EventReader, EventWriter, GameTime, TaskPool, TickMode};
    pub use pulsar_scenedb::{Component, Entity, QueryIter, Schedule, World, WorldQuery};
}

// The unit tests' classes carry a language's class marker, and no plugin is
// activated in them: an engine-origin test language claims the marker, so a
// class asset path resolves to its class name (#2021). An inline test module,
// last in the file: test code may name a plugin's marker (the layer gate).
#[cfg(test)]
mod test_language {
    pulsar_language::submit_test_language!("test.graph", ["graph_save.json"]);
}

/// The crates [`export_pie_runtime_attach!`] expands through.
#[doc(hidden)]
#[cfg(feature = "client")]
pub mod __attach {
    pub use engine_fs;
    pub use helio_core;
    pub use parking_lot_core;
}

/// Exports, from a game library, the entry points the editor calls before any
/// other code of it when Play-in-Editor loads it: the library's parking lot
/// and Helio runtime become the editor's, and its `engine_fs` sees the editor's
/// mounts. Without the first two a lock shared with the editor deadlocks. Call it once, in the library's root.
#[cfg(feature = "client")]
#[macro_export]
macro_rules! export_pie_runtime_attach {
    () => {
        $crate::__attach::parking_lot_core::export_attach!();
        $crate::__attach::helio_core::export_runtime_attach!();
        $crate::__attach::engine_fs::export_mounts_attach!();
    };
}
