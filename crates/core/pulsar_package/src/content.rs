//! Cooking a project's content: compiles its scripts and builds every file the
//! packaged game's `Content/` holds (classes, levels, assets, settings), the
//! steps 1 and 2 of [`crate::package`]. Writing the files out is the crate
//! root's job.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use asset_preparation::Placed;
use engine_backend::scene::level_streaming::squares;
use engine_fs::virtual_fs;
use pulsar_class::{ClassIndex, ClassRegistry};
use pulsar_content::{
    AssetRegistry, BuildProfile, ProjectSettings, ASSET_REGISTRY_FILE, PROJECT_SETTINGS_FILE,
};
use pulsar_nebula::Live;

mod cooked;
pub(crate) mod textures;

use cooked::{CookedAsset, CookedAssets, CookedFile};

use crate::always;
use crate::asset_ids::{AssetExtensions, IdTable};
use crate::graph::Role;
use crate::shipped::{AssetCook, AssetHashes, Content, CookedAgain, FileTime, ShippedFile};
use crate::units::unit;
use crate::{
    activate_plugins, client_only, compile, cook, default_engine_assets, project_natives,
    project_settings, saved_settings, secrets, translations, PackageError, PackageOptions,
    PackageReport,
};

/// Scripts and cook (steps 1 and 2 of [`crate::package`]): every file the game's
/// content holds, content-relative, with the asset registry. `cancelled` is
/// polled while assets are prepared and between them.
pub(crate) fn cook_content(
    project: &Path,
    options: &PackageOptions,
    report: &mut PackageReport,
    release: bool,
    units: &Live<'_>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Content, PackageError> {
    let mut settings = project_settings(project, options.profile)?;
    // The project's plugins, as its game links them: what is cooked (and
    // which plugin folders are snapshotted) follows the project's list.
    activate_plugins(project)?;
    let file_types = plugin_manager::builtin::linked_file_type_definitions();

    // A game loads `native/` from the project it runs out of, and a package
    // has none of it: say so rather than leave it to the player.
    if pulsar_project::local_plugins::has_native_crates(project) {
        report.warnings.push(
            "the crates in native/ are not part of a packaged game: their libraries are not \
             copied, so scripts that call them fail there. Move the code to src/, which is \
             compiled into the game"
                .into(),
        );
    }

    // 1. Scripts.
    // A job's title is its kind, then a colon. The first also names the build.
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    let title = format!("Scripts: {name}");
    let compiled = unit(units, "package.scripts", title, || {
        compile_scripts(project, &settings, options, report, release)
    })?;
    let registry = ClassRegistry::scan(project);

    // 2. Cook.
    let engine_assets = options.engine_assets.clone().or_else(default_engine_assets);
    // Which file carries each asset id, before anything naming one is cooked.
    let readers: Vec<_> = pulsar_plugins::registered::<pulsar_content::AssetIdReader>().collect();
    let extensions = AssetExtensions::of(&file_types);
    let ids = IdTable::collect(
        project,
        &readers,
        &extensions.files,
        &extensions.folders,
        &mut report.warnings,
    );
    let packages_whole = !settings.only_used_package_files;
    let mut cook = Cook {
        project,
        options,
        report,
        resolver: cook::AssetResolver::new(project, engine_assets)
            .with_ids(ids)
            .with_file_types(extensions.clone(), packages_whole)
            .with_path_files(pulsar_plugins::registered())
            .with_references(pulsar_plugins::registered())
            .with_script_named(pulsar_plugins::registered()),
        assets: cook::AssetSet::default(),
        files: BTreeMap::new(),
        package_files: Content::new(),
        problems: BTreeMap::new(),
        selected_pipelines: BTreeMap::new(),
        input_mappings: Vec::new(),
        placed: Vec::new(),
        shown_levels: Vec::new(),
        shipped_ids: Vec::new(),
        units,
    };
    cook.cook_classes(&compiled.classes)?;
    cook.add_script_assets(&compiled.classes, &extensions);
    cook.add_class_index_and_scripting(&registry)?;
    // The project's trait index: a packaged game checks its classes against
    // the same index the editor writes (the PlayerCharacter possession check),
    // so the pak ships it.
    match trait_index_file(project) {
        Some((rel, bytes)) => {
            cook.files.insert(rel, bytes);
        }
        None => cook.report.warnings.push(format!(
            "trait index {} not found; the packaged game cannot check project classes' traits",
            pulsar_traits::TraitIndex::RELATIVE_PATH
        )),
    }
    cook.add_plugin_snapshot();
    // Otherwise only what the walk reaches ships, like the project's own files.
    if packages_whole {
        cook.add_package_files(cancelled)?;
    }
    let game_instance = cook.game_instance(&settings, &registry, &compiled.classes)?;
    let startup = cook.startup_level(&settings);
    let always_levels = cook.add_always_included(&settings.always_include, &extensions, &registry);
    cook.cook_levels(
        &registry,
        &startup,
        &settings.levels,
        &always_levels,
        cancelled,
    )?;
    // A game instance draws its menu before the first level is in, and a project
    // may start with no level: both run the fallback pipeline until one loads.
    if !options.server && (game_instance.is_some() || !matches!(startup, Startup::Level(_))) {
        cook.add_fallback_pipeline();
    }

    let saved_settings = saved_settings::files(project)?;
    cook.add_setting_assets(&saved_settings);

    let mut cooked_assets = CookedAssets {
        // What ships to players never rests on a file's size and time.
        hashes: (options.profile != BuildProfile::Shipping).then(|| AssetHashes::read(project)),
        ..Default::default()
    };
    // A preparation that failed earlier in this session is tried again.
    asset_preparation::retry_failed();
    if options.server {
        let kept = |path: &str| !client_only::is_asset(path);
        cook.assets.assets.retain(|id, _| kept(id));
        cook.assets.unresolved.retain(|(_, value)| kept(value));
        cook.assets.replaced.retain(|id, _| kept(id));
    } else {
        // Before the walk: what a placed component needs is written beside (or
        // into) the assets the walk then gathers.
        cook.take_placed_within();
        prepare_placed(project, &cook.placed, cancelled)?;
    }
    collect_asset_dependencies(
        project,
        options,
        &file_types,
        &cook.resolver,
        &mut cook.assets,
        &mut cooked_assets,
        units,
        cancelled,
    )?;
    // Cooked content names the game instance by its class id.
    settings.game_instance = game_instance;
    cook.add_project_settings(&mut settings, &startup);
    if !options.server {
        let source = saved_settings::source_language(&saved_settings);
        cook.files.extend(translations::fonts(project, &source)?);
    }
    cook.files.extend(saved_settings);
    cook.files.extend(translations::files(project)?);
    cook.warn_unshipped_assets();
    cook.write_graph();

    if let Some(hashes) = cooked_assets.hashes.take() {
        hashes.write(project);
    }
    tracing::info!(
        target: "pack",
        "{} of {} assets unchanged since the last cook and not read",
        cooked_assets.unread,
        cooked_assets.assets.len()
    );
    cook.add_asset_ids(&cooked_assets);
    let (mut registry_out, mut asset_files) = cook.cook_assets(cooked_assets)?;
    if !options.server {
        let overrides = cook.add_texture_overrides();
        cook.add_prepared_textures(&mut asset_files, &overrides, cancelled)?;
    }
    cook.add_selected_pipelines(&file_types, &mut registry_out, &mut asset_files)?;
    cook.add_input_assets(&compiled.classes, &mut registry_out, &mut asset_files)?;
    cook.add_id_table();
    let content = cook.finish(registry_out, asset_files)?;
    check_secrets(&content, options, report)?;
    Ok(content)
}

/// Report every file of `content` that holds a secret, and refuse a Shipping
/// game that would give one to its players. A server stays with its maker, and
/// may need its key.
fn check_secrets(
    content: &Content,
    options: &PackageOptions,
    report: &mut PackageReport,
) -> Result<(), PackageError> {
    let refuse = options.profile == BuildProfile::Shipping && !options.server;
    let mut refused = Vec::new();
    for (rel, file) in content {
        if let Some((problem, sure)) = secrets::problem(rel, file.secret) {
            if refuse && sure {
                refused.push(problem);
            } else {
                tracing::warn!("{problem}");
                report.warnings.push(problem);
            }
        }
    }
    match refused.is_empty() {
        true => Ok(()),
        false => Err(PackageError::Secrets(refused)),
    }
}

/// The project's trait index, to ship into the pak: a packaged game checks
/// its classes' traits against the same index the editor writes (the
/// PlayerCharacter possession check reads it), so the pak ships it beside
/// the project settings, with what the plugins' classes implement
/// (`TraitIndex::to_ship`). `None` when the project has none (a failed
/// rebuild): the game falls back to the engine's and the plugins' traits.
fn trait_index_file(project: &Path) -> Option<(String, Vec<u8>)> {
    let rel = pulsar_traits::TraitIndex::RELATIVE_PATH;
    let index = pulsar_traits::TraitIndex::load(project).ok()?;
    Some((rel.to_owned(), index.to_ship().ok()?))
}

/// Compile the project's scripts; any error stops packaging, warnings go to
/// the report.
fn compile_scripts(
    project: &Path,
    settings: &ProjectSettings,
    options: &PackageOptions,
    report: &mut PackageReport,
    release: bool,
) -> Result<compile::CompileOutput, PackageError> {
    let compiled =
        project_natives::compile_scripts(project, settings, options.optimization, release)?;
    if compiled.has_errors() {
        return Err(PackageError::Scripts(compiled.problems));
    }
    report
        .warnings
        .extend(compiled.problems.iter().map(ToString::to_string));
    Ok(compiled)
}

fn json_bytes(value: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

/// A class's directory relative to the project (`src/classes/Door`, or a
/// `Door.class/` folder anywhere in the project).
fn class_dir(project: &Path, entry: &pulsar_class::ClassEntry) -> String {
    entry
        .dir
        .strip_prefix(project)
        .ok()
        .map(|rel| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        })
        .filter(|rel| !rel.is_empty())
        .unwrap_or_else(|| format!("src/classes/{}", entry.name))
}

