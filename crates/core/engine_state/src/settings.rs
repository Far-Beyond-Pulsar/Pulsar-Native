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
use std::sync::Arc;

use crate::settings_secrets::{installed, Secrets};

#[cfg(feature = "gpu")]
use crate::known_issues::Advice;

pub use pulsar_config::{
    ChangeEvent, Color, ConfigError, ConfigManager, ConfigStore, ConfigValue, DropdownOption,
    FieldType, ListenerId, NamespaceSchema, OwnerHandle, PersistError, SchemaEntry, SearchResult,
    SettingInfo, Validator, TAG_REQUIRES_RESTART,
};

/// Reading and writing a renderer setting that a quality choice can decide.
pub use pulsar_settings::project::rendering as renderer_settings;

// ─── Global manager ───────────────────────────────────────────────────────────

static GLOBAL_CONFIG: std::sync::LazyLock<ConfigManager> =
    std::sync::LazyLock::new(ConfigManager::new);
static SETTINGS_FILE_WRITE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// The project settings files that could not be read when the project was
/// loaded. What they set is not known here, so a save after the file was
/// corrected must not take it out as "back at its default".
static NOT_LOADED: parking_lot::Mutex<std::collections::BTreeSet<PathBuf>> =
    parking_lot::Mutex::new(std::collections::BTreeSet::new());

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

/// Whether opening a project downloads the packages it names and does not
/// have (Editor Settings, Source Control). Off unless the person chose it.
pub fn download_packages_on_open() -> bool {
    global_config()
        .get(
            NS_EDITOR,
            pulsar_settings::editor::source_control::OWNER,
            pulsar_settings::editor::source_control::DOWNLOAD_PACKAGES_ON_OPEN,
        )
        .ok()
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(false)
}

// ─── Renderer device ──────────────────────────────────────────────────────────

/// The graphics API a host asks its device to be created on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendPreference {
    /// Vulkan wherever an adapter exposes it: the renderer is developed and
    /// validated on it, and the same GPU through DX12 compiles every pipeline
    /// again through Direct3D's shader compiler. Without a Vulkan adapter every
    /// backend is available.
    #[default]
    Auto,
    Vulkan,
    Dx12,
    Metal,
    Gl,
}

impl BackendPreference {
    pub fn parse(text: &str) -> Self {
        match text {
            "vulkan" => Self::Vulkan,
            "dx12" => Self::Dx12,
            "metal" => Self::Metal,
            "gl" => Self::Gl,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vulkan => "vulkan",
            Self::Dx12 => "dx12",
            Self::Metal => "metal",
            Self::Gl => "gl",
        }
    }

    /// Its name in the settings window.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Vulkan => "Vulkan",
            Self::Dx12 => "Direct3D 12",
            Self::Metal => "Metal",
            Self::Gl => "OpenGL",
        }
    }

    /// The one it names; `None` for Automatic.
    #[cfg(feature = "gpu")]
    fn backends(self) -> Option<wgpu::Backends> {
        match self {
            Self::Auto => None,
            Self::Vulkan => Some(wgpu::Backends::VULKAN),
            Self::Dx12 => Some(wgpu::Backends::DX12),
            Self::Metal => Some(wgpu::Backends::METAL),
            Self::Gl => Some(wgpu::Backends::GL),
        }
    }
}

/// The adapter a host prefers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuPreference {
    /// A discrete GPU where the machine has one.
    #[default]
    HighPerformance,
    LowPower,
    /// The driver's choice.
    Auto,
}

impl GpuPreference {
    pub fn parse(text: &str) -> Self {
        match text {
            "low_power" => Self::LowPower,
            "auto" => Self::Auto,
            _ => Self::HighPerformance,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighPerformance => "high_performance",
            Self::LowPower => "low_power",
            Self::Auto => "auto",
        }
    }

    #[cfg(feature = "gpu")]
    pub fn power(self) -> wgpu::PowerPreference {
        match self {
            Self::HighPerformance => wgpu::PowerPreference::HighPerformance,
            Self::LowPower => wgpu::PowerPreference::LowPower,
            Self::Auto => wgpu::PowerPreference::None,
        }
    }
}

/// How static meshes build their ray-traced acceleration structures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StaticBlasBuild {
    /// The platform's choice (`helio_core::set_default_static_build(None)`).
    #[default]
    Auto,
    FastTrace,
    FastBuild,
}

impl StaticBlasBuild {
    pub fn parse(text: &str) -> Self {
        match text {
            "fast_trace" => Self::FastTrace,
            "fast_build" => Self::FastBuild,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::FastTrace => "fast_trace",
            Self::FastBuild => "fast_build",
        }
    }
}

/// `small` or `large`: the editor's memory blocks for this run only.
pub const MEMORY_BLOCKS_ENV: &str = "PULSAR_MEMORY_BLOCKS";

/// How much video memory the device takes from the driver at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoryBlocks {
    /// 16 MiB, then up to 64 MiB as there are more. A block goes back to the
    /// driver only when nothing is left in it, so what a level's load made and
    /// dropped keeps large blocks around, mostly empty. A resource above the
    /// block size gets memory of exactly its own size either way.
    #[default]
    Small,
    /// 128 MiB, then 256 MiB: fewer calls to the driver.
    Large,
}

impl MemoryBlocks {
    pub fn parse(text: &str) -> Self {
        match text {
            "large" => Self::Large,
            _ => Self::Small,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Large => "large",
        }
    }

    /// What wgpu is asked for. System memory blocks are half of these.
    #[cfg(feature = "gpu")]
    pub fn hints(self) -> wgpu::MemoryHints {
        const MIB: u64 = 1 << 20;
        wgpu::MemoryHints::Manual {
            suballocated_device_memory_block_size: match self {
                Self::Small => 16 * MIB..64 * MIB,
                Self::Large => 128 * MIB..256 * MIB,
            },
        }
    }
}

