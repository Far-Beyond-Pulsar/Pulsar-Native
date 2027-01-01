//! # Engine State Management
//!
//! Provides thread-safe, type-safe state management for the Pulsar Engine.
//!
//! ## Architecture
//!
//! The engine state system is built on typed context objects instead of string-based metadata:
//!
//! - **`EngineContext`** - Main engine-wide state with typed fields
//! - **`WindowContext`** - Per-window state (window ID, type, renderer)
//! - **`ProjectContext`** - Project-specific data (path, window association)
//! - **`LaunchContext`** - Startup parameters (URI projects, verbose mode)
//!
//! ## Type Safety
//!
//! Instead of stringly-typed metadata:
//! ```ignore
//! // Old (runtime errors possible):
//! engine_state.get_metadata("current_project_path")
//! engine_state.set_metadata("latest_window_id", id.to_string())
//! ```
//!
//! Use compile-time type-safe contexts:
//! ```ignore
//! // New (compile-time safety):
//! engine_context.store.get_or_init::<Option<ProjectContext>>().read().as_ref().map(|p| p.path.clone())
//! // Window ID passed directly as parameter
//! ```
//!
//! ## Renderer Registry
//!
//! Type-safe renderer storage using enums instead of `Arc<dyn Any>`:
//! ```ignore
//! // Old (runtime panic risk):
//! renderer.downcast::<Mutex<GpuRenderer>>().unwrap()
//!
//! // New (compile-time safety):
//! handle.as_helio::<Mutex<GpuRenderer>>() // Returns Option
//! ```
//!
//! ## Generic Resource System (extension point for new state)
//!
//! [`EngineContext`] also exposes a generic, type-safe resource system —
//! [`store`] / [`StateStore`] for global singletons and [`keyed_store`] /
//! [`KeyedStore`] for per-window (or otherwise keyed) state. This is the
//! preferred home for **any new piece of engine/editor state**: instead of
//! adding another named field to `EngineContext` or another hand-rolled
//! `static FOO: OnceLock<RwLock<T>>` in some other crate, store your type
//! here. No upfront registration is required — the first call to
//! `get_or_init` creates it via [`Default`].
//!
//! ```ignore
//! #[derive(Default)]
//! struct GizmoSettings { snap_translation: f32 }
//!
//! let ctx = EngineContext::global().unwrap();
//!
//! // Global singleton, created on first use:
//! let gizmo = ctx.store.get_or_init::<GizmoSettings>();
//! gizmo.update(|g| g.snap_translation = 0.5);
//!
//! // Per-window state, keyed by WindowId:
//! #[derive(Default)]
//! struct PanelLayout { sidebar_width: f32 }
//! let layout = ctx.window_state.get_or_init::<PanelLayout>(&window_id);
//!
//! // React to changes from any number of independent listeners:
//! gizmo.changed().await;
//! ```
//!
//! See `EngineContext::multiuser` for a real migration of an existing field
//! onto this system (it replaced a single-consumer `smol::channel` bus with
//! multi-listener [`ResourceHandle::changed`]).

#![cfg_attr(test, expect(clippy::disallowed_methods))]

#[cfg_attr(target_arch = "wasm32", path = "discord_web.rs")]
mod discord;
mod multiuser;

// Typed systems (primary API)
pub mod context;

// Generic, type-safe arbitrary state system
pub mod build_config;
pub mod keyed_store;
pub mod known_issues;
pub mod playback;
pub mod resource;
pub mod store;
mod toml_version;

// Settings system — backed by PulsarConfig
pub mod plugin_settings;
pub mod settings;
pub mod settings_defaults;
mod settings_secrets;
pub mod unreadable_settings;

pub use discord::DiscordPresence;
pub use pulsar_auth::AuthProfile;

// Re-export multiuser types
pub use multiuser::{
    MultiuserContext, MultiuserMode, MultiuserParticipant, MultiuserStatus, RelayConnectionMode,
};

// Re-export typed systems as primary API
pub use context::{
    DevContext, EngineContext, LaunchContext, NewProjectContent, ProjectContext, WindowContext,
};
pub use keyed_store::KeyedStore;
pub use resource::{Resource, ResourceHandle, WriteGuard};
pub use store::StateStore;

// Re-export settings system (PulsarConfig surface)
pub use settings::{
    global_config,
    // PulsarConfig types
    ChangeEvent,
    Color,
    ConfigError,
    ConfigManager,
    ConfigStore,
    ConfigValue,
    DropdownOption,
    FieldType,
    GlobalSettings,
    ListenerId,
    NamespaceSchema,
    OwnerHandle,
    PersistError,
    ProjectSettings,
    SchemaEntry,
    SearchResult,
    SettingInfo,
    Validator,
    NS_EDITOR,
    NS_PROJECT,
};
pub use settings_defaults::register_default_settings;
pub use settings_secrets::{set_secret_store, SecretStore};