/// The level the game starts in.
#[derive(Debug)]
enum Startup {
    /// This level, project-relative.
    Level(String),
    /// The project says none.
    None,
    /// The project says nothing and has no default level.
    Missing,
}

/// What one cook accumulates: the shipped files, the assets they reference
/// and the render pipelines the levels select.
struct Cook<'a> {
    project: &'a Path,
    options: &'a PackageOptions,
    report: &'a mut PackageReport,
    resolver: cook::AssetResolver,
    assets: cook::AssetSet,
    files: BTreeMap<String, Vec<u8>>,
    /// The files of the project's packages (`plugins/<id>/...`).
    package_files: Content,
    /// The machine paths shipped assets name, by shipped file.
    problems: BTreeMap<String, String>,
    selected_pipelines: BTreeMap<String, PathBuf>,
    /// The `world_settings.player_input_mapping` values of the cooked levels.
    input_mappings: Vec<String>,
    /// The components the cooked levels and classes place.
    placed: Vec<Placed>,
    /// Levels those components show, still to be cooked.
    shown_levels: Vec<String>,
    /// `(content path, kind, id)` of every shipped file that carries an id.
    shipped_ids: Vec<(String, String, String)>,
    /// The package build, one job for each thing cooked.
    units: &'a Live<'a>,
}

