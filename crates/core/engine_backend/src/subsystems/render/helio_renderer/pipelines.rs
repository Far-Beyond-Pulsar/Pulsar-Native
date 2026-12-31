//! The render pipelines the engine can run.
//!
//! A pipeline is a `.rendergraph` asset in the project, a plugin's folder
//! included: the shipped ones are the `pulsar.default_pipelines` plugin's files
//! (`plugins/Default Pipelines/default/Deferred.rendergraph`, ...). One
//! process-wide [`RenderPipelineRegistry`] holds every asset compiled into a
//! pipeline, by its project-relative path ([`refresh_project_pipelines`]), and
//! the editors' private preview pipelines. The engine registers the open
//! project's assets itself, before a renderer first asks for one, and again on
//! every `.rendergraph` change ([`pipeline_state`]). A level names the
//! pipeline it runs (World Settings' asset picker stores the path); the
//! viewport renderer and the game both resolve it here, so a pipeline authored
//! once runs in both. Every one builds over Helio's default features and the
//! ones plugins add ([`super::render_features`]).
//!
//! Pipelines are not implicit: there is no default. A level that names none,
//! or one that is not registered or does not compile, runs no pipeline, and
//! [`pipeline_state`] says why ([`PipelineState::reason`]). Ids of pipelines
//! that were renamed (Helio's old built-in ids) are rewritten when a level
//! loads by the [`PipelineIdMigration`]s of the plugins that replaced them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use helio::{IntoGraph, PipelineFactory, PipelineInfo, RenderPipelineRegistry};

use super::pipeline_coverage::{coverage, Coverage};
pub use super::pipeline_coverage::{left_out_of, through_gbuffer_of};

/// Project-relative suffix of a render-graph asset.
pub const RENDER_GRAPH_EXTENSION: &str = "rendergraph";

fn registry() -> &'static RwLock<RenderPipelineRegistry> {
    // Static, not `EngineContext`: read by the standalone game and headless tools,
    // where no context is set.
    static REGISTRY: OnceLock<RwLock<RenderPipelineRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Every offered pipeline (the project's render graphs, a plugin's folder
/// included), by id.
pub fn list_pipelines() -> Vec<PipelineInfo> {
    ensure_project_pipelines();
    registry()
        .read()
        .map(|r| r.list())
        .unwrap_or_default()
        .into_iter()
        // A preview's pipeline is the editor's own, not a choice for a level.
        .filter(|info| !info.id.starts_with(PREVIEW_PREFIX))
        .collect()
}

/// Id prefix of pipelines made for a render graph editor's preview.
const PREVIEW_PREFIX: &str = "preview:";

/// Registers `asset` as a pipeline for a preview viewport and returns its id,
/// for [`crate::subsystems::render::HelioEditorMailbox::set_render_pipeline`].
/// Each call makes a new id (so the renderer rebuilds), and `replacing` retires
/// the previous one. Previews are not listed with [`list_pipelines`].
pub fn register_preview_pipeline(
    asset: helio_graph_asset::GraphAsset,
    replacing: Option<&str>,
) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = format!(
        "{PREVIEW_PREFIX}{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let asset = Arc::new(asset);
    let nodes = Arc::new(graph_node_registry());
    let factory: PipelineFactory = Arc::new(move || {
        Box::new(helio_graph_asset::GraphAssetPipeline::new(
            Arc::clone(&asset),
            Arc::clone(&nodes),
        )) as Box<dyn IntoGraph>
    });
    if let Ok(mut registry) = registry().write() {
        if let Some(old) = replacing {
            registry.remove(old);
        }
        registry.register(
            PipelineInfo {
                id: id.clone(),
                label: "Preview".to_string(),
                description: String::new(),
            },
            factory,
        );
    }
    id
}

/// What the engine runs for a requested pipeline id. The request is all there
/// is: nothing is chosen for a level that names none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineState {
    /// A registered pipeline. `revision` changes each time its asset is
    /// registered again (a saved `.rendergraph`), so a renderer built from an
    /// older one rebuilds.
    Assigned { id: String, revision: u64 },
    /// The host has not said yet what the level names: it is still opening it.
    /// Nothing runs, and nothing is wrong.
    Awaited,
    /// The level names no pipeline.
    Unassigned,
    /// The level names a pipeline nobody registered.
    NotFound(String),
    /// The level names a render graph that does not compile.
    Invalid { id: String, reason: String },
}