/// Set the current project path, and activate the project's plugins
/// (`pulsar_plugins::activate_project`).
///
/// Updates `EngineContext::project` so that all subsystems that read the
/// context get the new value immediately.  The old write-once `OnceLock`
/// static has been removed — use `EngineContext::global()` to read the path.
pub fn set_project_path(path: String) {
    // The project's plugins (its Pulsar.toml `[plugins]` list): from here on
    // a disabled plugin's registrations are skipped, so its kind is absent
    // from the scene, the renderer and the editor.
    pulsar_plugins::activate_project(
        std::path::Path::new(&path),
        project_plugins(std::path::Path::new(&path)),
    );
    // Their settings: the enabled plugins' groups register, the disabled ones'
    // withdraw, and the user and project scopes reload.
    plugin_settings::activate(Some(std::path::Path::new(&path)));
    // A participant's copy of a multi-user project is read-only until joined.
    engine_fs::sync::open_project(std::path::Path::new(&path));
    if let Some(ctx) = EngineContext::global() {
        let current = get_project_path();
        if current.as_deref() != Some(path.as_str()) {
            // The project's read-only `pulsar/` and `plugins/<id>/` folders
            // (the engine's and the enabled plugins' content) replace the
            // outgoing project's.
            if let Some(previous) = current.as_deref() {
                engine_fs::virtual_fs::unmount_project(std::path::Path::new(previous));
            }
            // Save the outgoing project's quick multiplayer setup before the
            // engine-global toolbar state is replaced with the next project's.
            playback::persist_multiplayer_settings();
        }
        let project_path = std::path::PathBuf::from(path);
        engine_fs::virtual_fs::mount_project(&project_path);
        let project_ctx = ProjectContext::new(project_path.clone());
        ctx.set_project(project_ctx);
        playback::load_multiplayer_settings(&project_path);
    }
    PROJECT_CHANGED.announce();
}

static PROJECT_CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Call `listener` after every [`set_project_path`], when
/// [`get_project_path`] reads the new one, until the returned subscription
/// drops ([`pulsar_plugins::Listeners::subscribe`]).
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_project_changes(
    listener: impl Fn() + Send + 'static,
) -> pulsar_plugins::Subscription {
    PROJECT_CHANGED.subscribe(listener)
}

/// The project whose saved settings [`open_project`] has read.
static OPENED_PROJECT: parking_lot::Mutex<Option<std::path::PathBuf>> =
    parking_lot::Mutex::new(None);

/// [`set_project_path`], then read the project's saved settings and build
/// configurations. Every file the editor needs from the project before its
/// first frame is read here: call it off the UI thread (the loading screen
/// does), so the window that follows finds them already in memory.
pub fn open_project(project: &std::path::Path) {
    set_project_path(project.to_string_lossy().into_owned());
    // Unloaded, the editor runs on defaults, and saving from Project Settings
    // writes those defaults over the project's files.
    if let Some(settings) = ProjectSettings::new(project) {
        settings.load_all();
    }
    if EngineContext::global().is_some() {
        build_config::ensure_loaded();
    }
    *OPENED_PROJECT.lock() = Some(project.to_path_buf());
}

/// Whether `project` is the current project and [`open_project`] read it.
pub fn is_project_open(project: &std::path::Path) -> bool {
    OPENED_PROJECT.lock().as_deref() == Some(project)
        && get_project_path().as_deref() == Some(project.to_string_lossy().as_ref())
}

/// The plugin list of the project at `project_root` (its `Pulsar.toml`
/// `[plugins]`; the empty list without the file), read through the
/// filesystem library.
pub fn project_plugins(
    project_root: &std::path::Path,
) -> Result<pulsar_plugins::ProjectPlugins, pulsar_plugins::UnreadableList> {
    let path = project_root.join(pulsar_plugins::PROJECT_FILE);
    let source = match engine_fs::virtual_fs::exists(&path) {
        Ok(false) => None,
        _ => Some(
            engine_fs::virtual_fs::read_to_string(&path).map_err(|error| {
                pulsar_plugins::UnreadableList::no_text(format!("{error:#}")).in_file(&path)
            })?,
        ),
    };
    pulsar_plugins::ProjectPlugins::from_project_file(source.as_deref())
        .map_err(|error| error.in_file(&path))
}

/// Get the current project path from EngineContext.
pub fn get_project_path() -> Option<String> {
    EngineContext::global().and_then(|ctx| {
        ctx.store
            .get_or_init::<Option<ProjectContext>>()
            .read()
            .as_ref()
            .map(|p| p.path.to_string_lossy().into_owned())
    })
}

pub use ui_types_common::window_types::{WindowId, WindowRequest};

/// The engine context's [`StateStore`], or without an engine (tests,
/// standalone hosts) this binary's own. For state a contract crate shares
/// across plugin libraries, which may not keep a `static` of its own.
pub fn shared_store() -> &'static StateStore {
    static OWN: std::sync::LazyLock<StateStore> = std::sync::LazyLock::new(StateStore::new);
    EngineContext::global().map_or(&OWN, |context| &context.store)
}
