//! Project health the editor can see without a renderer: the open project's
//! plugin problems (a requirement nothing provides, a provider that is off,
//! two providers of one contract), its own plugins' (`extensions/`: one that
//! cannot be built, or not yet allowed) and the plugin catalog's (a
//! registration no plugin owns, a duplicate id, an undeclared read). Also its
//! settings files that cannot be read.

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_state::unreadable_settings::{self, UnreadableFile};
use pulsar_content::{ProjectSettings, PROJECT_SETTINGS_FILE};
use pulsar_project::local_plugins::editor::{self, LoadState, Status};
use pulsar_project::local_plugins::{self, LocalPlugins, TrustStore};

use pulsar_findings::{Action, Category, Finding, Severity};
use pulsar_plugins::UnreadableList;

pub(super) const SOURCE: &str = "Plugins";
pub(super) const PACKAGES: &str = "Packages";
pub(super) const SETTINGS: &str = "Project settings";

/// When to look again at what another process may write, which nothing tells:
/// what this user allows is kept in the app's data folder, and an editor or
/// the `pulsar` tool beside this one writes it too.
const OTHER_PROCESSES: Duration = Duration::from_secs(30);

/// [`OTHER_PROCESSES`], for a project with code of its own to allow.
pub(super) fn plugins_recheck() -> Option<Duration> {
    let root = engine_state::get_project_path().map(PathBuf::from)?;
    let has_code = engine_fs::virtual_fs::is_dir(&root.join("extensions"))
        || local_plugins::has_native_crates(&root);
    has_code.then_some(OTHER_PROCESSES)
}

/// [`OTHER_PROCESSES`], for a project that has packages.
pub(super) fn packages_recheck() -> Option<Duration> {
    let root = engine_state::get_project_path().map(PathBuf::from)?;
    engine_fs::virtual_fs::is_file(&root.join("Pulsar.lock")).then_some(OTHER_PROCESSES)
}

fn extensions() -> Action {
    Action::OpenWindow {
        name: "PluginManagerWindow",
    }
}

pub(super) fn collect() -> Vec<Finding> {
    let mut out = Vec::new();
    let root = engine_state::get_project_path().map(PathBuf::from);
    let local = root
        .as_deref()
        .map(local_plugins::discover)
        .unwrap_or_default();
    let has_code = !local.plugins.is_empty()
        || root
            .as_deref()
            .is_some_and(local_plugins::has_native_crates);
    let allowed = !has_code
        || root
            .as_deref()
            .is_some_and(|root| TrustStore::user().allows(root));
    out.extend(project_plugin_findings(&local, allowed));
    if let Some(root) = root.as_deref() {
        out.extend(load_findings(&editor::statuses(root)));
    }
    out.extend(pulsar_plugins::unreadable_list().map(unreadable_list));
    if let Some(resolution) = pulsar_plugins::active_resolution() {
        for problem in &resolution.problems {
            // The project's own plugins are installed late or not at all, so
            // naming one in Pulsar.toml is not "not installed".
            if matches!(problem, pulsar_plugins::Problem::NotInstalled { plugin }
                if local.plugins.iter().any(|local| &local.descriptor.id == plugin))
            {
                continue;
            }
            let text = resolution.explain(problem);
            out.push(
                Finding::new(format!("plugin:{text}"), Category::Project, Severity::Error, text)
                    .detail(
                        "The project's plugin list cannot be honoured as written: the plugin this names is off until it is fixed. Change the [plugins] table in Pulsar.toml.",
                    )
                    .subject("Plugins")
                    .action("Open Extensions", extensions()),
            );
        }
    }
    if let Some(manager) = plugin_manager::global() {
        let catalog = manager.read().catalog();
        for problem in &catalog.problems {
            let text = problem.to_string();
            out.push(
                Finding::new(
                    format!("catalog:{text}"),
                    Category::Project,
                    Severity::Warning,
                    text,
                )
                .detail("A registration does not hold together with what its plugin declares.")
                .subject("Plugins")
                .action("Open Extensions", extensions()),
            );
        }
    }
    out
}

/// The project's `Pulsar.toml` has an error.
fn unreadable_list(list: UnreadableList) -> Finding {
    let place = match (&list.file, list.line) {
        (Some(file), Some(line)) => {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            format!("{name}, line {line}: ")
        }
        _ => String::new(),
    };
    let finding = Finding::new(
        "plugins:unreadable",
        Category::Project,
        Severity::Error,
        format!("{place}{}", list.message),
    )
    .detail(
        "The project's plugin list could not be read, so every plugin that it may turn off is \
         off. Levels keep the data of those plugins as it is. Correct the file and open the \
         project again. The editor does not change the file.",
    )
    .subject("Plugins");
    match list.file {
        Some(path) => finding.action(
            "Open the file",
            Action::OpenFile {
                path,
                line: list.line.unwrap_or(1),
                column: 1,
            },
        ),
        None => finding,
    }
}

/// The settings files of the open project that cannot be read.
pub(super) fn settings() -> Vec<Finding> {
    let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
        return Vec::new();
    };
    unreadable_project_file(&root)
        .into_iter()
        .chain(unreadable_settings::of_project(&root))
        .map(|file| unreadable_file(&root, file))
        .collect()
}

/// `Pulsar/project.json`, when the project has one that cannot be read.
fn unreadable_project_file(root: &Path) -> Option<UnreadableFile> {
    let path = root.join(PROJECT_SETTINGS_FILE);
    if !engine_fs::virtual_fs::is_file(&path) {
        return None;
    }
    let (line, message) = match engine_fs::virtual_fs::read_file(&path) {
        Ok(bytes) => {
            let error = ProjectSettings::from_json(&bytes).err()?;
            let cause = std::error::Error::source(&error).map(ToString::to_string);
            (Some(error.line()), cause.unwrap_or_default())
        }
        Err(error) => (None, format!("{error:#}")),
    };
    Some(UnreadableFile {
        path,
        line,
        message,
    })
}