impl PipelineState {
    /// Why no pipeline runs, for the error screen and the logs; `None` when one
    /// does, or when the host has yet to say which.
    pub fn reason(&self) -> Option<String> {
        match self {
            Self::Assigned { .. } | Self::Awaited => None,
            Self::Unassigned => Some("No render pipeline assigned".to_string()),
            Self::NotFound(id) => Some(format!("Render pipeline `{id}` was not found")),
            Self::Invalid { id, reason } => {
                Some(format!("Render pipeline `{id}` is invalid: {reason}"))
            }
        }
    }

    /// What Helio's status screen shows for a pipeline that is named but not
    /// there, or not valid; `None` when one is assigned or none is named yet (the
    /// renderer's own "no pipeline" screen).
    pub fn failure(&self) -> Option<(String, helio::PipelineFailure)> {
        match self {
            Self::NotFound(id) => Some((
                id.clone(),
                helio::PipelineFailure::new(format!("Render pipeline `{id}` was not found"))
                    .with_errors([
                        "The level names a pipeline no provider offers and no project render graph has."
                            .to_string(),
                    ]),
            )),
            Self::Invalid { id, reason } => Some((
                id.clone(),
                helio::PipelineFailure::new(format!("Render pipeline `{id}` is invalid"))
                    .with_errors([reason.clone()]),
            )),
            Self::Assigned { .. } | Self::Awaited | Self::Unassigned => None,
        }
    }

    /// The registered id that runs.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Assigned { id, .. } => Some(id),
            _ => None,
        }
    }
}

fn revisions() -> &'static Mutex<HashMap<String, u64>> {
    // Static, like the registry it describes.
    static REVISIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    REVISIONS.get_or_init(Default::default)
}

fn bump_revision(id: &str) {
    if let Ok(mut revisions) = revisions().lock() {
        *revisions.entry(id.to_owned()).or_insert(0) += 1;
    }
}

fn revision_of(id: &str) -> u64 {
    revisions()
        .lock()
        .ok()
        .and_then(|revisions| revisions.get(id).copied())
        .unwrap_or(0)
}

/// Project render graphs that were found but are not offered, by id, with why.
fn failures() -> &'static Mutex<HashMap<String, String>> {
    static FAILURES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    FAILURES.get_or_init(Default::default)
}

/// What runs for `requested`; see [`PipelineState`].
pub fn pipeline_state(requested: Option<&str>) -> PipelineState {
    let Some(id) = requested.filter(|id| !id.is_empty()) else {
        return PipelineState::Unassigned;
    };
    ensure_project_pipelines();
    let registered = registry().read().is_ok_and(|r| r.contains(id));
    if registered {
        return PipelineState::Assigned {
            id: id.to_owned(),
            revision: revision_of(id),
        };
    }
    match failures().lock().ok().and_then(|f| f.get(id).cloned()) {
        Some(reason) => PipelineState::Invalid {
            id: id.to_owned(),
            reason,
        },
        None => PipelineState::NotFound(id.to_owned()),
    }
}

/// A new instance of the pipeline `requested` names; `None` when it names none
/// or one that is not registered (there is no default to fall back to).
pub fn create_pipeline(requested: Option<&str>) -> Option<Box<dyn IntoGraph>> {
    let id = requested.filter(|id| !id.is_empty())?;
    ensure_project_pipelines();
    registry().read().ok().and_then(|r| r.create(id))
}

/// Offers a project-authored pipeline under `id` (its asset path).
/// Re-registering the same id replaces it, so a saved asset takes effect on
/// the next renderer rebuild.
pub fn register_project_pipeline(
    id: impl Into<String>,
    label: impl Into<String>,
    description: impl Into<String>,
    factory: PipelineFactory,
) {
    let id = id.into();
    // Registered first, so a renderer that sees the new revision builds it.
    register_entry(id.clone(), label, description, factory);
    bump_revision(&id);
}

fn register_entry(
    id: String,
    label: impl Into<String>,
    description: impl Into<String>,
    factory: PipelineFactory,
) {
    if let Ok(mut registry) = registry().write() {
        registry.register(
            PipelineInfo {
                id,
                label: label.into(),
                description: description.into(),
            },
            factory,
        );
    }
}

