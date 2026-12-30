//! Scene collaboration: a field-level [`collab::DocumentAdapter`] over the
//! editor's scene.
//!
//! The scene is a set of *nodes* (one JSON value per object: its fields and
//! its component instances). A replicated edit is a list of path edits and
//! structural edits ([`SceneOp`]), applied atomically. Nothing here knows a
//! component kind: a component is `{class_name, enabled, data}` and is found
//! by the `__instance_id` in its data, never by index.
//!
//! The live scene is reached through [`SceneBackend`]; [`MemScene`] is the
//! in-memory backend the tests use, the editor implements it over its world.
//!
//! | Module | What |
//! |---|---|
//! | [`path`] | `a/b/c` paths into a node, with the component-instance rule |
//! | [`ops`] | [`SceneOp`], [`Edit`] and their bounded wire form |
//! | [`tags`] | which paths replicate and how ([`Tags`]) |
//! | [`backend`] | [`SceneBackend`], [`MemScene`] |
//! | [`adapter`] | [`SceneAdapter`] |
//! | [`diff`] | the edits that turn one node into another (what a local command becomes) |

pub mod adapter;
pub mod backend;
pub mod diff;
pub mod ops;
pub mod path;
pub mod tags;

pub use adapter::obj_key as selection_key;
pub use adapter::{plugin_changes, PluginChange, SceneAdapter, SceneLimits, SceneUndo};
pub use backend::{ApplyScope, MemScene, SceneBackend};
pub use ops::{Edit, SceneOp};
pub use tags::Tags;

/// The id a participant mints for an object it creates: `u<participant>-<n>`.
/// The authority accepts a create only when the id carries the creator's
/// namespace, so two participants can never mint the same id.
pub fn mint_id(participant: u32, n: u64) -> String {
    format!("u{participant}-{n}")
}

/// The participant an id was minted for, if it has the minted form.
pub fn minted_by(id: &str) -> Option<u32> {
    let rest = id.strip_prefix('u')?;
    let (who, n) = rest.split_once('-')?;
    if n.is_empty() {
        return None;
    }
    who.parse().ok()
}
