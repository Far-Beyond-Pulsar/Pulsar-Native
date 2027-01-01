// Explicit imports: `super::*` would pull in `gpui::*`, whose own `test` macro
// shadows the built-in `#[test]` attribute.
use super::{check_not_newer, Document, Kind, Status, Text};
use engine_fs::virtual_fs;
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
