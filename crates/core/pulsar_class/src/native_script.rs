//! The `NativeScriptComponent`: binds a scene object to an actor type from a
//! Rust gameplay script crate.
//!
//! Blueprint classes are placed as `ClassInstance`s; native script crates
//! are not class assets (no class directory, prefab or GUID; the crate
//! registers actor types in code), so they keep their own small component.
//! It replaces the "rust mode" of the retired `ScriptComponent`
//! (`{ "mode": "rust", "script_crate", "actor_type" }`), which the level
//! migration converts.

use engine_class_derive::{engine_class, register_world_component};

/// Component class name of [`NativeScriptComponent`].
pub const NATIVE_SCRIPT_COMPONENT: &str = "NativeScriptComponent";

/// Runs the actor type `actor_type` from script crate `script_crate` on
/// this object while the game plays.
#[engine_class(category = "Scripting", default, clone, debug, serialize, deserialize)]
pub struct NativeScriptComponent {
    /// Cargo package name of the script crate under `<project>/scripts/`.
    #[property]
    pub script_crate: String,
    /// Actor type the crate offers (`TickLoop::offer_native_actor::<Type>`): its
    /// name, or its path in the crate when two modules have a type of that name.
    #[property]
    pub actor_type: String,
}

impl NativeScriptComponent {
    pub fn new(script_crate: impl Into<String>, actor_type: impl Into<String>) -> Self {
        Self {
            script_crate: script_crate.into(),
            actor_type: actor_type.into(),
        }
    }
}

// What runs it is `pulsar_game::placed_actors`, which has the actors: this
// crate also serves the editor and tools, which run none.
#[register_world_component]
impl NativeScriptComponent {}
