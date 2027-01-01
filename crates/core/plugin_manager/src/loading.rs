//! Finding, verifying and installing plugin libraries.
//!
//! Loading is two phases so the slow half can run on worker threads:
//! [`PluginManager::prepare_plugin`] checks a library file's SHA-256 against
//! `plugin_integrity.json`, and only then hands it to the OS loader, which
//! runs its initializers (a file that fails the check runs nothing), then
//! [`PluginManager::install_prepared_plugin`] runs the plugin and registers
//! what it provides (on the thread that owns the manager). The editor drives
//! both phases itself (see the `startup` module); [`PluginManager::load_plugins_from_dir`]
//! and [`PluginManager::load_plugin`] are one-call conveniences with no callers
//! in the workspace. Order does not matter: a plugin names what it requires in its
//! descriptor (`pulsar-plugin.toml`), which is resolved over every installed plugin.

use crate::attach::{
    attach_engine_state, attach_event_bus, attach_helio, attach_mounts, attach_nebula,
    attach_parking_lot, attach_plugins, attach_profiler, attach_settings, attach_sync_status,
    attach_world_runtime,
};
use crate::permanent_library::PinnedLibrary;
use crate::{
    panel_restorers, LoadedPlugin, PermanentLibrary, PermanentLibraryLoadError, PluginManager,
    PluginManagerError, PreparedPlugin,
};
use plugin_editor_api::*;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

impl PluginManager {
    /// Load all plugins from a directory.
    ///
    /// This will scan the directory for dynamic libraries (.dll on Windows,
    /// .so on Linux, .dylib on macOS) and attempt to load each one as a plugin.
    ///
    /// Plugins that fail version checks or loading will be logged but won't
    /// prevent other plugins from loading.
    ///
    /// # Important
    ///
    /// Plugins are loaded ONCE and NEVER unloaded. This is intentional and
    /// necessary for safety. See `PLUGIN_ARCHITECTURE.md` for details.
    // Real machine: the engine's own install directory of native plugin libraries,
    // outside any project and loaded by the OS loader from a real path.
    #[expect(clippy::disallowed_methods)]
    pub fn load_plugins_from_dir(
        &mut self,
        dir: impl AsRef<Path>,
        cx: &gpui::App,
    ) -> Result<(), PluginManagerError> {
        let dir = dir.as_ref();

        if !dir.exists() {
            tracing::warn!("Plugin directory does not exist: {:?}", dir);
            return Ok(());
        }

        tracing::info!("Loading plugins from: {:?}", dir);

        // Prepare every library, then install them.
        for (path, prepared) in Self::prepare_plugins_in_dir(dir) {
            match prepared.and_then(|prepared| self.install_prepared_plugin(prepared, cx)) {
                Ok(plugin_id) => {
                    tracing::info!("✅ Successfully loaded plugin: {}", plugin_id);
                }
                Err(e) => {
                    tracing::error!("❌ Failed to load plugin from {:?}: {}", path, e);
                }
            }
        }

        self.refresh_file_types_and_editors();
        Ok(())
    }

    /// Load a single plugin from a library file.
    ///
    /// # Safety
    ///
    /// This function loads and executes code from a dynamic library. The library
    /// must be compiled with the same Rust version and for the same engine version
    /// as the current build. These are checked at runtime.
    ///
    /// The loaded library will NEVER be unloaded. This is intentional and necessary
    /// to prevent undefined behavior.
    ///
    /// # Returns
    ///
    /// Returns the `PluginId` of the loaded plugin on success.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The library file cannot be loaded
    /// - Required symbols are missing
    /// - Version compatibility check fails
    /// - Plugin creation fails
    pub fn load_plugin(
        &mut self,
        path: impl AsRef<Path>,
        cx: &gpui::App,
    ) -> Result<PluginId, PluginManagerError> {
        let prepared = Self::prepare_plugin(path.as_ref())?;
        let plugin_id = self.install_prepared_plugin(prepared, cx)?;
        self.refresh_file_types_and_editors();
        Ok(plugin_id)
    }

    /// Every plugin library in `dir`, prepared in parallel on worker threads.
    /// This is the slow, thread-safe half of loading (SHA-256 of the file,
    /// integrity manifest, OS library load); it touches no manager state and needs
    /// no UI. Finish each with [`PluginManager::install_prepared_plugin`].
    pub fn prepare_plugins_in_dir(
        dir: impl AsRef<Path>,
    ) -> Vec<(PathBuf, Result<PreparedPlugin, PluginManagerError>)> {
        Self::prepare_plugins_in_dir_except(dir, &crate::linked::linked_plugins())
    }

