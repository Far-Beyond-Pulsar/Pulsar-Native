// Explicit imports: `super::*` would pull in `gpui::*`, whose own `test` macro
// shadows the built-in `#[test]` attribute.
use super::{check_not_newer, Document, Kind, Status, Text};
use engine_fs::virtual_fs;
use futures::FutureExt as _;
use gpui::{AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;

/// An asset that is one number, written as `{"version":1,"value":n}`.
struct Number;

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
        let file: serde_json::Value =
            serde_json::from_str(text).map_err(|error| error.to_string())?;
        let value = file["value"].as_u64().ok_or("no value")?;
        Ok((value as u32, Vec::new()))
    }

    fn to_text(asset: &u32) -> String {
        format!(r#"{{"version":1,"value":{asset}}}"#)
    }

    fn format() -> Option<(&'static str, u32)> {
        Some(("version", 1))
    }

    fn text(_: Text<'_>) -> String {
        String::new()
    }
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("asset_editor_{}_{name}", std::process::id()))
}

fn write(path: &std::path::Path, text: &str) {
    virtual_fs::save_file(path, text.as_bytes()).unwrap();
}

/// A document whose file has been read.
fn open(cx: &mut TestAppContext, path: PathBuf) -> Entity<Document<Number, u32>> {
    let doc = cx.new(|cx| Document::open(Some(path), cx));
    cx.run_until_parked();
    doc
}

#[gpui::test]
fn edits_with_one_key_undo_as_one_step(cx: &mut TestAppContext) {
    let doc = cx.new(|cx| Document::<Number, u32>::open(None, cx));
    doc.update(cx, |d, cx| {
        d.merge_all_same_key_edits();
        d.edit("set", Some("value"), cx, |v| *v = 1);
        d.edit("set", Some("value"), cx, |v| *v = 2);
        d.undo(cx);
        assert_eq!((*d.asset(), d.can_undo(), d.is_dirty()), (0, false, false));
        d.redo(cx);
        assert_eq!((*d.asset(), d.is_dirty()), (2, true));
    });
}

