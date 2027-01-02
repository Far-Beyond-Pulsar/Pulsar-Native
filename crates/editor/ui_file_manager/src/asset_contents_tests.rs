// Explicit imports: `gpui::*` has its own `test` macro, which shadows the
// built-in `#[test]` attribute.
use super::{Host, Ui};
use engine_fs::virtual_fs;
use gpui::{App, AppContext as _, Entity, TestAppContext};
use plugin_editor_api::asset_contents::{AssetCheck, AssetChecked, AssetContentRegistration};
use plugin_editor_api::{DocumentId, OpenContents, OpenContentsState, UndoService};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ui_asset_editor::document::{Document, Kind, Text};

/// An asset that is one number below 100.
struct Number;

fn number(text: &str) -> Result<u32, String> {
    let file: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    file["value"]
        .as_u64()
        .filter(|value| *value < 100)
        .map(|value| value as u32)
        .ok_or_else(|| "value: must be a number below 100".to_string())
}

fn written(value: u32) -> String {
    format!(r#"{{"value":{value}}}"#)
}

impl Kind<u32> for Number {
    const LOG_NAME: &'static str = "number";
    const START_OVER: &'static str = "start over";

    fn shared_fields() -> &'static [&'static str] {
        &["value"]
    }

    fn new_default() -> u32 {
        0
    }

    fn parse(text: &str) -> Result<(u32, Vec<String>), String> {
        Ok((number(text)?, Vec::new()))
    }

    fn to_text(asset: &u32) -> String {
        written(*asset)
    }

    fn text(_: Text<'_>) -> String {
        String::new()
    }
}

static NUMBER: AssetContentRegistration = AssetContentRegistration {
    origin: "test",
    file_type: "number",
    describe: String::new,
    check,
    saved: |_| {},
};

fn check(check: &AssetCheck<'_>) -> Result<AssetChecked, String> {
    Ok(AssetChecked {
        text: written(number(check.contents)?),
        warnings: Vec::new(),
    })
}

fn of_file(path: &Path) -> Option<&'static AssetContentRegistration> {
    path.extension()
        .is_some_and(|extension| extension == "number")
        .then_some(&NUMBER)
}

struct TestUi<'a>(RefCell<&'a mut TestAppContext>);

impl Ui for TestUi<'_> {
    fn run<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut App) -> R + Send + 'static,
    ) -> Result<R, String> {
        Ok(self.0.borrow_mut().update(work))
    }
}

struct Project {
    dir: tempfile::TempDir,
    file: PathBuf,
    undo: UndoService,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.number");
        virtual_fs::save_file(&file, written(1).as_bytes()).unwrap();
        Self {
            dir,
            file,
            undo: UndoService::default(),
        }
    }

    fn host<'a>(&self, cx: &'a mut TestAppContext) -> Host<TestUi<'a>> {
        Host {
            ui: TestUi(RefCell::new(cx)),
            project: self.dir.path().to_path_buf(),
            undo: self.undo.clone(),
            of_file,
            limit: super::LIMIT,
        }
    }

    /// The file open in an editor of the shared document.
    fn open(&self, cx: &mut TestAppContext) -> Entity<Document<Number, u32>> {
        let doc = cx.new(|cx| Document::open(Some(self.file.clone()), cx));
        cx.run_until_parked();
        doc.update(cx, |doc, _| doc.adopt_undo(&self.undo));
        doc
    }

    fn on_disk(&self) -> String {
        virtual_fs::read_to_string(&self.file).unwrap()
    }

    fn write(
        &self,
        cx: &mut TestAppContext,
        revision: &Value,
        value: u32,
    ) -> Result<Value, String> {
        self.host(cx)
            .write(&json!({"path": "a.number", "revision": revision, "contents": written(value)}))
    }

    fn read(&self, cx: &mut TestAppContext) -> Value {
        self.host(cx).read(&json!({"path": "a.number"})).unwrap()
    }
}