    /// [`Self::prepare_plugins_in_dir`] for an executable that links `linked`: the
    /// library of a linked plugin is not loaded (the plugin registers through the
    /// executable, a library would register it again), keyed by the plugin's id
    /// (`crate::linked`). A library of any other plugin loads as always.
    // Real machine: the engine's own install directory of native plugin libraries,
    // outside any project and loaded by the OS loader from a real path.
    #[expect(clippy::disallowed_methods)]
    pub fn prepare_plugins_in_dir_except(
        dir: impl AsRef<Path>,
        linked: &[crate::linked::LinkedPlugin],
    ) -> Vec<(PathBuf, Result<PreparedPlugin, PluginManagerError>)> {
        let dir = dir.as_ref();
        crate::load_report::begin(dir, dir.exists());
        if !linked.is_empty() {
            tracing::info!(
                count = linked.len(),
                "plugins linked into the executable: {}",
                linked
                    .iter()
                    .map(|plugin| plugin.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if !dir.exists() {
            tracing::warn!("Plugin directory does not exist: {:?}", dir);
            return Vec::new();
        }
        #[cfg(target_os = "windows")]
        let extension = "dll";
        #[cfg(target_os = "linux")]
        let extension = "so";
        #[cfg(target_os = "macos")]
        let extension = "dylib";

        let paths: Vec<PathBuf> = walkdir::WalkDir::new(dir)
            .max_depth(1)
            .into_iter()
            .filter_map(|e| e.ok())
            .map(|e| e.into_path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some(extension))
            .collect();
        let (paths, skipped) =
            crate::linked::split_linked(paths, &crate::linked::lock_of(dir), linked);
        for library in &skipped {
            tracing::info!(
                "not loading {:?}: its plugin {} is linked into the executable",
                library.path,
                library.plugin_id
            );
            crate::load_report::linked(&library.path, &library.plugin_id);
        }
        tracing::info!(
            "{} plugin librar(ies) to load from {:?}, {} skipped because their plugins are linked",
            paths.len(),
            dir,
            skipped.len()
        );
        let prepared: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = paths
                .iter()
                .map(|path| scope.spawn(move || Self::prepare_plugin(path)))
                .collect();
            paths
                .iter()
                .cloned()
                .zip(workers)
                .map(|(path, worker)| {
                    let result = worker.join().unwrap_or_else(|_| {
                        Err(PluginManagerError::PluginCreationFailed {
                            message: "plugin preparation panicked".to_string(),
                        })
                    });
                    crate::load_report::prepared(
                        &path,
                        result.as_ref().err().map(ToString::to_string),
                    );
                    (path, result)
                })
                .collect()
        });
        // Once for all of them, here on the worker that waited for the loads.
        pulsar_world_registry::runtime::refresh_shared_libraries();
        prepared
    }

    /// Verify the library at `path` against the integrity manifest, then load
    /// it. In that order: the OS loader runs a library's initializers, so a
    /// file that fails the check must never reach it. What is loaded is what
    /// was checked, as far as the platform can hold a file still
    /// (`permanent_library::PinnedLibrary`).
    pub fn prepare_plugin(path: &Path) -> Result<PreparedPlugin, PluginManagerError> {
        Self::prepare(path, true)
    }

    /// Load a library for a program that runs its builders and nothing else,
    /// such as a Nebula builder host: no editor, no window and no editor plugin
    /// is made. The caller vouches for the bytes, as a cluster's agent does for
    /// the files it checked the signatures of, so no integrity manifest is read.
    /// The compiler and engine check and the attachment of the host's state are
    /// those of the editor's load. Returns the ids of the plugins it brought.
    pub fn load_builders(path: &Path) -> Result<Vec<String>, PluginManagerError> {
        let PreparedPlugin { path, library } = Self::prepare(path, false)?;
        Self::new().check_compatibility(&library, &path)?;
        Self::attach_host_state(&library, &path)?;
        let export_failed = |message: String| PluginManagerError::PluginCreationFailed {
            message: format!("{}: its plugin export: {message}", path.display()),
        };
        let (imported, _) = crate::attach::import_plugins(&library, &[])
            .ok_or_else(|| export_failed("it has none".to_owned()))?
            .map_err(export_failed)?;
        // A host has no editor, so what the editor registers is refused; the
        // builders are what count here.
        for refused in &imported.refused {
            tracing::debug!("{}: {refused}", path.display());
        }
        Ok(imported.plugins)
    }

    /// The load itself, with or without the integrity check.
    // Real machine: the engine's own install directory of native plugin libraries,
    // outside any project and loaded by the OS loader from a real path.
    #[expect(clippy::disallowed_methods)]
    fn prepare(path: &Path, verify: bool) -> Result<PreparedPlugin, PluginManagerError> {
        // Resolve to an absolute path before handing it to the OS loader.
        // Windows `LoadLibraryExW` fails with ERROR_MOD_NOT_FOUND (126) for a
        // relative path (e.g. `plugins/editor\script_editor_plugin.dll`) even
        // when the file exists relative to the process CWD, while the absolute
        // form loads cleanly.
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

        tracing::debug!("Loading plugin from: {:?}", path);

        let load_error = |message: String| PluginManagerError::LibraryLoadError {
            path: path.to_path_buf(),
            message,
        };
        // Read once: the check, and any renamed copy, are of these bytes.
        let pinned = PinnedLibrary::open(&path).map_err(|e| load_error(e.to_string()))?;
        if verify {
            Self::check_integrity(&path, pinned.sha256())?;
        }

        // A plugin built against shared libraries of another build imports them by another file name
        // (hash-named libraries carry a hash of the dependency graph in it) while their symbols are the
        // same: load a copy whose imports name the libraries this engine has, instead of refusing it for
        // a file name. The copy is made from the verified bytes.
        let compat = crate::imports::compat_copy(
            &path,
            pinned.bytes(),
            &pulsar_install_layout::appdata_dir().join("plugin_compat"),
        );
        if let Some(compat) = &compat {
            crate::load_report::renamed(
                &path,
                compat
                    .renames
                    .iter()
                    .map(|rename| format!("{} -> {}", rename.from, rename.to))
                    .collect(),
            );
            for rename in &compat.renames {
                tracing::warn!(
                    "{:?} imports {}, which this engine does not have; loading a copy that imports {} (the same library of another build)",
                    path,
                    rename.from,
                    rename.to
                );
            }
        }
        let load_path = compat.as_ref().map_or(path.clone(), |c| c.path.clone());
        let os_error = |e: PermanentLibraryLoadError| {
            load_error(crate::imports::explain_load(
                &path,
                &load_path,
                &e.to_string(),
            ))
        };

        // Load the library permanently
        let library = match &compat {
            None => pinned.load().map_err(os_error)?,
            Some(compat) => {
                // The copy lies in a cache others may write: hold it still
                // too, and load it only if it is the copy that was made.
                let copy = PinnedLibrary::open(&compat.path).map_err(os_error)?;
                if copy.bytes() != compat.bytes {
                    return Err(PluginManagerError::IntegrityCheckFailed {
                        path: compat.path.clone(),
                        expected: Sha256::digest(&compat.bytes).into(),
                        actual: copy.sha256(),
                    });
                }
                copy.load().map_err(os_error)?
            }
        };

        // The ABI gate. Nothing of the plugin's own may run, and no Rust-ABI
        // value may cross the library boundary, before the library has proven
        // it was built by this compiler for this engine. A stale build passes the
        // integrity check (its hash sits in an equally stale manifest), so
        // this check is what keeps it out.
        let version_fn: libloading::Symbol<extern "C" fn() -> VersionInfo> = unsafe {
            // SAFETY: `_plugin_version` is `extern "C" fn() -> VersionInfo`
            // (`#[repr(C)]`) in every library `export_plugin!` produced, and
            // the library is never unloaded. A library without the symbol is
            // rejected before anything else of it is called.
            library
                .get(b"_plugin_version")
                .map_err(|e| PluginManagerError::MissingSymbol {
                    symbol: "_plugin_version".to_string(),
                    message: e.to_string(),
                })?
        };
        let plugin_version = version_fn();
        let engine_version = VersionInfo::current();
        if !engine_version.is_compatible(&plugin_version) {
            tracing::error!(
                "Plugin at {:?} was built for another engine or compiler (engine rustc hash {:#x}, plugin {:#x}); not loading it",
                path,
                engine_version.rustc_version_hash,
                plugin_version.rustc_version_hash,
            );
            return Err(PluginManagerError::VersionMismatch {
                expected: engine_version,
                actual: plugin_version,
            });
        }

        Ok(PreparedPlugin { path, library })
    }

    /// Run a prepared plugin's code and register what it provides. Runs on the
    /// thread that owns the manager (the plugin constructor takes the UI theme).
    ///
    /// Steps, in order (each depends on the ones before it):
    /// 1. [`Self::check_compatibility`]: engine version and compiler.
    /// 2. [`Self::attach_host_state`]: share the host's runtimes with the library.
    /// 3. [`Self::construct_plugin`]: run the plugin constructor and `on_load`.
    /// 4. The `register_*` / `collect_*` steps: copy what the plugin
    ///    provides into the manager's registries.
    /// 5. Store the plugin under its id.
    pub fn install_prepared_plugin(
        &mut self,
        prepared: PreparedPlugin,
        cx: &gpui::App,
    ) -> Result<PluginId, PluginManagerError> {
        let path = prepared.path.clone();
        let result = self.install_prepared_inner(prepared, None, cx);
        match &result {
            Err(PluginManagerError::AlreadyLinked { plugin_ids, .. }) => {
                crate::load_report::linked(&path, &plugin_ids.join(", "))
            }
            Ok(id) => crate::load_report::installed(&path, Ok(id.as_str())),
            Err(error) => crate::load_report::installed(&path, Err(error.to_string())),
        }
        result
    }

    /// [`Self::install_prepared_plugin`] for a project's own plugin `id`: the
    /// library is refused whole, before anything of it is registered, when
    /// this engine cannot read every registration or it brings another plugin.
    pub fn install_project_plugin(
        &mut self,
        prepared: PreparedPlugin,
        id: &str,
        cx: &gpui::App,
    ) -> Result<PluginId, PluginManagerError> {
        let path = prepared.path.clone();
        let result = self.install_prepared_inner(prepared, Some(id), cx);
        let outcome = match &result {
            Ok(id) => Ok(id.as_str()),
            Err(error) => Err(error.to_string()),
        };
        crate::load_report::installed(&path, outcome);
        if result.is_ok() {
            self.refresh_file_types_and_editors();
        }
        result
    }

    fn install_prepared_inner(
        &mut self,
        prepared: PreparedPlugin,
        only: Option<&str>,
        cx: &gpui::App,
    ) -> Result<PluginId, PluginManagerError> {
        let PreparedPlugin { path, library } = prepared;

        self.check_compatibility(&library, &path)?;
        Self::attach_host_state(&library, &path)?;
        // The library's `inventory` registrations are in the shared lists since
        // the OS loaded it; registries built before then take them now, before
        // the plugin runs. Cheap when another install already took them.
        pulsar_world_registry::runtime::refresh_shared_libraries();
        if let Some(id) = only {
            crate::attach::check_plugins(&library, id).map_err(|message| {
                PluginManagerError::PluginCreationFailed {
                    message: format!("{}: {message}", path.display()),
                }
            })?;
        }
        // The plugins the library carries, through their roots' builds:
        // descriptors to the installed set, registrations to the store.
        if let Some(imported) =
            crate::attach::import_plugins(&library, &crate::linked::linked_plugins())
        {
            let (imported, linked) =
                imported.map_err(|message| PluginManagerError::PluginCreationFailed {
                    message: format!("{}: its plugin export: {message}", path.display()),
                })?;
            if !linked.is_empty() {
                tracing::info!(
                    "{}: not importing {}: linked into the executable",
                    path.display(),
                    linked.join(", ")
                );
                if imported.plugins.is_empty() {
                    return Err(PluginManagerError::AlreadyLinked {
                        path,
                        plugin_ids: linked,
                    });
                }
            }
            for refused in &imported.refused {
                tracing::error!("{}: {refused}", path.display());
            }
            pulsar_world_registry::runtime::import_builds();
            tracing::info!(plugins = ?imported.plugins, "imported plugin builds from {}", path.display());
        }
        let plugin = Self::construct_plugin(&library, &path, cx)?;

        // Get plugin metadata. A panic in the plugin's own code fails its load, not the editor.
        let metadata = contained("reading its metadata", || plugin.metadata())?;
        let plugin_id = metadata.id.clone();

        tracing::info!(
            "📦 Loaded plugin: {} v{} by {}",
            metadata.name,
            metadata.version,
            metadata.author
        );

        // Call on_load hook
        contained("on_load", || plugin.on_load())?;

        // After load-time initialization we keep only an immutable static plugin ref.
        let plugin: &'static dyn EditorPluginFull = plugin;

        self.register_file_types_and_editors(plugin, &plugin_id);
        self.collect_component_factories(plugin, &plugin_id);
        let editor_factories = Self::collect_editor_factories(plugin, &plugin_id);

        // Store the plugin
        // SAFETY: Both plugin reference and library handle have 'static lifetime
        // because the library is never unloaded
        let loaded_plugin = LoadedPlugin {
            plugin,
            library,
            metadata,
            editor_factories,
        };

        if self
            .plugins
            .insert(plugin_id.clone(), loaded_plugin)
            .is_none()
        {
            self.loaded_order.push(plugin_id.clone());
        }

        Ok(plugin_id)
    }

    /// Step 1 of install: reject a library built for another engine or
    /// compiler. Nothing of the plugin's own runs before this passes (only
    /// its version symbol).
    fn check_compatibility(
        &self,
        library: &PermanentLibrary,
        path: &Path,
    ) -> Result<(), PluginManagerError> {
        // Get the version info function
        let version_fn: libloading::Symbol<extern "C" fn() -> VersionInfo> = unsafe {
            // SAFETY: We're loading a symbol from the permanently loaded library.
            // The symbol must exist and have the correct signature.
            // If it doesn't, we'll get an error and reject the plugin.
            library
                .get(b"_plugin_version")
                .map_err(|e| PluginManagerError::MissingSymbol {
                    symbol: "_plugin_version".to_string(),
                    message: e.to_string(),
                })?
        };

        // Check version compatibility
        let plugin_version = version_fn();

        tracing::debug!(
            "Version check - Engine: {:?}, Plugin: {:?}",
            self.engine_version,
            plugin_version
        );

        if !self.engine_version.is_compatible(&plugin_version) {
            tracing::error!(
                "Plugin version mismatch! Expected engine v{}.{}.{} (rustc hash {:#x}), got v{}.{}.{} (rustc hash {:#x})",
                self.engine_version.engine_version[0],
                self.engine_version.engine_version[1],
                self.engine_version.engine_version[2],
                self.engine_version.rustc_version_hash,
                plugin_version.engine_version[0],
                plugin_version.engine_version[1],
                plugin_version.engine_version[2],
                plugin_version.rustc_version_hash,
            );

            return Err(PluginManagerError::VersionMismatch {
                expected: self.engine_version,
                actual: plugin_version,
            });
        }

        tracing::debug!("✅ Version check passed for plugin at {:?}", path);

        Ok(())
    }

    /// Step 2 of install: share the host's world runtimes, profiler and event
    /// bus with the library. Must run before the plugin constructor so the
    /// constructor's registrations already land in the host's registries.
    fn attach_host_state(
        library: &PermanentLibrary,
        path: &Path,
    ) -> Result<(), PluginManagerError> {
        // Share the host's parking lot first, before the library runs any code that
        // could park a thread: a thread parked in the library's own table is never
        // woken by the host's unlock of a lock they share (the settings database, the
        // world registries), which hangs the editor.
        match attach_parking_lot(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the host parking lot", path),
            Some(false) => {
                return Err(PluginManagerError::ParkingLotRefused {
                    path: path.to_path_buf(),
                })
            }
            None => tracing::debug!("Plugin at {:?} predates the shared parking lot", path),
        }

        // Give the library's copy of `pulsar_plugins` the host's view of the
        // plugins: what its code (helio_component, linked into it) reads as
        // registered, installed or enabled must be every plugin's, not only
        // the library's own. A library without the entry point keeps its own.
        match attach_plugins(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the host's plugin view", path),
            Some(false) => tracing::error!(
                "Plugin at {:?} refused the host's plugin view; its registry reads see only its own plugin",
                path
            ),
            None => {}
        }

        if attach_nebula(library) == Some(false) {
            tracing::error!(
                "Plugin at {:?} refused the host's build executor; its builds run on their own",
                path
            );
        }

        // Attach the plugin's world crates to the editor's world runtimes
        // before it runs any code of its own, so its component classes are
        // World components of the editor. A library built from other
        // world-crate sources or features refuses, and is not loaded.
        match attach_world_runtime(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the world runtimes", path),
            Some(false) => {
                return Err(PluginManagerError::WorldRuntimeRefused {
                    path: path.to_path_buf(),
                })
            }
            None => tracing::debug!(
                "Plugin at {:?} predates the shared world runtimes; its component classes stay local",
                path
            ),
        }

        // Attach the library's Helio to the host's shared state (shader registry,
        // pipeline caches, counters) and task host before it runs any code of
        // its own: a second copy would split them, and its threads would be
        // raw threads no task list shows. A library that links no Helio
        // exports nothing.
        match attach_helio(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the Helio runtime", path),
            Some(false) => {
                return Err(PluginManagerError::HelioRuntimeRefused {
                    path: path.to_path_buf(),
                })
            }
            None => {}
        }

        // Share the editor's profiler so the plugin's scopes reach the
        // flamegraph; plugins built before this export nothing and keep a
        // private (never-read) profiler.
        match attach_profiler(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the host profiler", path),
            Some(false) => tracing::warn!("Plugin at {:?} refused the host profiler", path),
            None => {}
        }

        // Give the plugin the host's event bus before it runs any code of
        // its own, so its asset updates and events reach the editor.
        match attach_event_bus(library) {
            Some(pulsar_events::host::ATTACH_OK) => {
                tracing::debug!("Plugin at {:?} attached to the host event bus", path)
            }
            Some(status) => tracing::warn!(
                "Plugin at {:?} refused the host event bus (status {status}); its events stay local",
                path
            ),
            None => tracing::debug!(
                "Plugin at {:?} predates the shared event bus; its events stay local",
                path
            ),
        }

        // Bind the library's copy of the engine state to the editor's engine context,
        // so the project path and the engine-wide state answer inside the library: a
        // component resolves its assets against the project (a mesh's `.mesh` file),
        // and with none it loads nothing.
        match attach_engine_state(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the host engine context", path),
            Some(false) => tracing::error!(
                "Plugin at {:?} refused the host engine context (or there is none yet); its project path stays unset and its components resolve no assets",
                path
            ),
            None => tracing::debug!(
                "Plugin at {:?} predates the shared engine context; its project path stays unset",
                path
            ),
        }

        // Writes made inside the library obey a shared session's edit lock.
        if attach_sync_status(library) == Some(false) {
            tracing::error!(
                "Plugin at {:?} refused the host sync store; its writes ignore a session's edit lock",
                path
            );
        }

        // The library's reads of `plugins/...` find what the editor mounted.
        if attach_mounts(library) == Some(false) {
            tracing::error!(
                "Plugin at {:?} refused the host's mounts; it cannot read the project's packages",
                path
            );
        }

        // Bind the plugin's settings handles to the editor's database, so
        // its own settings answer inside the library.
        match attach_settings(library) {
            Some(true) => tracing::debug!("Plugin at {:?} attached to the host settings", path),
            Some(false) => tracing::warn!(
                "Plugin at {:?} refused the host settings (or there are none yet); its settings handles stay empty",
                path
            ),
            None => {}
        }

        Ok(())
    }

    /// Step 3 of install: call the library's `_plugin_create` with the UI theme
    /// pointer. This is the first plugin code that runs.
    fn construct_plugin(
        library: &PermanentLibrary,
        path: &Path,
        cx: &gpui::App,
    ) -> Result<&'static mut dyn EditorPluginFull, PluginManagerError> {
        // Get the plugin constructor
        let create_fn: libloading::Symbol<PluginCreate> = unsafe {
            // SAFETY: Loading symbol from permanently loaded library.
            // The returned function pointer remains valid forever because
            // the library is never unloaded.
            library
                .get(b"_plugin_create")
                .map_err(|e| PluginManagerError::MissingSymbol {
                    symbol: "_plugin_create".to_string(),
                    message: e.to_string(),
                })?
        };

        // Create the plugin instance with Theme pointer for cross-DLL global state sync
        let plugin = unsafe {
            // SAFETY: Calling the plugin constructor is safe because:
            // 1. We trust the plugin code (internal plugins only)
            // 2. We've verified version compatibility
            // 3. The returned &'static mut reference is valid because the library never unloads
            //
            // We pass the Theme pointer to sync global state across the DLL boundary.
            // The Theme must remain valid for the process lifetime (guaranteed by engine).
            let theme_ptr = ui::theme::Theme::global(cx) as *const _ as *const std::ffi::c_void;

            // Validate theme pointer before passing to plugin
            if theme_ptr.is_null() {
                return Err(PluginManagerError::PluginCreationFailed {
                    message: "Theme pointer is null (engine global state not initialized)"
                        .to_string(),
                });
            }

            create_fn(theme_ptr)
        };

        plugin.ok_or_else(|| PluginManagerError::PluginCreationFailed {
            message: format!("{:?} refused or panicked while being created", path),
        })
    }

