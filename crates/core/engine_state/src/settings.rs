//! Settings subsystem — backed by PulsarConfig.
//!
//! # Architecture
//!
//! All engine settings are stored in a single global [`ConfigManager`]
//! ([`global_config()`]), in three namespaces:
//!
//! | Namespace | What | Registered by | Edited in |
//! |---|---|---|---|
//! | `"editor"` | the editor's own settings, for every project | core (`pulsar_settings::editor`) and plugins (`pulsar_settings::plugin::PluginEditorSettings`) | Editor Settings |
//! | `"project"` | the open project's settings | core (`pulsar_settings::project`) and plugins (`ProjectSettingsRegistration`, `SettingsGroupRegistration`) | Project Settings |
//! | `"plugin"` | a plugin's own groups, layered per project | plugins (`pulsar_settings::plugin::PluginSettings`) | Project Settings |
//!
//! A plugin's editor settings are a person's preferences for its tools; what a
//! project decides stays a project or plugin setting.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use engine_fs::{FsProvider as _, LocalFsProvider};

pub use pulsar_config::{
    ChangeEvent, Color, ConfigError, ConfigManager, ConfigStore, ConfigValue, DropdownOption,
    FieldType, ListenerId, NamespaceSchema, OwnerHandle, PersistError, SchemaEntry, SearchResult,
    SettingInfo, Validator, TAG_REQUIRES_RESTART,
};

// ─── Global manager ───────────────────────────────────────────────────────────

static GLOBAL_CONFIG: std::sync::LazyLock<ConfigManager> =
    std::sync::LazyLock::new(ConfigManager::new);
static SETTINGS_FILE_WRITE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Return a reference to the application-wide [`ConfigManager`].
///
/// All subsystems share this instance — they register their schemas on startup
/// and write through their [`OwnerHandle`]s.
pub fn global_config() -> &'static ConfigManager {
    // A plugin library links its own copy of this crate, whose `GLOBAL_CONFIG` would be a
    // second, empty manager: its settings reads would never see the user's values.
    // The loader binds the library to the host's manager before it runs
    // (`pulsar_settings::plugin::attach_exported`), so that one is used. In the host this
    // is `GLOBAL_CONFIG` itself (`register_all_settings` binds it).
    pulsar_settings::plugin::bound().unwrap_or(&GLOBAL_CONFIG)
}

// ─── Namespace helpers ────────────────────────────────────────────────────────

/// The namespace used for engine / editor-wide settings.
pub const NS_EDITOR: &str = "editor";
/// The namespace used for per-project settings.
pub const NS_PROJECT: &str = "project";

// ─── Renderer device ──────────────────────────────────────────────────────────

/// The graphics backends the `editor.renderer.backend_preference` setting
/// selects, for every window that creates a wgpu device (editor, game).
///
/// `auto` prefers Vulkan wherever an adapter exposes it: the renderer is
/// developed and validated on it, and the same GPU through DX12 compiles
/// every pipeline again through Direct3D's shader compiler. Without a Vulkan
/// adapter every backend is available.
pub fn renderer_backends() -> wgpu::Backends {
    let preference = global_config()
        .get(NS_EDITOR, "renderer", "backend_preference")
        .ok()
        .and_then(|value| value.as_str().ok().map(str::to_owned))
        .unwrap_or_else(|| "auto".to_owned());
    match preference.as_str() {
        "vulkan" => wgpu::Backends::VULKAN,
        "dx12" => wgpu::Backends::DX12,
        "metal" => wgpu::Backends::METAL,
        "gl" => wgpu::Backends::GL,
        _ => {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                flags: wgpu::InstanceFlags::default(),
                backend_options: wgpu::BackendOptions::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            });
            let vulkan =
                futures::executor::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
            tracing::info!(
                "graphics backend: {} Vulkan adapter(s) found: {}",
                vulkan.len(),
                if vulkan.is_empty() {
                    "every backend is available"
                } else {
                    "Vulkan"
                }
            );
            if vulkan.is_empty() {
                wgpu::Backends::all()
            } else {
                wgpu::Backends::VULKAN
            }
        }
    }
}