impl Cook<'_> {
    fn cook_classes(&mut self, classes: &[compile::CompiledClass]) -> Result<(), PackageError> {
        let units = self.units;
        for class in classes {
            let title = format!("Class: {}", class.entry.name);
            unit(units, "package.class", title, || self.cook_class(class))?;
        }
        Ok(())
    }

    /// The assets that the classes' scripts name. A name that is put together
    /// as the game runs is not found.
    fn add_script_assets(
        &mut self,
        classes: &[compile::CompiledClass],
        extensions: &AssetExtensions,
    ) {
        for class in classes {
            if let Some(module) = &class.module {
                cook::script_assets(
                    module,
                    &self.resolver,
                    extensions,
                    &mut self.assets,
                    &format!("class {}", class.entry.name),
                );
            }
        }
    }

    fn cook_class(&mut self, class: &compile::CompiledClass) -> Result<(), PackageError> {
        let entry = &class.entry;
        let dir = class_dir(self.project, entry);
        self.files.insert(
            format!("{dir}/{}", pulsar_class::CLASS_META_FILE),
            json_bytes(&serde_json::json!({ "class_id": entry.id.as_str() })),
        );
        if virtual_fs::is_file(&entry.dir.join(pulsar_class::PREFAB_FILE)) {
            self.cook_prefab(entry, &dir)?;
        }
        if let Some(module) = &class.module {
            // Keyed by the class id, where the game looks
            // (`pulsar_class::modules::module_file`).
            self.files.insert(
                pulsar_class::modules::cooked_module_path(&entry.id),
                module.to_binary(),
            );
        }
        self.report.classes.push((
            entry.name.clone(),
            entry.id.as_str().to_owned(),
            class.module.is_some(),
        ));
        Ok(())
    }

    fn cook_prefab(
        &mut self,
        entry: &pulsar_class::ClassEntry,
        dir: &str,
    ) -> Result<(), PackageError> {
        // Slot ids are assigned by the load; cooking repairs the project's
        // prefab so the cooked ids match the project's.
        let (prefab, outcome) =
            pulsar_class::PrefabAsset::load_and_repair(&entry.dir).map_err(PackageError::Cook)?;
        if let pulsar_class::prefab::RepairOutcome::Failed(e) = outcome {
            tracing::warn!(class = %entry.name, "slot ids not saved: {e}");
        }
        let mut value =
            serde_json::to_value(&prefab).map_err(|e| PackageError::Cook(e.to_string()))?;
        if let Some(class_ref) = value
            .get_mut("blueprint_class")
            .and_then(|v| v.as_object_mut())
        {
            class_ref.insert(
                "class_path".into(),
                serde_json::Value::String(dir.to_owned()),
            );
        }
        cook::rewrite_assets(
            &mut value,
            &self.resolver,
            &mut self.assets,
            &format!("{dir}/prefab.json"),
        );
        cook::relativize_project_paths(&mut value, self.project);
        // A class can be spawned as the game runs, placed in a level or not.
        let placed = prefab
            .components
            .iter()
            .map(|c| cook::component(&c.class_name, &c.data))
            .collect();
        self.take_placed(placed, &format!("{dir}/prefab.json"));
        self.files.insert(
            format!("{dir}/{}", pulsar_class::PREFAB_FILE),
            json_bytes(&value),
        );
        Ok(())
    }

    /// The class GUID index and the scripting config.
    fn add_class_index_and_scripting(
        &mut self,
        registry: &ClassRegistry,
    ) -> Result<(), PackageError> {
        self.files.insert(
            pulsar_class::CLASS_INDEX_FILE.into(),
            ClassIndex::from_registry(registry, self.project)
                .to_json()
                .into_bytes(),
        );
        if let Some(config) =
            cook::cook_scripting_config(self.project, registry).map_err(PackageError::Cook)?
        {
            self.files.insert(
                pulsar_game::scripting::SCRIPTING_CONFIG_FILE.into(),
                json_bytes(&config),
            );
        }
        Ok(())
    }

    /// The plugins' folders (`plugins/<id>/`): a snapshot of what each
    /// enabled plugin provides now, which the game serves read-only
    /// (`engine_fs::virtual_fs::plugin_snapshot`), so the game does not depend
    /// on where a plugin got its files in the editor.
    fn add_plugin_snapshot(&mut self) {
        for (rel, bytes) in virtual_fs::plugin_snapshot(self.project) {
            // A plugin's samples ship only when the game names them, as the
            // project's own files do ([`cook::AssetResolver::ships_whole`]).
            if virtual_fs::is_plugin_examples_path(self.project, &self.project.join(&rel)) {
                continue;
            }
            if self.options.server && client_only::is_plugin_file(&rel) {
                continue;
            }
            let bytes = current_prefab(self.project, &rel, bytes);
            let bytes = as_shipped(&mut self.report.warnings, &rel, bytes);
            self.files.insert(rel, bytes);
        }
    }

    /// Every file of every mounted package (`plugins/<id>/...`). A binary file
    /// is read again when it is written, so a large package need not fit in
    /// memory.
    fn add_package_files(&mut self, cancelled: &dyn Fn() -> bool) -> Result<(), PackageError> {
        for rel in virtual_fs::package_files(self.project) {
            if cancelled() {
                return Err(PackageError::Cancelled);
            }
            let path = self.project.join(&rel);
            let bytes = virtual_fs::read_file(&path)
                .map_err(|error| PackageError::Cook(format!("{rel}: {error:#}")))?;
            let file = if std::str::from_utf8(&bytes).is_ok() {
                // Held, so the check for machine paths reads it.
                let bytes = current_prefab(self.project, &rel, bytes);
                ShippedFile::held(as_shipped(&mut self.report.warnings, &rel, bytes))
            } else {
                ShippedFile::on_disk(&path, &bytes)
            };
            self.package_files.insert(rel, file);
        }
        Ok(())
    }

    /// The game instance the project names, checked and as cooked content
    /// names it (its class id). A shipped game ships no trait index it could
    /// check it against, so a class that is not a Game Instance fails here.
    fn game_instance(
        &mut self,
        settings: &ProjectSettings,
        registry: &ClassRegistry,
        compiled: &[compile::CompiledClass],
    ) -> Result<Option<String>, PackageError> {
        let Some(class) = settings.game_instance_class() else {
            return Ok(None);
        };
        let problem = |why: String| {
            Err(PackageError::Project(format!(
                "game instance `{class}` (Pulsar/project.json `game_instance`) {why}"
            )))
        };
        let Some(entry) = registry
            .by_asset(self.project, class)
            .or_else(|| registry.by_id(&pulsar_class::ClassId::from(class)))
            .or_else(|| registry.by_name(class))
        else {
            return problem("is not a class of this project".into());
        };
        if !compiled
            .iter()
            .any(|c| c.entry.id == entry.id && c.module.is_some())
        {
            return problem("has no compiled script".into());
        }
        let dir = class_dir(self.project, entry);
        let index = pulsar_traits::TraitIndex::load(self.project)
            .map_err(|e| PackageError::Project(format!("the trait index: {e:#}")))?;
        let implements = index
            .implementers_of(pulsar_traits::builtin::GAME_INSTANCE_TRAIT_ID)
            .iter()
            .any(|implementer| {
                matches!(&implementer.binding,
                    Some(pulsar_traits::Binding::ScriptClass { dir: found })
                        if found.trim_matches('/').eq_ignore_ascii_case(&dir))
            });
        if !implements {
            return problem(
                "does not implement the Game Instance trait: add it in the Blueprint's Traits panel"
                    .into(),
            );
        }
        Ok(Some(entry.id.as_str().to_owned()))
    }

    /// The pipeline a game with no level runs (a menu before any level), when
    /// an enabled plugin offers one. Plugin files are in the snapshot already;
    /// selecting it records it as one the game needs.
    fn add_fallback_pipeline(&mut self) {
        use engine_backend::subsystems::render::helio_renderer::pipelines;
        let Some(id) = pipelines::fallback_pipeline() else {
            self.report.warnings.push(
                "no enabled plugin offers a pipeline for a game with no level: its widgets are \
                 not drawn until a level loads"
                    .into(),
            );
            return;
        };
        let source = self.project.join(&id);
        self.selected_pipelines.entry(id).or_insert(source);
    }

    /// The startup level (project-relative): the option, then the project's
    /// own choice; an empty one is none, an absent one the default level.
    fn startup_level(&self, settings: &ProjectSettings) -> Startup {
        let project = self.project;
        let chosen = match &self.options.startup_level {
            Some(option) => Some(option.as_str()),
            None => settings.startup_level.as_deref(),
        };
        match chosen.map(str::trim) {
            Some("") => Startup::None,
            Some(level) => Startup::Level(level.replace('\\', "/")),
            None => pulsar_content::default_level(default_map(project).as_deref(), |rel| {
                virtual_fs::is_file(&project.join(rel))
            })
            .map_or(Startup::Missing, Startup::Level),
        }
    }

    /// The project's "always include" list: its assets ship, and the levels
    /// it names are returned.
    fn add_always_included(
        &mut self,
        entries: &[String],
        extensions: &AssetExtensions,
        registry: &ClassRegistry,
    ) -> Vec<String> {
        let class_dirs: Vec<&Path> = registry.entries().iter().map(|e| e.dir.as_path()).collect();
        let resolver = &self.resolver;
        let found = always::included(self.project, entries, extensions, &class_dirs, |path| {
            resolver.ships_whole(path)
        });
        self.report.warnings.extend(found.warnings);
        for (path, entry) in found.assets {
            let file = self.project.join(&path);
            if cook::is_input_file(&file) {
                self.assets.input_refs.push(path);
            } else if let Some((id, file)) = self.resolver.resolve(&path) {
                self.name_item(
                    &id,
                    PROJECT_SETTINGS_FILE,
                    &format!("always_include {entry}"),
                );
                self.assets.insert(id, file);
            }
        }
        for (path, entry) in &found.levels {
            self.name_item(
                path,
                PROJECT_SETTINGS_FILE,
                &format!("always_include {entry}"),
            );
        }
        found.levels.into_keys().collect()
    }

    /// Record that `from` makes the level or asset `item` ship.
    fn name_item(&mut self, item: &str, from: &str, via: &str) {
        self.assets.references.add(item, from, Role::Hard, via);
    }

    /// Write why each level and asset ships.
    fn write_graph(&self) {
        let levels = self.report.levels.iter().map(String::as_str);
        let assets = self.assets.assets.keys().map(String::as_str);
        self.assets
            .references
            .write(self.project, levels.chain(assets), &self.assets.unresolved);
    }

    /// Levels: the project's level list and those it always includes, plus the
    /// startup level.
    fn cook_levels(
        &mut self,
        registry: &ClassRegistry,
        startup: &Startup,
        listed: &[String],
        always: &[String],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), PackageError> {
        // The levels the project lists (Project Settings > Game), and the
        // startup level below: only these are cooked, so only their assets ship.
        let mut levels: BTreeSet<String> = always.iter().cloned().collect();
        for level in listed {
            let Some(rel) = pulsar_content::normalize_rel(&level.replace('\\', "/")) else {
                self.report.warnings.push(format!(
                    "included level `{level}` is not a project path; not shipped"
                ));
                continue;
            };
            if virtual_fs::is_file(&self.project.join(&rel)) {
                self.name_item(&rel, PROJECT_SETTINGS_FILE, "levels");
                levels.insert(rel);
            } else {
                self.report
                    .warnings
                    .push(format!("included level `{rel}` not found; not shipped"));
            }
        }
        match startup {
            Startup::Level(startup) => {
                if !virtual_fs::is_file(&self.project.join(startup)) {
                    return Err(PackageError::Project(format!(
                        "startup level {startup} does not exist"
                    )));
                }
                // One spelling, so that a level listed too is cooked once.
                let rel = pulsar_content::normalize_rel(startup)
                    .ok_or_else(|| PackageError::Cook(format!("bad level path {startup}")))?;
                self.name_item(&rel, PROJECT_SETTINGS_FILE, "startup_level");
                levels.insert(rel);
            }
            // The project's choice: nothing to report.
            Startup::None => {}
            Startup::Missing => self
                .report
                .warnings
                .push("no startup level: the game starts with no level".into()),
        }
        // Listed levels first, then every level they (or the classes) show,
        // at any depth.
        let mut pending: VecDeque<(String, bool)> =
            levels.into_iter().map(|rel| (rel, true)).collect();
        let mut cooked = BTreeSet::new();
        loop {
            pending.extend(self.shown_levels.drain(..).map(|rel| (rel, false)));
            let Some((rel, listed)) = pending.pop_front() else {
                return Ok(());
            };
            if cooked.insert(rel.clone()) {
                let title = format!("Level: {rel}");
                unit(self.units, "package.level", title, || {
                    self.cook_level(registry, &rel, listed, cancelled)
                })?;
            }
        }
    }

    /// Keep what a level or a class places for preparation, and queue the
    /// levels it shows: the game loads them from its content.
    fn take_placed(&mut self, placed: Vec<Placed>, context: &str) {
        for component in &placed {
            if component.class_name != helio_component::SUBLEVEL_DISPLAY_CLASS_NAME {
                continue;
            }
            let level = component
                .data
                .get("level")
                .and_then(serde_json::Value::as_str);
            let Some(level) = level.map(str::trim).filter(|level| !level.is_empty()) else {
                continue;
            };
            match self.shown_level(level) {
                Some(rel) => {
                    self.name_item(&rel, context, "shown level");
                    self.shown_levels.push(rel);
                }
                None => self.report.warnings.push(format!(
                    "{context}: shown level `{level}` not found in the project; not shipped"
                )),
            }
        }
        self.placed.extend(placed);
    }

    /// Keep what the placed components place themselves (a foliage volume's
    /// plants), for preparation.
    fn take_placed_within(&mut self) {
        let mut asked = BTreeSet::new();
        let mut within = Vec::new();
        for component in &self.placed {
            if !asked.insert((&component.class_name, component.data.to_string())) {
                continue;
            }
            match asset_preparation::placed_within(self.project, component) {
                Ok(placed) => within.extend(placed),
                Err(error) => self.report.warnings.push(format!(
                    "what a placed {} places could not be read, so nothing is prepared for it: {error}",
                    component.class_name
                )),
            }
        }
        self.placed.extend(within);
    }

    /// The project-relative path of the level file a display names.
    fn shown_level(&self, level: &str) -> Option<String> {
        let path = Path::new(level);
        let relative = if path.is_absolute() {
            path.strip_prefix(self.project)
                .ok()?
                .to_string_lossy()
                .into_owned()
        } else {
            level.to_owned()
        };
        let rel = pulsar_content::normalize_rel(&relative.replace('\\', "/"))?;
        virtual_fs::is_file(&self.project.join(&rel)).then_some(rel)
    }

    /// The level `rel` as one: a game needs no file for each object of a split
    /// level. It fails when an object cannot be read, as after a merge with
    /// conflicts: the game would lack it.
    fn read_level(&mut self, path: &Path, rel: &str) -> Result<serde_json::Value, PackageError> {
        let read =
            level_files::read(path).map_err(|e| PackageError::Cook(format!("{rel}: {e:#}")))?;
        let (unreadable, others): (Vec<_>, Vec<_>) = read
            .problems
            .iter()
            .partition(|it| matches!(it, level_files::Problem::Unreadable { .. }));
        if let Some(first) = unreadable.first() {
            return Err(PackageError::Cook(format!(
                "{rel}: {} of its objects cannot be read. {first}",
                unreadable.len()
            )));
        }
        let others = others.iter().map(|problem| format!("{rel}: {problem}"));
        self.report.warnings.extend(others);
        Ok(read.level)
    }

    /// Cook one level. `listed` is false for one that ships only because it is
    /// shown: its world settings (pipeline, input mapping) do not apply.
    fn cook_level(
        &mut self,
        registry: &ClassRegistry,
        rel: &str,
        listed: bool,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), PackageError> {
        let path = self.project.join(rel);
        let value = self.read_level(&path, rel)?;
        let level_text = value.to_string();
        if let Some(pipeline) =
            selected_pipeline_for_cook(&level_text)?.filter(|_| listed && !self.options.server)
        {
            self.selected_pipelines
                .entry(pipeline.clone())
                .or_insert_with(|| self.project.join(&pipeline));
        }
        self.add_far_squares(level_text.as_bytes(), registry, rel, cancelled)?;
        drop(level_text);
        let (cooked, level_report) =
            cook::cook_level(value, registry, &self.resolver, &mut self.assets, rel);
        for class in level_report.unresolved_classes {
            self.report
                .warnings
                .push(format!("{rel}: placed class {class} is not in the project"));
        }
        let rel = pulsar_content::normalize_rel(rel)
            .ok_or_else(|| PackageError::Cook(format!("bad level path {rel}")))?;
        // The level's input mapping, as authored: the runtime passes it on
        // as written and finds it in the content, so the cook ships the file
        // it names (and the actions it and the classes name).
        if let Some(mapping) = cooked
            .pointer("/world_settings/player_input_mapping")
            .and_then(serde_json::Value::as_str)
            .filter(|_| listed)
        {
            let mapping = mapping.trim();
            if !mapping.is_empty() {
                self.input_mappings.push(mapping.to_owned());
            }
        }
        self.take_placed(level_report.placed, &rel);
        let bytes = json_bytes(&cooked);
        // The split decodes the level again, which takes many times its text.
        drop(cooked);
        // Split here, so that the game need not read all of it to start.
        match engine_backend::scene::level_streaming::cook(&bytes, registry) {
            Ok(Some(cells)) => {
                self.files.insert(format!("{rel}.cells"), cells);
            }
            Ok(None) => {}
            Err(error) => self.report.warnings.push(format!(
                "{rel}: not split for streaming, so the game does it as it loads: {error}"
            )),
        }
        self.files.insert(rel.clone(), bytes);
        self.report.levels.push(rel);
        Ok(())
    }

    /// The squares that show the far places of the level `rel`, made where they
    /// are not yet, and the list a game finds them by. `level` is the level as
    /// the project has it. Without them the game shows nothing so far away, so
    /// it is packaged all the same.
    fn add_far_squares(
        &mut self,
        level: &[u8],
        registry: &ClassRegistry,
        rel: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), PackageError> {
        if self.options.server {
            return Ok(());
        }
        let baked = squares::bake::bake_level(level, registry, self.project, cancelled);
        if cancelled() {
            return Err(PackageError::Cancelled);
        }
        let mut squares = match baked {
            Ok(Some(report)) => {
                tracing::info!(
                    target: "pack",
                    "{rel}: {} far squares made, {} unchanged",
                    report.baked,
                    report.kept
                );
                let warnings = report.warnings.iter().map(|it| format!("{rel}: {it}"));
                self.report.warnings.extend(warnings);
                report.squares
            }
            Ok(None) => return Ok(()),
            Err(error) => {
                let warnings = &mut self.report.warnings;
                warnings.push(format!("{rel}: its far squares could not be made: {error}"));
                return Ok(());
            }
        };
        for asset in squares.assets_mut() {
            let Some((id, file)) = self.resolver.resolve(asset) else {
                continue;
            };
            self.name_item(&id, rel, "far squares");
            self.assets.insert(id.clone(), file);
            *asset = id;
        }
        let list = squares::FarSquares::path(Path::new(rel));
        let list = list.to_string_lossy().replace('\\', "/");
        let bytes = serde_json::to_vec(&squares).map_err(|e| PackageError::Cook(e.to_string()))?;
        self.files.insert(list, bytes);
        Ok(())
    }

    /// The project's input assets: the mappings the cooked levels name and
    /// the actions those mappings and the classes' scripts name. They ship at
    /// their project-relative paths, as authored: the runtime scans the
    /// content for them, and a level's `player_input_mapping` names that path.
    fn add_input_assets(
        &mut self,
        compiled: &[compile::CompiledClass],
        registry_out: &mut AssetRegistry,
        asset_files: &mut Content,
    ) -> Result<(), PackageError> {
        // The action names the classes' scripts subscribe to: every
        // `input::<name>.<phase>` subscription of a compiled module.
        let mut module_actions = Vec::new();
        for class in compiled {
            let Some(module) = &class.module else {
                continue;
            };
            for subscription in &module.subscriptions {
                let pulsar_script_vm::EventRef::Name(name) = &subscription.event else {
                    continue;
                };
                let Some(action) = name.strip_prefix("input::") else {
                    continue;
                };
                let Some((name, _phase)) = action.rsplit_once('.') else {
                    continue;
                };
                module_actions.push((class.entry.name.as_str(), name.to_owned()));
            }
        }
        // Levels name mappings; components and assets may name either by id.
        let mut referenced = self.input_mappings.clone();
        referenced.extend(self.assets.input_refs.iter().cloned());
        referenced.sort_unstable();
        referenced.dedup();
        let deps =
            cook::input_dependencies(self.project, &self.resolver, &referenced, &module_actions);
        for (context, value) in &deps.unresolved {
            self.report
                .warnings
                .push(format!("{context}: input `{value}` not found; not shipped"));
        }
        for (rel, source) in &deps.files {
            let bytes = virtual_fs::read_file(source)
                .map_err(|e| PackageError::Cook(format!("input asset {rel}: {e}")))?;
            let file = ShippedFile::held(as_shipped(&mut self.report.warnings, rel, bytes));
            registry_out.insert(cook::asset_record(
                rel,
                source,
                self.project,
                file.len,
                file.hash,
            ));
            asset_files.insert(rel.clone(), file);
            self.add_ids_of(rel, &cook::canonical(source));
        }
        Ok(())
    }

    fn add_ids_of(&mut self, shipped: &str, source: &Path) {
        for (kind, id) in self.resolver.ids().ids_of(source) {
            self.shipped_ids
                .push((shipped.to_owned(), kind.to_owned(), id.to_owned()));
        }
    }

    /// Take the ids of the cooked assets for the [id table](Self::add_id_table).
    fn add_asset_ids(&mut self, cooked_assets: &CookedAssets) {
        for (content_id, asset) in &cooked_assets.assets {
            let source = &asset.source;
            if self.resolver.ids().ids_of(source).next().is_none() {
                continue;
            }
            let outputs: Vec<String> = asset
                .files
                .iter()
                .filter_map(|f| pulsar_content::normalize_rel(&f.path.to_string_lossy()))
                .collect();
            // A folder asset keeps its id on the folder its files ship in.
            let shipped = if outputs.contains(content_id) || virtual_fs::is_dir(source) {
                content_id.clone()
            } else if let [only] = outputs.as_slice() {
                only.clone()
            } else {
                self.report.warnings.push(format!(
                    "asset {content_id}: cooked into several files; the game cannot find it by id"
                ));
                continue;
            };
            self.add_ids_of(&shipped, source);
        }
    }

    /// The id table the game's file index reads: the ids of the files that
    /// ship, at the paths they ship at. Scripts may name any of them by id as
    /// the game runs, so it holds those referenced by path too.
    fn add_id_table(&mut self) {
        if !self.shipped_ids.is_empty() {
            let table = engine_fs::asset_id_manifest(
                self.shipped_ids
                    .iter()
                    .map(|(path, kind, id)| (path.as_str(), kind.as_str(), id.as_str())),
            );
            self.files
                .insert(engine_fs::ASSET_ID_MANIFEST.into(), table);
        }
    }

    /// The files the project's settings name ship as the levels' assets do.
    fn add_setting_assets(&mut self, files: &[(String, Vec<u8>)]) {
        for (context, value) in saved_settings::named_files(files) {
            match self.resolver.resolve(&value) {
                Some((id, source)) => {
                    self.assets.references.add(&id, &context, Role::Soft, "");
                    self.assets.insert(id, source);
                }
                None => self.assets.unresolved.push((context, value)),
            }
        }
    }

    fn warn_unshipped_assets(&mut self) {
        let warnings = &mut self.report.warnings;
        for (context, value) in &self.assets.unresolved {
            warnings.push(format!("{context}: asset `{value}` not found; not shipped"));
        }
        for (context, path) in &self.assets.no_asset {
            // It may ship all the same: as a level or a setting, or because a
            // level names it.
            let found = self.resolver.resolve(path);
            let is_asset = found.is_some_and(|(id, _)| self.assets.assets.contains_key(&id));
            if !is_asset && !self.files.contains_key(path) {
                warnings.push(format!(
                    "{context}: `{path}` not shipped; a script can only name assets, and files of \
                     this type are not. If the game needs it, add it to Always Include in Project \
                     Settings > Game"
                ));
            }
        }
        for (context, level) in &self.assets.script_levels {
            if !self.report.levels.contains(level) {
                warnings.push(format!(
                    "{context}: level `{level}` not shipped. If the game loads it, add it to \
                     Included Levels in Project Settings > Game"
                ));
            }
        }
        let project = cook::canonical(self.project);
        for (id, replaced) in &self.assets.replaced {
            let shown = |file: &Path| {
                let file = file.strip_prefix(&project).unwrap_or(file);
                file.to_string_lossy().replace('\\', "/")
            };
            warnings.push(format!(
                "`{}` not shipped; `{}` has its place in the package, `{id}`",
                shown(replaced),
                shown(&self.assets.assets[id])
            ));
        }
    }

    /// Project settings, cooked.
    fn add_project_settings(&mut self, settings: &mut ProjectSettings, startup: &Startup) {
        settings.profile = self.options.profile;
        // Only the cook reads it.
        settings.always_include.clear();
        settings.startup_level = match startup {
            // Explicitly none: the game must not fall back to a default level.
            Startup::None => Some(String::new()),
            Startup::Level(level) => pulsar_content::normalize_rel(level),
            Startup::Missing => None,
        };
        settings.earlier_name.clear();
        if settings.name.is_empty() {
            settings.name = project_name(self.project);
            // The packager did not read `Pulsar.toml` for the name before.
            if let Some(folder) = folder_name(self.project).filter(|f| *f != settings.name) {
                settings.earlier_name = folder;
            }
        }
        self.report.startup_level = settings.startup_level.clone().filter(|l| !l.is_empty());
        self.files.insert(
            PROJECT_SETTINGS_FILE.into(),
            settings.to_json().into_bytes(),
        );
    }

    /// The assets' cooked files, by output id, with the registry describing
    /// them.
    fn cook_assets(
        &mut self,
        mut cooked_assets: CookedAssets,
    ) -> Result<(AssetRegistry, Content), PackageError> {
        let mut registry_out = AssetRegistry::new();
        let mut asset_files = Content::new();
        for (id, source) in &self.assets.assets {
            let cooked = cooked_assets
                .assets
                .remove(id)
                .expect("the dependency walk cooks every reachable asset");
            for artifact in cooked.files {
                let path_text = artifact.path.to_string_lossy().replace('\\', "/");
                let output_id = pulsar_content::normalize_rel(&path_text).ok_or_else(|| {
                    PackageError::Cook(format!("asset {id}: invalid cooked path `{path_text}`"))
                })?;
                if !output_id.starts_with("assets/") {
                    return Err(PackageError::Cook(format!(
                        "asset {id}: cooked output `{output_id}` must be under assets/"
                    )));
                }
                if asset_files.contains_key(&output_id) {
                    return Err(PackageError::Cook(format!(
                        "asset {id}: cooked output `{output_id}` collides with another asset"
                    )));
                }
                let file = artifact
                    .file
                    .map_held(|bytes| as_shipped(&mut self.report.warnings, &output_id, bytes));
                registry_out.insert(cook::asset_record(
                    &output_id,
                    source,
                    self.project,
                    file.len,
                    file.hash,
                ));
                if let Some(problem) = artifact.problem {
                    self.problems.insert(output_id.clone(), problem);
                }
                asset_files.insert(output_id, file);
            }
        }
        Ok((registry_out, asset_files))
    }

    /// A level's render graph is a hard file dependency, just like its placed
    /// classes. Preserve its path because the runtime pipeline registry uses
    /// that same project-relative id (including plugin-folder mounts).
    fn add_selected_pipelines(
        &mut self,
        file_types: &[plugin_editor_api::FileTypeDefinition],
        registry_out: &mut AssetRegistry,
        asset_files: &mut Content,
    ) -> Result<(), PackageError> {
        let pipelines = std::mem::take(&mut self.selected_pipelines);
        for (id, source) in &pipelines {
            let artifact_bytes = self.pipeline_bytes(file_types, id, source)?;
            let artifact_bytes = as_shipped(&mut self.report.warnings, id, artifact_bytes);
            let file = ShippedFile::held(artifact_bytes);
            registry_out.insert(cook::asset_record(
                id,
                source,
                self.project,
                file.len,
                file.hash,
            ));
            asset_files.insert(id.clone(), file);
        }
        Ok(())
    }

    /// The cooked bytes of one selected render pipeline.
    fn pipeline_bytes(
        &self,
        file_types: &[plugin_editor_api::FileTypeDefinition],
        id: &str,
        source: &Path,
    ) -> Result<Vec<u8>, PackageError> {
        // Plugin-provided pipelines are already present in the snapshot above.
        // Some providers expose their generated files through that snapshot
        // without making them addressable through the project VFS path.
        if let Some(bytes) = self.files.get(id) {
            return Ok(bytes.clone());
        }
        if !virtual_fs::is_file(source) {
            return Err(PackageError::Cook(format!(
                "selected render pipeline `{id}` is unavailable to the packager; enable its provider plugin or keep the .rendergraph in the project"
            )));
        }
        let handler = cook_handler_for_path(file_types, source)
            .map_err(|e| PackageError::Cook(format!("render pipeline {id}: {e}")))?;
        let context = plugin_editor_api::CookContext {
            project_root: self.project,
            source_path: source,
            content_path: Path::new(id),
            optimization: self.options.optimization,
        };
        let cooked = handler(&context)
            .map_err(|e| PackageError::Cook(format!("render pipeline {id}: {e}")))?;
        if cooked.files.len() != 1 {
            return Err(PackageError::Cook(format!(
                "render pipeline {id}: its cook handler must emit exactly one graph file"
            )));
        }
        let artifact = cooked.files.into_iter().next().expect("one graph artifact");
        let path_text = artifact.path.to_string_lossy().replace('\\', "/");
        let output_id = pulsar_content::normalize_rel(&path_text).ok_or_else(|| {
            PackageError::Cook(format!(
                "render pipeline {id}: invalid cooked path `{path_text}`"
            ))
        })?;
        if output_id != *id {
            return Err(PackageError::Cook(format!(
                "render pipeline {id}: its cook handler changed the runtime path to `{output_id}`"
            )));
        }
        Ok(artifact.bytes)
    }

    /// Add the assets and the asset registry, then refuse any file that names
    /// a machine path.
    fn finish(
        mut self,
        registry_out: AssetRegistry,
        asset_files: Content,
    ) -> Result<Content, PackageError> {
        let prepared = helio_textures::shipped_textures::SHIPPED_TEXTURES_DIR;
        let assets = asset_files.keys().filter(|id| !id.starts_with(prepared));
        self.report.assets = assets.count();
        self.files.insert(
            ASSET_REGISTRY_FILE.into(),
            registry_out.to_json().into_bytes(),
        );
        let mut content: Content = std::mem::take(&mut self.files)
            .into_iter()
            .map(|(rel, bytes)| (rel, ShippedFile::held(bytes)))
            .collect();
        // What was cooked from a package file goes before the file itself.
        for (rel, file) in std::mem::take(&mut self.package_files) {
            content.entry(rel).or_insert(file);
        }
        content.extend(asset_files);
        if let Some(list) = package_list(self.project, &content) {
            content.insert(
                format!(
                    "{}/{}",
                    virtual_fs::PLUGINS_FOLDER,
                    virtual_fs::PACKAGE_LIST_NAME
                ),
                ShippedFile::held(list),
            );
        }

        for (rel, file) in &content {
            let problem = match file.held_bytes() {
                Some(bytes) => machine_path_in(rel, bytes, self.project),
                None => self.problems.remove(rel),
            };
            if let Some(problem) = problem {
                return Err(PackageError::AbsolutePaths(vec![problem]));
            }
        }
        Ok(content)
    }
}