    /// Ask every loaded plugin for its file types and editors again, in the
    /// order the plugins loaded. A plugin's answer can depend on registrations
    /// that arrived after it loaded (the code editor reads the language
    /// registry). The last plugin to register an extension keeps it.
    pub fn refresh_file_types_and_editors(&mut self) {
        let ids = self.loaded_order.clone();
        for id in &ids {
            self.file_type_registry.unregister_by_plugin(id);
            self.editor_registry.unregister_by_plugin(id);
        }
        for id in &ids {
            let Some(plugin) = self.plugins.get(id).map(|loaded| loaded.plugin) else {
                continue;
            };
            self.register_file_types_and_editors(plugin, id);
        }
    }

    /// Step 4a of install: add the plugin's file types and editors to the
    /// manager's registries.
    fn register_file_types_and_editors(
        &mut self,
        plugin: &'static dyn EditorPluginFull,
        plugin_id: &PluginId,
    ) {
        // Register file types
        let file_types = plugin.file_types();
        for file_type in file_types {
            tracing::debug!(
                "  📄 Registering file type: {} (.{})",
                file_type.display_name,
                file_type.extension
            );
            self.file_type_registry
                .register(file_type, plugin_id.clone());
        }

        // Register editors
        let editors = plugin.editors();
        for editor in editors {
            tracing::debug!("  📝 Registering editor: {}", editor.display_name);
            self.editor_registry.register(editor, plugin_id.clone());
        }
    }