/// The node registry of one plugin set.
struct NodeSet {
    /// [`pulsar_plugins::generation`] the registry was made for.
    generation: Option<u64>,
    registry: helio_graph_asset::NodeRegistry,
}

/// The node types render-graph assets can use: the core resource nodes,
/// Helio's stages and every enabled plugin's features' nodes
/// ([`super::render_features::plugin_features`]), each with the ports its
/// passes declare. Made again when the project's plugin set changes; a
/// disabled plugin's nodes are recorded as absent, so a graph naming one says
/// why it is missing. A snapshot, so the editor and the compiler see one
/// consistent set. Needs no device.
pub fn graph_node_registry() -> helio_graph_asset::NodeRegistry {
    // Static for the same reason as `REGISTRY`: no `EngineContext` outside the editor.
    static NODES: OnceLock<Mutex<NodeSet>> = OnceLock::new();
    let cell = NODES.get_or_init(|| {
        Mutex::new(NodeSet {
            generation: None,
            registry: Default::default(),
        })
    });
    let mut set = cell.lock().unwrap_or_else(|e| e.into_inner());
    let generation = pulsar_plugins::generation();
    if set.generation != Some(generation) {
        let mut registry =
            helio_presets::graphs::registry_with(&super::render_features::plugin_features());
        for (kind, plugin) in super::render_features::disabled_feature_nodes() {
            registry.mark_absent(kind, format!("plugin {plugin} disabled"));
        }
        set.registry = registry;
        set.generation = Some(generation);
    }
    set.registry.clone()
}

/// The render-graph asset `bytes` as a game ships it: without the editor-only
/// nodes (the VR editor's panels, the selection outline, editor grids), which
/// a game does not have. `None` when it has none and ships as it is.
pub fn pipeline_for_game(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("invalid render graph: {e}"))?;
    let registry = graph_node_registry();
    // A game ships the current format only.
    let converted = helio_graph_asset::GraphAsset::from_json(text).is_err();
    let (asset, _) = helio_graph_asset::migrate_v1(text, &registry)?;
    let shipped =
        helio_graph_asset::without_editor_only(&asset, &registry).map_err(|diagnostics| {
            let reasons: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
            reasons.join("; ")
        })?;
    Ok(shipped
        .or_else(|| converted.then_some(asset))
        .map(|shipped| (shipped.to_json() + "\n").into_bytes()))
}

/// Where the originals of converted render graphs are kept, under the
/// project's root (`engine_fs::disk_budget` bounds it).
const CONVERTED_TRASH: &str = ".pulsar/trash/rendergraph-v1";

/// The graph at `path` in the current format. An older file is converted and
/// written back, its original kept in [`CONVERTED_TRASH`]; a file that cannot
/// be written is converted in memory only, and one naming a node that is not
/// available is left as it is.
fn load_graph(
    project_root: &std::path::Path,
    path: &std::path::Path,
    id: &str,
    nodes: &helio_graph_asset::NodeRegistry,
) -> Result<helio_graph_asset::GraphAsset, String> {
    let bytes = engine_fs::virtual_fs::read_file(path).map_err(|e| format!("{e:#}"))?;
    let text = String::from_utf8_lossy(&bytes);
    if let Ok(asset) = helio_graph_asset::GraphAsset::from_json(&text) {
        return Ok(asset);
    }
    let (asset, findings) = helio_graph_asset::migrate_v1(&text, nodes)?;
    for finding in findings {
        tracing::warn!("Render graph {id}: {finding}");
    }
    let trash = project_root.join(CONVERTED_TRASH);
    let kept = trash.join(id.replace('/', "__"));
    let mut kept_original = false;
    let written = engine_fs::virtual_fs::create_dir_all(&trash)
        .and_then(|()| engine_fs::virtual_fs::write_file_atomically(&kept, &bytes))
        .and_then(|()| {
            kept_original = true;
            let text = asset.to_json() + "\n";
            engine_fs::virtual_fs::write_file_atomically(path, text.as_bytes())
        });
    match written {
        Ok(()) => tracing::info!(
            "Render graph {id} converted to the current format; the original is in {CONVERTED_TRASH}"
        ),
        Err(error) => {
            // The file is as it was: there is no original to keep.
            if kept_original {
                let _ = engine_fs::virtual_fs::delete_path(&kept);
            }
            tracing::warn!("Render graph {id} is converted in memory only: {error:#}")
        }
    }
    Ok(asset)
}

