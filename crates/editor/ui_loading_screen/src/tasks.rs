//! Loading task definitions, status types, and inter-thread event types.
//!
//! Every task is a plain `fn` that does real work and returns how long it
//! took plus an optional human-readable detail string.  The loading-screen
//! background thread runs them sequentially, measures each one, and sends a
//! `LoadingEvent::TaskDone` so the UI advances its progress indicator in
//! real-time.  There are no artificial `sleep` calls — the loading screen
//! completes as fast as the actual work does.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ── Task result ────────────────────────────────────────────────────────────

pub(crate) struct TaskResult {
    pub elapsed: Duration,
    /// Short detail shown in the loading screen's status line and logged to
    /// the terminal, e.g. `"847 files indexed"`.
    pub detail: Option<String>,
}

// ── Task function type ─────────────────────────────────────────────────────

pub(crate) type TaskFn = fn(&Path) -> TaskResult;

// ── Task list ──────────────────────────────────────────────────────────────

/// The engine's own loading tasks.  Each entry is `(display_label, task_fn)`.
/// [`tasks`] adds the enabled tools' steps before the last one.
const ENGINE_TASKS: &[(&str, TaskFn)] = &[
    ("Preparing editor plugins", task_prepare_plugins),
    ("Verifying project structure", task_verify_project),
    ("Moving compiled scripts", task_migrate_script_modules),
    ("Indexing project files", task_index_project_files),
    ("Reading project configuration", task_read_config),
    ("Scanning workspace packages", task_scan_packages),
    ("Indexing source files", task_index_files),
    ("Scanning asset pipeline", task_scan_assets),
    ("Building file tree", task_scan_folder_tree),
    ("Warming scene cache", task_warm_scene),
    ("Preloading open tabs", task_warm_open_tabs),
    ("Preloading plugin assets", task_preload_plugin_assets),
    // After the plugins are installed, so their settings groups exist.
    ("Opening project settings", task_open_project),
    ("Reading asset ids", task_index_asset_ids),
    ("Loading engine settings", task_load_settings),
    ("Finalizing workspace", task_finalize),
];

/// One step of a project load: the engine's own, or a tool's
/// (`ui_common::editor_tools::ProjectOpenedRegistration`: the git tool syncs
/// the project's hooks).
#[derive(Clone)]
pub(crate) struct LoadingTask {
    pub label: String,
    run: TaskRun,
}

#[derive(Clone, Copy)]
enum TaskRun {
    Engine(TaskFn),
    Tool(fn(&Path) -> String),
    /// Probe a language server's executable (never install it here).
    Server(
        &'static pulsar_language::Language,
        &'static pulsar_language::LanguageServerSpec,
    ),
}

impl LoadingTask {
    /// [`Self::run`], with a panic as the step's result: the steps after it
    /// run and the editor still opens.
    pub(crate) fn run_caught(&self, project: &Path) -> TaskResult {
        let started = Instant::now();
        std::panic::catch_unwind(|| self.run(project)).unwrap_or_else(|_| {
            tracing::error!("the loading step \"{}\" panicked", self.label);
            TaskResult {
                elapsed: started.elapsed(),
                detail: Some("failed, see the log".into()),
            }
        })
    }

    /// Do the step's work, timed.
    pub(crate) fn run(&self, project: &Path) -> TaskResult {
        match self.run {
            TaskRun::Engine(task) => task(project),
            TaskRun::Tool(step) => {
                let t = Instant::now();
                let detail = step(project);
                TaskResult {
                    elapsed: t.elapsed(),
                    detail: Some(detail),
                }
            }
            TaskRun::Server(language, spec) => task_check_language_server(language, spec, project),
        }
    }
}

/// The steps of a project load, in order: the engine's, with every enabled
/// tool's step before the last ("Finalizing workspace").
pub(crate) fn tasks() -> Vec<LoadingTask> {
    let engine = |&(label, task): &(&str, TaskFn)| LoadingTask {
        label: label.to_string(),
        run: TaskRun::Engine(task),
    };
    let (last, before) = ENGINE_TASKS
        .split_last()
        .expect("the engine has loading tasks");
    let mut tasks: Vec<LoadingTask> = before.iter().map(engine).collect();
    tasks.extend(
        ui_common::editor_tools::project_opened_steps()
            .into_iter()
            .map(|step| LoadingTask {
                label: (step.label)(),
                run: TaskRun::Tool(step.run),
            }),
    );
    // One check per language that has a server: whether its executable is
    // there (the first start installs it when it is not).
    tasks.extend(
        pulsar_lsp::active_servers()
            .into_iter()
            .map(|(language, spec)| LoadingTask {
                label: format!("Checking {}", spec.display_name),
                run: TaskRun::Server(language, spec),
            }),
    );
    tasks.push(engine(last));
    tasks
}