    /// Step 4d of install: queue the plugin's component factories for the
    /// engine backend (see `drain_component_registrations`), warning about
    /// classes that are not World components.
    fn collect_component_factories(
        &mut self,
        plugin: &'static dyn EditorPluginFull,
        plugin_id: &PluginId,
    ) {
        // Collect plugin component registrations
        let component_regs = plugin.component_factories();
        if !component_regs.is_empty() {
            tracing::debug!(
                "  🔧 Registering {} component(s) from plugin",
                component_regs.len()
            );
            for (name, _) in &component_regs {
                tracing::debug!("    - Component: {}", name);
            }
            // A plugin class is a World component only when its
            // `#[register_world_component]` registration reached the host's
            // registry: the class has one, and the plugin attached to the
            // editor's world runtimes. A plugin built before them
            // registered into its own copy's registry, which the host never
            // reads.
            let unregistered: Vec<&str> = component_regs
                .iter()
                .map(|(name, _)| name.as_str())
                .filter(|name| pulsar_world_registry::component_id_for_class(name).is_none())
                .collect();
            if !unregistered.is_empty() {
                tracing::warn!(
                    "plugin {} provides components that are not World components: {}. \
                     They have no #[register_world_component], or the plugin predates \
                     the shared world runtimes; they cannot be placed in a level.",
                    plugin_id,
                    unregistered.join(", ")
                );
            }
            self.plugin_component_registrations.extend(component_regs);
        }
    }

