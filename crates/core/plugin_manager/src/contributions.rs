//! What plugins and built-ins contribute to the host, and how it is collected.
//!
//! Registration of built-in editors, queries over
//! statusbar buttons, pre-Play script validation (through the language
//! registry) and component definitions, and the
//! one-shot `drain_*` calls the engine backend makes at startup.

use crate::{BuiltinEditorRegistry, PluginManager};
use plugin_editor_api::*;

impl PluginManager {
    /// Get a mutable reference to the built-in editor registry.
    ///
    /// This allows external code to register built-in editors during initialization.
    pub fn builtin_registry_mut(&mut self) -> &mut BuiltinEditorRegistry {
        &mut self.builtin_registry
    }

    /// Register all built-in editors with the file type and editor registries.
    ///
    /// This should be called after all built-in editors have been registered
    /// with the builtin registry.
    pub fn register_builtin_editors(&mut self) {
        self.builtin_registry
            .register_all(&mut self.file_type_registry, &mut self.editor_registry);
    }

    /// Get all registered statusbar buttons from all plugins.
    ///
    /// Buttons are sorted by position (left/right) and priority within each position.
    /// Higher priority buttons appear first in their respective position group.
    ///
    /// Returns only the button definitions, not the plugin IDs.
    pub fn get_statusbar_buttons(&self) -> Vec<&StatusbarButtonDefinition> {
        self.statusbar_buttons.iter().map(|(_, btn)| btn).collect()
    }

    /// Get statusbar buttons for a specific position.
    pub fn get_statusbar_buttons_for_position(
        &self,
        position: StatusbarPosition,
    ) -> Vec<&StatusbarButtonDefinition> {
        self.statusbar_buttons
            .iter()
            .filter(|(_, btn)| btn.position == position)
            .map(|(_, btn)| btn)
            .collect()
    }

    // ========================================================================
    // Component Registration
    // ========================================================================

    /// Compile every script class of `project_root` into its module store with
    /// every enabled language, linking native calls against `natives`, the
    /// registry the game will run with: what a packaged game's scripts go
    /// through, for a game Play runs in the editor's process. It is also a
    /// check: `Err` joins the failures.
    pub fn compile_scripts(
        &self,
        project_root: &std::path::Path,
        natives: &pulsar_script_vm::NativeRegistry,
    ) -> Result<(), String> {
        let component_events = component_events();
        // A project from before the module store keeps modules beside its
        // classes: move them in before anything compiles or reads them.
        pulsar_class::modules::migrate_legacy_modules(
            project_root,
            &pulsar_class::ClassRegistry::scan(project_root),
        );
        let mut failures: Vec<String> = pulsar_class::class_problems(project_root)
            .iter()
            .map(ToString::to_string)
            .collect();
        for (language, compiler) in pulsar_language::LanguageRegistry::current().compilers() {
            let diagnostics = compiler.compile_project_for_cook(
                project_root,
                natives,
                &component_events,
                plugin_editor_api::CookOptimization::Fast,
            );
            failures.extend(diagnostics.iter().filter(|d| d.is_error()).map(|d| {
                let class = d.class.as_deref().unwrap_or("?");
                match &d.location {
                    Some(location) => {
                        format!(
                            "{}: [{class}] {} ({location})",
                            language.display_name, d.message
                        )
                    }
                    None => format!("{}: [{class}] {}", language.display_name, d.message),
                }
            }));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }

    /// Run every scripting language's pre-Play validation on `project_root`
    /// (the compilers of the enabled languages, from the language registry),
    /// after the host's own class checks (a class that is two languages').
    /// `Err` joins the failures.
    pub fn validate_scripts(&self, project_root: &std::path::Path) -> Result<(), String> {
        let component_events = component_events();
        let mut failures: Vec<String> = pulsar_class::class_problems(project_root)
            .iter()
            .map(ToString::to_string)
            .collect();
        failures.extend(
            pulsar_language::LanguageRegistry::current()
                .compilers()
                .iter()
                .filter_map(|(language, compiler)| {
                    compiler
                        .validate_project_with_component_events(project_root, &component_events)
                        .err()
                        .map(|e| format!("{}: {e}", language.display_name))
                }),
        );
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }

    /// Get all component definitions registered by all plugins and built-in providers.
    pub fn get_all_component_definitions(&self) -> Vec<ComponentDefinition> {
        let mut all_defs = Vec::new();

        for loaded in self.plugins.values() {
            all_defs.extend(loaded.plugin.component_definitions());
        }

        for (_, def) in self.builtin_registry.get_all_components() {
            all_defs.push(def);
        }

        all_defs
    }

    /// Drain all plugin-provided component registrations (consumes them for engine registration).
    ///
    /// Each entry is `(component_class_name, factory)`.
    /// Injected into `EngineBackend::plugin_components` at startup.
    pub fn drain_component_registrations(
        &mut self,
    ) -> Vec<(String, plugin_editor_api::ComponentFactory)> {
        std::mem::take(&mut self.plugin_component_registrations)
    }
}

/// The component events the engine offers scripts, for their compilers.
fn component_events() -> Vec<plugin_editor_api::ComponentEventMetadata> {
    pulsar_world_registry::component_event_registrations()
        .map(|registration| plugin_editor_api::ComponentEventMetadata {
            component_class: registration.class_name.to_owned(),
            event: (registration.declaration)(),
        })
        .collect()
}