#[gpui::test]
fn reverting_a_file_that_is_gone_keeps_the_unsaved_work(cx: &mut TestAppContext) {
    let path = temp("gone");
    write(&path, r#"{"value":1}"#);
    let doc = open(cx, path.clone());
    doc.update(cx, |d, cx| d.edit("set", None, cx, |v| *v = 2));
    virtual_fs::delete_path(&path).unwrap();
    doc.update(cx, |d, cx| d.revert(cx));
    cx.run_until_parked();
    doc.read_with(cx, |d, _| {
        assert_eq!((*d.asset(), d.is_dirty(), d.can_undo()), (2, true, true));
        assert_ne!(d.status(), Some(&Status::Reverted));
    });
}

#[test]
fn a_file_from_a_newer_version_is_not_written_over() {
    let path = temp("newer");
    let _ = virtual_fs::delete_path(&path);
    let format = Some(("version", 1));
    assert!(check_not_newer(&path, format).is_ok());
    write(&path, r#"{"version":2}"#);
    assert!(check_not_newer(&path, format).is_err());
    assert!(check_not_newer(&path, None).is_ok());
    write(&path, r#"{"version":1}"#);
    assert!(check_not_newer(&path, format).is_ok());
    let _ = virtual_fs::delete_path(&path);
}

fn read(path: &std::path::Path) -> String {
    virtual_fs::read_to_string(path).unwrap()
}

/// Let the writes, and what hears of them, finish.
fn settle(cx: &mut TestAppContext) {
    cx.run_until_parked();
    ui_common::document_io::wait_for_writes();
    cx.run_until_parked();
}

/// A document with an unsaved 2 over a file that says 1, which then becomes 7
/// behind the editor's back.
fn changed_under(cx: &mut TestAppContext, name: &str) -> (PathBuf, Entity<Document<Number, u32>>) {
    cx.executor().allow_parking();
    let path = temp(name);
    engine_fs::virtual_fs::write_file(&path, br#"{"value":1}"#).unwrap();
    let doc = open(cx, path.clone());
    doc.update(cx, |d, cx| d.edit("set", None, cx, |v| *v = 2));
    engine_fs::virtual_fs::write_file(&path, br#"{"value":7}"#).unwrap();
    (path, doc)
}

fn save(cx: &mut TestAppContext, doc: &Entity<Document<Number, u32>>) -> Result<(), String> {
    let saved = doc.update(cx, |d, cx| d.save_then(cx));
    settle(cx);
    saved.now_or_never().unwrap()
}

#[gpui::test]
fn a_save_over_a_changed_file_writes_nothing_and_asks(cx: &mut TestAppContext) {
    let (path, doc) = changed_under(cx, "asks");
    assert!(save(cx, &doc).is_err());
    assert_eq!(read(&path), r#"{"value":7}"#);
    doc.read_with(cx, |d, _| {
        assert!(d.changed_on_disk() && d.is_dirty());
        assert_eq!(*d.asset(), 2);
    });
    // Saving again is no answer.
    assert!(save(cx, &doc).is_err());
    assert_eq!(read(&path), r#"{"value":7}"#);

    doc.update(cx, |d, cx| d.cancel_save(cx));
    assert!(!doc.read_with(cx, |d, _| d.changed_on_disk()));
    assert_eq!(read(&path), r#"{"value":7}"#);
    assert!(save(cx, &doc).is_err(), "the next save asks again");
    assert!(doc.read_with(cx, |d, _| d.changed_on_disk()));
}

#[gpui::test]
fn keep_mine_writes_over_the_version_asked_about_only(cx: &mut TestAppContext) {
    let (path, doc) = changed_under(cx, "mine");
    assert!(save(cx, &doc).is_err());
    engine_fs::virtual_fs::write_file(&path, br#"{"value":8}"#).unwrap();
    doc.update(cx, |d, cx| d.keep_mine(cx));
    settle(cx);
    assert_eq!(read(&path), r#"{"value":8}"#, "a newer version asks again");
    assert!(doc.read_with(cx, |d, _| d.changed_on_disk()));

    doc.update(cx, |d, cx| d.keep_mine(cx));
    settle(cx);
    assert_eq!(read(&path), r#"{"version":1,"value":2}"#);
    doc.read_with(cx, |d, _| {
        assert!(!d.changed_on_disk() && !d.is_dirty());
    });
}

#[gpui::test]
fn load_theirs_takes_the_file_and_writes_nothing(cx: &mut TestAppContext) {
    let (path, doc) = changed_under(cx, "theirs");
    assert!(save(cx, &doc).is_err());
    doc.update(cx, |d, cx| d.load_theirs(cx));
    settle(cx);
    assert_eq!(read(&path), r#"{"value":7}"#);
    doc.read_with(cx, |d, _| {
        assert_eq!((*d.asset(), d.is_dirty(), d.can_undo()), (7, false, false));
        assert!(!d.changed_on_disk());
    });
}

#[gpui::test]
fn saves_one_after_another_do_not_ask(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let path = temp("twice");
    let doc = open(cx, path.clone());
    let both = doc.update(cx, |d, cx| {
        d.edit("set", None, cx, |v| *v = 2);
        let first = d.save_then(cx);
        d.edit("set", None, cx, |v| *v = 3);
        (first, d.save_then(cx))
    });
    settle(cx);
    assert_eq!(both.0.now_or_never().unwrap(), Ok(()));
    assert_eq!(both.1.now_or_never().unwrap(), Ok(()));
    assert_eq!(read(&path), r#"{"version":1,"value":3}"#);
    assert!(!doc.read_with(cx, |d, _| d.is_dirty()));
}

#[gpui::test]
fn only_a_document_with_nothing_unsaved_follows_the_file(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let path = temp("follow");
    engine_fs::virtual_fs::write_file(&path, br#"{"value":1}"#).unwrap();
    let doc = open(cx, path.clone());
    engine_fs::virtual_fs::write_file(&path, br#"{"value":5}"#).unwrap();
    doc.update(cx, |d, cx| d.look_again(cx));
    settle(cx);
    doc.read_with(cx, |d, _| {
        assert_eq!((*d.asset(), d.is_dirty()), (5, false));
    });

    // Half written: what is shown stays.
    engine_fs::virtual_fs::write_file(&path, br#"{"val"#).unwrap();
    doc.update(cx, |d, cx| d.look_again(cx));
    settle(cx);
    doc.read_with(cx, |d, _| {
        assert_eq!((*d.asset(), d.unreadable()), (5, None));
    });

    doc.update(cx, |d, cx| d.edit("set", None, cx, |v| *v = 6));
    engine_fs::virtual_fs::write_file(&path, br#"{"value":9}"#).unwrap();
    doc.update(cx, |d, cx| d.look_again(cx));
    settle(cx);
    doc.read_with(cx, |d, _| {
        assert_eq!((*d.asset(), d.is_dirty()), (6, true));
    });
}

#[gpui::test]
fn a_change_seen_over_unsaved_work_is_asked_about_at_once(cx: &mut TestAppContext) {
    let (path, doc) = changed_under(cx, "seen");
    doc.update(cx, |d, cx| d.look_again(cx));
    settle(cx);
    assert!(doc.read_with(cx, |d, _| d.changed_on_disk()));

    // Dismissed: looking again at the same version is no new question.
    doc.update(cx, |d, cx| d.cancel_save(cx));
    doc.update(cx, |d, cx| d.look_again(cx));
    settle(cx);
    assert!(!doc.read_with(cx, |d, _| d.changed_on_disk()));
    assert!(save(cx, &doc).is_err(), "a save asks again");

    // Put back as it was read.
    virtual_fs::write_file(&path, br#"{"value":1}"#).unwrap();
    doc.update(cx, |d, cx| d.look_again(cx));
    settle(cx);
    doc.read_with(cx, |d, _| {
        assert_eq!((d.changed_on_disk(), *d.asset()), (false, 2));
    });
}

#[gpui::test]
fn a_newer_file_is_read_only_and_cannot_be_started_over(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let path = temp("newer_open");
    write(&path, r#"{"version":2}"#);
    let doc = open(cx, path.clone());
    doc.update(cx, |d, cx| {
        assert!(d.is_newer() && !d.is_open());
        d.start_fresh(cx);
        d.edit("set", None, cx, |v| *v = 3);
        assert_eq!((*d.asset(), d.can_save()), (0, false));
    });
    assert_eq!(read(&path), r#"{"version":2}"#);
}