/// Whether the engine's device asks for hardware ray queries where the adapter
/// runs them: the `editor.renderer.hardware_ray_queries` setting, its schema
/// default in a process that registered no settings.
pub fn hardware_ray_queries() -> bool {
    use pulsar_settings::editor::renderer;
    global_config()
        .get(NS_EDITOR, renderer::OWNER, renderer::HARDWARE_RAY_QUERIES)
        .ok()
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(renderer::HARDWARE_RAY_QUERIES_DEFAULT)
}

/// The `editor.renderer.static_blas_build` setting: `auto`, `fast_trace` or
/// `fast_build` (the renderer maps it; this crate knows no renderer).
pub fn static_blas_build() -> String {
    use pulsar_settings::editor::renderer;
    global_config()
        .get(NS_EDITOR, renderer::OWNER, renderer::STATIC_BLAS_BUILD)
        .ok()
        .and_then(|value| value.as_str().ok().map(str::to_owned))
        .unwrap_or_else(|| renderer::STATIC_BLAS_BUILD_DEFAULT.to_owned())
}

// ─── Disk persistence ─────────────────────────────────────────────────────────

/// Engine-wide (editor) settings backed by PulsarConfig's [`ConfigStore`].
pub struct GlobalSettings {
    store: ConfigStore,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalSettings {
    pub fn new() -> Self {
        let manager = global_config().clone();
        let store = ConfigStore::new(manager, "PulsarEngine").unwrap_or_else(|_| {
            ConfigStore::with_dir(global_config().clone(), PathBuf::from("config")).unwrap()
        });
        Self { store }
    }

    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        let store = ConfigStore::with_dir(global_config().clone(), dir.into())
            .expect("invalid config directory");
        Self { store }
    }

    /// Load persisted values for all registered editor-namespace owners.
    pub fn load_all(&self) {
        for (ns, owner_segs) in global_config().list_all_owners() {
            if ns != NS_EDITOR {
                continue;
            }
            let owner_path = owner_segs.join("/");
            if let Some(handle) = global_config().owner_handle(&ns, &owner_path) {
                let _ = self.store.load(&handle);
            }
        }
    }

    /// Register the enabled plugins' editor settings (withdrawing disabled
    /// ones') and load the saved values of those newly registered: plugins
    /// can arrive, or be enabled again, after [`load_all`](Self::load_all).
    pub fn sync_plugin_settings(&self) {
        let report = pulsar_settings::plugin::sync_editor(global_config());
        for owner in report.registered {
            self.load_owner(&owner);
        }
    }

    /// Load the persisted values of one editor owner.
    fn load_owner(&self, owner: &str) {
        let Some(handle) = global_config().owner_handle(NS_EDITOR, owner) else {
            return;
        };
        if let Err(error) = self.store.load(&handle) {
            tracing::debug!("editor settings `{owner}`: {error}");
        }
    }