// ── Status / event types ───────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TaskStatus {
    Pending,
    Running,
    /// Task finished; stores the real wall-clock duration for display.
    Done(Duration),
}

pub(crate) enum LoadingEvent {
    /// Whom the project's plugins credit.
    Credits(ui_about::credits::Credits),
    /// Emitted when a task finishes.
    TaskDone {
        idx: usize,
        elapsed: Duration,
        detail: Option<String>,
    },
}

// ── Task implementations ───────────────────────────────────────────────────

fn task_verify_project(project: &Path) -> TaskResult {
    let t = Instant::now();
    let exists = engine_fs::virtual_fs::exists(project).unwrap_or(false);
    let has_cargo = engine_fs::virtual_fs::exists(&project.join("Cargo.toml")).unwrap_or(false);
    let has_src = engine_fs::virtual_fs::exists(&project.join("src")).unwrap_or(false);
    let detail = format!(
        "{}{}{}",
        if exists { "found" } else { "missing" },
        if has_cargo {
            " • Cargo.toml ✓"
        } else {
            " • Cargo.toml missing"
        },
        if has_src { " • src/ ✓" } else { "" },
    );
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

/// Compiled class modules from before the module store
/// (`<class>/events/.build/`) move into `target/pulsar/scripts/`, keyed by
/// class id (`pulsar_class::modules`).
fn task_migrate_script_modules(project: &Path) -> TaskResult {
    let t = Instant::now();
    let registry = pulsar_class::ClassRegistry::scan(project);
    let moved = pulsar_class::modules::migrate_legacy_modules(project, &registry);
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(match moved {
            0 => "up to date".to_owned(),
            1 => "1 module moved".to_owned(),
            n => format!("{n} modules moved"),
        }),
    }
}

fn task_index_project_files(project: &Path) -> TaskResult {
    let t = Instant::now();
    let detail = match engine_fs::open_project_file_index(project) {
        Ok(Some(index)) => match index.query(&engine_fs::FileIndexQuery::default()) {
            Ok(files) => format!("{} files", files.len()),
            Err(error) => {
                tracing::warn!(%error, project = %project.display(), "Failed to query project file index during startup");
                "index opened; query failed".to_owned()
            }
        },
        Ok(None) => "remote provider; using provider listings".to_owned(),
        Err(error) => {
            tracing::warn!(%error, project = %project.display(), "Failed to initialize project file index during startup");
            "index unavailable; using filesystem listings".to_owned()
        }
    };
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

fn task_read_config(project: &Path) -> TaskResult {
    let t = Instant::now();
    let path = project.join("Cargo.toml");
    let detail = engine_fs::virtual_fs::read_to_string(&path)
        .map(|s| format!("{} bytes", s.len()))
        .unwrap_or_else(|_| "not found".to_string());
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

fn task_scan_packages(project: &Path) -> TaskResult {
    let t = Instant::now();
    let content =
        engine_fs::virtual_fs::read_to_string(&project.join("Cargo.toml")).unwrap_or_default();
    // Count quoted workspace member entries inside the [workspace] section.
    let mut in_workspace = false;
    let mut count = 0usize;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[workspace") {
            in_workspace = true;
            continue;
        }
        if in_workspace && trimmed.starts_with('[') {
            in_workspace = false;
        }
        if in_workspace && trimmed.starts_with('"') {
            count += 1;
        }
    }
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(format!("{count} crates")),
    }
}

fn task_index_files(project: &Path) -> TaskResult {
    use crate::preload::{store_preloaded_files, PreloadedFileEntry};
    use ui_common::file_utils::find_openable_files;

    let t = Instant::now();
    let files = find_openable_files(project, Some(1000));
    let count = files.len();
    store_preloaded_files(
        files
            .into_iter()
            .map(|fi| PreloadedFileEntry {
                path: fi.path,
                name: fi.name,
            })
            .collect(),
    );
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(format!("{count} files")),
    }
}