/// What a host creates its graphics device with
/// ([`pulsar_settings::renderer_device`] describes the settings).
///
/// Two mounts exist and they are two different decisions: [`DevicePolicy::editor`]
/// is this machine's editor, whose device is created before any project is
/// open, and [`DevicePolicy::project`] is the device a build runs, which ships
/// with the content and which a game reads after it loads them. A host passes
/// the one it means to `render_runtimes::request_engine_device`; nothing reads
/// a namespace behind its back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevicePolicy {
    pub hardware_ray_queries: bool,
    pub static_blas_build: StaticBlasBuild,
    pub memory_blocks: MemoryBlocks,
    pub backend: BackendPreference,
    pub gpu: GpuPreference,
    pub max_frame_latency: u32,
}

impl DevicePolicy {
    /// This machine's editor, from `editor.renderer`. A scripted run picks the
    /// memory blocks for itself with [`MEMORY_BLOCKS_ENV`], so two runs can be
    /// compared without writing the saved settings.
    pub fn editor() -> Self {
        let saved = Self::from_config(
            global_config(),
            NS_EDITOR,
            pulsar_settings::editor::renderer::OWNER,
        );
        saved.with_memory_blocks(std::env::var(MEMORY_BLOCKS_ENV).ok().as_deref())
    }

    /// This policy with the memory blocks `chosen` names, if it names any.
    fn with_memory_blocks(self, chosen: Option<&str>) -> Self {
        let memory_blocks = match chosen {
            Some("small") => MemoryBlocks::Small,
            Some("large") => MemoryBlocks::Large,
            _ => self.memory_blocks,
        };
        Self {
            memory_blocks,
            ..self
        }
    }

    /// The device a build runs, from `project.renderer_device`.
    pub fn project() -> Self {
        Self::from_config(
            global_config(),
            NS_PROJECT,
            pulsar_settings::project::renderer_device::OWNER,
        )
    }

    /// The device mount `ns`/`owner` describes, with the schema defaults where
    /// a key was never written (and in a process that registered no schema).
    pub fn from_config(config: &ConfigManager, ns: &str, owner: &str) -> Self {
        use pulsar_settings::renderer_device as keys;
        let text = |key: &str| -> Option<String> {
            config
                .get(ns, owner, key)
                .ok()
                .and_then(|value| value.as_str().ok().map(str::to_owned))
        };
        DevicePolicy {
            hardware_ray_queries: config
                .get(ns, owner, keys::HARDWARE_RAY_QUERIES)
                .ok()
                .and_then(|value| value.as_bool().ok())
                .unwrap_or(keys::HARDWARE_RAY_QUERIES_DEFAULT),
            static_blas_build: StaticBlasBuild::parse(
                &text(keys::STATIC_BLAS_BUILD)
                    .unwrap_or_else(|| keys::STATIC_BLAS_BUILD_DEFAULT.to_owned()),
            ),
            memory_blocks: MemoryBlocks::parse(
                &text(keys::MEMORY_BLOCKS)
                    .unwrap_or_else(|| keys::MEMORY_BLOCKS_DEFAULT.to_owned()),
            ),
            backend: BackendPreference::parse(
                &text(keys::BACKEND_PREFERENCE)
                    .unwrap_or_else(|| keys::BACKEND_PREFERENCE_DEFAULT.to_owned()),
            ),
            gpu: GpuPreference::parse(
                &text(keys::GPU_PREFERENCE)
                    .unwrap_or_else(|| keys::GPU_PREFERENCE_DEFAULT.to_owned()),
            ),
            max_frame_latency: config
                .get(ns, owner, keys::MAX_FRAME_LATENCY)
                .ok()
                .and_then(|value| value.as_int().ok())
                .unwrap_or(keys::MAX_FRAME_LATENCY_DEFAULT)
                .clamp(1, 4) as u32,
        }
    }

    /// The `wgpu` backends to make this policy's device with. `Auto` prefers
    /// Vulkan wherever an adapter exposes it (the renderer is developed and
    /// validated on it, and the same GPU through DX12 compiles every pipeline
    /// again through Direct3D's shader compiler); without a Vulkan adapter
    /// [`any_backends`] is available. A chosen one that no adapter here offers
    /// gives what `Auto` does.
    ///
    /// Where a known issue makes a backend dangerous
    /// ([`known_issues::advice`](crate::known_issues::advice)), `Auto` gives
    /// the one advised instead. If the settings ask for the dangerous one,
    /// `insists` has to warn the person and say whether they want it anyway:
    /// only `true` starts it. Where nobody can answer, that is `false`.
    #[cfg(feature = "gpu")]
    pub fn choose_backends(self, insists: impl FnOnce(&Advice) -> bool) -> BackendChoice {
        self.choose(crate::known_issues::advice(), any_adapter, insists)
    }

    #[cfg(feature = "gpu")]
    fn choose(
        self,
        advice: Option<Advice>,
        offered: impl Fn(wgpu::Backends) -> bool,
        insists: impl FnOnce(&Advice) -> bool,
    ) -> BackendChoice {
        let auto = || {
            let preferred = advice.map_or(BackendPreference::Vulkan, |advice| advice.instead);
            match preferred.backends() {
                Some(backends) if offered(backends) => backends,
                _ => any_backends(),
            }
        };
        let choice = |backends| BackendChoice {
            backends,
            missing: None,
            against_advice: None,
        };
        let Some(chosen) = self.backend.backends() else {
            return choice(auto());
        };
        let against_advice = advice.filter(|advice| advice.avoid == self.backend);
        if let Some(advice) = against_advice {
            if !insists(&advice) {
                tracing::warn!(
                    "The Graphics Backend setting asks for {}, which is dangerous on this computer: using {} instead. {}",
                    self.backend.label(),
                    advice.instead.label(),
                    advice.issue.description
                );
                return choice(auto());
            }
            tracing::error!(
                "DANGER: running on {} although {} is advised here. {}",
                self.backend.label(),
                advice.instead.label(),
                advice.issue.description
            );
        }
        if offered(chosen) {
            return BackendChoice {
                against_advice,
                ..choice(chosen)
            };
        }
        let backends = auto();
        tracing::warn!(
            "The Graphics Backend setting asks for {}, which no graphics card here offers: using {backends:?} instead",
            self.backend.label()
        );
        BackendChoice {
            missing: Some(self.backend),
            ..choice(backends)
        }
    }

