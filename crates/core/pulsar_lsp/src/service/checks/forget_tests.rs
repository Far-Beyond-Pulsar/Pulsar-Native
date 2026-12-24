//! Closing one editor of a file that another may still have open.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Entity, TestAppContext};
use pulsar_language::{
    CheckContext, CompileDiagnostic, DiagnosticSeverity as CompileSeverity, Language,
    ScriptLanguage,
};

use super::LanguageServers;
use crate::edit::{BufferEdits, EditHost, LspTextEdit};
use crate::path_utils::path_key;

/// The texts starting with "held" whose check may end.
static RELEASED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static RELEASE: Condvar = Condvar::new();

/// Lets the check of `text` end.
fn release(text: &str) {
    RELEASED.lock().unwrap().push(text.to_string());
    RELEASE.notify_all();
}

/// Reports the text it was given. The check of a text that starts with "held"
/// runs until [`release`]; each test has its own, so tests can run together.
struct EchoCompiler;

impl ScriptLanguage for EchoCompiler {
    fn live_check_enabled(&self) -> bool {
        true
    }

    fn check_source(&self, _: &CheckContext, path: &Path, text: &str) -> Vec<CompileDiagnostic> {
        if text.starts_with("held") {
            let released = RELEASED.lock().unwrap();
            let limit = Duration::from_secs(20);
            drop(RELEASE.wait_timeout_while(released, limit, |released| {
                !released.iter().any(|name| name == text)
            }));
        }
        vec![CompileDiagnostic {
            severity: CompileSeverity::Error,
            class: None,
            file: Some(path.to_path_buf()),
            location: Some("1:1".into()),
            end_location: None,
            message: format!("saw: {text}"),
        }]
    }
}

const LANGUAGE: Language = Language {
    origin: pulsar_plugins::engine_origin!(),
    id: "forget-lang",
    display_name: "Forget language",
    file_extensions: &["fgt"],
    language_ids: &[],
    highlight_id: "",
    class_markers: &[],
    config_files: &[],
    compiler: Some(|| Arc::new(EchoCompiler)),
    server: None,
};

pulsar_plugins::inventory::submit! { LANGUAGE }

/// The editors that are left: one, with `text` in its buffer of `path`.
struct OpenEditor {
    path: PathBuf,
    text: &'static str,
}

impl BufferEdits<App> for OpenEditor {
    fn text(&self, path: &Path, _: &mut App) -> Option<String> {
        (path_key(path) == path_key(&self.path)).then(|| self.text.to_string())
    }

    fn apply(&self, _: &Path, _: &[LspTextEdit], _: &mut App) -> Result<(), String> {
        Err("these tests edit nothing".to_string())
    }
}

/// A service with a project open, and the path of a file in it.
fn open_project(cx: &mut TestAppContext, label: &str) -> (Entity<LanguageServers>, PathBuf) {
    let project =
        std::env::temp_dir().join(format!("pulsar_lsp_forget_{label}_{}", std::process::id()));
    let file = project.join(format!("{label}.fgt"));
    let service = cx.new(LanguageServers::new);
    service.update(cx, |service, cx| {
        service.set_project(project, cx);
        service.set_check_debounce(Duration::from_millis(50));
    });
    (service, file)
}

/// [`open_project`], with its file checked with the text "closing".
fn checked_file(cx: &mut TestAppContext, label: &str) -> (Entity<LanguageServers>, PathBuf) {
    let (service, file) = open_project(cx, label);
    service.update(cx, |service, cx| service.check_source(&file, "closing", cx));
    wait_for_message(cx, &service, &file, "saw: closing");
    (service, file)
}

fn messages(
    cx: &mut TestAppContext,
    service: &Entity<LanguageServers>,
    file: &Path,
) -> Vec<String> {
    let store = service.read_with(cx, |service, _| service.diagnostics());
    store.read_with(cx, |store, _| {
        store
            .for_file(file)
            .iter()
            .map(|(_, diagnostic)| diagnostic.message.clone())
            .collect()
    })
}