    /// Step 4e of install: gather the plugin's editor factories and merge its
    /// panel restorers into the host-wide set. The factories are kept on the
    /// [`LoadedPlugin`] and used by `create_editor`.
    fn collect_editor_factories(
        plugin: &'static dyn EditorPluginFull,
        plugin_id: &PluginId,
    ) -> EditorFactoryRegistry {
        // Collect editor factories from the plugin
        let mut editor_factories = EditorFactoryRegistry::new();
        EditorPluginEditor::register_editors(plugin, &mut editor_factories);
        if !editor_factories.factories().is_empty() {
            tracing::debug!(
                "  📝 Registering {} editor factories",
                editor_factories.factories().len()
            );
        }

        // Panel restorers ride the same registration call: merge them into the
        // host's global set so layout restore can rebuild this plugin's panels.
        for (kind, restorer) in editor_factories.take_restorers().take() {
            if panel_restorers().register_shared(kind.clone(), restorer) {
                tracing::warn!(
                    "plugin {} replaced the panel restorer for kind '{}'",
                    plugin_id,
                    kind
                );
            }
        }

        editor_factories
    }

    /// Check the hash of the library file at `path` against the integrity
    /// manifest beside it, `plugin_integrity.json` (see
    /// [`Self::load_plugin_manifest`]). The manifest is mandatory. For a plugin
    /// loaded as a renamed copy, the manifest lists the original.
    fn check_integrity(path: &Path, actual_sha256: [u8; 32]) -> Result<(), PluginManagerError> {
        let plugin_dir = path.parent().unwrap_or(Path::new("."));
        let manifest = Self::load_plugin_manifest(plugin_dir)?;
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let expected_hex = manifest.get(file_name);
        if let Some(expected_hex) = expected_hex {
            let expected: [u8; 32] = Self::parse_hex_hash(expected_hex).map_err(|e| {
                PluginManagerError::LibraryLoadError {
                    path: path.to_path_buf(),
                    message: format!("Invalid hash in manifest for '{}': {}", file_name, e),
                }
            })?;
            if actual_sha256 != expected {
                return Err(PluginManagerError::IntegrityCheckFailed {
                    path: path.to_path_buf(),
                    expected,
                    actual: actual_sha256,
                });
            }
            tracing::debug!("Integrity check passed for plugin: {:?}", path);
        } else {
            // Plugin not listed in manifest — reject unless manifest explicitly
            // allows unlisted plugins via the special "allow_unlisted": true key.
            if !manifest
                .get("__allow_unlisted__")
                .is_some_and(|v| v == "true")
            {
                return Err(PluginManagerError::IntegrityCheckFailed {
                    path: path.to_path_buf(),
                    expected: [0u8; 32],
                    actual: actual_sha256,
                });
            }
        }
        Ok(())
    }