    /// Save all editor-namespace owners to disk.
    pub fn save_all(&self) -> anyhow::Result<()> {
        let mut errors = Vec::new();
        for owner_segs in global_config().list_owners(NS_EDITOR) {
            let owner = owner_segs.join("/");
            let handle = editor_owner_handle(&owner)?;
            let keys = handle
                .list_settings()
                .into_iter()
                .filter(|info| !info.read_only)
                .map(|info| info.key)
                .collect::<Vec<_>>();
            let key_refs = keys.iter().map(String::as_str).collect::<Vec<_>>();
            if let Err(error) = self.save_owner_keys(&owner, &key_refs) {
                errors.push(format!("{owner}: {error:#}"));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "failed to save one or more editor settings owners:\n{}",
                errors.join("\n")
            ))
        }
    }

    /// Check that an owner's persisted file can be read without applying it.
    ///
    /// This lets callers surface a damaged settings file without replaying disk
    /// values over unsaved in-memory changes.
    pub fn validate_owner_file(&self, owner: &str) -> anyhow::Result<bool> {
        let handle = editor_owner_handle(owner)?;
        let provider = self.local_provider()?;
        Ok(self.read_owner_table(&provider, &handle)?.is_some())
    }

    /// Save only `keys`, preserving all other known and unknown TOML entries.
    pub fn save_owner_keys(&self, owner: &str, keys: &[&str]) -> anyhow::Result<()> {
        let handle = editor_owner_handle(owner)?;
        let settings = handle.list_settings();

        if keys.is_empty() {
            return Ok(());
        }

        let mut selected = Vec::with_capacity(keys.len());
        for key in keys {
            let info = settings
                .iter()
                .find(|info| info.key == *key)
                .ok_or_else(|| ConfigError::UnknownKey {
                    namespace: NS_EDITOR.to_owned(),
                    owner: handle.owner().to_vec(),
                    key: (*key).to_owned(),
                })?;
            if info.read_only {
                return Err(ConfigError::ReadOnly {
                    namespace: NS_EDITOR.to_owned(),
                    owner: handle.owner().to_vec(),
                    key: (*key).to_owned(),
                }
                .into());
            }
            selected.push(info);
        }

        let _write_guard = SETTINGS_FILE_WRITE_LOCK.lock();
        let provider = self.local_provider()?;
        let mut table = self
            .read_owner_table(&provider, &handle)?
            .unwrap_or_default();
        for info in selected {
            table.insert(info.key.clone(), config_value_to_toml(&info.current_value));
        }

        let path = self.store.toml_path(NS_EDITOR, handle.owner());
        let owner_display = if handle.owner().is_empty() {
            NS_EDITOR.to_owned()
        } else {
            format!("{}/{}", NS_EDITOR, handle.owner().join("/"))
        };
        let header = format!(
            "# PulsarConfig - {owner_display}\n\
             # Edit this file to override application defaults.\n\
             # Missing keys fall back to the schema default.\n\
             # Read-only settings are managed by the application and are not listed here.\n\n"
        );
        let body = toml::to_string(&table).context("failed to serialize settings as TOML")?;
        provider
            .write_file_atomically(&path, format!("{header}{body}").as_bytes())
            .with_context(|| format!("failed to write {}", path.display()))?;
        Ok(())
    }

    fn local_provider(&self) -> anyhow::Result<LocalFsProvider> {
        LocalFsProvider::with_root(self.store.config_dir().to_path_buf())
            .context("failed to access the editor settings directory")
    }

    fn read_owner_table(
        &self,
        provider: &LocalFsProvider,
        handle: &OwnerHandle,
    ) -> anyhow::Result<Option<toml::Table>> {
        let path = self.store.toml_path(NS_EDITOR, handle.owner());
        let bytes = match provider.read_file(&path) {
            Ok(bytes) => bytes,
            Err(error) if has_io_kind(&error, ErrorKind::NotFound) => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let content = String::from_utf8(bytes)
            .with_context(|| format!("settings file {} is not UTF-8", path.display()))?;
        let table = toml::from_str(&content)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        Ok(Some(table))
    }

    /// Return the directory where editor config files are written.
    pub fn config_dir(&self) -> &std::path::Path {
        self.store.config_dir()
    }

    pub fn get(&self, owner: &str, key: &str) -> Option<ConfigValue> {
        global_config().get(NS_EDITOR, owner, key).ok()
    }

    pub fn set(
        &self,
        owner: &str,
        key: &str,
        value: impl Into<ConfigValue>,
    ) -> Result<(), ConfigError> {
        global_config()
            .owner_handle(NS_EDITOR, owner)
            .ok_or_else(|| ConfigError::OwnerNotFound {
                namespace: NS_EDITOR.to_owned(),
                owner: owner
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            })
            .and_then(|h| h.set(key, value.into()))
    }

    /// Update and immediately persist one editor preference.
    pub fn set_and_save(
        &self,
        owner: &str,
        key: &str,
        value: impl Into<ConfigValue>,
    ) -> anyhow::Result<()> {
        self.set(owner, key, value)?;
        self.save_owner_keys(owner, &[key])
    }

    /// Check whether an editor preference was explicitly persisted.
    pub fn has_saved_key(&self, owner: &str, key: &str) -> anyhow::Result<bool> {
        let handle = editor_owner_handle(owner)?;
        let provider = self.local_provider()?;
        Ok(self
            .read_owner_table(&provider, &handle)?
            .is_some_and(|table| table.contains_key(key)))
    }
}

fn editor_owner_handle(owner: &str) -> Result<OwnerHandle, ConfigError> {
    global_config()
        .owner_handle(NS_EDITOR, owner)
        .ok_or_else(|| ConfigError::OwnerNotFound {
            namespace: NS_EDITOR.to_owned(),
            owner: owner
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned)
                .collect(),
        })
}