    #[cfg(feature = "gpu")]
    pub fn power_preference(self) -> wgpu::PowerPreference {
        self.gpu.power()
    }
}

/// What [`DevicePolicy::choose_backends`] found.
#[cfg(feature = "gpu")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackendChoice {
    pub backends: wgpu::Backends,
    /// The backend the settings ask for, when no adapter here offers it.
    pub missing: Option<BackendPreference>,
    /// `backends` is dangerous on this computer and the person insisted.
    pub against_advice: Option<Advice>,
}

/// Whether this machine has an adapter for one of `backends`.
#[cfg(feature = "gpu")]
fn any_adapter(backends: wgpu::Backends) -> bool {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::default(),
        backend_options: wgpu::BackendOptions::default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: None,
    });
    let found = futures::executor::block_on(instance.enumerate_adapters(backends)).len();
    tracing::info!("graphics backend: {found} adapter(s) for {backends:?}");
    found > 0
}

/// The backends to make an instance with when no particular one is asked for.
///
/// Not OpenGL on Windows: the engine cannot render with it, and making a GL
/// instance there can deadlock NVIDIA's driver while another thread creates a
/// Vulkan device (`helio_core::wgpu_instance_descriptor` says how). And not
/// one that is dangerous on this computer
/// ([`known_issues::advice`](crate::known_issues::advice)).
#[cfg(feature = "gpu")]
pub fn any_backends() -> wgpu::Backends {
    let backends = if cfg!(windows) {
        wgpu::Backends::PRIMARY
    } else {
        wgpu::Backends::all()
    };
    let dangerous = crate::known_issues::advice().and_then(|advice| advice.avoid.backends());
    backends - dangerous.unwrap_or(wgpu::Backends::empty())
}

// ─── Disk persistence ─────────────────────────────────────────────────────────