    /// Load the plugin integrity manifest from a JSON file in the plugin directory.
    ///
    /// The manifest file must be named `plugin_integrity.json` and contains a flat
    /// JSON object mapping plugin filenames (e.g. `"my_editor.dll"`) to their
    /// expected SHA-256 hex digest strings.
    ///
    /// Special keys:
    /// - `"__allow_unlisted__": "true"` allows plugins not in the manifest to load
    ///   (use with caution).
    ///
    /// Returns `Err` if no manifest file exists (verification is required).
    // Real machine: the engine's own install directory of native plugin libraries,
    // outside any project and loaded by the OS loader from a real path.
    #[expect(clippy::disallowed_methods)]
    fn load_plugin_manifest(
        plugin_dir: &Path,
    ) -> Result<std::collections::HashMap<String, String>, PluginManagerError> {
        let manifest_path = plugin_dir.join("plugin_integrity.json");
        if !manifest_path.exists() {
            return Err(PluginManagerError::LibraryLoadError {
                path: manifest_path,
                message: "plugin_integrity.json not found — manifest is required for security. "
                    .to_string(),
            });
        }
        let content = std::fs::read_to_string(&manifest_path).map_err(|e| {
            PluginManagerError::LibraryLoadError {
                path: manifest_path.clone(),
                message: format!("Failed to read manifest: {}", e),
            }
        })?;
        let map: std::collections::HashMap<String, String> = serde_json::from_str(&content)
            .map_err(|e| PluginManagerError::LibraryLoadError {
                path: manifest_path,
                message: format!("Invalid manifest JSON: {}", e),
            })?;
        Ok(map)
    }