#[gpui::test]
fn a_file_that_is_not_open_is_saved(cx: &mut TestAppContext) {
    let project = Project::new();
    let before = project.read(cx);
    assert_eq!(before["contents"], written(1));
    assert_eq!(
        (&before["open"], &before["truncated"]),
        (&json!(false), &json!(false))
    );

    let answer = project.write(cx, &before["revision"], 2).unwrap();
    assert_eq!(
        (&answer["open"], &answer["unsaved"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(project.on_disk(), written(2));
    assert_eq!(answer["revision"], project.read(cx)["revision"]);
}

#[gpui::test]
fn an_open_file_is_changed_in_its_editor_and_can_be_undone(cx: &mut TestAppContext) {
    let project = Project::new();
    let doc = project.open(cx);
    doc.update(cx, |doc, cx| doc.edit("set", None, cx, |value| *value = 5));
    let before = project.read(cx);
    assert_eq!(before["contents"], written(5));
    assert_eq!(
        (&before["open"], &before["unsaved"]),
        (&json!(true), &json!(true))
    );

    let answer = project.write(cx, &before["revision"], 7).unwrap();
    assert_eq!(answer["unsaved"], true);
    assert_eq!(project.on_disk(), written(1), "the editor has not saved");
    doc.update(cx, |doc, cx| {
        assert_eq!(*doc.asset(), 7);
        doc.undo(cx);
        assert_eq!(*doc.asset(), 5, "one step, and the unsaved edit is kept");
        doc.redo(cx);
        assert_eq!(*doc.asset(), 7);
    });

    // Once the editor is closed, the file is the only copy.
    drop(doc);
    cx.run_until_parked();
    cx.update(|_| {});
    assert_eq!(project.read(cx)["open"], false);
}

#[gpui::test]
fn an_old_revision_and_wrong_contents_change_nothing(cx: &mut TestAppContext) {
    let project = Project::new();
    let seen = project.read(cx)["revision"].clone();

    let error = project.write(cx, &seen, 200).unwrap_err();
    assert!(error.contains("value:"), "{error}");
    assert_eq!(project.on_disk(), written(1));

    virtual_fs::save_file(&project.file, written(3).as_bytes()).unwrap();
    let error = project.write(cx, &seen, 2).unwrap_err();
    assert!(error.contains("changed since"), "{error}");
    assert_eq!(project.on_disk(), written(3));

    let doc = project.open(cx);
    let seen = project.read(cx)["revision"].clone();
    doc.update(cx, |doc, cx| doc.edit("set", None, cx, |value| *value = 4));
    assert!(project.write(cx, &seen, 2).is_err());
    doc.read_with(cx, |doc, _| assert_eq!(*doc.asset(), 4));
}

#[gpui::test]
fn a_type_nobody_registered_and_a_path_outside_are_refused(cx: &mut TestAppContext) {
    let project = Project::new();
    virtual_fs::save_file(&project.dir.path().join("a.other"), b"{}").unwrap();
    let error = project
        .host(cx)
        .read(&json!({"path": "a.other"}))
        .unwrap_err();
    assert!(error.contains("asset_content_types"), "{error}");

    let outside = Project::new();
    let named = json!({"path": outside.file.to_string_lossy(), "revision": "0", "contents": "{}"});
    for error in [
        project.host(cx).read(&named).unwrap_err(),
        project.host(cx).write(&named).unwrap_err(),
    ] {
        assert!(error.contains("outside the open project"), "{error}");
    }
    assert_eq!(outside.on_disk(), written(1));
}

#[gpui::test]
fn a_write_that_gave_up_waiting_never_happens(cx: &mut TestAppContext) {
    let project = Project::new();
    let seen = project.read(cx)["revision"].clone();
    // Hold the file's place in the write queue.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holding = editor_task_queue::writes::write_to(
        vec![project.file.clone()],
        "Holding".to_string(),
        move || held.recv().ok(),
    );
    let mut host = project.host(cx);
    host.limit = std::time::Duration::ZERO;
    let error = host
        .write(&json!({"path": "a.number", "revision": seen, "contents": written(2)}))
        .unwrap_err();
    assert!(error.contains("nothing was written"), "{error}");

    release.send(()).unwrap();
    smol::block_on(holding).unwrap();
    // A later job for the same file runs after the one that gave up.
    smol::block_on(editor_task_queue::writes::write_to(
        vec![project.file.clone()],
        "After".to_string(),
        || (),
    ))
    .unwrap();
    assert_eq!(project.on_disk(), written(1));
}

/// An editor that takes a replacement it cannot undo.
struct NoUndo(std::sync::Mutex<String>);

impl OpenContents for NoUndo {
    fn state(&self, _: &mut App) -> Result<OpenContentsState, String> {
        Ok(OpenContentsState {
            text: self.0.lock().unwrap().clone(),
            unsaved: true,
            cannot_undo: true,
        })
    }

    fn replace(&self, _: &str, contents: &str, _: &mut App) -> Result<(), String> {
        *self.0.lock().unwrap() = contents.to_string();
        Ok(())
    }
}

#[gpui::test]
fn an_editor_that_cannot_undo_is_named_in_the_answer(cx: &mut TestAppContext) {
    let project = Project::new();
    let editor: Arc<dyn OpenContents> = Arc::new(NoUndo(written(1).into()));
    project
        .undo
        .register_contents(&DocumentId::for_path(&project.file), &editor);
    let before = project.read(cx);
    assert_eq!(before["undoable"], false);

    let answer = project.write(cx, &before["revision"], 2).unwrap();
    assert_eq!(answer["undoable"], false);
    let note = answer["note"].as_str().unwrap();
    assert!(note.contains("cannot be undone"), "{note}");
    assert_eq!(project.on_disk(), written(1));
}

#[gpui::test]
fn a_write_while_a_save_runs_stays_unsaved(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let project = Project::new();
    let doc = project.open(cx);
    doc.update(cx, |doc, cx| doc.edit("set", None, cx, |value| *value = 5));
    let seen = project.read(cx)["revision"].clone();
    doc.update(cx, |doc, cx| doc.save(cx));
    project.write(cx, &seen, 7).unwrap();

    ui_common::document_io::wait_for_writes();
    cx.run_until_parked();
    doc.read_with(cx, |doc, _| {
        assert_eq!((*doc.asset(), doc.is_dirty()), (7, true));
    });
    assert_eq!(project.on_disk(), written(5));
}

#[gpui::test]
fn a_write_during_a_drag_is_refused(cx: &mut TestAppContext) {
    let project = Project::new();
    let doc = project.open(cx);
    let before = doc.read_with(cx, |doc, _| doc.snapshot());
    doc.update(cx, |doc, cx| doc.live(cx, |value| *value = 5));
    let seen = project.read(cx)["revision"].clone();
    let error = project.write(cx, &seen, 7).unwrap_err();
    assert!(error.contains("dragging"), "{error}");
    doc.update(cx, |doc, cx| {
        doc.commit_gesture(before, "set", cx);
        doc.undo(cx);
        assert_eq!(*doc.asset(), 1);
    });
}

#[gpui::test]
fn a_write_is_refused_while_the_editor_asks_about_the_disk(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let project = Project::new();
    let doc = project.open(cx);
    doc.update(cx, |doc, cx| doc.edit("set", None, cx, |value| *value = 5));
    std::fs::write(&project.file, written(3)).unwrap();
    doc.update(cx, |doc, cx| doc.save(cx));
    ui_common::document_io::wait_for_writes();
    cx.run_until_parked();
    assert!(doc.read_with(cx, |doc, _| doc.changed_on_disk()));

    let seen = project.read(cx)["revision"].clone();
    let error = project.write(cx, &seen, 7).unwrap_err();
    assert!(error.contains("changed on disk"), "{error}");
    doc.read_with(cx, |doc, _| assert_eq!(*doc.asset(), 5));
}
