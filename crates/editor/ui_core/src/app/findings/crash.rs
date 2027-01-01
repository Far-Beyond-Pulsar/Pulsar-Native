//! Crash reports (`engine_fs::crash_reports`): the reports of runs that did
//! not close, and of failures this run went on after. Nothing is sent: the
//! actions show the person the files and the page to file an issue on.

use std::path::Path;

use engine_fs::crash_reports::{Report, ReportKind, REPORT_FILE};
use pulsar_findings::{Action, Callback, Category, Finding, Severity};

pub(super) const SOURCE: &str = "Crash reports";
/// Where a person files an issue. Nothing about their machine is in the link.
pub(in crate::app) const NEW_ISSUE_URL: &str =
    "https://github.com/Far-Beyond-Pulsar/Pulsar-Native/issues/new";

pub(super) fn collect() -> Vec<Finding> {
    engine_fs::crash_reports::reports()
        .iter()
        .map(finding)
        .collect()
}

fn finding(report: &Report) -> Finding {
    let name = report
        .folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let severity = match report.kind {
        ReportKind::UncleanExit => Severity::Warning,
        ReportKind::Incident | ReportKind::SurvivedPanic => Severity::Error,
    };
    let folder = report.folder.clone();
    Finding::new(
        format!("report:{name}"),
        Category::Editor,
        severity,
        report.summary.clone(),
    )
    .detail(format!(
        "A report is saved on this computer, and nothing was sent. To tell the developers, file \
         an issue and attach the files of this folder, after looking for anything you do not want \
         to share:\n{}",
        report.folder.display()
    ))
    .subject("Crash reports")
    .action(
        "Open report",
        Action::OpenFile {
            path: report.folder.join(REPORT_FILE),
            line: 1,
            column: 1,
        },
    )
    .action(
        "Show folder",
        Action::Run(Callback::new(format!("crash-folder:{name}"), move || {
            show_folder(&folder)
        })),
    )
    .action(
        "File an issue",
        Action::Run(Callback::new("crash-issue", || {
            open(NEW_ISSUE_URL.as_ref())
        })),
    )
}

fn show_folder(folder: &Path) {
    open(folder.as_os_str());
}

/// Hand `target` (a folder or a web address) to the system, without waiting.
fn open(target: &std::ffi::OsStr) {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(error) = std::process::Command::new(program).arg(target).spawn() {
        tracing::warn!("Could not open {}: {error}", target.to_string_lossy());
    }
}