    /// Parse a hex-encoded SHA-256 digest string into a 32-byte array.
    fn parse_hex_hash(hex: &str) -> Result<[u8; 32], String> {
        let hex = hex.trim();
        if hex.len() != 64 {
            return Err(format!("Expected 64 hex chars, got {}", hex.len()));
        }
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                .map_err(|e| format!("Invalid hex at position {}: {}", i * 2, e))?;
        }
        Ok(out)
    }
}

/// Run a plugin's own code during its load: a panic becomes a failed load. It
/// contains unwinding only. A plugin runs in the editor's process, so a fault
/// such as a segmentation violation still ends the editor.
fn contained<T>(what: &str, call: impl FnOnce() -> T) -> Result<T, PluginManagerError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).map_err(|payload| {
        let why = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "it panicked".to_owned());
        PluginManagerError::PluginCreationFailed {
            message: format!("{what} panicked: {why}"),
        }
    })
}

#[cfg(test)]
mod contained_tests {
    use super::*;

    #[test]
    fn a_plugin_that_panics_while_loading_fails_its_load() {
        let name = "broken";
        let failed = contained("on_load", || panic!("{name} plugin"));
        assert!(matches!(
            failed,
            Err(PluginManagerError::PluginCreationFailed { message })
                if message == "on_load panicked: broken plugin"
        ));
        assert_eq!(contained("on_load", || 7).unwrap(), 7);
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use std::path::PathBuf;

    struct FakeCodeEditor;

    impl EditorPlugin for FakeCodeEditor {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: PluginId::new("test.fake-code-editor"),
                name: "Fake code editor".into(),
                version: "0".into(),
                author: "test".into(),
                description: String::new(),
            }
        }