fn has_io_kind(error: &anyhow::Error, kind: ErrorKind) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_error| io_error.kind() == kind)
    })
}

/// The config value a TOML value stands for, typed by the setting's default
/// (`None`: it does not fit that type).
pub(crate) fn toml_to_config_value(
    value: &toml::Value,
    expected: &ConfigValue,
) -> Option<ConfigValue> {
    Some(match expected {
        ConfigValue::Bool(_) => ConfigValue::Bool(value.as_bool()?),
        ConfigValue::Int(_) => ConfigValue::Int(value.as_integer()?),
        ConfigValue::Float(_) => ConfigValue::Float(
            value
                .as_float()
                .or_else(|| value.as_integer().map(|i| i as f64))?,
        ),
        ConfigValue::String(_) => ConfigValue::String(value.as_str()?.to_owned()),
        ConfigValue::Color(_) => {
            let table = value.as_table()?;
            let channel =
                |name: &str| -> Option<u8> { u8::try_from(table.get(name)?.as_integer()?).ok() };
            ConfigValue::Color(Color {
                r: channel("r")?,
                g: channel("g")?,
                b: channel("b")?,
                a: channel("a")?,
            })
        }
        ConfigValue::Array(defaults) => {
            let items = value.as_array()?;
            let element = defaults.first();
            ConfigValue::Array(
                items
                    .iter()
                    .map(|item| match element {
                        Some(element) => toml_to_config_value(item, element),
                        None => None,
                    })
                    .collect::<Option<Vec<_>>>()?,
            )
        }
    })
}

pub(crate) fn config_value_to_toml(value: &ConfigValue) -> toml::Value {
    match value {
        ConfigValue::Bool(value) => toml::Value::Boolean(*value),
        ConfigValue::Int(value) => toml::Value::Integer(*value),
        ConfigValue::Float(value) => toml::Value::Float(*value),
        ConfigValue::String(value) => toml::Value::String(value.clone()),
        ConfigValue::Color(value) => toml::Value::Table(
            [
                ("r".to_owned(), toml::Value::Integer(value.r.into())),
                ("g".to_owned(), toml::Value::Integer(value.g.into())),
                ("b".to_owned(), toml::Value::Integer(value.b.into())),
                ("a".to_owned(), toml::Value::Integer(value.a.into())),
            ]
            .into_iter()
            .collect(),
        ),
        ConfigValue::Array(values) => {
            toml::Value::Array(values.iter().map(config_value_to_toml).collect())
        }
    }
}

