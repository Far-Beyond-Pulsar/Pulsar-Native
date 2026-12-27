//! What a Play session in the editor reads before it starts: the project's
//! classes, traits and settings, and what the open level selects.
//!
//! The session itself is built on the thread that drives it (the editor's UI
//! thread), so the host reads this in a task first and hands it to
//! [`InEditorStart`](crate::embed::InEditorStart). Without it the session
//! reads the same files while it is built.

use std::path::Path;
use std::sync::Arc;

use pulsar_class::ClassRegistry;
use pulsar_content::ContentRoot;
use pulsar_traits::{TraitIndex, WorldRoles};

use crate::scripting::driver::ScriptingConfig;

/// Each part is taken once, by the step that would have read it.
#[derive(Clone, Default)]
pub struct PlayContent {
    pub(crate) scripts: Option<PlayScripts>,
    /// `None`: the level was not read.
    // Taken by the in-editor game, which a server build has not.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) level: Option<PlayLevel>,
}

#[derive(Clone)]
pub(crate) struct PlayScripts {
    pub(crate) settings: pulsar_content::ProjectSettings,
    pub(crate) registry: ClassRegistry,
    pub(crate) config: ScriptingConfig,
    pub(crate) traits: Arc<TraitIndex>,
    /// The classes' compiled modules, whose events are declared at the start.
    pub(crate) modules: Vec<pulsar_script_vm::Module>,
}

#[derive(Clone)]
#[cfg_attr(not(feature = "client"), allow(dead_code))]
pub(crate) struct PlayLevel {
    pub(crate) roles: WorldRoles,
    pub(crate) pipeline: Option<String>,
}

impl PlayContent {
    /// Read from the project at `project_root` and its level file at `level`.
    /// Reads the disk: call it off the UI thread.
    pub fn read(project_root: &Path, level: &Path) -> Self {
        profiling::profile_scope!("PIE::read_play_content");
        engine_fs::virtual_fs::mount_project(project_root);
        let content = ContentRoot::project(project_root.to_path_buf());
        // A project run from its sources writes its Rust classes' folders
        // before they are scanned for.
        crate::tick::export_code_classes(&content);
        let registry = ClassRegistry::scan(content.root());
        // What plugins read as a session begins; each keeps it for that.
        for hook in engine_backend::scene::game_hooks::game_session_prepares() {
            (hook.prepare)(content.root());
        }
        let scripts = PlayScripts {
            settings: content.settings(),
            modules: crate::scripting::read_class_modules(content.root(), &registry),
            registry,
            config: ScriptingConfig::load(content.root()),
            traits: Arc::new(
                TraitIndex::load(content.root())
                    .unwrap_or_else(|_| TraitIndex::live(content.root())),
            ),
        };
        let level = match engine_fs::virtual_fs::read_to_string(level) {
            Ok(json) => Some(PlayLevel {
                roles: WorldRoles::for_level(&json, project_root),
                pipeline: crate::level_pipeline::level_pipeline_for(project_root, Some(&json)),
            }),
            Err(error) => {
                tracing::warn!(level = %level.display(), "Level not read ahead of Play: {error}");
                None
            }
        };
        Self {
            scripts: Some(scripts),
            level,
        }
    }
}