/// What loading a project's render graphs found.
#[derive(Debug, Default)]
pub struct ProjectGraphReport {
    /// Asset paths registered as pipelines.
    pub registered: Vec<String>,
    /// Asset paths that could not be used, with why.
    pub failed: Vec<(String, String)>,
}

/// Whether `path` (relative to the project's root) is the engine's own data,
/// under `.pulsar/`: kept originals and caches are no graphs of the project.
fn is_project_data(path: &std::path::Path) -> bool {
    path.components().any(|part| part.as_os_str() == ".pulsar")
}

/// Registers every `.rendergraph` under `project_root` as a project pipeline
/// whose id is its project-relative path, replacing the previous set. A graph
/// with errors is reported in `failed` and not offered; one with only warnings
/// is offered. Call when a project opens and when a `.rendergraph` changes.
pub fn refresh_project_pipelines(project_root: &std::path::Path) -> ProjectGraphReport {
    let nodes = Arc::new(graph_node_registry());
    // The new set, swapped in at once below: a renderer asking meanwhile
    // finds the old set or the new one, never none.
    let mut entries: Vec<(PipelineInfo, PipelineFactory)> = Vec::new();
    // Graphs whose build changed: their revisions move once the new set is
    // in, so a renderer that sees a new revision builds the new graph.
    let mut bumped: Vec<String> = Vec::new();
    let mut report = ProjectGraphReport::default();
    let mut failed_now: HashMap<String, String> = HashMap::new();
    let mut coverage_now: HashMap<String, Coverage> = HashMap::new();
    for path in engine_fs::virtual_fs::find_by_extension(project_root, RENDER_GRAPH_EXTENSION) {
        // The id a level stores is the project-relative path.
        let relative = path
            .strip_prefix(project_root)
            .unwrap_or(&path)
            .to_path_buf();
        if is_project_data(&relative) {
            continue;
        }
        let id = relative.to_string_lossy().replace('\\', "/");
        let asset = match load_graph(project_root, &path, &id, &nodes) {
            Ok(asset) => asset,
            Err(error) => {
                failed_now.insert(id.clone(), error.clone());
                report.failed.push((id, error));
                continue;
            }
        };
        let validation = helio_graph_asset::validate(&asset, &nodes);
        if let Some(error) = validation.errors().next() {
            failed_now.insert(id.clone(), error.to_string());
            report.failed.push((id, error.to_string()));
            continue;
        }
        // Renderers running a graph rebuild only when what it builds changed
        // (its passes, their order or parameters): not because another graph
        // saved, nor for a moved node, a comment or a wire that keeps the
        // order (the shipped files' swap to their wired form).
        let built = validation.build_key(&nodes).unwrap_or_default();
        let changed = build_keys().lock().map_or(true, |mut keys| {
            keys.insert(id.clone(), built) != Some(built)
        });
        coverage_now.insert(id.clone(), coverage(&asset, &nodes));
        let label = if asset.name.trim().is_empty() {
            relative
                .file_stem()
                .map_or_else(|| id.clone(), |stem| stem.to_string_lossy().into_owned())
        } else {
            asset.name.clone()
        };
        let description = if asset.description.is_empty() {
            format!("Render graph {id}")
        } else {
            asset.description.clone()
        };
        let asset = Arc::new(asset);
        let nodes = Arc::clone(&nodes);
        entries.push((
            PipelineInfo {
                id: id.clone(),
                label,
                description,
            },
            Arc::new(move || {
                Box::new(helio_graph_asset::GraphAssetPipeline::new(
                    Arc::clone(&asset),
                    Arc::clone(&nodes),
                )) as Box<dyn IntoGraph>
            }),
        ));
        if changed {
            bumped.push(id.clone());
        }
        report.registered.push(id);
    }
    if let Ok(mut registry) = registry().write() {
        // Project graphs go; a preview's pipeline belongs to an open editor.
        registry.retain(|info| info.id.starts_with(PREVIEW_PREFIX));
        for (info, factory) in entries {
            registry.register(info, factory);
        }
    }
    for id in &bumped {
        bump_revision(id);
    }
    if let Ok(mut failures) = failures().lock() {
        *failures = failed_now;
    }
    super::pipeline_coverage::set(coverage_now);
    // A graph whose file is gone forgets its key, so a new file of that path is new.
    if let Ok(mut keys) = build_keys().lock() {
        keys.retain(|id, _| report.registered.contains(id));
    }
    report
}

