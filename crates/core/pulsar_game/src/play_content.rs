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

use crate::scripting::driver::{ClassModules, ReadAhead, ScriptingConfig};

/// Each part is taken once, by the step that would have read it.
#[derive(Clone, Default)]
pub struct PlayContent {
    pub(crate) scripts: Option<PlayScripts>,
    /// `None`: the level was not read.
    // Taken by the in-editor game, which a server build has not.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) level: Option<PlayLevel>,
    /// The game instance class the settings name; the inner `None` is a
    /// project without one. The outer `None`: the settings were not read.
    // Taken by the session, which a server build does not start this way.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) game_instance: Option<Option<String>>,
    /// Whether the settings ask for a loading screen. `None`: not read.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) loading_screen: Option<bool>,
}

#[derive(Clone)]
pub(crate) struct PlayScripts {
    pub(crate) settings: pulsar_content::ProjectSettings,
    pub(crate) registry: ClassRegistry,
    pub(crate) config: ScriptingConfig,
    pub(crate) traits: Arc<TraitIndex>,
    /// The classes' compiled modules, whose events are declared at the start.
    pub(crate) modules: ClassModules,
    /// The class definitions and native libraries the driver starts from.
    pub(crate) read_ahead: ReadAhead,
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
        // The level's instances are constructed on the UI thread.
        for entry in registry.entries() {
            pulsar_class::construction::read_ahead(entry);
        }
        // What plugins read as a session begins; each keeps it for that.
        for hook in engine_backend::scene::game_hooks::game_session_prepares() {
            (hook.prepare)(content.root());
        }
        let settings = content.settings();
        let game_instance = Some(settings.game_instance_class().map(str::to_owned));
        let loading_screen = Some(settings.shows_loading_screen());
        let scripts = PlayScripts {
            settings,
            modules: crate::scripting::read_class_modules(content.root(), &registry),
            read_ahead: ReadAhead::read(content.root(), &registry),
            registry,
            config: ScriptingConfig::load(content.root()),
            traits: Arc::new(
                TraitIndex::load(content.root())
                    .unwrap_or_else(|_| TraitIndex::live(content.root())),
            ),
        };
        let level = match level_files::read_text(level) {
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
            game_instance,
            loading_screen,
        }
    }

    /// The game instance class to start: what [`Self::read`] found, else
    /// read from `content`'s settings now.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) fn take_game_instance(&mut self, content: &ContentRoot) -> Option<String> {
        match self.game_instance.take() {
            Some(read) => read,
            None => content.settings().game_instance_class().map(str::to_owned),
        }
    }

    /// Whether levels load behind a loading screen, found the same way.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) fn shows_loading_screen(&self, content: &ContentRoot) -> bool {
        self.loading_screen
            .unwrap_or_else(|| content.settings().shows_loading_screen())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_instance_is_read_with_the_rest_and_not_again() {
        let project = tempfile::tempdir().unwrap();
        let settings = project.path().join(pulsar_content::PROJECT_SETTINGS_FILE);
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, r#"{ "game_instance": "classes/Main.class" }"#).unwrap();
        let mut read = PlayContent::read(project.path(), &project.path().join("no.level"));

        // Play is built on the UI thread after this: it must not look again.
        std::fs::write(&settings, r#"{ "game_instance": "classes/Other.class" }"#).unwrap();
        let content = ContentRoot::project(project.path().to_path_buf());
        assert_eq!(
            read.take_game_instance(&content).as_deref(),
            Some("classes/Main.class")
        );
        // Nothing read ahead (a host that did not call `read`): from the file.
        assert_eq!(
            PlayContent::default()
                .take_game_instance(&content)
                .as_deref(),
            Some("classes/Other.class")
        );
    }
}