/// The packages (`plugins/<id>/`) that have a file in `content`, one id a line:
/// the folders a game serves read-only, as
/// `engine_fs::virtual_fs::set_package_mounts` mounts them in the editor.
fn package_list(project: &Path, content: &Content) -> Option<Vec<u8>> {
    let list: String = virtual_fs::package_mounts(project)
        .iter()
        .filter(|package| {
            let folder = format!("{}/{}/", virtual_fs::PLUGINS_FOLDER, package.id);
            content
                .range(folder.clone()..)
                .next()
                .is_some_and(|(rel, _)| rel.starts_with(&folder))
        })
        .map(|package| format!("{}\n", package.id))
        .collect();
    (!list.is_empty()).then(|| list.into_bytes())
}

/// The cooked file `rel` as the game gets it: a render graph without its
/// editor-only nodes, anything else unchanged. A graph that cannot be read
/// ships as it is, with a warning; the game reports it if a level runs it.
fn as_shipped(warnings: &mut Vec<String>, rel: &str, bytes: Vec<u8>) -> Vec<u8> {
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    if !is_render_graph(Path::new(rel)) {
        return bytes;
    }
    match pipelines::pipeline_for_game(&bytes) {
        Ok(Some(shipped)) => shipped,
        Ok(None) => bytes,
        Err(error) => {
            warnings.push(format!("render pipeline {rel}: {error}"));
            bytes
        }
    }
}