/// Each registered project graph's build key (`Validation::build_key`), to
/// tell a change to what it builds from a reload or an edit of its layout.
fn build_keys() -> &'static Mutex<HashMap<String, u64>> {
    static KEYS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    KEYS.get_or_init(Default::default)
}

/// Forgets every project pipeline (a project closed or is reloading).
pub fn clear_project_pipelines() {
    if let Ok(mut registry) = registry().write() {
        // Project graphs go; a preview's pipeline belongs to an open editor.
        registry.retain(|info| info.id.starts_with(PREVIEW_PREFIX));
    }
}

/// The project whose render graphs are registered, and whether the watcher
/// that registers them again on a change runs.
fn registered_project() -> &'static Mutex<(Option<std::path::PathBuf>, bool)> {
    // Static, like the registry it fills.
    static PROJECT: OnceLock<Mutex<(Option<std::path::PathBuf>, bool)>> = OnceLock::new();
    PROJECT.get_or_init(Default::default)
}

/// Registers the open project's render graphs if they are not yet (a project
/// opened, or another one did), and starts the watcher that registers them
/// again when a `.rendergraph` in the project changes, a plugin's folder
/// included. Cheap when they are: renderers ask through [`pipeline_state`]
/// every frame. A project with no path (a headless tool) registers nothing.
pub fn ensure_project_pipelines() {
    let Some(root) = engine_state::get_project_path().map(std::path::PathBuf::from) else {
        return;
    };
    {
        // Held while registering, so a renderer asking meanwhile waits for the
        // project's pipelines instead of finding none.
        let mut project = registered_project()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if project.0.as_ref() == Some(&root) {
            return;
        }
        // The watcher listens before the first reading, and the project is
        // named first (the watcher waits for this lock, then registers again):
        // a plugin folder fills itself on its first listing and reports each
        // file it wrote, so a reading that met it half made (another thread
        // was making it) is registered again when the files are all there.
        // Starting the watcher after the reading missed those events and left
        // a project with no shipped pipeline until a file changed.
        project.0 = Some(root.clone());
        if !std::mem::replace(&mut project.1, true) {
            watch_project_pipelines();
        }
        let report = refresh_project_pipelines(&root);
        log_report(&report);
    }
}

/// Whether [`ensure_project_pipelines`] has registered `project_root`'s render
/// graphs: its watcher keeps them up to date, so they need no second reading.
pub fn project_pipelines_registered(project_root: &std::path::Path) -> bool {
    registered_project()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .0
        .as_deref()
        == Some(project_root)
}

fn log_report(report: &ProjectGraphReport) {
    for (path, error) in &report.failed {
        tracing::warn!("Render graph {path} is not offered as a pipeline: {error}");
    }
}

/// The service that registers the project's render graphs again when one
/// changes (saved, created, deleted, or remade by the plugin that provides
/// it), so the renderers running it rebuild at their next frame boundary.
fn watch_project_pipelines() {
    let mut events = engine_fs::subscribe();
    let spawned = editor_task_queue::spawn_service(
        editor_task_queue::ServiceDescription::new(
            "Render pipeline assets",
            "render",
            "Render Pipeline Assets",
            editor_task_queue::ThreadRole::Service,
        )
        .owner("engine")
        .no_heartbeat(),
        move |ctx| loop {
            ctx.set_idle(true);
            let event = match events.blocking_recv() {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let is_graph =
                event.path.extension().and_then(|e| e.to_str()) == Some(RENDER_GRAPH_EXTENSION);
            let root = registered_project()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .0
                .clone();
            let Some(root) = root.filter(|root| {
                is_graph
                    && event
                        .path
                        .strip_prefix(root)
                        .is_ok_and(|relative| !is_project_data(relative))
            }) else {
                continue;
            };
            ctx.set_idle(false);
            ctx.set_phase("Registering the project's render graphs");
            // Every change queued so far is read by this registration (a plugin
            // folder reports each file it makes, a dozen at once): one pass
            // for the lot, not one a file.
            while events.try_recv().is_ok() {}
            log_report(&refresh_project_pipelines(&root));
        },
    );
    if let Err(error) = spawned {
        tracing::error!("The render pipeline asset watcher did not start: {error}");
    }
}

fn level_pipeline_cell() -> &'static RwLock<Option<String>> {
    // Static: `set_level_pipeline` is called by the standalone game, which has no
    // editor `EngineContext` to hang it on.
    static LEVEL: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    LEVEL.get_or_init(Default::default)
}