/// Lets the debounce pass, then waits for the check to publish `message`.
fn wait_for_message(
    cx: &mut TestAppContext,
    service: &Entity<LanguageServers>,
    file: &Path,
    message: &str,
) {
    cx.executor().allow_parking();
    cx.executor().advance_clock(Duration::from_secs(1));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        let found = messages(cx, service, file);
        if found == [message] {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {message:?}, have {found:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn files_checked(cx: &mut TestAppContext, service: &Entity<LanguageServers>) -> usize {
    service.read_with(cx, |service, _| service.checked_files().len())
}

#[gpui::test]
fn closing_one_editor_checks_the_text_of_the_one_that_is_left(cx: &mut TestAppContext) {
    let (service, file) = checked_file(cx, "left");
    cx.set_global(EditHost(Arc::new(OpenEditor {
        path: file.clone(),
        text: "still open",
    })));

    service.update(cx, |service, cx| service.forget_source(&file, cx));
    assert!(
        messages(cx, &service, &file).is_empty(),
        "what the closed editor's text said is gone at once"
    );
    assert_eq!(files_checked(cx, &service), 1);
    wait_for_message(cx, &service, &file, "saw: still open");
}

#[gpui::test]
fn closing_the_only_editor_leaves_nothing_to_check(cx: &mut TestAppContext) {
    let (service, file) = checked_file(cx, "only");
    let assert_forgotten = |cx: &mut TestAppContext| {
        assert_eq!(files_checked(cx, &service), 0);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(files_checked(cx, &service), 0);
        assert!(messages(cx, &service, &file).is_empty());
    };

    service.update(cx, |service, cx| service.forget_source(&file, cx));
    assert_forgotten(cx);

    // The same when the editors that are left have only other files open.
    cx.set_global(EditHost(Arc::new(OpenEditor {
        path: file.with_file_name("b.fgt"),
        text: "another file",
    })));
    service.update(cx, |service, cx| service.check_source(&file, "closing", cx));
    wait_for_message(cx, &service, &file, "saw: closing");
    service.update(cx, |service, cx| service.forget_source(&file, cx));
    assert_forgotten(cx);
}

/// Whether a check of `file` is in flight.
fn check_runs(cx: &mut TestAppContext, service: &Entity<LanguageServers>, file: &Path) -> bool {
    service.read_with(cx, |service, _| {
        let files = service.checked_files();
        files.iter().any(|(path, _, runs)| path == file && *runs)
    })
}

/// Closes `file` while the check of `old` runs and opens it again with `new`.
fn reopen_during_check(
    cx: &mut TestAppContext,
    service: &Entity<LanguageServers>,
    file: &Path,
    old: &str,
    new: &str,
) {
    service.update(cx, |service, cx| service.check_source(file, old, cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(check_runs(cx, service, file));
    service.update(cx, |service, cx| {
        service.forget_source(file, cx);
        service.check_source(file, new, cx);
    });
}

/// Ends the check of `text`, the only one of `file` that can end, and lets the
/// service take its result.
fn end_check(cx: &mut TestAppContext, file: &Path, text: &str) {
    release(text);
    let name = file.file_name().unwrap().to_string_lossy();
    let title = format!("Check {}: {name}", LANGUAGE.display_name);
    let deadline = Instant::now() + Duration::from_secs(20);
    // The task is listed as finished only after it sent its result.
    while !editor_task_queue::global()
        .snapshots()
        .iter()
        .any(|task| task.title == title && task.finished_at.is_some())
    {
        assert!(
            Instant::now() < deadline,
            "the check of {text:?} never ended"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.run_until_parked();
}

#[gpui::test]
fn a_check_from_before_the_file_was_closed_says_nothing_about_the_reopened_one(
    cx: &mut TestAppContext,
) {
    let (service, file) = open_project(cx, "reopened");
    reopen_during_check(cx, &service, &file, "held: before closing", "reopened");

    // It ends while the new text still waits for its debounce.
    end_check(cx, &file, "held: before closing");
    let none: [String; 0] = [];
    assert_eq!(messages(cx, &service, &file), none);
    wait_for_message(cx, &service, &file, "saw: reopened");
}

#[gpui::test]
fn a_check_from_before_the_file_was_closed_does_not_end_the_one_of_the_reopened_file(
    cx: &mut TestAppContext,
) {
    let (service, file) = open_project(cx, "overlap");
    reopen_during_check(cx, &service, &file, "held: old", "held: new");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(check_runs(cx, &service, &file));

    end_check(cx, &file, "held: old");
    let none: [String; 0] = [];
    assert_eq!(messages(cx, &service, &file), none);
    assert!(
        check_runs(cx, &service, &file),
        "the check of the new text is still in flight"
    );
    release("held: new");
    wait_for_message(cx, &service, &file, "saw: held: new");
}