/// Whether [`as_shipped`] may change the cooked file at `path`.
fn is_render_graph(path: &Path) -> bool {
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    path.extension()
        .is_some_and(|ext| ext == pipelines::RENDER_GRAPH_EXTENSION)
}

/// Follow each asset type's direct references until the reachable asset set is
/// exhausted. The queue and visited ids make arbitrarily deep graphs and
/// cycles safe without a recursion limit.
/// Preparation asked for ahead of the walk that waits for it, so that two jobs
/// can run at once. What is never waited for is given up.
struct Requested<K: PartialEq>(Vec<(K, asset_preparation::Ticket)>);

impl<K: PartialEq> Requested<K> {
    /// The preparation of each of `items`, if two jobs may run at once.
    fn ahead(items: impl Iterator<Item = (K, asset_preparation::Ticket)>) -> Self {
        if asset_preparation::jobs_at_once() > 1 {
            Self(items.collect())
        } else {
            Self(Vec::new())
        }
    }

    fn take(&mut self, key: &K) -> Option<asset_preparation::Ticket> {
        let at = self.0.iter().position(|(other, _)| other == key)?;
        Some(self.0.swap_remove(at).1)
    }
}

impl<K: PartialEq> Drop for Requested<K> {
    fn drop(&mut self) {
        for (_, ticket) in &self.0 {
            ticket.cancel();
        }
    }
}

/// Make what placed components need that their assets' own settings do not
/// ask for (a representation turned on for an instance, other materials).
fn prepare_placed(
    project: &Path,
    placed: &[Placed],
    cancelled: &dyn Fn() -> bool,
) -> Result<(), PackageError> {
    let mut asked = BTreeSet::new();
    let unique: Vec<&Placed> = placed
        .iter()
        .filter(|c| asked.insert((c.class_name.clone(), c.data.to_string())))
        .collect();
    if cancelled() {
        return Err(PackageError::Cancelled);
    }
    // The person building waits for all of it.
    let ask =
        |component: &Placed| asset_preparation::prepare_placed(project, component.clone()).asked();
    let mut requested = Requested::ahead(unique.iter().enumerate().map(|(i, c)| (i, ask(c))));
    for (index, component) in unique.iter().enumerate() {
        if cancelled() {
            return Err(PackageError::Cancelled);
        }
        requested
            .take(&index)
            .unwrap_or_else(|| ask(component))
            .wait_unless(cancelled)
            .ok_or(PackageError::Cancelled)?
            .map_err(|error| {
                PackageError::Cook(format!(
                    "a placed {} could not be prepared: {error}",
                    component.class_name
                ))
            })?;
    }
    Ok(())
}