/// The pipeline the loaded level asks for. A game sets it when it loads a
/// level (the editor reaches the same renderer through its mailbox instead);
/// renderers built afterwards read it with [`level_pipeline`].
pub fn set_level_pipeline(id: Option<String>) {
    if let Ok(mut slot) = level_pipeline_cell().write() {
        *slot = id;
    }
}

pub fn level_pipeline() -> Option<String> {
    level_pipeline_cell()
        .read()
        .ok()
        .and_then(|slot| slot.clone())
}

/// A plugin's rewrite of pipeline ids it replaced: a level that names `id`
/// runs what `migrate` returns (the `pulsar.default_pipelines` plugin maps
/// Helio's old built-in ids to its files). Applied when a level loads, in the
/// editor and the game ([`migrated_render_pipeline`]).
pub struct PipelineIdMigration {
    pub origin: &'static str,
    pub migrate: fn(&str) -> Option<String>,
}

impl pulsar_plugins::Contribution for PipelineIdMigration {
    const CATEGORY: &'static str = "render.pipeline_migrations";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.origin.to_owned()
    }

    fn label(&self) -> String {
        "Render pipeline id migration".to_owned()
    }
}

pulsar_plugins::registration!(PipelineIdMigration);

/// What `id` names now: the first enabled plugin's rewrite of it, or `id`.
pub fn migrate_pipeline_id(id: String) -> String {
    pulsar_plugins::registered::<PipelineIdMigration>()
        .find_map(|migration| (migration.migrate)(&id))
        .unwrap_or(id)
}

/// The pipeline a level saved before pipelines were explicit ran: the engine's
/// old default. A level without `world_settings.pipeline_version` (or with 0)
/// that names none is migrated to it, so it keeps rendering; the editor writes
/// the version on save, after which `None` means no pipeline.
pub const LEGACY_DEFAULT_PIPELINE: &str = "helio.deferred";

/// The version of the `render_pipeline` setting's meaning: 0 (absent) is the
/// implicit default, 1 is explicit (`None` is no pipeline).
pub const PIPELINE_VERSION: u32 = 1;

/// The pipeline a level's saved setting means, migrated: see
/// [`LEGACY_DEFAULT_PIPELINE`] and [`PIPELINE_VERSION`].
pub fn migrated_render_pipeline(saved_version: u32, saved: Option<String>) -> Option<String> {
    let saved = saved.filter(|id| !id.is_empty());
    let saved = if saved.is_none() && saved_version < PIPELINE_VERSION {
        Some(LEGACY_DEFAULT_PIPELINE.to_string())
    } else {
        saved
    };
    saved.map(migrate_pipeline_id)
}

