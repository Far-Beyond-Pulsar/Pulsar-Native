//! Languages as plugin contributions.
//!
//! One registration per language, [`Language`], carries everything the host
//! needs to know about it: its identity and the files that are its own (file
//! extensions, the marker files of its classes), an optional script compiler
//! ([`ScriptLanguage`]) and an optional language server ([`LanguageServerSpec`]).
//! A plugin adds it from its root's `build` (`p.add(Language { .. })`); the
//! host only hosts and routes: [`LanguageRegistry`] answers "which language
//! owns this file" and "which languages' classes is this directory", the
//! editor's language-server service asks it which server a file belongs to,
//! the packager which compiler. The host names no language, and a language
//! is added by adding its plugin: no host or other plugin changes.
//!
//! A disabled plugin's `Language` is absent (the registry follows
//! `pulsar_plugins::generation()`), so its markers no longer make a directory
//! a class and its server is no longer routed to.
//!
//! This crate is GPUI-free so the class registry (`pulsar_class`), the
//! packager and command-line tools use it without the editor.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

pub mod alternative;
pub mod config_schema;
pub mod describe;
pub mod lsp_edits;
pub mod native;
pub mod registry;
pub mod script;
pub mod settings;
pub mod spec;
pub mod starter;

use std::path::Path;
use std::sync::Arc;

pub use alternative::ServerAlternative;
pub use describe::{DescribedServer, ServerFile};
pub use native::{NativeLanguage, NativeRoot, NativeSources};
pub use registry::LanguageRegistry;
pub use script::{
    CheckContext, CompileDiagnostic, ComponentEventMetadata, CookOptimization, DiagnosticSeverity,
    NativeRegistry, ScriptLanguage,
};
pub use settings::{
    server_launch_schema, server_settings_schema, ServerSettings, StartSetting, TraceLevel,
};
pub use spec::{
    CommandContext, CommandResult, InstallContext, LanguageServerSpec, LocateContext, LocateError,
    ProgressEvent, ProgressKind, ProgressText, QuickFixEdit, ReadinessRule, RootStrategy,
    ServerCommand, ServerCommandSpec, ServerContext, ServerHooks, ServerInstaller, ServerSignal,
};
pub use starter::StarterSource;

#[doc(hidden)]
pub use pulsar_plugins;

/// Everything one language brings, registered once from a plugin's root
/// `build`.
pub struct Language {
    /// The package that submitted it (`pulsar_plugins::origin!()`, or
    /// `engine_origin!()` for an engine crate).
    pub origin: &'static str,
    /// Stable id: the module store's `language` marker, the compiler's
    /// selector, the default LSP `languageId`.
    pub id: &'static str,
    /// What a person reads (`TypeScript`).
    pub display_name: &'static str,
    /// Extensions of the language's source files, without the dot, lower
    /// case (`["ts", "mts", "cts"]`).
    pub file_extensions: &'static [&'static str],
    /// The LSP `languageId` per extension when it is not [`Language::id`]
    /// (`("tsx", "typescriptreact")`).
    pub language_ids: &'static [(&'static str, &'static str)],
    /// A grammar id of the UI highlighter's table (the foundation layer owns
    /// the table; this names an entry). Empty: no highlighting of its own.
    pub highlight_id: &'static str,
    /// Files whose presence in a directory makes it one of this language's
    /// classes. Empty: the language has no classes.
    pub class_markers: &'static [&'static str],
    /// Project files that change this language's server configuration
    /// (`Cargo.toml`, `tsconfig.json`).
    pub config_files: &'static [&'static str],
    /// A compiler to engine bytecode. `None`: not a scripting language.
    pub compiler: Option<fn() -> Arc<dyn ScriptLanguage>>,
    /// A language server. `None`: highlighting only.
    pub server: Option<&'static LanguageServerSpec>,
}

impl pulsar_plugins::Contribution for Language {
    const CATEGORY: &'static str = "language";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        self.display_name.to_string()
    }

    /// Its file types, written as an editor's are (`JSON (.json)`), so that a
    /// search for an extension finds its plugin.
    fn children(&self) -> Vec<pulsar_plugins::Summary> {
        self.file_extensions
            .iter()
            .map(|extension| {
                pulsar_plugins::Summary::new(
                    "language.file_type",
                    *extension,
                    format!("{} (.{extension})", self.display_name),
                    self.origin,
                )
            })
            .collect()
    }
}

pulsar_plugins::registration!(Language);

impl Language {
    /// Whether `path` is one of this language's source files (its extension
    /// is one of [`Language::file_extensions`]).
    pub fn handles(&self, path: &Path) -> bool {
        extension_len(self.file_extensions, path).is_some()
    }