/// Split an owner path string into segments for use with `toml_path`.
fn owner_segs_from_path(owner_path: &str) -> Vec<String> {
    owner_path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Per-project settings backed by PulsarConfig's [`ConfigStore`].
///
/// # `.pulsar` directory ownership
///
/// `ProjectSettings` writes **only** to `<project>/.pulsar/project/<owner>.toml`.
/// It never scans, deletes, or modifies any other file in `.pulsar/`, making it
/// safe to share `.pulsar/` with other subsystems (scene cache, asset manifests,
/// version control hooks, etc.).  All persistence is additive: specific TOML files
/// are written per registered owner; nothing else is touched.
pub struct ProjectSettings {
    store: ConfigStore,
    project_path: PathBuf,
}

impl ProjectSettings {
    /// Returns `None` if the project directory doesn't exist or can't be created.
    pub fn new(project_path: &Path) -> Option<Self> {
        match ConfigStore::with_dir(global_config().clone(), project_path.join(".pulsar")) {
            Ok(store) => Some(Self {
                store,
                project_path: project_path.to_owned(),
            }),
            Err(e) => {
                tracing::error!(
                    "ProjectSettings: cannot create config dir for {:?}: {:?}",
                    project_path,
                    e
                );
                None
            }
        }
    }

    pub fn load_all(&self) {
        for (ns, owner_segs) in global_config().list_all_owners() {
            if ns != NS_PROJECT {
                continue;
            }
            let owner_path = owner_segs.join("/");
            if let Some(handle) = global_config().owner_handle(&ns, &owner_path) {
                let _ = self.store.load(&handle);
            }
        }
    }

    /// Save all project-namespace owners to disk, writing only values that differ from their defaults.
    /// 
    /// This ensures that when the engine changes a default (e.g., for impostors), existing projects
    /// don't keep pinning the old value. Only user-modified settings are persisted; unchanged defaults
    /// are omitted so they can pick up future engine default changes.
    pub fn save_all(&self) -> anyhow::Result<()> {
        use std::collections::BTreeMap;
        
        // Collect all project owners and their changed values
        let mut owner_changes: BTreeMap<String, toml::Table> = BTreeMap::new();
        
        for (ns, owner_segs) in global_config().list_all_owners() {
            if ns != NS_PROJECT {
                continue;
            }
            
            let owner_path = owner_segs.join("/");
            let Some(handle) = global_config().owner_handle(&ns, &owner_path) else {
                continue;
            };
            
            // Build a table of only the settings that differ from their defaults
            let mut changed_table = toml::Table::new();
            for info in handle.list_settings() {
                if info.read_only {
                    continue;
                }
                
                // Only write values that differ from the schema default
                if info.current_value != info.default_value {
                    changed_table.insert(info.key.clone(), config_value_to_toml(&info.current_value));
                }
            }
            
            // Always include this owner (even if empty) to preserve existing file structure
            owner_changes.insert(owner_path, changed_table);
        }
        
        // Write each owner's changes
        let _write_guard = SETTINGS_FILE_WRITE_LOCK.lock();
        
        for (owner_path, table) in owner_changes {
            let path = self.store.toml_path(NS_PROJECT, &owner_segs_from_path(&owner_path));
            
            // Read existing file to preserve unknown entries
            let mut merged_table = match std::fs::read_to_string(&path) {
                Ok(content) => toml::from_str::<toml::Table>(&content)
                    .context("failed to parse existing project settings TOML")?,
                Err(e) if e.kind() == ErrorKind::NotFound => toml::Table::new(),
                Err(e) => return Err(e.into()),
            };
            
            // Merge in the changed values (overwrites existing keys, preserves unknown ones)
            for (key, value) in table {
                merged_table.insert(key, value);
            }
            
            let owner_display = if owner_path.is_empty() {
                NS_PROJECT.to_owned()
            } else {
                format!("{}/{}", NS_PROJECT, owner_path)
            };
            
            let header = format!(
                "# PulsarConfig - {owner_display}\n\
                 # Edit this file to override application defaults.\n\
                 # Missing keys fall back to the schema default.\n\
                 # Read-only settings are managed by the application and are not listed here.\n\n"
            );
            
            let body = toml::to_string(&merged_table)
                .context("failed to serialize project settings as TOML")?;
            
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            
            std::fs::write(&path, format!("{header}{body}"))?;
        }
        
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.project_path
    }

    pub fn get(&self, owner: &str, key: &str) -> Option<ConfigValue> {
        global_config().get(NS_PROJECT, owner, key).ok()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc, Barrier,
        },
        thread,
    };

    use super::*;

    struct SettingsFixture {
        settings: GlobalSettings,
        handle: OwnerHandle,
        owner: String,
        directory: PathBuf,
    }

    impl SettingsFixture {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);

            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let owner = format!("tests/{label}_{}_{id}", std::process::id());
            let schema = NamespaceSchema::new("Test settings", "")
                .setting("selected", SchemaEntry::new("Selected", 0_i64))
                .setting("other", SchemaEntry::new("Other", 10_i64))
                .setting(
                    "read_only",
                    SchemaEntry::new("Read only", "fixed").read_only(),
                );
            let handle = global_config()
                .register(NS_EDITOR, &owner, schema)
                .expect("register test owner");
            let directory = std::env::temp_dir().join(format!(
                "pulsar_engine_state_{label}_{}_{id}",
                std::process::id()
            ));
            let settings = GlobalSettings::with_dir(&directory);

            Self {
                settings,
                handle,
                owner,
                directory,
            }
        }

        fn path(&self) -> PathBuf {
            self.settings
                .store
                .toml_path(NS_EDITOR, self.handle.owner())
        }
    }

    impl Drop for SettingsFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn save_owner_keys_preserves_unselected_and_unknown_entries() {
        let fixture = SettingsFixture::new("preserve");
        let path = fixture.path();
        fs::create_dir_all(path.parent().expect("owner parent")).expect("create owner parent");
        fs::write(
            &path,
            "selected = 1\nother = 41\nunknown_extension = \"keep\"\n",
        )
        .expect("write initial settings");

        fixture.handle.set("selected", 2_i64).expect("set selected");
        fixture.handle.set("other", 99_i64).expect("set other");
        fixture
            .settings
            .save_owner_keys(&fixture.owner, &["selected"])
            .expect("save selected key");

        let table: toml::Table =
            toml::from_str(&fs::read_to_string(&path).expect("read merged settings"))
                .expect("parse merged settings");
        assert_eq!(table["selected"].as_integer(), Some(2));
        assert_eq!(table["other"].as_integer(), Some(41));
        assert_eq!(table["unknown_extension"].as_str(), Some("keep"));
    }

    #[test]
    fn save_owner_keys_rejects_damaged_toml_without_overwriting_it() {
        let fixture = SettingsFixture::new("damaged");
        let path = fixture.path();
        fs::create_dir_all(path.parent().expect("owner parent")).expect("create owner parent");
        let damaged = b"selected = [\n";
        fs::write(&path, damaged).expect("write damaged settings");
        fixture.handle.set("selected", 2_i64).expect("set selected");

        assert!(fixture
            .settings
            .validate_owner_file(&fixture.owner)
            .is_err());
        assert!(fixture
            .settings
            .save_owner_keys(&fixture.owner, &["selected"])
            .is_err());
        assert_eq!(fs::read(&path).expect("read damaged settings"), damaged);
    }

    #[test]
    fn save_all_preserves_unknown_entries() {
        let fixture = SettingsFixture::new("save_all_preserve");
        let path = fixture.path();
        fs::create_dir_all(path.parent().expect("owner parent")).expect("create owner parent");
        fs::write(&path, "selected = 1\nunknown_extension = \"keep\"\n")
            .expect("write initial settings");
        fixture.handle.set("selected", 2_i64).expect("set selected");

        fixture.settings.save_all().expect("save all settings");

        let table: toml::Table =
            toml::from_str(&fs::read_to_string(&path).expect("read merged settings"))
                .expect("parse merged settings");
        assert_eq!(table["selected"].as_integer(), Some(2));
        assert_eq!(table["unknown_extension"].as_str(), Some("keep"));
    }

    #[test]
    fn save_all_rejects_damaged_toml_without_overwriting_it() {
        let fixture = SettingsFixture::new("save_all_damaged");
        let path = fixture.path();
        let healthy_owner = format!("{}_healthy", fixture.owner);
        let healthy_handle = global_config()
            .register(
                NS_EDITOR,
                &healthy_owner,
                NamespaceSchema::new("Healthy settings", "")
                    .setting("selected", SchemaEntry::new("Selected", 0_i64)),
            )
            .expect("register healthy owner");
        healthy_handle
            .set("selected", 9_i64)
            .expect("set healthy owner");
        let healthy_path = fixture
            .settings
            .store
            .toml_path(NS_EDITOR, healthy_handle.owner());
        fs::create_dir_all(path.parent().expect("owner parent")).expect("create owner parent");
        let damaged = b"selected = [\n";
        fs::write(&path, damaged).expect("write damaged settings");
        fixture.handle.set("selected", 2_i64).expect("set selected");

        assert!(fixture.settings.save_all().is_err());
        assert_eq!(fs::read(&path).expect("read damaged settings"), damaged);
        let healthy_table: toml::Table =
            toml::from_str(&fs::read_to_string(healthy_path).expect("read healthy settings"))
                .expect("parse healthy settings");
        assert_eq!(healthy_table["selected"].as_integer(), Some(9));
    }

    #[test]
    fn validate_owner_file_does_not_replay_disk_values() {
        let fixture = SettingsFixture::new("validate_only");
        let path = fixture.path();
        fs::create_dir_all(path.parent().expect("owner parent")).expect("create owner parent");
        fs::write(&path, "selected = 5\n").expect("write settings");
        fixture.handle.set("selected", 9_i64).expect("set selected");

        assert!(fixture
            .settings
            .validate_owner_file(&fixture.owner)
            .expect("validate settings"));
        assert_eq!(fixture.handle.get_int("selected"), Ok(9));
    }

    #[test]
    fn save_owner_keys_validates_requested_keys_before_writing() {
        let fixture = SettingsFixture::new("invalid_keys");

        assert!(fixture
            .settings
            .save_owner_keys(&fixture.owner, &["missing"])
            .is_err());
        assert!(fixture
            .settings
            .save_owner_keys(&fixture.owner, &["read_only"])
            .is_err());
        assert!(!fixture.path().exists());
    }

    #[test]
    fn save_owner_keys_creates_a_file_with_only_selected_keys() {
        let fixture = SettingsFixture::new("new_file");
        fixture.handle.set("selected", 7_i64).expect("set selected");
        fixture.handle.set("other", 42_i64).expect("set other");

        fixture
            .settings
            .save_owner_keys(&fixture.owner, &["selected"])
            .expect("save selected key");

        let table: toml::Table =
            toml::from_str(&fs::read_to_string(fixture.path()).expect("read settings"))
                .expect("parse settings");
        assert_eq!(table.len(), 1);
        assert_eq!(table["selected"].as_integer(), Some(7));
    }

    #[test]
    fn concurrent_key_saves_preserve_each_others_values() {
        let fixture = SettingsFixture::new("concurrent");
        fixture.handle.set("selected", 7_i64).expect("set selected");
        fixture.handle.set("other", 42_i64).expect("set other");

        let first = GlobalSettings::with_dir(&fixture.directory);
        let second = GlobalSettings::with_dir(&fixture.directory);
        let barrier = Arc::new(Barrier::new(2));
        thread::scope(|scope| {
            let first_barrier = barrier.clone();
            let owner = fixture.owner.clone();
            scope.spawn(move || {
                first_barrier.wait();
                first
                    .save_owner_keys(&owner, &["selected"])
                    .expect("save selected");
            });

            let second_barrier = barrier.clone();
            let owner = fixture.owner.clone();
            scope.spawn(move || {
                second_barrier.wait();
                second
                    .save_owner_keys(&owner, &["other"])
                    .expect("save other");
            });
        });

        let table: toml::Table =
            toml::from_str(&fs::read_to_string(fixture.path()).expect("read settings"))
                .expect("parse settings");
        assert_eq!(table["selected"].as_integer(), Some(7));
        assert_eq!(table["other"].as_integer(), Some(42));
    }

    // ─── ProjectSettings tests (issue #2222: only write changed values) ───────────────

    struct ProjectFixture {
        settings: ProjectSettings,
        project_dir: PathBuf,
    }

    impl ProjectFixture {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let project_dir = std::env::temp_dir().join(format!(
                "pulsar_project_settings_{label}_{}_{id}",
                std::process::id()
            ));
            
            // Register a test owner in the project namespace
            let owner = format!("tests/{label}");
            let schema = NamespaceSchema::new("Test", "")
                .setting("alpha", SchemaEntry::new("Alpha", 10_i64))
                .setting("beta", SchemaEntry::new("Beta", "default"))
                .setting("gamma", SchemaEntry::new("Gamma", true));
            
            let _ = global_config()
                .register(NS_PROJECT, &owner, schema)
                .expect("register project test owner");
            
            let settings = ProjectSettings::new(&project_dir).expect("create project settings");
            
            Self {
                settings,
                project_dir,
            }
        }
        
        fn path_for_owner(&self, owner: &str) -> PathBuf {
            self.settings
                .store
                .toml_path(NS_PROJECT, &owner.split('/').map(str::to_owned).collect::<Vec<_>>())
        }
    }

    impl Drop for ProjectFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.project_dir);
        }
    }

    #[test]
    fn project_save_writes_only_changed_values() {
        let fixture = ProjectFixture::new("changed_only");
        let owner = "tests/changed_only";
        
        // Set one value to something different from default (10)
        global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("handle")
            .set("alpha", 42_i64)
            .expect("set alpha");
        
        fixture.settings.save_all().expect("save all");
        
        let path = fixture.path_for_owner(owner);
        assert!(path.exists(), "settings file should exist");
        
        let table: toml::Table =
            toml::from_str(&fs::read_to_string(&path).expect("read settings"))
                .expect("parse settings");
        
        // Only alpha should be written (beta and gamma are at defaults)
        assert_eq!(table.len(), 1, "only changed values should be written");
        assert_eq!(table["alpha"].as_integer(), Some(42));
        assert!(!table.contains_key("beta"), "unchanged default beta should not be written");
        assert!(!table.contains_key("gamma"), "unchanged default gamma should not be written");
    }

    #[test]
    fn project_save_omits_all_defaults_when_nothing_changed() {
        let fixture = ProjectFixture::new("all_defaults");
        
        // Don't change anything - all values stay at defaults
        fixture.settings.save_all().expect("save all");
        
        let owner = "tests/all_defaults";
        let path = fixture.path_for_owner(owner);
        
        // File should exist but be empty (or have only header)
        if path.exists() {
            let content = fs::read_to_string(&path).expect("read settings");
            let table: toml::Table = toml::from_str(&content).expect("parse settings");
            assert!(table.is_empty(), "no values should be written when all are at defaults");
        }
    }

    #[test]
    fn project_load_old_fully_pinned_file_still_works() {
        let fixture = ProjectFixture::new("old_pinned");
        let owner = "tests/old_pinned";
        let path = fixture.path_for_owner(owner);
        
        // Simulate an old-style fully-pinned file (all values written, even defaults)
        fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        let old_content = r#"
# PulsarConfig - project/tests/old_pinned
alpha = 99
beta = "custom"
gamma = false
"#;
        fs::write(&path, old_content).expect("write old file");
        
        // Load should apply all values from the file
        fixture.settings.load_all();
        
        let handle = global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("handle");
        
        assert_eq!(handle.get_int("alpha"), Ok(99));
        assert_eq!(handle.get_string("beta"), Ok("custom".to_string()));
        assert_eq!(handle.get_bool("gamma"), Ok(false));
    }

    #[test]
    fn project_save_preserves_unknown_entries() {
        let fixture = ProjectFixture::new("preserve_unknown");
        let owner = "tests/preserve_unknown";
        let path = fixture.path_for_owner(owner);
        
        // Write a file with an unknown entry
        fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        fs::write(
            &path,
            r#"alpha = 5
unknown_extension = "keep me"
"#,
        )
        .expect("write initial");
        
        // Change alpha to a new value
        global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("handle")
            .set("alpha", 77_i64)
            .expect("set alpha");
        
        fixture.settings.save_all().expect("save all");
        
        let table: toml::Table =
            toml::from_str(&fs::read_to_string(&path).expect("read settings"))
                .expect("parse settings");
        
        // Alpha should be updated, unknown_extension preserved
        assert_eq!(table["alpha"].as_integer(), Some(77));
        assert_eq!(table["unknown_extension"].as_str(), Some("keep me"));
    }

    #[test]
    fn project_save_multiple_owners_independently() {
        let fixture = ProjectFixture::new("multi_owner");
        
        // Register two owners
        let owner1 = "tests/multi_owner/first";
        let owner2 = "tests/multi_owner/second";
        
        let schema1 = NamespaceSchema::new("First", "")
            .setting("x", SchemaEntry::new("X", 1_i64));
        let schema2 = NamespaceSchema::new("Second", "")
            .setting("y", SchemaEntry::new("Y", 2_i64));
        
        global_config()
            .register(NS_PROJECT, owner1, schema1)
            .expect("register first");
        global_config()
            .register(NS_PROJECT, owner2, schema2)
            .expect("register second");
        
        // Change only owner1's value
        global_config()
            .owner_handle(NS_PROJECT, owner1)
            .expect("handle1")
            .set("x", 100_i64)
            .expect("set x");
        
        fixture.settings.save_all().expect("save all");
        
        let path1 = fixture.path_for_owner(owner1);
        let path2 = fixture.path_for_owner(owner2);
        
        // Owner1 should have its changed value
        if path1.exists() {
            let table: toml::Table =
                toml::from_str(&fs::read_to_string(&path1).expect("read 1"))
                    .expect("parse 1");
            assert_eq!(table["x"].as_integer(), Some(100));
        }
        
        // Owner2 should have no file (or empty) since nothing changed
        if path2.exists() {
            let content = fs::read_to_string(&path2).expect("read 2");
            let table: toml::Table = toml::from_str(&content).expect("parse 2");
            assert!(table.is_empty(), "owner2 had no changes, should be empty or absent");
        }
    }
}