/// The `world_settings.render_pipeline` of a level file's JSON text, migrated.
/// A level without world settings migrates as legacy.
pub fn render_pipeline_of_level(json: &str) -> Option<String> {
    // Only this part of it: a level can be 100 MB, nearly all of it objects.
    #[derive(serde::Deserialize)]
    struct Level {
        world_settings: Option<serde_json::Value>,
    }
    let level: Level = serde_json::from_str(json).ok()?;
    let settings = level.world_settings.as_ref();
    let version = settings
        .and_then(|s| s.get("pipeline_version"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0) as u32;
    let saved = settings
        .and_then(|s| s.get("render_pipeline"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    migrated_render_pipeline(version, saved)
}

/// The pipeline a game runs while no level is loaded (a menu the game
/// instance draws before any level, or a project whose startup level is
/// none). It must draw widgets. The engine names no pipeline of its own: the
/// plugin that ships pipelines offers one (`pulsar.default_pipelines` offers
/// its `Deferred.rendergraph`). A level that is loaded and names no pipeline
/// still runs none: this is only for no level.
pub struct FallbackPipeline {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The pipeline's id (a project-relative `.rendergraph` path).
    pub id: fn() -> String,
}

impl pulsar_plugins::Contribution for FallbackPipeline {
    const CATEGORY: &'static str = "render.fallback_pipeline";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.origin.to_owned()
    }

    fn label(&self) -> String {
        "Pipeline for a game with no level".to_owned()
    }
}

pulsar_plugins::registration!(FallbackPipeline);

/// What a game with no level runs: the first enabled plugin's
/// [`FallbackPipeline`], or none.
pub fn fallback_pipeline() -> Option<String> {
    pulsar_plugins::registered::<FallbackPipeline>()
        .next()
        .map(|fallback| (fallback.id)())
}

/// The pipeline a plugin that ships pipelines offers for a role a kind of
/// content needs (`"world2d"`: a 2D world's), by the role's name. The engine
/// names one role, [`NEW_LEVEL_ROLE`]; for any other, the plugin that needs one
/// asks for it ([`pipeline_for_role`]). The plugin that ships pipelines answers.
pub struct RolePipeline {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// What the pipeline is for (a plugin-agreed name, `"world2d"`).
    pub role: &'static str,
    /// The pipeline's id (a project-relative `.rendergraph` path).
    pub id: fn() -> String,
}

impl pulsar_plugins::Contribution for RolePipeline {
    const CATEGORY: &'static str = "render.role_pipeline";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.role.to_owned()
    }

    fn label(&self) -> String {
        format!("Pipeline for `{}`", self.role)
    }
}

pulsar_plugins::registration!(RolePipeline);

/// The role of the pipeline that a new level starts with on this device. A
/// plugin that offers none leaves a new level as it was before the role
/// existed. The level's file names the pipeline from then on, so the level
/// looks the same on every device.
pub const NEW_LEVEL_ROLE: &str = "new_level";

/// The pipeline an enabled plugin offers for `role`, if any does.
pub fn pipeline_for_role(role: &str) -> Option<String> {
    pulsar_plugins::registered::<RolePipeline>()
        .find(|offered| offered.role == role)
        .map(|offered| (offered.id)())
}

/// Shared slot a UI thread writes and the render thread reads: the pipeline
/// the level asks for. A change rebuilds the renderer at the next frame
/// boundary, like the project's graph settings. Empty until the host first says
/// what the level asks for, a pipeline or none.
#[derive(Clone, Default)]
pub struct RequestedPipeline(Arc<std::sync::Mutex<Option<Option<String>>>>);

impl RequestedPipeline {
    pub fn set(&self, id: Option<String>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(id);
        }
    }

    pub fn get(&self) -> Option<String> {
        self.0.lock().ok().and_then(|slot| slot.clone()).flatten()
    }

    /// What runs for it; see [`PipelineState`].
    pub fn state(&self) -> PipelineState {
        let said = self.0.lock().ok().and_then(|slot| slot.clone());
        said.map_or(PipelineState::Awaited, |id| pipeline_state(id.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The project pipelines are one list for the process: a test that adds to
    /// it or clears it has it to itself.
    static PROJECT_PIPELINES: Mutex<()> = Mutex::new(());

    fn dummy_factory() -> PipelineFactory {
        Arc::new(|| {
            Box::new(
                |_ctx: helio::PassBuildContext<'_>| -> helio_core::RenderGraph {
                    unreachable!("not built in this test")
                },
            ) as Box<dyn IntoGraph>
        })
    }

    #[test]
    fn a_pipeline_the_host_has_not_said_yet_is_no_error() {
        let requested = RequestedPipeline::default();
        assert_eq!(requested.state(), PipelineState::Awaited);
        assert_eq!(requested.state().reason(), None);
        assert_eq!(requested.get(), None);
        requested.set(None);
        assert_eq!(requested.state(), PipelineState::Unassigned);
        requested.set(Some("no/such.rendergraph".into()));
        assert_eq!(
            requested.state(),
            PipelineState::NotFound("no/such.rendergraph".into())
        );
    }

    #[test]
    fn no_pipeline_runs_unless_the_level_names_a_registered_one() {
        assert_eq!(pipeline_state(None), PipelineState::Unassigned);
        assert_eq!(pipeline_state(Some("")), PipelineState::Unassigned);
        assert_eq!(
            pipeline_state(None).reason().as_deref(),
            Some("No render pipeline assigned")
        );
        assert_eq!(
            pipeline_state(Some("no/such.rendergraph")),
            PipelineState::NotFound("no/such.rendergraph".into())
        );
        assert!(create_pipeline(None).is_none());
        assert!(create_pipeline(Some("no/such.rendergraph")).is_none());
        // The engine registers no pipeline of its own: the old default id is
        // only a pipeline when a plugin's migration rewrites it to an asset.
        assert_eq!(
            pipeline_state(Some(LEGACY_DEFAULT_PIPELINE)),
            PipelineState::NotFound(LEGACY_DEFAULT_PIPELINE.into())
        );
    }

    #[test]
    fn project_pipelines_list_and_clear() {
        let _alone = PROJECT_PIPELINES.lock().unwrap_or_else(|e| e.into_inner());
        register_project_pipeline("a/x.rendergraph", "X", "", dummy_factory());
        let listed = list_pipelines();
        assert_eq!(
            listed.last().map(|p| p.id.as_str()),
            Some("a/x.rendergraph")
        );
        assert!(matches!(
            pipeline_state(Some("a/x.rendergraph")),
            PipelineState::Assigned { .. }
        ));
        clear_project_pipelines();
        assert!(!list_pipelines().iter().any(|p| p.id == "a/x.rendergraph"));
    }

    #[test]
    fn graphs_under_the_projects_data_folder_are_not_converted_or_registered() {
        let _alone = PROJECT_PIPELINES.lock().unwrap_or_else(|e| e.into_inner());
        let project = tempfile::tempdir().expect("a project folder");
        let old = r#"{"format_version":1,"name":"old","nodes":[],"connections":[]}"#;
        let trash = project.path().join(CONVERTED_TRASH);
        let graphs = project.path().join("graphs");
        std::fs::create_dir_all(&trash).expect("trash");
        std::fs::create_dir_all(&graphs).expect("graphs");
        std::fs::write(trash.join("kept.rendergraph"), old).expect("a kept original");
        std::fs::write(graphs.join("a.rendergraph"), old).expect("a graph");

        for _ in 0..2 {
            let report = refresh_project_pipelines(project.path());
            let seen: Vec<&str> = report
                .registered
                .iter()
                .map(String::as_str)
                .chain(report.failed.iter().map(|(id, _)| id.as_str()))
                .collect();
            assert_eq!(seen, ["graphs/a.rendergraph"]);
        }
        clear_project_pipelines();

        let mut kept: Vec<String> = std::fs::read_dir(&trash)
            .expect("trash")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        kept.sort();
        assert_eq!(kept, ["graphs__a.rendergraph", "kept.rendergraph"]);
        assert_eq!(
            std::fs::read_to_string(trash.join("kept.rendergraph")).expect("kept"),
            old
        );
    }

    #[test]
    fn registering_a_pipeline_again_changes_its_state_so_renderers_rebuild() {
        let _alone = PROJECT_PIPELINES.lock().unwrap_or_else(|e| e.into_inner());
        register_project_pipeline("rev/x.rendergraph", "X", "", dummy_factory());
        let first = pipeline_state(Some("rev/x.rendergraph"));
        register_project_pipeline("rev/x.rendergraph", "X", "", dummy_factory());
        assert_ne!(first, pipeline_state(Some("rev/x.rendergraph")));
        clear_project_pipelines();
    }

    #[test]
    fn legacy_levels_keep_the_pipeline_they_ran_and_new_levels_may_have_none() {
        // Saved before pipelines were explicit: no key, or null, meant the default.
        for legacy in [
            r#"{"world_settings":{}}"#,
            r#"{"world_settings":{"render_pipeline":null}}"#,
            r#"{}"#,
        ] {
            assert_eq!(
                render_pipeline_of_level(legacy).as_deref(),
                Some(LEGACY_DEFAULT_PIPELINE),
                "{legacy}"
            );
        }
        // Saved since: null is no pipeline.
        assert_eq!(
            render_pipeline_of_level(
                r#"{"world_settings":{"pipeline_version":1,"render_pipeline":null}}"#
            ),
            None
        );
        assert_eq!(
            render_pipeline_of_level(
                r#"{"world_settings":{"pipeline_version":1,"render_pipeline":"graphs/a.rendergraph"}}"#
            )
            .as_deref(),
            Some("graphs/a.rendergraph")
        );
        assert_eq!(render_pipeline_of_level("not json"), None);
    }
}