    /// The LSP `languageId` of `path`.
    pub fn language_id_of(&self, path: &Path) -> &'static str {
        let name = file_name_lower(path);
        self.language_ids
            .iter()
            .filter(|(extension, _)| ends_with_extension(&name, extension))
            .max_by_key(|(extension, _)| extension.len())
            .map(|(_, id)| *id)
            .unwrap_or(self.id)
    }

    /// Whether `dir` holds one of this language's class markers.
    pub fn owns_class_dir(&self, dir: &Path) -> bool {
        self.class_markers
            .iter()
            .any(|marker| engine_fs::virtual_fs::is_file(&dir.join(marker)))
    }
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn ends_with_extension(lower_name: &str, extension: &str) -> bool {
    lower_name.len() > extension.len() + 1
        && lower_name.ends_with(extension)
        && lower_name.as_bytes()[lower_name.len() - extension.len() - 1] == b'.'
}

/// The length of the longest of `extensions` that `path` ends with.
pub(crate) fn extension_len(extensions: &[&str], path: &Path) -> Option<usize> {
    let name = file_name_lower(path);
    extensions
        .iter()
        .filter(|extension| ends_with_extension(&name, extension))
        .map(|extension| extension.len())
        .max()
}

/// Registers a language that has only class markers, for tests of crates that
/// must not depend on a plugin: `submit_test_language!("id", ["marker.json"])`
/// at module level of a test. It is an engine registration (always enabled).
#[macro_export]
macro_rules! submit_test_language {
    ($id:expr, [$($marker:expr),* $(,)?]) => {
        $crate::pulsar_plugins::inventory::submit! {
            $crate::Language {
                origin: $crate::pulsar_plugins::engine_origin!(),
                id: $id,
                display_name: $id,
                file_extensions: &[],
                language_ids: &[],
                highlight_id: "",
                class_markers: &[$($marker),*],
                config_files: &[],
                compiler: None,
                server: None,
            }
        }
    };
}

/// The standard settings groups every language server gets (D10), derived from
/// the registrations. Registered under the language's own plugin while it is
/// enabled; the plugin adds nothing for them.
///
/// The project's group holds `enabled`, `trace`, `start` and
/// `idle_stop_minutes`, and for a server with a [`ServerAlternative`] the
/// `server` dropdown.
fn server_settings_groups() -> Vec<pulsar_settings::plugin::SettingsGroup> {
    // rust-analyzer and other servers read a file of their own name anywhere
    // in the project as their configuration, hence the suffix.
    groups_of(
        Some("server"),
        server_settings_schema,
        "completion, diagnostics and navigation",
    )
}

/// The person's group: `path`, `args` and `initialization_options`, for the
/// server and each alternative, and the settings of the server's
/// [`ServerConfigSchema`](config_schema::ServerConfigSchema). Editor settings,
/// so no project sets them.
fn server_launch_groups() -> Vec<pulsar_settings::plugin::SettingsGroup> {
    groups_of(None, server_launch_schema, "how it is launched")
}

/// One group for every registered server.
fn groups_of(
    file_suffix: Option<&'static str>,
    schema: fn(&str, &str, &[&ServerAlternative]) -> pulsar_config::NamespaceSchema,
    about: &'static str,
) -> Vec<pulsar_settings::plugin::SettingsGroup> {
    let mut seen = std::collections::HashSet::new();
    pulsar_plugins::all_registered::<Language>()
        .filter_map(|language| {
            let spec = language.server?;
            if !seen.insert((language.origin, spec.id)) {
                return None;
            }
            Some(pulsar_settings::plugin::SettingsGroup {
                origin: language.origin,
                id: spec.id,
                file_suffix,
                schema: Arc::new(move || {
                    let alternatives: Vec<_> =
                        alternative::alternatives_of(language.origin, spec.id).collect();
                    let mut schema = schema(
                        spec.display_name,
                        &format!(
                            "The {} language server for {} files: {about}",
                            spec.display_name, language.display_name
                        ),
                        &alternatives,
                    );
                    // A server's own settings are sent with its
                    // initialization options, so they are the person's too.
                    if file_suffix.is_none() {
                        for registration in
                            config_schema::ServerConfigSchema::for_server(language.origin, spec.id)
                        {
                            for (key, entry) in registration.settings() {
                                schema = schema.setting(key, entry);
                            }
                        }
                    }
                    schema
                }),
            })
        })
        .collect()
}

pulsar_plugins::inventory::submit! {
    pulsar_settings::plugin::SettingsGroups {
        origin: pulsar_plugins::engine_origin!(),
        id: "language.servers",
        groups: server_settings_groups,
    }
}

pulsar_plugins::inventory::submit! {
    pulsar_settings::plugin::EditorSettingsGroups {
        origin: pulsar_plugins::engine_origin!(),
        id: "language.launch",
        groups: server_launch_groups,
    }
}

impl std::fmt::Debug for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Language")
            .field("id", &self.id)
            .field("origin", &self.origin)
            .field("compiler", &self.compiler.is_some())
            .field("server", &self.server.map(|spec| spec.id))
            .finish()
    }
}