fn task_scan_assets(project: &Path) -> TaskResult {
    let t = Instant::now();
    let assets_dir = project.join("assets");
    let count = count_files_recursive(&assets_dir, 4);
    let detail = if engine_fs::virtual_fs::is_dir(&assets_dir) {
        format!("{count} assets")
    } else {
        "no assets/ dir".to_string()
    };
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

fn task_warm_scene(project: &Path) -> TaskResult {
    let t = Instant::now();
    let scene_dir = project.join("scene");
    let _ = engine_fs::virtual_fs::create_dir_all(&scene_dir);
    // Read the file into memory — the OS page cache remains warm so
    // ensure_default_level_file's subsequent deserialization skips disk.
    let size = engine_fs::virtual_fs::read_file(&scene_dir.join("default.level"))
        .map(|b| b.len())
        .unwrap_or(0);
    let detail = if size > 0 {
        format!("{} KB cached", (size + 511) / 1024)
    } else {
        "scene dir ready".to_string()
    };
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

/// Activate the project and read its settings here, so the editor window does
/// not read them on the UI thread and never draws a frame with the defaults.
fn task_open_project(project: &Path) -> TaskResult {
    let t = Instant::now();
    engine_state::open_project(project);
    // Before anything reads an asset: a level may use a package's files.
    // Missing ones wait for Restore; nothing is downloaded here.
    let cache = package_manager::user_cache_dir();
    if let Err(error) = package_manager::mount_project_packages(&cache, project) {
        tracing::warn!(%error, project = %project.display(), "the project's packages are not shown");
    }
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some("loaded".to_string()),
    }
}

/// A level links its assets by id: the files nothing has read the id of yet
/// (a cloned project's, a plugin's) are read before one opens.
fn task_index_asset_ids(project: &Path) -> TaskResult {
    let t = Instant::now();
    let detail = match pulsar_content::index_asset_ids(project) {
        Ok(0) => "up to date".to_owned(),
        Ok(read) => format!("{read} files read"),
        Err(error) => {
            tracing::warn!(%error, project = %project.display(), "Failed to read asset ids during startup");
            "not read".to_owned()
        }
    };
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

fn task_load_settings(_project: &Path) -> TaskResult {
    let t = Instant::now();
    // Best-effort: check whether a settings file exists at the standard path.
    let folder = if cfg!(windows) {
        r"Pulsar\Pulsar Engine\config"
    } else if cfg!(target_os = "macos") {
        "dev.Pulsar.Pulsar-Engine"
    } else {
        "pulsarengine"
    };
    let detail = dirs::config_dir()
        .map(|config| config.join(folder).join("settings.json"))
        .and_then(|p| {
            // The user's config dir, outside any project: the local disk.
            engine_fs::FsProvider::metadata(&engine_fs::LocalFsProvider::new(), &p)
                .ok()
                .map(|m| format!("{} bytes", m.size))
        })
        .unwrap_or_else(|| "using defaults".to_string());
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

fn task_check_language_server(
    language: &'static pulsar_language::Language,
    spec: &'static pulsar_language::LanguageServerSpec,
    project: &Path,
) -> TaskResult {
    let t = Instant::now();
    let settings = pulsar_language::ServerSettings::read(language.origin, spec.id);
    let spec = settings.spec_for(language.origin, spec);
    let progress = |_: &str| {};
    let context = pulsar_language::LocateContext::new(project, settings.path, &progress);
    let detail = match (spec.find)(&context) {
        Some(command) => format!("found: {}", command.program.display()),
        None if spec.installer.is_some() => "not found".to_string(),
        None => "not found (installed on first use)".to_string(),
    };
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(detail),
    }
}

fn task_scan_folder_tree(project: &Path) -> TaskResult {
    use ui_file_manager::{store_preloaded_tree, FolderNode};
    let t = Instant::now();
    let tree = FolderNode::from_path(project);
    let count = tree.as_ref().map(count_tree_nodes).unwrap_or(0);
    store_preloaded_tree(tree);
    ui_file_manager::preload_folder_metadata(project);
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(format!("{count} folders")),
    }
}

fn task_finalize(_project: &Path) -> TaskResult {
    // Logical fence: all earlier tasks have completed, pre-loaded data is ready.
    TaskResult {
        elapsed: Duration::ZERO,
        detail: Some("ready".to_string()),
    }
}

// ── Internal helpers ───────────────────────────────────────────────────────

fn count_tree_nodes(node: &ui_file_manager::FolderNode) -> usize {
    1 + node.children.iter().map(count_tree_nodes).sum::<usize>()
}

fn count_files_recursive(dir: &Path, max_depth: usize) -> usize {
    if max_depth == 0 {
        return 0;
    }
    let Ok(entries) = engine_fs::virtual_fs::list_dir(dir) else {
        return 0;
    };
    let mut n = 0usize;
    for entry in entries {
        if entry.is_dir {
            n += count_files_recursive(&dir.join(&entry.name), max_depth - 1);
        } else {
            n += 1;
        }
    }
    n
}

// ── Editor startup work ────────────────────────────────────────────────────

/// Verify and load every editor plugin library (SHA-256 against the integrity
/// manifest, then the OS loader) on worker threads, so the editor window only
/// has to install them.
fn task_prepare_plugins(_project: &Path) -> TaskResult {
    let t = Instant::now();
    // Opening a second project in this process: the plugins are loaded already.
    if plugin_manager::global().is_some() {
        return TaskResult {
            elapsed: t.elapsed(),
            detail: Some("already loaded".to_string()),
        };
    }
    let count = plugin_manager::prewarm_plugins(
        pulsar_install_layout::InstallLayout::of_running_engine().plugins_dir(),
    );
    // The plugins the executable links are not libraries (`--features link-plugins`): say both.
    let linked = plugin_manager::linked_plugins().len();
    tracing::info!(
        "{count} plugin librar(ies) loaded, {linked} plugin(s) linked into the executable"
    );
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(format!("{count} plugin librar(ies), {linked} linked")),
    }
}