/// Engine-wide (editor) settings backed by PulsarConfig's [`ConfigStore`].
pub struct GlobalSettings {
    store: ConfigStore,
    /// Where secret settings are kept; without one they are neither written
    /// nor removed.
    secrets: Option<Arc<Secrets>>,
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
        Self {
            store,
            secrets: installed(),
        }
    }

    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        let store = ConfigStore::with_dir(global_config().clone(), dir.into())
            .expect("invalid config directory");
        Self {
            store,
            secrets: installed(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_secrets(mut self, secrets: Option<Arc<Secrets>>) -> Self {
        self.secrets = secrets;
        self
    }

    /// Load persisted values for all registered editor-namespace owners.
    pub fn load_all(&self) {
        for (ns, owner_segs) in global_config().list_all_owners() {
            if ns != NS_EDITOR {
                continue;
            }
            self.load_owner(&owner_segs.join("/"));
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
        let secret_keys = secret_keys(&handle);
        if let Err(error) = self.store.load(&handle) {
            // A parse error quotes the file, which may hold a secret.
            if secret_keys.is_empty() {
                tracing::debug!("editor settings `{owner}`: {error}");
            } else {
                tracing::warn!("editor settings `{owner}` could not be read");
            }
        }
        if !secret_keys.is_empty() {
            self.load_secrets(&handle, &secret_keys);
        }
    }

    /// Give `handle`'s secret settings their stored values. A value found in
    /// the settings file (written by an earlier editor, or by hand) moves to the
    /// secret store and leaves the file.
    fn load_secrets(&self, handle: &OwnerHandle, keys: &[String]) {
        let Some(secrets) = &self.secrets else {
            return;
        };
        let owner = handle.owner().join("/");
        let _write_guard = SETTINGS_FILE_WRITE_LOCK.lock();
        let table = self
            .local_provider()
            .and_then(|provider| self.read_owner_table(&provider, handle));
        let mut table = match table {
            Ok(table) => table.unwrap_or_default(),
            Err(error) => {
                tracing::warn!("{error:#}");
                return;
            }
        };
        let mut moved = false;
        for key in keys {
            let account = format!("{owner}/{key}");
            let written = table
                .get(key)
                .and_then(toml::Value::as_str)
                .map(str::to_owned);
            let value = match written {
                Some(plain) if !plain.is_empty() => {
                    match secrets.keep(&account, &plain) {
                        Ok(()) => {
                            table.remove(key);
                            moved = true;
                        }
                        Err(error) => tracing::warn!(
                            "`{account}` stays in the settings file: it could not be \
                             moved to the credential store: {error:#}"
                        ),
                    }
                    Some(plain)
                }
                written => {
                    if written.is_some() {
                        table.remove(key);
                        moved = true;
                    }
                    secrets.load(&account)
                }
            };
            if let Some(value) = value {
                if let Err(error) = handle.set(key, ConfigValue::String(value)) {
                    tracing::warn!("`{account}`: {error}");
                }
            }
        }
        if moved {
            if let Err(error) = self.write_owner_table(handle, &table) {
                tracing::warn!("a secret was not taken out of the settings file: {error:#}");
            }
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
        let owner_name = handle.owner().join("/");
        let mut not_kept = None;
        for info in selected {
            if !pulsar_settings::editor::is_secret(&owner_name, &info.key) {
                table.insert(info.key.clone(), config_value_to_toml(&info.current_value));
                continue;
            }
            let (Some(secrets), Ok(secret)) = (&self.secrets, info.current_value.as_str()) else {
                continue;
            };
            let account = format!("{owner_name}/{}", info.key);
            match secrets.keep(&account, secret) {
                Ok(()) => {
                    table.remove(&info.key);
                }
                Err(error) => {
                    not_kept = Some(
                        error.context(format!("`{account}` was not saved to the credential store")),
                    );
                }
            }
        }
        self.write_owner_table(&handle, &table)?;
        match not_kept {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Replace `handle`'s settings file with `table`. The caller holds
    /// [`SETTINGS_FILE_WRITE_LOCK`].
    fn write_owner_table(&self, handle: &OwnerHandle, table: &toml::Table) -> anyhow::Result<()> {
        let provider = self.local_provider()?;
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
        let body = toml::to_string(table).context("failed to serialize settings as TOML")?;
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
        let table = toml::from_str(&content).map_err(|error| {
            let what = format!("failed to parse {}", path.display());
            // The parser's message quotes the file, which may hold a secret.
            if secret_keys(handle).is_empty() {
                anyhow::Error::new(error).context(what)
            } else {
                anyhow::anyhow!(what)
            }
        })?;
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

/// The keys of `handle`'s owner that are secrets.
fn secret_keys(handle: &OwnerHandle) -> Vec<String> {
    let owner = handle.owner().join("/");
    handle
        .list_settings()
        .into_iter()
        .map(|info| info.key)
        .filter(|key| pulsar_settings::editor::is_secret(&owner, key))
        .collect()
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

/// The config value a TOML value stands for by itself (`None`: a kind no
/// setting holds). A replaced key has no schema that says its type.
fn untyped_config_value(value: &toml::Value) -> Option<ConfigValue> {
    Some(match value {
        toml::Value::Boolean(b) => ConfigValue::Bool(*b),
        toml::Value::Integer(i) => ConfigValue::Int(*i),
        toml::Value::Float(f) => ConfigValue::Float(*f),
        toml::Value::String(s) => ConfigValue::String(s.clone()),
        toml::Value::Table(_) => {
            let like = ConfigValue::Color(Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            });
            toml_to_config_value(value, &like)?
        }
        _ => return None,
    })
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

    /// Load the project's files into the database. The renderer's groups are
    /// read together and brought up to date first
    /// (`pulsar_settings::project::rendering::upgrade`): one group's old key can
    /// need another's value, and a choice of one leads settings of another.
    pub fn load_all(&self) {
        use pulsar_settings::project::rendering;
        let mut files = Vec::new();
        for (ns, owner_segs) in global_config().list_all_owners() {
            if ns != NS_PROJECT {
                continue;
            }
            let owner_path = owner_segs.join("/");
            let table = self.read_table(&owner_path);
            if rendering::is_group(&owner_path) {
                let Some(table) = table else {
                    continue;
                };
                files.extend(table.iter().filter_map(|(key, value)| {
                    Some((
                        (owner_path.clone(), key.clone()),
                        untyped_config_value(value)?,
                    ))
                }));
            } else if let Some(handle) = global_config().owner_handle(&ns, &owner_path) {
                let _ = self.store.load(&handle);
            }
        }
        for ((owner, key), value) in rendering::upgrade(files) {
            if let Some(handle) = global_config().owner_handle(NS_PROJECT, &owner) {
                if let Err(error) = handle.set(&key, value) {
                    tracing::warn!("project settings: {owner}.{key} was not loaded: {error}");
                }
            }
        }
    }

    /// What `owner`'s file holds (`None`: there is none, or it does not parse).
    fn read_table(&self, owner: &str) -> Option<toml::Table> {
        let path = self
            .store
            .toml_path(NS_PROJECT, &owner_segs_from_path(owner));
        if !engine_fs::virtual_fs::is_file(&path) {
            NOT_LOADED.lock().remove(&path);
            return None;
        }
        let read = engine_fs::virtual_fs::read_to_string(&path)
            .and_then(|content| Ok(toml::from_str::<toml::Table>(&content)?));
        match &read {
            Ok(_) => NOT_LOADED.lock().remove(&path),
            Err(_) => NOT_LOADED.lock().insert(path.clone()),
        };
        read.inspect_err(|error| tracing::warn!("project settings: {}: {error:#}", path.display()))
            .ok()
    }

    /// Save every project owner to disk (`<project>/.pulsar/project/<owner>.toml`).
    ///
    /// Only values that differ from their registered defaults are written, and
    /// a key that is back at its default is removed from its file, so resetting
    /// a setting persists and a project never pins an old default (issue
    /// #2222): a default the engine changes later still reaches existing
    /// projects. Keys a person added by hand that this build does not know are
    /// kept.
    pub fn save_all(&self) -> anyhow::Result<()> {
        self.save_owners(false).map(|_| ())
    }

    /// Save the project owners whose values differ from their files, and only
    /// those: what the editor shows is what a build runs, and a build that
    /// changed nothing writes nothing.
    ///
    /// The build's pack step calls this before cooking
    /// (`ui_build::runner::pack`), so settings edited in Project Settings but
    /// not saved yet still reach the game.
    pub fn save_changed(&self) -> anyhow::Result<Vec<String>> {
        self.save_owners(true)
    }

    /// The one writer: `only_changed` skips owners whose files already hold the
    /// values that would be written. Returns the owners written.
    fn save_owners(&self, only_changed: bool) -> anyhow::Result<Vec<String>> {
        use std::collections::BTreeMap;

        // Each project owner, its registered keys and the values that differ
        // from that owner's defaults.
        struct OwnerFile {
            known: Vec<String>,
            changed: toml::Table,
        }
        let mut owner_files: BTreeMap<String, OwnerFile> = BTreeMap::new();

        for (ns, owner_segs) in global_config().list_all_owners() {
            if ns != NS_PROJECT {
                continue;
            }

            let owner_path = owner_segs.join("/");
            let Some(handle) = global_config().owner_handle(&ns, &owner_path) else {
                continue;
            };

            let mut known = Vec::new();
            let mut changed = toml::Table::new();
            for info in handle.list_settings() {
                if info.read_only {
                    continue;
                }
                known.push(info.key.clone());
                // Only write values that differ from the schema default
                if info.current_value != info.default_value {
                    changed.insert(info.key.clone(), config_value_to_toml(&info.current_value));
                }
            }
            // A replaced key was read into its new one: it goes.
            let replaced = pulsar_settings::project::rendering::replaced_keys(&owner_path);
            known.extend(replaced.into_iter().map(str::to_owned));
            owner_files.insert(owner_path, OwnerFile { known, changed });
        }
        // A choice at its default is written where settings under it hold values
        // of their own: the file says that the choice is in effect, not them.
        let pinned = pulsar_settings::project::rendering::pinned(|owner, key| {
            owner_files
                .get(owner)
                .is_some_and(|file| file.changed.contains_key(key))
        });
        for (owner, key) in pinned {
            let value = global_config().get(NS_PROJECT, owner, key);
            if let (Some(file), Ok(value)) = (owner_files.get_mut(owner), value) {
                file.changed
                    .insert(key.to_owned(), config_value_to_toml(&value));
            }
        }

        // Write each owner's changes
        let _write_guard = SETTINGS_FILE_WRITE_LOCK.lock();
        let mut written = Vec::new();
        let mut unreadable = Vec::new();

        for (owner_path, OwnerFile { known, changed }) in owner_files {
            let path = self
                .store
                .toml_path(NS_PROJECT, &owner_segs_from_path(&owner_path));

            // Read existing file to preserve unknown entries
            let mut table = if engine_fs::virtual_fs::is_file(&path) {
                let read = engine_fs::virtual_fs::read_to_string(&path)
                    .and_then(|content| Ok(toml::from_str::<toml::Table>(&content)?));
                match read {
                    Ok(table) => table,
                    // It keeps what it holds, and the others are saved.
                    Err(error) => {
                        unreadable.push(format!("{}: {error:#}", path.display()));
                        continue;
                    }
                }
            } else {
                toml::Table::new()
            };

            // A registered key the project did not change is not written: the
            // schema default applies, and an entry left from an earlier value
            // goes away. Keys this build does not know are kept.
            let before = table.clone();
            if !NOT_LOADED.lock().contains(&path) {
                for key in &known {
                    table.remove(key);
                }
            }
            for (key, value) in changed {
                table.insert(key, value);
            }
            if only_changed && table == before {
                continue;
            }

            let owner_display = if owner_path.is_empty() {
                NS_PROJECT.to_owned()
            } else {
                format!("{NS_PROJECT}/{owner_path}")
            };

            let header = format!(
                "# PulsarConfig - {owner_display}\n\
                 # Edit this file to override application defaults.\n\
                 # Missing keys fall back to the schema default.\n\
                 # Read-only settings are managed by the application and are not listed here.\n\n"
            );

            let body =
                toml::to_string(&table).context("failed to serialize project settings as TOML")?;

            if let Some(parent) = path.parent() {
                engine_fs::virtual_fs::create_dir_all(parent)?;
            }

            engine_fs::virtual_fs::save_file(&path, format!("{header}{body}").as_bytes())?;
            written.push(owner_path);
        }

        anyhow::ensure!(
            unreadable.is_empty(),
            "these project settings were not saved, because their files cannot be read: {}",
            unreadable.join("; ")
        );
        Ok(written)
    }

    /// Save the value of `target` (owner, key) and leave every other entry of
    /// the files as it is, so that an unsaved edit of another setting stays
    /// unsaved. `moved_with` are the choices `target` follows and what follows
    /// them. Where the file of one of those choices does not hold its value in
    /// memory, every one of `moved_with` that differs from its file is saved
    /// too: without them the saved value would not count after a restart. A
    /// value at its default leaves its file, unless it is a choice that the
    /// file needs to hold (see [`save_all`](Self::save_all)). Nothing is
    /// written when one of the files cannot be read. Returns what was saved.
    pub fn save_keys(
        &self,
        target: (String, String),
        moved_with: &[(String, String)],
    ) -> anyhow::Result<Vec<(String, String)>> {
        use pulsar_settings::project::rendering;
        use std::collections::{BTreeMap, BTreeSet};

        let _write_guard = SETTINGS_FILE_WRITE_LOCK.lock();
        let read = |owner: &str| -> anyhow::Result<(PathBuf, toml::Table)> {
            let path = self
                .store
                .toml_path(NS_PROJECT, &owner_segs_from_path(owner));
            if !engine_fs::virtual_fs::is_file(&path) {
                return Ok((path, toml::Table::new()));
            }
            let table = engine_fs::virtual_fs::read_to_string(&path)
                .and_then(|content| Ok(toml::from_str::<toml::Table>(&content)?))
                .with_context(|| format!("cannot read {}", path.display()))?;
            Ok((path, table))
        };

        let mut files: BTreeMap<String, (PathBuf, toml::Table)> = BTreeMap::new();
        let mut values = Vec::new();
        for (owner, key) in std::iter::once(&target).chain(moved_with) {
            let handle = global_config()
                .owner_handle(NS_PROJECT, owner)
                .with_context(|| format!("project settings `{owner}` are not registered"))?;
            let info = handle
                .list_settings()
                .into_iter()
                .find(|info| info.key == *key)
                .with_context(|| format!("project settings `{owner}` have no `{key}`"))?;
            if !files.contains_key(owner) {
                files.insert(owner.clone(), read(owner)?);
            }
            values.push(info);
        }

        let differs = |info: &SettingInfo| {
            let Some((_, table)) = files.get(&info.owner) else {
                return false;
            };
            let held = table
                .get(&info.key)
                .and_then(|value| toml_to_config_value(value, &info.default_value));
            held.as_ref().unwrap_or(&info.default_value) != &info.current_value
        };
        let choice_moved = values
            .iter()
            .skip(1)
            .any(|info| rendering::is_driver(&info.owner, &info.key) && differs(info));
        let mut first = true;
        values.retain(|info| std::mem::take(&mut first) || (choice_moved && differs(info)));
        let saved: Vec<(String, String)> = values
            .iter()
            .map(|info| (info.owner.clone(), info.key.clone()))
            .collect();

        let mut touched = BTreeSet::new();
        for info in &values {
            let Some((_, table)) = files.get_mut(&info.owner) else {
                continue;
            };
            if info.current_value == info.default_value {
                table.remove(&info.key);
            } else {
                table.insert(info.key.clone(), config_value_to_toml(&info.current_value));
            }
            if let Some(old) = rendering::replaced_key(&info.owner, &info.key) {
                table.remove(old);
            }
            touched.insert(info.owner.clone());
        }

        // A choice at its default is written where settings under it hold
        // values of their own.
        let others = std::cell::RefCell::new(BTreeMap::<String, toml::Table>::new());
        let pinned = rendering::pinned(|owner, key| {
            if let Some((_, table)) = files.get(owner) {
                return table.contains_key(key);
            }
            others
                .borrow_mut()
                .entry(owner.to_owned())
                .or_insert_with(|| read(owner).map(|(_, table)| table).unwrap_or_default())
                .contains_key(key)
        });
        for (owner, key) in pinned {
            if !saved.iter().any(|(o, k)| o == owner && k == key) {
                continue;
            }
            let value = global_config().get(NS_PROJECT, owner, key);
            if let (Some((_, table)), Ok(value)) = (files.get_mut(owner), value) {
                table.insert(key.to_owned(), config_value_to_toml(&value));
            }
        }

        for owner in touched {
            let Some((path, table)) = files.get(&owner) else {
                continue;
            };
            let header = format!(
                "# PulsarConfig - {NS_PROJECT}/{owner}\n\
                 # Edit this file to override application defaults.\n\
                 # Missing keys fall back to the schema default.\n\
                 # Read-only settings are managed by the application and are not listed here.\n\n"
            );
            let body =
                toml::to_string(table).context("failed to serialize project settings as TOML")?;
            if let Some(parent) = path.parent() {
                engine_fs::virtual_fs::create_dir_all(parent)?;
            }
            engine_fs::virtual_fs::save_file(path, format!("{header}{body}").as_bytes())?;
        }
        Ok(saved)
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

    /// Every `ProjectSettings` here shares one set of values: a test's
    /// `save_changed` writes the other tests' owners into its project, and its
    /// `load_all` reads them back over what they have set since.
    static PROJECT_VALUES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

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
    fn save_keys_writes_one_project_setting_and_leaves_the_rest() {
        let _values = PROJECT_VALUES.lock();
        let owner = format!("save_keys_{}", std::process::id());
        let schema = NamespaceSchema::new("Test settings", "")
            .setting("selected", SchemaEntry::new("Selected", 0_i64))
            .setting("other", SchemaEntry::new("Other", 10_i64));
        let handle = global_config()
            .register(NS_PROJECT, &owner, schema)
            .expect("register test owner");
        let directory = std::env::temp_dir().join(format!("pulsar_engine_state_{owner}"));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join(".pulsar/project")).unwrap();
        let file = directory.join(format!(".pulsar/project/{owner}.toml"));
        fs::write(&file, "by_hand = true\n").unwrap();
        let project = ProjectSettings::new(&directory).expect("a project");

        // Both are changed in memory; one is saved.
        handle.set("selected", 3_i64).unwrap();
        handle.set("other", 4_i64).unwrap();
        let target = (owner.clone(), "selected".to_owned());
        project.save_keys(target.clone(), &[]).unwrap();
        let table: toml::Table = toml::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(table["selected"].as_integer(), Some(3));
        assert_eq!(table["by_hand"].as_bool(), Some(true));
        assert!(!table.contains_key("other"));

        // Back at its default, it leaves the file.
        handle.set("selected", 0_i64).unwrap();
        project.save_keys(target.clone(), &[]).unwrap();
        let table: toml::Table = toml::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(!table.contains_key("selected"));

        // A damaged file is left as it is.
        fs::write(&file, "not toml [").unwrap();
        handle.set("selected", 5_i64).unwrap();
        assert!(project.save_keys(target, &[]).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "not toml [");

        global_config().unregister(NS_PROJECT, &owner);
        let _ = fs::remove_dir_all(&directory);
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
            self.settings.store.toml_path(
                NS_PROJECT,
                &owner.split('/').map(str::to_owned).collect::<Vec<_>>(),
            )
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

        let table: toml::Table = toml::from_str(&fs::read_to_string(&path).expect("read settings"))
            .expect("parse settings");

        // Only alpha should be written (beta and gamma are at defaults)
        assert_eq!(table.len(), 1, "only changed values should be written");
        assert_eq!(table["alpha"].as_integer(), Some(42));
        assert!(
            !table.contains_key("beta"),
            "unchanged default beta should not be written"
        );
        assert!(
            !table.contains_key("gamma"),
            "unchanged default gamma should not be written"
        );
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
            assert!(
                table.is_empty(),
                "no values should be written when all are at defaults"
            );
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

        let table: toml::Table = toml::from_str(&fs::read_to_string(&path).expect("read settings"))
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

        let schema1 = NamespaceSchema::new("First", "").setting("x", SchemaEntry::new("X", 1_i64));
        let schema2 = NamespaceSchema::new("Second", "").setting("y", SchemaEntry::new("Y", 2_i64));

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
                toml::from_str(&fs::read_to_string(&path1).expect("read 1")).expect("parse 1");
            assert_eq!(table["x"].as_integer(), Some(100));
        }

        // Owner2 should have no file (or empty) since nothing changed
        if path2.exists() {
            let content = fs::read_to_string(&path2).expect("read 2");
            let table: toml::Table = toml::from_str(&content).expect("parse 2");
            assert!(
                table.is_empty(),
                "owner2 had no changes, should be empty or absent"
            );
        }
    }

    // ─── The device policy (what a host creates its GPU with) ─────────────────

    #[cfg(feature = "gpu")]
    #[test]
    fn a_chosen_backend_that_is_not_there_gives_what_automatic_does() {
        // No system has both.
        let absent = if cfg!(target_os = "macos") {
            BackendPreference::Dx12
        } else {
            BackendPreference::Metal
        };
        let choose = |backend| {
            DevicePolicy {
                backend,
                ..DevicePolicy::project()
            }
            .choose_backends(|_| false)
        };
        let auto = choose(BackendPreference::Auto);
        assert_eq!(auto.missing, None);
        assert_eq!(
            choose(absent),
            BackendChoice {
                backends: auto.backends,
                missing: Some(absent),
                against_advice: None,
            }
        );
    }

    /// What `backend` gives on a computer with Vulkan and Direct3D 12 where
    /// Vulkan is dangerous (`spark`) or not, and how often the person was asked.
    #[cfg(feature = "gpu")]
    fn on_a_faked_computer(
        backend: BackendPreference,
        spark: bool,
        answer: bool,
    ) -> (BackendChoice, usize) {
        let issue: &'static crate::known_issues::KnownIssue = Box::leak(Box::default());
        let advice = spark.then_some(Advice {
            avoid: BackendPreference::Vulkan,
            instead: BackendPreference::Dx12,
            issue,
        });
        let policy = DevicePolicy {
            backend,
            ..DevicePolicy::project()
        };
        let asked = std::cell::Cell::new(0);
        let offered = |backends| (wgpu::Backends::VULKAN | wgpu::Backends::DX12).contains(backends);
        let choice = policy.choose(advice, offered, |_| {
            asked.set(asked.get() + 1);
            answer
        });
        (choice, asked.get())
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn a_dangerous_backend_starts_only_when_the_person_insists() {
        use wgpu::Backends;
        use BackendPreference::{Auto, Dx12, Vulkan};

        let (auto, asked) = on_a_faked_computer(Auto, true, true);
        assert_eq!((auto.backends, asked), (Backends::DX12, 0));
        let (chosen, asked) = on_a_faked_computer(Dx12, true, true);
        assert_eq!((chosen.backends, asked), (Backends::DX12, 0));

        let (heeded, asked) = on_a_faked_computer(Vulkan, true, false);
        assert_eq!((heeded.backends, asked), (Backends::DX12, 1));
        assert!(heeded.against_advice.is_none());
        let (insisted, asked) = on_a_faked_computer(Vulkan, true, true);
        assert_eq!((insisted.backends, asked), (Backends::VULKAN, 1));
        assert!(insisted.against_advice.is_some());

        // Any other computer: as before, and nobody is asked.
        for backend in [Auto, Vulkan] {
            let (choice, asked) = on_a_faked_computer(backend, false, false);
            assert_eq!((choice.backends, asked), (Backends::VULKAN, 0));
        }
    }

    /// The policy reads the mount it is given and nothing else, so the editor's
    /// device (this machine) and a game's device (its project) can never be
    /// swapped by accident; a key that was never written falls back to the
    /// schema default the code declares.
    #[test]
    fn the_device_policy_reads_every_key_of_its_mount_and_defaults_the_rest() {
        use pulsar_settings::renderer_device as keys;

        let owner = format!("tests/device_policy_{}", std::process::id());
        let before = DevicePolicy::from_config(global_config(), NS_PROJECT, &owner);
        assert!(
            before.hardware_ray_queries,
            "ray tracing is the default tier"
        );
        assert_eq!(before.static_blas_build, StaticBlasBuild::Auto);
        assert_eq!(before.memory_blocks, MemoryBlocks::Small);
        assert_eq!(before.backend, BackendPreference::Auto);
        assert_eq!(before.gpu, GpuPreference::HighPerformance);
        assert_eq!(before.max_frame_latency, 1);

        global_config()
            .register(
                NS_PROJECT,
                &owner,
                pulsar_settings::renderer_device::schema("Device", "a test"),
            )
            .expect("register the device schema");
        let handle = global_config()
            .owner_handle(NS_PROJECT, &owner)
            .expect("handle");
        let set = |key: &str, value: ConfigValue| {
            handle.set(key, value).expect("set");
            DevicePolicy::from_config(global_config(), NS_PROJECT, &owner)
        };

        let policy = set(keys::HARDWARE_RAY_QUERIES, ConfigValue::Bool(false));
        assert!(!policy.hardware_ray_queries);
        assert_eq!(
            DevicePolicy {
                hardware_ray_queries: before.hardware_ray_queries,
                ..policy
            },
            before,
            "a device key changes only its own field"
        );

        let policy = set(
            keys::STATIC_BLAS_BUILD,
            ConfigValue::String("fast_build".to_owned()),
        );
        assert_eq!(policy.static_blas_build, StaticBlasBuild::FastBuild);

        let policy = set(keys::MEMORY_BLOCKS, ConfigValue::String("large".to_owned()));
        assert_eq!(policy.memory_blocks, MemoryBlocks::Large);
        // A run's own choice wins; anything else leaves the saved one.
        let run = |chosen| policy.with_memory_blocks(chosen).memory_blocks;
        assert_eq!(run(Some("small")), MemoryBlocks::Small);
        assert_eq!(run(Some("other")), MemoryBlocks::Large);
        assert_eq!(run(None), MemoryBlocks::Large);

        let policy = set(
            keys::BACKEND_PREFERENCE,
            ConfigValue::String("dx12".to_owned()),
        );
        assert_eq!(policy.backend, BackendPreference::Dx12);

        let policy = set(
            keys::GPU_PREFERENCE,
            ConfigValue::String("low_power".to_owned()),
        );
        assert_eq!(policy.gpu, GpuPreference::LowPower);

        let policy = set(keys::MAX_FRAME_LATENCY, ConfigValue::Int(3));
        assert_eq!(policy.max_frame_latency, 3);
        assert!(!policy.hardware_ray_queries, "the earlier key stayed");
    }

    /// A build packs the project as the editor shows it: `save_changed` writes
    /// the owners that differ, writes nothing when nothing changed, and a key
    /// put back to its default leaves its file (issue #2222).
    #[test]
    fn a_build_saves_the_settings_it_runs_and_writes_nothing_when_nothing_changed() {
        let _values = PROJECT_VALUES.lock();
        let fixture = ProjectFixture::new("save_changed");
        let owner = "tests/save_changed";
        let path = fixture.path_for_owner(owner);

        global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("handle")
            .set("alpha", 42_i64)
            .expect("set alpha");

        let written = fixture.settings.save_changed().expect("save changed");
        assert!(
            written.iter().any(|written| written == owner),
            "the changed owner is written: {written:?}"
        );
        let table: toml::Table = toml::from_str(&fs::read_to_string(&path).expect("read settings"))
            .expect("parse settings");
        assert_eq!(table["alpha"].as_integer(), Some(42));

        let written = fixture.settings.save_changed().expect("save changed again");
        assert!(
            !written.iter().any(|written| written == owner),
            "a second save with nothing changed writes nothing: {written:?}"
        );

        // Back to the default: the entry goes, so a default the engine changes
        // later still reaches this project.
        global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("handle")
            .set("alpha", 10_i64)
            .expect("reset alpha");
        let written = fixture.settings.save_changed().expect("save reset");
        assert!(written.iter().any(|written| written == owner));
        let table: toml::Table = toml::from_str(&fs::read_to_string(&path).expect("read settings"))
            .expect("parse settings");
        assert!(
            !table.contains_key("alpha"),
            "a reset key is not written: {table:?}"
        );
    }

    /// A renderer group is brought up to date as it loads: a value out of range is clamped (it was silently
    /// dropped by the validator), the rest of the file keeps its values and a save writes what was loaded.
    #[test]
    fn a_renderer_groups_file_is_brought_up_to_date_as_it_loads() {
        use pulsar_settings::project::rendering;
        rendering::register(global_config());
        let dir =
            std::env::temp_dir().join(format!("pulsar_renderer_group_{}", std::process::id()));
        let settings = ProjectSettings::new(&dir).expect("create project settings");
        let path = settings
            .store
            .toml_path(NS_PROJECT, &[rendering::OWNER.to_owned()]);
        fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        fs::write(
            &path,
            "render_scale = 4\nencode_workers = 3\nplanar_reflections = true\nmine = \"kept\"\n",
        )
        .expect("write");
        settings.load_all();
        let value = |key: &str| rendering::in_effect(global_config(), rendering::OWNER, key);
        assert_eq!(value("render_scale"), Some(ConfigValue::Float(1.0)));
        assert_eq!(value("encode_workers"), Some(ConfigValue::Float(3.0)));
        assert_eq!(value("planar_reflections"), Some(ConfigValue::Bool(true)));
        settings.save_all().expect("save");
        let table: toml::Table =
            toml::from_str(&fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(table["render_scale"].as_float(), Some(1.0));
        assert_eq!(table["mine"].as_str(), Some("kept"));
        for key in ["render_scale", "encode_workers", "planar_reflections"] {
            let _ = global_config()
                .owner_handle(NS_PROJECT, rendering::OWNER)
                .expect("handle")
                .reset_to_default(key);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// A project settings file that was damaged when the project was opened,
    /// and corrected since, keeps what it sets.
    #[test]
    fn a_file_corrected_after_the_project_opened_keeps_its_settings() {
        let _values = PROJECT_VALUES.lock();
        let project = tempfile::tempdir().expect("project folder");
        let settings = ProjectSettings::new(project.path()).expect("project settings");
        let register = |owner: &str| {
            let schema = NamespaceSchema::new("Test settings", "")
                .setting("alpha", SchemaEntry::new("Alpha", 0_i64))
                .setting("beta", SchemaEntry::new("Beta", 0_i64));
            let handle = global_config().register(NS_PROJECT, owner, schema);
            handle.expect("register owner")
        };
        let owner = "tests/corrected_later";
        let handle = register(owner);
        let other = register("tests/corrected_later_other");
        let path = |handle: &OwnerHandle| settings.store.toml_path(NS_PROJECT, handle.owner());
        let read = |handle: &OwnerHandle| -> toml::Table {
            toml::from_str(&fs::read_to_string(path(handle)).expect("read")).expect("parse")
        };
        fs::create_dir_all(path(&handle).parent().unwrap()).unwrap();
        let damaged = "alpha = 5\nbeta = \n";
        fs::write(path(&handle), damaged).unwrap();
        settings.load_all();

        other.set("alpha", 3_i64).unwrap();
        let error = settings.save_changed().unwrap_err().to_string();
        assert!(error.contains("corrected_later.toml"), "{error}");
        assert_eq!(fs::read_to_string(path(&handle)).unwrap(), damaged);
        assert_eq!(
            read(&other)["alpha"].as_integer(),
            Some(3),
            "the others are saved"
        );

        fs::write(path(&handle), "alpha = 5\nbeta = 1\n").unwrap();
        handle.set("beta", 2_i64).unwrap();
        settings.save_changed().expect("save after the correction");
        let kept = read(&handle);
        assert_eq!(kept["alpha"].as_integer(), Some(5), "what was never loaded");
        assert_eq!(kept["beta"].as_integer(), Some(2), "what was changed");

        // Loaded again, a setting at its default goes from the file as ever.
        settings.load_all();
        handle.set("alpha", 0_i64).unwrap();
        settings.save_changed().unwrap();
        assert!(!read(&handle).contains_key("alpha"));
        other.set("alpha", 0_i64).unwrap();
        handle.set("beta", 0_i64).unwrap();
    }
}
