//! # Pulsar Editor Plugin API
//!
//! This crate defines the core API for creating editor plugins that can be dynamically
//! loaded by the Pulsar engine. Plugins are compiled as dynamic libraries (.dll/.so/.dylib)
//! and loaded from the `plugins/editor/` directory at runtime.
//!
//! ## Architecture
//!
//! This crate follows **GPUI's element lifecycle pattern**, separating concerns into:
//!
//! - **One-time initialization** (editor creation / `EditorHandle::init`): Set up state,
//!   spawn child entities, register subscriptions. Runs once when the panel is created.
//!
//! - **Per-frame rendering** (`EditorHandle::render_frame`): Build the ephemeral element
//!   tree each frame. The tree flows through GPUI's `request_layout` → `prepaint` →
//!   `paint` lifecycle each frame, then is dropped. Persistent state lives in the
//!   editor handle across frames.
//!
//! This prevents the entire editor from being reconstructed every frame — the GPUI
//! view/entity persists, only the element tree is rebuilt per frame.
//!
//! ## Safety Model
//!
//! This plugin system eliminates undefined behavior through **permanent library loading**:
//!
//! - **Plugins are loaded once and NEVER unloaded**
//! - Function pointers, vtables, and drop glue remain valid for process lifetime
//! - Safe to share `Arc<T>`, trait objects, and function pointers across boundary
//! - No complex weak reference workarounds needed
//!
//! ## Module Organization
//!
//! | Module | Contents |
//! |--------|----------|
//! | [`identifiers`] | `PluginId`, `FileTypeId`, `EditorId` |
//! | [`version`] | `VersionInfo`, compile-time version hashing |
//! | [`metadata`] | `PluginMetadata`, `EditorMetadata` |
//! | [`file_types`] | `FileTypeDefinition`, `FileStructure`, `PathTemplate` |
//! | [`error`] | `PluginError` type |
//! | [`statusbar`] | Statusbar button definitions |
//! | [`actions`] | `OpenAsset` action |
//! | [`asset_events`] | `AssetUpdated`: publish / subscribe to asset changes by kind |
//! | [`asset_format`] | `AssetFormat`: a file type that an assistant can read, check and write |
//! | [`ai`] | `AiToolDefinition`, `FsContext` |
//! | [`components`] | `ComponentDefinition`, `EditorPluginComponents` |
//! | [`traits`] | `ProjectTraits`: query the project trait database (roles, implementers) |
//! | [`plugin`] | `EditorPlugin` trait, `export_plugin!` macro |
//! | [`editor_element`] | `EditorHandle`, `EditorElement` — init vs render lifecycle |
//! | [`helpers`] | `standalone_file_type()`, `folder_file_type()` |
//!
//! ## Creating a Plugin
//!
//! 1. Create a new crate with `crate-type = ["cdylib"]`
//! 2. Add dependency on `plugin_editor_api` (same version as engine!)
//! 3. Implement the `EditorPlugin` trait
//! 4. Use the `export_plugin!` macro to export your plugin
//!
//! ### With Init/Render Lifecycle (GPUI Pattern)
//!
//! ```rust,ignore
//! use plugin_editor_api::*;
//! use plugin_editor_api::editor_element::*;
//!
//! struct MyEditor { /* persistent state */ }
//!
//! impl EditorHandle for MyEditor {
//!     fn init(&mut self, editor_id: &EditorId, file_path: &Path,
//!             window: &mut Window, cx: &mut App) -> Result<(), PluginError> {
//!         // One-time setup (runs once)
//!         Ok(())
//!     }
//!
//!     fn render_frame(&self, ctx: &mut EditorFrameCtx) -> AnyElement {
//!         // Per-frame element tree (runs every frame)
//!         div().child("Hello").into_any_element()
//!     }
//! }
//! ```

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![warn(clippy::undocumented_unsafe_blocks)]

// ── Modules ──────────────────────────────────────────────────────────────────

/// Whether this program links the shared libraries a plugin library links: a
/// static bundle does not, and must not load one (it would bring a second copy
/// of the engine's statics).
pub const SHARED_DYLIBS: bool = cfg!(feature = "shared-dylibs");

#[cfg(feature = "editor")]
pub mod actions;
#[cfg(feature = "editor")]
pub mod ai;
pub mod asset_events;
/// The file types whose files an assistant can read, check and write.
#[cfg(feature = "editor")]
pub mod asset_format;
#[cfg(feature = "editor")]
pub mod asset_payload;
/// Plugin-owned settings of assets, offered on a selection.
#[cfg(feature = "editor")]
pub mod asset_switches;
pub mod component_events;
#[cfg(feature = "editor")]
pub mod components;
#[cfg(feature = "editor")]
pub mod editor_element;
pub mod error;
pub mod events;
pub mod file_types;
#[cfg(feature = "editor")]
pub mod helpers;
pub mod identifiers;
pub mod import_companion;
#[cfg(feature = "editor")]
mod library_plugin;
#[cfg(feature = "editor")]
pub mod llm;
#[cfg(feature = "editor")]
pub mod menus;
pub mod metadata;
#[cfg(feature = "editor")]
pub mod panel_restore;
#[cfg(feature = "editor")]
pub mod plugin;
#[cfg(feature = "editor")]
pub mod read_only;
pub mod runtime;
pub mod scripting;
#[cfg(feature = "editor")]
pub mod statusbar;
#[cfg(feature = "editor")]
pub mod surface_animation;
pub mod traits;
#[cfg(feature = "editor")]
pub mod undo;
pub mod version;
#[cfg(feature = "editor")]
pub mod world_settings;