fn collect_asset_dependencies(
    project: &Path,
    options: &PackageOptions,
    file_types: &[plugin_editor_api::FileTypeDefinition],
    resolver: &cook::AssetResolver,
    assets: &mut cook::AssetSet,
    cooked_assets: &mut CookedAssets,
    units: &Live<'_>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), PackageError> {
    // With two jobs allowed, the assets known now are all asked for at once;
    // those found by the walk are asked for as it reaches them.
    let known = assets
        .assets
        .values()
        .filter(|_| !options.server && !cancelled());
    let mut requested = Requested::ahead(known.map(|source| {
        (
            source.clone(),
            asset_preparation::prepare_asset(project, source).asked(),
        )
    }));
    let shipped = |needs| shipped_needs(options, resolver, needs);
    let again = CookedAgain::default();
    collect_asset_dependencies_with(resolver, assets, |id, source| {
        if cancelled() {
            return Err(PackageError::Cancelled);
        }
        let cook = AssetCook {
            handler: cook_handler_for_path(file_types, source)
                .map_err(|error| PackageError::Cook(format!("asset {id}: {error}")))?,
            project: project.to_path_buf(),
            source: source.to_path_buf(),
            id: id.to_owned(),
            optimization: options.optimization,
            again: again.clone(),
        };
        // What has to be made from this asset ships with it, and a game makes
        // nothing. The editor prepares assets as it uses them; this makes what
        // it never did, before the cook gathers the files. All of it is ways
        // to draw the asset, which a server does not.
        if !options.server {
            requested
                .take(&source.to_path_buf())
                .unwrap_or_else(|| asset_preparation::prepare_asset(project, source).asked())
                .wait_unless(cancelled)
                .ok_or(PackageError::Cancelled)?
                .map_err(|error| {
                    PackageError::Cook(format!("asset {id} could not be prepared: {error}"))
                })?;
        }
        // Only a file that ships as it is has no other input than itself. Its
        // time is taken after the preparation, which may write into it.
        let reads_bytes = is_render_graph(source) || resolver.has_path_reader(source);
        let time = (cook.is_copy() && !reads_bytes)
            .then(|| cooked_assets.hashes.as_ref().and(FileTime::of(source)))
            .flatten();
        if let (Some(hashes), Some(time)) = (&mut cooked_assets.hashes, time) {
            if let Some(file) = hashes.unchanged(source, time) {
                let asset = CookedAsset {
                    source: source.to_path_buf(),
                    files: vec![CookedFile {
                        path: id.into(),
                        file,
                        problem: None,
                    }],
                };
                cooked_assets.assets.insert(id.to_owned(), asset);
                cooked_assets.unread += 1;
                return Ok(shipped(id_dependencies(resolver, source, &[])));
            }
        }
        // The preparation above is waited for outside the job: it has jobs
        // of its own, which need the lanes.
        let output = unit(units, "cook.asset", format!("Asset: {id}"), || cook.run())?;
        if output.files.is_empty() {
            return Err(PackageError::Cook(format!(
                "asset {id}: its registered cook handler emitted no files"
            )));
        }
        let mut dependencies = output.dependencies;
        dependencies.extend(path_dependencies(&cook, resolver, &output.files));
        dependencies.extend(id_dependencies(resolver, source, &output.files));
        for file in &output.files {
            dependencies.extend(resolver.path_needs(source, &file.bytes));
        }
        let mut files = Vec::with_capacity(output.files.len());
        for artifact in output.files {
            let binary = time.is_some() && std::str::from_utf8(&artifact.bytes).is_err();
            let cooked = CookedFile::new(&cook, artifact, project);
            if let (Some(hashes), Some(time)) = (&mut cooked_assets.hashes, time) {
                hashes.remember(source, time, binary, &cooked.file);
            }
            files.push(cooked);
        }
        let asset = CookedAsset {
            source: source.to_path_buf(),
            files,
        };
        cooked_assets.assets.insert(id.to_owned(), asset);
        Ok(shipped(dependencies))
    })
}

/// `needs` without what only draws, for a server: its walk never reaches that.
fn shipped_needs(
    options: &PackageOptions,
    resolver: &cook::AssetResolver,
    mut needs: Vec<String>,
) -> Vec<String> {
    if options.server {
        needs.retain(|named| {
            let found = resolver.resolve(named).map(|(id, _)| id);
            !client_only::is_asset(found.as_ref().unwrap_or(named))
        });
    }
    needs
}

/// The files that the JSON of a copied asset names by path, when nothing that
/// knows the format says what it names.
fn path_dependencies(
    cook: &AssetCook,
    resolver: &cook::AssetResolver,
    files: &[plugin_editor_api::file_types::CookedFile],
) -> BTreeSet<String> {
    let source = cook.source.as_path();
    if !cook.is_copy()
        || resolver.has_path_reader(source)
        || resolver.ids().references_of(source).is_some()
    {
        return BTreeSet::new();
    }
    files
        .iter()
        .filter_map(|file| json_of(&file.bytes))
        .flat_map(|json| resolver.paths_named(source, &json))
        .collect()
}

/// The assets one asset needs, but for paths in its JSON: what its readers list
/// (a binary file's references, and paths named beside an id), and every string of its cooked
/// JSON that is some asset's id, but for those its reader marks editor-only.
fn id_dependencies(
    resolver: &cook::AssetResolver,
    source: &Path,
    files: &[plugin_editor_api::file_types::CookedFile],
) -> Vec<String> {
    let references = resolver.ids().references_of(source);
    let mut found: BTreeSet<String> = resolver.listed(source).into_iter().collect();
    for file in files {
        if let Some(value) = json_of(&file.bytes) {
            collect_ids(&value, resolver, &mut found);
        }
    }
    if let Some(references) = references {
        found.retain(|id| {
            !references
                .editor_only
                .contains(&crate::asset_ids::normalize(id))
        });
        found.extend(references.needs.iter().filter_map(|ways| {
            ways.iter()
                .find(|way| resolver.resolve(way).is_some())
                .or_else(|| ways.first())
                .cloned()
        }));
    }
    found.into_iter().collect()
}

/// The JSON object or list that `bytes` hold.
fn json_of(bytes: &[u8]) -> Option<serde_json::Value> {
    let start = bytes.iter().find(|b| !b.is_ascii_whitespace())?;
    matches!(start, b'{' | b'[')
        .then(|| serde_json::from_slice(bytes).ok())
        .flatten()
}

fn collect_ids(
    value: &serde_json::Value,
    resolver: &cook::AssetResolver,
    found: &mut BTreeSet<String>,
) {
    match value {
        serde_json::Value::String(text) if resolver.ids().is_id(text) => {
            found.insert(text.clone());
        }
        serde_json::Value::Array(items) => {
            items.iter().for_each(|v| collect_ids(v, resolver, found))
        }
        serde_json::Value::Object(map) => {
            map.values().for_each(|v| collect_ids(v, resolver, found))
        }
        _ => {}
    }
}

fn collect_asset_dependencies_with(
    resolver: &cook::AssetResolver,
    assets: &mut cook::AssetSet,
    mut direct_dependencies: impl FnMut(&str, &Path) -> Result<Vec<String>, PackageError>,
) -> Result<(), PackageError> {
    let mut pending: VecDeque<String> = assets.assets.keys().cloned().collect();
    let mut visited = BTreeSet::new();

    while let Some(id) = pending.pop_front() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let Some(source) = assets.assets.get(&id).cloned() else {
            continue;
        };
        let dependencies = direct_dependencies(&id, &source)?;

        for dependency in dependencies {
            match resolver.resolve(&dependency) {
                Some((_, dependency_source)) if cook::is_input_file(&dependency_source) => {
                    assets.input_refs.push(dependency);
                }
                Some((dependency_id, dependency_source)) => {
                    assets.references.add(&dependency_id, &id, Role::Hard, "");
                    match assets.assets.get(&dependency_id) {
                        Some(taken) if *taken != dependency_source => {
                            assets.replaced.insert(dependency_id, dependency_source);
                        }
                        Some(_) => {}
                        None => {
                            assets
                                .assets
                                .insert(dependency_id.clone(), dependency_source);
                            pending.push_back(dependency_id);
                        }
                    }
                }
                None => assets.unresolved.push((format!("asset {id}"), dependency)),
            }
        }
    }
    Ok(())
}

/// The selected graph is stored in the level as a path, not as one of the
/// generic asset-path properties. Resolve plugin aliases and old pipeline
/// ids using the same migration path as the runtime.
fn selected_pipeline_for_cook(level_json: &str) -> Result<Option<String>, PackageError> {
    let level: serde_json::Value = serde_json::from_str(level_json)
        .map_err(|error| PackageError::Cook(format!("invalid level JSON: {error}")))?;
    let selected = level
        .get("world_settings")
        .and_then(|settings| settings.get("render_pipeline"))
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.trim().is_empty());
    // A missing/null setting is not a direct file reference. Legacy implicit
    // defaults remain supplied by the enabled plugin snapshot.
    let Some(_) = selected else {
        return Ok(None);
    };
    drop(level);
    let pipeline =
        engine_backend::subsystems::render::helio_renderer::pipelines::render_pipeline_of_level(
            level_json,
        )
        .ok_or_else(|| {
            PackageError::Cook("could not read the level's selected render pipeline".into())
        })?;
    let pipeline = virtual_fs::canonical_mount_path(&pipeline);
    let pipeline = pulsar_content::normalize_rel(&pipeline).ok_or_else(|| {
        PackageError::Cook(format!(
            "selected render pipeline has an invalid path `{pipeline}`"
        ))
    })?;
    if Path::new(&pipeline)
        .extension()
        .and_then(|ext| ext.to_str())
        != Some("rendergraph")
    {
        return Err(PackageError::Cook(format!(
            "selected render pipeline `{pipeline}` does not resolve to a .rendergraph asset"
        )));
    }
    Ok(Some(pipeline))
}

/// Resolve the most specific registered file type suffix. Compound types
/// such as `trait.json` take precedence over a generic `json` type.
fn cook_handler_for_path(
    file_types: &[plugin_editor_api::FileTypeDefinition],
    path: &Path,
) -> Result<plugin_editor_api::file_types::CookCallback, String> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(plugin_editor_api::file_types::copy_file_for_cook);
    };
    let mut candidates: Vec<_> = file_types
        .iter()
        .filter(|definition| {
            let Some(suffix_start) = name.len().checked_sub(definition.extension.len()) else {
                return false;
            };
            name.get(suffix_start..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(&definition.extension))
                && name
                    .get(..suffix_start)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        .collect();
    candidates.sort_by_key(|definition| std::cmp::Reverse(definition.extension.len()));
    let Some(selected) = candidates.first() else {
        return Ok(plugin_editor_api::file_types::copy_file_for_cook);
    };
    let tied: Vec<_> = candidates
        .iter()
        .take_while(|candidate| candidate.extension.len() == selected.extension.len())
        .collect();
    if tied
        .iter()
        .any(|candidate| !std::ptr::fn_addr_eq(candidate.cook, selected.cook))
    {
        return Err(format!(
            "multiple enabled file types register different cook handlers for .{}",
            selected.extension
        ));
    }
    Ok(selected.cook)
}

/// A machine-specific path in a shipped text file: the project's own
/// location, `CARGO_MANIFEST_DIR`, or any JSON string that is an absolute
/// path. Binary files are skipped.
pub fn machine_path_in(rel: &str, bytes: &[u8], project: &Path) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains("CARGO_MANIFEST_DIR") {
        return Some(format!("{rel}: mentions CARGO_MANIFEST_DIR"));
    }
    let project_text = project.display().to_string();
    if !project_text.is_empty() && text.contains(&project_text) {
        return Some(format!("{rel}: contains the project path {project_text}"));
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    fn find(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::String(s) if cook::is_absolute_path(s) && s.len() > 1 => {
                Some(s.clone())
            }
            serde_json::Value::Array(items) => items.iter().find_map(find),
            serde_json::Value::Object(map) => map.values().find_map(find),
            _ => None,
        }
    }
    find(&value).map(|path| format!("{rel}: absolute path `{path}`"))
}