fn unreadable_file(root: &Path, file: UnreadableFile) -> Finding {
    let shown = file.path.strip_prefix(root).unwrap_or(&file.path);
    let shown = shown.to_string_lossy().replace('\\', "/");
    let line = file.line.map(|line| format!(", line {line}"));
    Finding::new(
        format!("settings:unreadable:{shown}"),
        Category::Project,
        Severity::Error,
        format!("{shown}{}: {}", line.unwrap_or_default(), file.message),
    )
    .detail(
        "This file cannot be read, so what it sets is at its default, and the project cannot be \
         packaged. Correct the file and open the project again. The editor does not change the \
         file.",
    )
    .subject("Project settings")
    .action(
        "Open the file",
        Action::OpenFile {
            path: file.path,
            line: file.line.unwrap_or(1),
            column: 1,
        },
    )
}

/// Packages that wait to be restored or allowed, or whose two files disagree.
pub(super) fn packages() -> Vec<Finding> {
    let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
        return Vec::new();
    };
    ui_plugin_manager::packages::project_problem(&root)
        .into_iter()
        .chain(ui_plugin_manager::packages::code_problem(&root))
        .map(|problem| {
            Finding::new(
                problem.key,
                Category::Project,
                Severity::Warning,
                problem.title,
            )
            .detail(problem.detail)
            .subject("Packages")
            .action(problem.button, extensions())
        })
        .collect()
}

/// One finding per project plugin the editor could not load, and one for each
/// it loaded after the project opened.
fn load_findings(statuses: &[Status]) -> Vec<Finding> {
    statuses
        .iter()
        .filter_map(|status| {
            let (severity, title, detail) = match &status.state {
                LoadState::Building => return None,
                LoadState::NeedsBuild => (
                    Severity::Warning,
                    format!("{}: needs building for the editor", status.dir),
                    "Press \"Build for the editor\" in the Extensions window. Until then its \
                     components cannot be placed; levels keep their data as it is.",
                ),
                LoadState::Failed(why) => (
                    Severity::Error,
                    format!("{}: not loaded in the editor: {why}", status.dir),
                    "Its components cannot be placed until this is fixed (Refresh in the \
                     Extensions window tries again). Levels keep their data as it is.",
                ),
                LoadState::Loaded => (
                    Severity::Info,
                    format!("{}: loaded into the editor", status.dir),
                    "A level opened before this keeps the plugin's components unchanged but \
                     inactive: save it and open it again.",
                ),
            };
            Some(
                Finding::new(
                    format!("project-plugin-load:{}", status.id),
                    Category::Project,
                    severity,
                    title,
                )
                .detail(detail)
                .subject("Plugins")
                .action("Open Extensions", extensions()),
            )
        })
        .collect()
}

/// One finding per project plugin that cannot be built, and one while the
/// project's own code waits to be allowed.
fn project_plugin_findings(local: &LocalPlugins, allowed: bool) -> Vec<Finding> {
    let mut out: Vec<Finding> = local
        .broken
        .iter()
        .map(|broken| {
            Finding::new(
                format!("project-plugin:{}", broken.dir),
                Category::Project,
                Severity::Error,
                format!("{}: {}", broken.dir, broken.message),
            )
            .detail(
                "This plugin of the project is left out of its game until this is fixed. The \
                 rest of the project is not affected.",
            )
            .subject("Plugins")
            .action("Open Extensions", extensions())
        })
        .collect();
    if !allowed {
        out.push(
            Finding::new(
                "project-plugins:not-allowed",
                Category::Project,
                Severity::Warning,
                "This project's own code is not allowed on this machine",
            )
            .detail(
                "Plugins in the project's extensions/ folder and libraries in its native/ folder \
                 are native code, so the game runs without them until you allow them in the \
                 Extensions window.",
            )
            .subject("Plugins")
            .action("Open Extensions", extensions()),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_project_file_is_shown_with_its_line() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        assert!(unreadable_project_file(root).is_none(), "it has none");
        std::fs::create_dir_all(root.join("Pulsar")).unwrap();
        let path = root.join(PROJECT_SETTINGS_FILE);
        std::fs::write(&path, "{\"name\": \"Game\"}").unwrap();
        assert!(unreadable_project_file(root).is_none());
        // Cut short, and JSON that is not settings.
        for text in ["{\n\"name\": \"Ga", "{\n\"name\": 4 }"] {
            std::fs::write(&path, text).unwrap();
            let finding = unreadable_file(root, unreadable_project_file(root).unwrap());
            assert!(
                finding.title.starts_with("Pulsar/project.json, line 2: "),
                "{}",
                finding.title
            );
            assert!(matches!(
                &finding.actions[0].action,
                Action::OpenFile { line: 2, .. }
            ));
        }
    }

    #[test]
    fn an_error_in_the_plugin_list_is_shown_with_its_line() {
        let error = pulsar_plugins::ProjectPlugins::parse("[plugins]\n\"a\" = flase\n")
            .unwrap_err()
            .in_file("game/Pulsar.toml");
        let finding = unreadable_list(error);
        assert!(finding.title.starts_with("Pulsar.toml, line 2: "));
        assert!(matches!(
            &finding.actions[0].action,
            Action::OpenFile { path, line: 2, .. } if path.ends_with("Pulsar.toml")
        ));
    }
}