// ── Re-exports for plugin convenience ────────────────────────────────────────
//
// Every public type from each submodule is re-exported at the crate root so
// consumers can write `use plugin_editor_api::*` or `use plugin_editor_api::Foo`
// without knowing the internal module structure.  This also ensures that the
// `export_plugin!` macro, which references types via `$crate::Name`, resolves
// correctly.

#[cfg(feature = "editor")]
pub use actions::*;
#[cfg(feature = "editor")]
pub use ai::*;
pub use asset_events::*;
#[cfg(feature = "editor")]
pub use asset_format::*;
#[cfg(feature = "editor")]
pub use asset_payload::*;
#[cfg(feature = "editor")]
pub use asset_switches::*;
pub use component_events::*;
#[cfg(feature = "editor")]
pub use components::*;
#[cfg(feature = "editor")]
pub use editor_element::*;
pub use error::*;
pub use events::*;
pub use file_types::*;
#[cfg(feature = "editor")]
pub use helpers::*;
pub use identifiers::*;
pub use import_companion::*;
#[cfg(feature = "editor")]
pub use menus::*;
pub use metadata::*;
#[cfg(feature = "editor")]
pub use panel_restore::*;
#[cfg(feature = "editor")]
pub use plugin::*;
pub use runtime::*;
pub use scripting::*;
#[cfg(feature = "editor")]
pub use statusbar::*;
pub use traits::ProjectTraits;
pub use traits::{
    TraitDescriptor, TraitImplementer, TraitMethodDescriptor, TraitParamDescriptor, TraitSnapshot,
};
#[cfg(feature = "editor")]
pub use undo::{
    bind_undo_keys, DocumentId, History, HistoryView, Redo, SharedHistory, Undo, UndoEntry,
    UndoService,
};
pub use version::*;

/// Re-export GPUI's core types for plugin use.
/// The `export_plugin!` macro references these via `$crate::Window`, `$crate::App`.
#[cfg(feature = "editor")]
pub use gpui::{App, Window};

/// Re-export UI dock types for plugin use.
/// The `export_plugin!` macro references `$crate::PanelView`.
#[cfg(feature = "editor")]
pub use ui::dock::{Panel, PanelView};

/// Re-export serde_json::Value for plugin use.
/// The `export_plugin!` macro references `$crate::JsonValue`.
pub use serde_json::Value as JsonValue;

/// `export_plugin!` binds a library's copy of the sync store to the host's.
pub use engine_fs;
/// `export_plugin!` binds a library's copy of the engine state to the host's engine context.
pub use engine_state;
/// `export_plugin_build!` exports the library's Helio attach through it.
#[cfg(feature = "editor")]
pub use helio_core;
/// The shared UI framework, reflection, SceneDB and renderer libraries, linked through this crate when `shared-dylibs`
/// is on: a crate that references them links them dynamically instead of embedding a copy.
#[cfg(feature = "shared-dylibs")]
pub use helio_dylib;
/// `export_plugin!` exports the library's parking lot attach through it.
pub use parking_lot_core;
pub use profiling;
/// The name of the shared library the profiler used to come from, kept for the
/// crates that use it through here.
#[cfg(feature = "shared-dylibs")]
pub use profiling as profiling_dylib;
/// The engine's event plumbing (Gamma v2 host bus, engine event hub,
/// built-in events). `export_plugin!` wires every plugin library to the
/// host's bus through it.
pub use pulsar_events;
/// `export_library_plugin!` exports the root's build through it.
pub use pulsar_plugins;
/// Plugin settings: `export_plugin!` binds a library's handles to the host.
pub use pulsar_settings;
pub use pulsar_world_registry;
#[cfg(feature = "shared-dylibs")]
pub use reflection_dylib;
#[cfg(feature = "shared-dylibs")]
pub use scenedb_api;
/// `export_plugin!` logs through it, so a plugin crate needs no `tracing` of its own.
pub use tracing;
/// `export_plugin!` registers the plugin's theme accessor through it.
#[cfg(feature = "editor")]
pub use ui;
#[cfg(feature = "shared-dylibs")]
pub use ui_dylib;
#[cfg(feature = "shared-dylibs")]
pub use wgpui_dylib;