/// Read the files of the tabs the last session left open, so the editors that
/// restore them in the first frames find them in the OS file cache. An asset
/// that is a folder (a Blueprint class, a material) is read file by file. The
/// paths are also kept for the plugins' own preloads.
fn task_warm_open_tabs(project: &Path) -> TaskResult {
    let t = Instant::now();
    let mut files = Vec::new();
    if let Ok(text) =
        engine_fs::virtual_fs::read_to_string(&project.join(".pulsar").join("layout.json"))
    {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            collect_tab_files(&value, &mut files);
        }
    }
    files.sort();
    files.dedup();
    let absolute: Vec<PathBuf> = files
        .iter()
        .map(|file| {
            let p = Path::new(file);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                project.join(p)
            }
        })
        .collect();
    if let Ok(mut slot) = OPEN_TAB_FILES.lock() {
        *slot = absolute.clone();
    }

    let bytes: usize = std::thread::scope(|scope| {
        let workers: Vec<_> = absolute
            .iter()
            .map(|path| scope.spawn(move || warm_path(path, 0)))
            .collect();
        workers.into_iter().filter_map(|w| w.join().ok()).sum()
    });
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(format!("{} tabs, {} KB", files.len(), bytes / 1024)),
    }
}

/// Every string stored under a `"file"` key, anywhere in a saved layout.
fn collect_tab_files(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                match (key.as_str(), child) {
                    ("file", serde_json::Value::String(file)) => out.push(file.clone()),
                    _ => collect_tab_files(child, out),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| collect_tab_files(v, out)),
        _ => {}
    }
}

/// Read a file, or a folder's files (a few levels deep), returning the bytes.
fn warm_path(path: &Path, depth: usize) -> usize {
    if engine_fs::virtual_fs::is_dir(path) {
        if depth >= 3 {
            return 0;
        }
        return engine_fs::virtual_fs::list_dir(path)
            .into_iter()
            .flatten()
            .map(|entry| warm_path(&path.join(&entry.name), depth + 1))
            .sum();
    }
    engine_fs::virtual_fs::read_file(path)
        .map(|b| b.len())
        .unwrap_or(0)
}

/// The files the last session's open tabs refer to, absolute. Filled by
/// [`task_warm_open_tabs`], read by [`task_preload_plugin_assets`].
static OPEN_TAB_FILES: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

/// Let every plugin preload what its editors will need for the open tabs
/// (`EditorPlugin::preload`). Waits for the UI thread to install the plugins.
fn task_preload_plugin_assets(project: &Path) -> TaskResult {
    let t = Instant::now();
    let files = OPEN_TAB_FILES.lock().map(|f| f.clone()).unwrap_or_default();
    let ctx = plugin_editor_api::PreloadContext {
        project_root: project,
        open_files: &files,
    };
    let results = plugin_manager::run_plugin_preloads(&ctx, Duration::from_secs(30));
    let notes: Vec<String> = results
        .into_iter()
        .filter_map(|(id, note)| note.map(|n| format!("{id}: {n}")))
        .collect();
    TaskResult {
        elapsed: t.elapsed(),
        detail: Some(if notes.is_empty() {
            "nothing requested".to_string()
        } else {
            notes.join("; ")
        }),
    }
}

#[cfg(test)]
mod caught_tests {
    use super::*;

    #[test]
    fn a_step_that_panics_ends_with_a_result() {
        fn broken(_: &Path) -> TaskResult {
            panic!("a broken step")
        }
        let task = LoadingTask {
            label: "Broken".into(),
            run: TaskRun::Engine(broken),
        };
        let result = task.run_caught(Path::new("."));
        assert_eq!(result.detail.as_deref(), Some("failed, see the log"));
    }
}