/// The editor's `project.default_map` setting (`.pulsar/project/*.toml`).
fn default_map(project: &Path) -> Option<String> {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let settings = engine_state::settings::ProjectSettings::new(project)?;
    settings.load_all();
    let map = settings
        .get("project", "default_map")?
        .as_str()
        .ok()?
        .to_owned();
    (!map.is_empty() && virtual_fs::is_file(&project.join(&map))).then_some(map)
}

/// What the game is called when its project settings do not say: the name its
/// executable has, which also names the folder of the player's saves.
fn project_name(project: &Path) -> String {
    pulsar_project::descriptor::ProjectDescriptor::read(project)
        .ok()
        .and_then(|descriptor| descriptor.name)
        .or_else(|| folder_name(project))
        .unwrap_or_else(|| "Pulsar Game".into())
}

fn folder_name(project: &Path) -> Option<String> {
    Some(project.file_name()?.to_string_lossy().into_owned())
}

#[cfg(test)]
mod name_tests {
    /// Two games made in folders of one name must not share their saves.
    #[test]
    fn a_game_has_the_name_its_project_file_gives_it() {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("project");
        std::fs::create_dir(&project).unwrap();
        assert_eq!(super::project_name(&project), "project");
        std::fs::write(project.join("Pulsar.toml"), "[plugins]\n").unwrap();
        assert_eq!(super::project_name(&project), "project");
        std::fs::write(
            project.join("Pulsar.toml"),
            "[project]\nname = \"Star Fall\"\n",
        )
        .unwrap();
        assert_eq!(super::project_name(&project), "Star Fall");
    }
}
#[cfg(test)]
mod record_tests;
/// `bytes` of the file `rel`, or for a class's prefab saved in an older form,
/// that prefab as this engine saves it. A packaged game cannot write its files,
/// so it would migrate an old one again at every load, with new ids for the
/// slots that had none. A prefab that cannot be read ships as it is.
fn current_prefab(project: &Path, rel: &str, bytes: Vec<u8>) -> Vec<u8> {
    let path = project.join(rel);
    if path
        .file_name()
        .is_none_or(|name| name != pulsar_class::PREFAB_FILE)
    {
        return bytes;
    }
    match path.parent().map(pulsar_class::PrefabAsset::read_migrated) {
        Some(Ok(load)) if load.needs_repair() => match serde_json::to_value(&load.prefab) {
            Ok(value) => json_bytes(&value),
            Err(_) => bytes,
        },
        _ => bytes,
    }
}

#[cfg(test)]
mod asset_dependency_tests {
    use super::*;