        fn file_types(&self) -> Vec<FileTypeDefinition> {
            fn definition(id: String, extension: &str) -> FileTypeDefinition {
                FileTypeDefinition {
                    id: FileTypeId::new(id),
                    extension: extension.into(),
                    display_name: extension.to_uppercase(),
                    icon: ui::IconName::Code,
                    color: gpui::rgb(0x808080).into(),
                    structure: FileStructure::Standalone,
                    default_content: serde_json::json!(""),
                    creation_directory: None,
                    cook: file_types::copy_file_for_cook,
                    categories: Vec::new(),
                }
            }
            let mut types = vec![definition("existing".into(), "rs")];
            for language in pulsar_language::LanguageRegistry::current().all() {
                for extension in language.file_extensions {
                    types.push(definition(format!("language_{extension}"), extension));
                }
            }
            types
        }

        fn editors(&self) -> Vec<EditorMetadata> {
            vec![EditorMetadata {
                id: EditorId::new("fake-editor"),
                display_name: "Fake editor".into(),
                supported_file_types: self
                    .file_types()
                    .into_iter()
                    .map(|file_type| file_type.id)
                    .collect(),
            }]
        }
    }

    impl EditorPluginEditor for FakeCodeEditor {
        fn register_editors(&'static self, _: &mut EditorFactoryRegistry) {}
    }
    impl EditorPluginAi for FakeCodeEditor {}
    impl EditorPluginComponents for FakeCodeEditor {
        fn component_definitions(&self) -> Vec<ComponentDefinition> {
            Vec::new()
        }
    }
    impl EditorPluginFull for FakeCodeEditor {}

    static FAKE: FakeCodeEditor = FakeCodeEditor;

    #[expect(clippy::disallowed_methods)]
    fn fixture_library() -> PathBuf {
        let deps = std::env::current_exe().unwrap();
        let deps = deps.parent().unwrap();
        let prefix = format!("{}plugin_loader_fixture", std::env::consts::DLL_PREFIX);
        let suffix = std::env::consts::DLL_SUFFIX;
        std::fs::read_dir(deps)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(suffix))
            })
            .expect("the plugin loader fixture library")
    }

    #[test]
    fn a_language_registered_after_the_code_editor_gets_its_file_type_and_editor() {
        let mut manager = PluginManager::new();
        let id = PluginId::new("test.fake-code-editor");
        manager.plugins.insert(
            id.clone(),
            LoadedPlugin {
                plugin: &FAKE,
                library: PermanentLibrary::new(fixture_library()).unwrap(),
                metadata: FAKE.metadata(),
                editor_factories: EditorFactoryRegistry::new(),
            },
        );
        manager.loaded_order.push(id.clone());
        manager.register_file_types_and_editors(&FAKE, &id);

        let mut build = pulsar_plugins::PluginBuilder::new("late_language_plugin");
        build.add(pulsar_language::Language {
            origin: "late_language_plugin",
            id: "late",
            display_name: "Late",
            file_extensions: &["latejson"],
            language_ids: &[],
            highlight_id: "late",
            class_markers: &[],
            config_files: &[],
            compiler: None,
            server: None,
        });
        pulsar_plugins::import_library(build);

        manager.refresh_file_types_and_editors();

        let resolves = |path: &str, file_type: &str| {
            let file_type = FileTypeId::new(file_type);
            assert_eq!(
                manager
                    .file_type_registry()
                    .get_file_type_for_path(std::path::Path::new(path)),
                Some(file_type.clone())
            );
            assert_eq!(
                manager
                    .editor_registry()
                    .get_editor_for_file_type(&file_type),
                Some(EditorId::new("fake-editor"))
            );
        };
        resolves("/p/a.latejson", "language_latejson");
        resolves("/p/a.rs", "existing");
    }
}