    pub(super) static PROCESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn test_cook<'a>(
        project: &'a Path,
        options: &'a PackageOptions,
        report: &'a mut PackageReport,
    ) -> Cook<'a> {
        Cook {
            project,
            options,
            report,
            resolver: cook::AssetResolver::new(project, None),
            assets: cook::AssetSet::default(),
            files: BTreeMap::new(),
            package_files: Content::new(),
            problems: BTreeMap::new(),
            selected_pipelines: BTreeMap::new(),
            input_mappings: Vec::new(),
            placed: Vec::new(),
            shown_levels: Vec::new(),
            shipped_ids: Vec::new(),
            units: Box::leak(Box::new(crate::units::open())),
        }
    }

    #[test]
    fn a_mounted_packages_files_ship_with_the_list_a_game_serves() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        std::fs::write(package.path().join("noise.bin"), [0xff, 0, 0xfe]).unwrap();
        std::fs::write(package.path().join("note.txt"), "plain").unwrap();
        engine_fs::virtual_fs::set_package_mounts(
            project.path(),
            &[engine_fs::virtual_fs::PackageMount {
                id: "acme.kit".into(),
                dir: package.path().to_path_buf(),
                writable: false,
            }],
        )
        .unwrap();

        let options = PackageOptions::new(project.path(), project.path().join("out"));
        let mut report = PackageReport::default();
        let mut cook = test_cook(project.path(), &options, &mut report);
        cook.add_package_files(&|| false).unwrap();

        assert_eq!(
            package_list(project.path(), &cook.package_files).as_deref(),
            Some(&b"acme.kit\n"[..])
        );
        assert!(package_list(project.path(), &Content::new()).is_none());
        let noise = &cook.package_files["plugins/acme.kit/noise.bin"];
        assert!(noise.held_bytes().is_none(), "a binary file is not held");
        assert_eq!(*noise.load().unwrap(), [0xff, 0, 0xfe]);
        assert_eq!(
            cook.package_files["plugins/acme.kit/note.txt"].held_bytes(),
            Some(&b"plain"[..])
        );
        engine_fs::virtual_fs::unmount_project(project.path());
    }

    #[test]
    fn a_package_knows_the_name_that_earlier_ones_had() {
        let work = tempfile::tempdir().unwrap();
        let project = work.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let earlier = |name: &str| {
            let options = PackageOptions::new(&project, work.path().join("out"));
            let mut report = PackageReport::default();
            let mut settings = ProjectSettings {
                name: name.into(),
                ..ProjectSettings::default()
            };
            test_cook(&project, &options, &mut report)
                .add_project_settings(&mut settings, &Startup::None);
            settings.earlier_name
        };
        assert_eq!(earlier(""), "", "it still has the folder's name");
        let toml = "[project]\nname = \"Star Fall\"\n";
        std::fs::write(project.join("Pulsar.toml"), toml).unwrap();
        assert_eq!(earlier(""), "project");
        assert_eq!(earlier("Star Fall 2"), "", "it always had this name");
    }

    #[test]
    fn the_trait_index_ships_when_the_project_has_one() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        // A project without an index ships none (the game falls back).
        assert!(trait_index_file(project.path()).is_none());

        let rel = pulsar_traits::TraitIndex::RELATIVE_PATH;
        let path = project.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stored = br#"{"schema_version": 3, "traits": [], "implementers": []}"#;
        std::fs::write(&path, stored).unwrap();
        let (shipped_rel, bytes) = trait_index_file(project.path()).unwrap();
        assert_eq!(shipped_rel, ".pulsar/trait_index.json");
        let index: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(index["schema_version"], 3);
    }

    #[cfg(feature = "link-plugins")]
    #[test]
    fn a_script_names_assets_and_no_levels_or_written_text() {
        let mut types = plugin_manager::builtin::linked_file_type_definitions();
        // The level kinds come from the editor, which this crate does not link.
        let mut level = types[0].clone();
        level.extension = "testworld".into();
        level.categories = vec![plugin_editor_api::LEVELS_CATEGORY.into()];
        types.push(level);

        let extensions = AssetExtensions::of(&types);
        for asset in ["sound", "music", "widget", "db"] {
            assert!(extensions.named.contains(asset), "{asset}");
        }
        for text in ["rs", "ts", "js", "py", "lua", "toml", "md"] {
            assert!(!extensions.named.contains(text), "{text}");
        }
        assert!(!extensions.files.contains("testworld"));
        assert!(!extensions.named.contains("testworld"));
        for level in ["a.testworld", "a.level", "a.level.json"] {
            assert!(extensions.is_level(level), "{level}");
        }
        assert!(!extensions.is_level("a.json"));
    }

    #[test]
    fn a_build_says_which_named_files_it_leaves_out() {
        let project = tempfile::tempdir().unwrap();
        let options = PackageOptions::new(project.path(), project.path().join("out"));
        let mut report = PackageReport::default();
        let mut cook = test_cook(project.path(), &options, &mut report);
        let root = cook::canonical(project.path());
        // A level in a file that does not say so ships as one.
        cook.files.insert("scenes/b.json".into(), Vec::new());
        for path in ["scenes/b.json", "data/c.json"] {
            cook.assets.no_asset.push(("Radio".into(), path.into()));
        }
        for path in ["audio/bell.wav", "assets/audio/bell.wav"] {
            let id = "assets/audio/bell.wav".to_owned();
            cook.assets.insert(id, root.join(path));
        }
        cook.warn_unshipped_assets();

        let [no_asset, replaced] = report.warnings.as_slice() else {
            panic!("{:?}", report.warnings);
        };
        assert!(no_asset.contains("`data/c.json`"), "{no_asset}");
        assert!(replaced.starts_with("`audio/bell.wav`"), "{replaced}");
    }

    const GADGET: &str = "0d6b1c52-7a1f-4a43-9a0e-3f1f6f0f2a11";
    const WIDGET: &str = "5f0c2a44-91c7-4a8e-9a53-2f4d6b1e8c10";
    const BUNDLE: &str = "9c3e7b21-2d4a-4f0b-8e6c-1a5d7f9b3c42";

    fn read_gadget(bytes: &[u8]) -> Result<pulsar_content::FileAssetId, String> {
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        Ok(pulsar_content::FileAssetId {
            id: text("id"),
            references: vec![vec![text("needs")]],
            editor_only: vec![text("preview")],
        })
    }

    /// #2458: a level links assets by id. The cook finds the file carrying
    /// it (in the file itself, or in the project's id table), ships it and
    /// what it names, and leaves the id in the level.
    #[test]
    fn assets_linked_by_id_ship_with_what_they_name() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        // Its own id, read by a plugin's reader; it names a bundle, and
        // another asset only an editor looks at.
        const PREVIEW: &str = "1e8a4d70-6b25-4c19-8f3d-0a7c2e9b5d64";
        write(
            "things/a.gadget",
            &format!(r#"{{"id":"{GADGET}","needs":"{BUNDLE}","preview":"{PREVIEW}"}}"#),
        );
        write("things/d.widget", "p");
        const NOTE: &str = "2b9f5e81-4c36-4d7a-a1b8-6e0d3c5f7a29";
        write("things/e.note", &format!(r#"{{"id":"{NOTE}"}}"#));
        // No reader: ids from the project's table, and its JSON names one.
        write("things/b.bundle", &format!(r#"{{"parts":["{WIDGET}"]}}"#));
        write("things/c.widget", "w");
        write(
            engine_fs::ASSET_ID_MANIFEST,
            std::str::from_utf8(&engine_fs::asset_id_manifest([
                ("things/b.bundle", "bundle", BUNDLE),
                ("things/c.widget", "widget", WIDGET),
                ("things/d.widget", "widget", PREVIEW),
            ]))
            .unwrap(),
        );
        let reader = pulsar_content::AssetIdReader {
            origin: pulsar_plugins::engine_origin!(),
            kind: "gadget",
            extension: "gadget",
            read: read_gadget,
        };
        let mut warnings = Vec::new();
        let ids = IdTable::collect(
            root,
            &[&reader],
            &BTreeSet::from(["note".to_owned()]),
            &BTreeSet::new(),
            &mut warnings,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let resolver = cook::AssetResolver::new(root, None).with_ids(ids);

        let mut assets = cook::AssetSet::default();
        let mut level = serde_json::json!({ "thing": GADGET, "note": NOTE });
        cook::rewrite_assets(&mut level, &resolver, &mut assets, "main.level");
        assert_eq!(level["thing"], GADGET, "the link stays an id");

        collect_asset_dependencies_with(&resolver, &mut assets, |id, source| {
            let output = plugin_editor_api::file_types::CookOutput::single(
                plugin_editor_api::file_types::CookedFile {
                    path: id.into(),
                    bytes: std::fs::read(source).unwrap(),
                },
            );
            Ok(id_dependencies(&resolver, source, &output.files))
        })
        .unwrap();
        let shipped: Vec<&str> = assets.assets.keys().map(String::as_str).collect();
        assert_eq!(
            shipped,
            [
                "assets/things/a.gadget",
                "assets/things/b.bundle",
                "assets/things/c.widget",
                "assets/things/e.note"
            ]
        );
        assert!(assets.unresolved.is_empty(), "{:?}", assets.unresolved);
    }

    #[test]
    fn saved_project_settings_ship_and_nothing_else_of_dot_pulsar() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        assert!(saved_settings::files(project.path()).unwrap().is_empty());

        let write = |rel: &str, text: &str| {
            let path = project.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(".pulsar/project/voxels.toml", "sky_rays = 8");
        write(".pulsar/project/group/nested.toml", "x = 1");
        write(".pulsar/project/notes.txt", "no");
        write(".pulsar/content.key", "secret");
        write(".pulsar/plugin/rust.toml", "path = 'a'");

        let files = saved_settings::files(project.path()).unwrap();
        let names: Vec<&str> = files.iter().map(|(rel, _)| rel.as_str()).collect();
        assert_eq!(
            names,
            [
                ".pulsar/project/group/nested.toml",
                ".pulsar/project/voxels.toml",
            ]
        );
        assert_eq!(files[1].1, b"sky_rays = 8");
    }

    #[test]
    fn levels_shown_by_a_packaged_level_ship_with_their_components() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        let levels = project.path().join("levels");
        std::fs::create_dir_all(&levels).unwrap();
        let shows = |level: &str| {
            serde_json::json!({ "objects": [{ "id": "o", "component_instances": [
                { "class_name": "SubLevelDisplayComponent",
                  "data": { "enabled": true, "level": level } },
            ] }] })
            .to_string()
        };
        std::fs::write(levels.join("main.level"), shows("levels/room.level")).unwrap();
        // Shows the level that shows it, and one that is not there.
        std::fs::write(levels.join("room.level"), shows("./levels/closet.level")).unwrap();
        std::fs::write(levels.join("closet.level"), shows("levels/room.level")).unwrap();
        std::fs::write(levels.join("lost.level"), shows("levels/gone.level")).unwrap();

        let options = PackageOptions::new(project.path(), project.path().join("out"));
        let mut report = PackageReport::default();
        let mut cook = test_cook(project.path(), &options, &mut report);
        let listed = [
            "levels/main.level".to_owned(),
            "levels/lost.level".to_owned(),
        ];
        cook.cook_levels(
            &ClassRegistry::scan(project.path()),
            &Startup::None,
            &listed,
            &[],
            &|| false,
        )
        .unwrap();
        assert_eq!(cook.placed.len(), 4);
        assert_eq!(
            cook.files.keys().collect::<Vec<_>>(),
            [
                "levels/closet.level",
                "levels/lost.level",
                "levels/main.level",
                "levels/room.level"
            ]
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("levels/gone.level")),
            "{:?}",
            report.warnings
        );
    }

    /// A merge left a conflict in the file of an object. The game would lack
    /// it, so there is no game.
    #[test]
    fn a_level_with_an_unreadable_object_is_not_packaged() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("town.level");
        let level = serde_json::json!({ "objects": [{ "id": "lamp", "name": "Lamp" }] });
        std::fs::write(&path, level.to_string()).unwrap();
        level_files::split_into_regions(&path, "town.level", |_| Default::default()).unwrap();
        let folder = level_files::objects_folder(&path);
        let part = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap();
        let mut files = std::fs::read_dir(part.path()).unwrap();
        let lamp = files.next().unwrap().unwrap().path();

        let options = PackageOptions::new(project.path(), project.path().join("out"));
        let mut report = PackageReport::default();
        let mut cook = Cook {
            project: project.path(),
            options: &options,
            report: &mut report,
            resolver: cook::AssetResolver::new(project.path(), None),
            assets: cook::AssetSet::default(),
            files: BTreeMap::new(),
            package_files: Content::new(),
            problems: BTreeMap::new(),
            selected_pipelines: BTreeMap::new(),
            input_mappings: Vec::new(),
            placed: Vec::new(),
            shown_levels: Vec::new(),
            shipped_ids: Vec::new(),
            units: &crate::units::open(),
        };
        // One more file of an object does not keep any out of the game.
        std::fs::copy(&lamp, part.path().join("copy.object")).unwrap();
        let read = cook.read_level(&path, "town.level").unwrap();
        assert_eq!(read["objects"][0]["name"], "Lamp");
        let warned = &cook.report.warnings;
        assert!(
            warned.iter().any(|it| it.contains("copy.object")),
            "{warned:?}"
        );

        std::fs::write(&lamp, "<<<<<<< mine").unwrap();
        let error = cook.read_level(&path, "town.level").unwrap_err();
        let lamp = lamp.file_name().unwrap().to_string_lossy().into_owned();
        assert!(error.to_string().contains(&lamp), "{error}");
    }

    #[test]
    fn a_cancelled_cook_stops_at_the_next_asset() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("assets")).unwrap();
        std::fs::write(project.path().join("assets/a.dep"), "a").unwrap();
        let resolver = cook::AssetResolver::new(project.path(), None);
        let (id, source) = resolver.resolve("assets/a.dep").unwrap();
        let options = PackageOptions::new(project.path(), project.path().join("out"));
        let cook = |cancelled: bool| {
            let mut assets = cook::AssetSet::default();
            assets.assets.insert(id.clone(), source.clone());
            let mut cooked = CookedAssets::default();
            let result = collect_asset_dependencies(
                project.path(),
                &options,
                &[],
                &resolver,
                &mut assets,
                &mut cooked,
                &crate::units::open(),
                &|| cancelled,
            );
            (result, cooked.assets.len())
        };

        let (result, cooked) = cook(true);
        assert!(matches!(result, Err(PackageError::Cancelled)));
        assert_eq!(cooked, 0);
        let (result, cooked) = cook(false);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(cooked, 1);
    }

    #[test]
    fn dependency_walk_is_unbounded_iterative_and_cycle_safe() {
        let _lock = PROCESS_LOCK.lock().unwrap();
        engine_fs::virtual_fs::reset_to_local();
        engine_fs::virtual_fs::serve_packaged_folders(None);
        let project = tempfile::tempdir().unwrap();
        let assets_dir = project.path().join("assets");
        std::fs::create_dir_all(&assets_dir).unwrap();

        const DEPTH: usize = 1_100;
        for index in 0..DEPTH {
            let next = if index + 1 == DEPTH { 0 } else { index + 1 };
            std::fs::write(
                assets_dir.join(format!("{index:04}.dep")),
                format!("assets/{next:04}.dep\n"),
            )
            .unwrap();
        }

        let resolver = cook::AssetResolver::new(project.path(), None);
        let (root_id, root_source) = resolver.resolve("assets/0000.dep").unwrap();
        let mut assets = cook::AssetSet::default();
        assets.assets.insert(root_id, root_source);

        collect_asset_dependencies_with(&resolver, &mut assets, |_, source| {
            engine_fs::virtual_fs::read_to_string(source)
                .map(|text| text.lines().map(str::to_owned).collect())
                .map_err(|error| PackageError::Cook(error.to_string()))
        })
        .unwrap();

        assert_eq!(assets.assets.len(), DEPTH);
        assert!(assets.unresolved.is_empty());
    }

    #[test]
    fn an_old_prefab_of_a_package_ships_in_the_current_form() {
        let project = tempfile::tempdir().unwrap();
        let class = project.path().join("Door.class");
        std::fs::create_dir_all(&class).unwrap();
        let old = br#"{"prefab_version":1,"name":"Door","components":[{"class_name":"Nothing","enabled":true,"data":{}}]}"#;
        std::fs::write(class.join("prefab.json"), old).unwrap();

        let shipped = current_prefab(project.path(), "Door.class/prefab.json", old.to_vec());
        let shipped: serde_json::Value = serde_json::from_slice(&shipped).unwrap();
        assert!(shipped["components"][0]["slot_id"].is_string());
        // Anything else is left alone.
        let other = current_prefab(project.path(), "Door.class/class.json", old.to_vec());
        assert_eq!(other, old);
    }
}
