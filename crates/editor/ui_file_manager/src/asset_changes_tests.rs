// Explicit imports: `gpui::*` has its own `test` macro, which shadows the
// built-in `#[test]` attribute.
use super::{Host, Ui};
use gpui::{AnyWindowHandle, App, AppContext as _, Empty, TestAppContext};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use ui_common::file_tabs::{self, FileTabs};

struct TestUi<'a>(RefCell<&'a mut TestAppContext>);

impl Ui for TestUi<'_> {
    fn run<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut App) -> R + Send + 'static,
    ) -> Result<R, String> {
        Ok(self.0.borrow_mut().update(work))
    }
}

/// An editor that has every path under `held` open.
struct Holds(PathBuf);

impl FileTabs for Holds {
    fn rename_refused(&self, path: &Path, _: &App) -> Option<String> {
        self.0
            .starts_with(path)
            .then(|| "it is open in an editor".to_string())
    }

    fn update_refused(&self, users: &[PathBuf], _: &App) -> Option<String> {
        users
            .contains(&self.0)
            .then(|| "a user of it is open in an editor".to_string())
    }

    fn renamed(&self, _: &Path, _: &Path, _: &mut App) {}
}

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(root: &Path, relative: &str) -> String {
    std::fs::read_to_string(root.join(relative)).unwrap()
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "assets/things/Rock.thing", "{}");
    write(root, "assets/things/tree.thing", "{}");
    write(root, "maps/two.level", r#"{"thing":"things/Rock.thing"}"#);
    dir
}

fn host<'a>(root: &Path, cx: &'a mut TestAppContext) -> Host<TestUi<'a>> {
    Host {
        ui: TestUi(RefCell::new(cx)),
        project: root.to_path_buf(),
    }
}

fn open_in_an_editor(held: PathBuf, cx: &mut TestAppContext) {
    let window: AnyWindowHandle = cx.add_window(|_, _| Empty).into();
    cx.update(|cx| file_tabs::install(Holds(held), window, cx));
}

#[gpui::test]
fn a_rename_gives_the_users_the_new_path(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root = dir.path();
    let arguments = json!({"path": "assets/things/Rock.thing", "to": "assets/stones/Stone.thing"});
    let mut checked = arguments.clone();
    checked["check_only"] = json!(true);

    let tools = host(root, cx);
    let would = tools.move_asset(&checked).unwrap();
    assert_eq!(would["updated"], json!(["maps/two.level"]));
    assert!(root.join("assets/things/Rock.thing").exists());
    assert!(!root.join("assets/stones").exists());

    let done = tools.move_asset(&arguments).unwrap();
    assert_eq!(done["updated"], json!(["maps/two.level"]));
    assert_eq!(done["failed"], json!([]));
    assert!(root.join("assets/stones/Stone.thing").exists());
    assert!(!root.join("assets/things/Rock.thing").exists());
    assert_eq!(
        read(root, "maps/two.level"),
        r#"{"thing":"stones/Stone.thing"}"#
    );
}

#[gpui::test]
fn a_move_that_cannot_be_done_changes_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root = dir.path();
    {
        let tools = host(root, cx);
        let refused = |path: &str, to: &str| {
            tools
                .move_asset(&json!({"path": path, "to": to}))
                .unwrap_err()
        };
        let rock = "assets/things/Rock.thing";
        assert!(refused(rock, "assets/things/tree.thing").contains("already exists"));
        assert!(refused(rock, "../Rock.thing").contains("outside"));
        assert!(refused(rock, ".pulsar/trash/Rock.thing").contains("hidden"));
        assert!(refused(rock, rock).contains("already is"));
        refused(rock, "maps/two.level/Rock.thing");
        assert!(refused("assets", "assets/things/all").contains("into itself"));
        assert!(refused("assets/none.thing", "assets/b.thing").contains("does not exist"));
    }
    // Open itself, then open as a user of what would move.
    for (held, said) in [
        ("assets/things/Rock.thing", "it is open"),
        ("maps/two.level", "a user of it"),
    ] {
        open_in_an_editor(root.join(held), cx);
        let error = host(root, cx)
            .move_asset(&json!({"path": "assets/things/Rock.thing", "to": "assets/a.thing"}))
            .unwrap_err();
        assert!(error.contains(said), "{error}");
    }
    assert!(root.join("assets/things/Rock.thing").exists());
    assert_eq!(
        read(root, "maps/two.level"),
        r#"{"thing":"things/Rock.thing"}"#
    );
}

#[gpui::test]
fn a_delete_goes_to_the_trash_and_asks_about_users(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root = dir.path();
    let tools = host(root, cx);
    let rock = json!(["assets/things/Rock.thing"]);

    let error = tools.delete(&json!({ "paths": rock })).unwrap_err();
    assert!(error.contains("maps/two.level"), "{error}");
    assert!(root.join("assets/things/Rock.thing").exists());

    let would = tools
        .delete(&json!({"paths": rock, "force": true, "check_only": true}))
        .unwrap();
    assert_eq!(would["used_by"], json!(["maps/two.level"]));
    assert!(would.get("trash").is_none());
    assert!(root.join("assets/things/Rock.thing").exists());

    let done = tools
        .delete(&json!({"paths": rock, "force": true}))
        .unwrap();
    assert_eq!(done["deleted"], rock);
    assert!(!root.join("assets/things/Rock.thing").exists());
    let trash = done["trash"].as_str().unwrap();
    assert!(trash.starts_with(".pulsar/trash/"), "{trash}");
    assert_eq!(
        read(root, &format!("{trash}/assets/things/Rock.thing")),
        "{}"
    );

    // What is in the trash stays there.
    let inside: Value = json!([format!("{trash}/assets/things/Rock.thing")]);
    let error = tools
        .delete(&json!({"paths": inside, "force": true}))
        .unwrap_err();
    assert!(error.contains("hidden"), "{error}");
    assert_eq!(
        read(root, &format!("{trash}/assets/things/Rock.thing")),
        "{}"
    );
}

#[gpui::test]
fn a_flag_that_is_not_true_or_false_does_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root = dir.path();
    let tools = host(root, cx);
    let error = tools
        .delete(&json!({"paths": ["maps/two.level"], "check_only": "true"}))
        .unwrap_err();
    assert!(error.contains("check_only"), "{error}");
    assert!(root.join("maps/two.level").exists());
}

#[cfg(unix)]
#[gpui::test]
fn a_link_is_deleted_itself(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root = dir.path();
    std::os::unix::fs::symlink(root.join("maps"), root.join("linked")).unwrap();
    let tools = host(root, cx);
    tools.delete(&json!({"paths": ["linked"]})).unwrap();
    assert!(root.join("linked").symlink_metadata().is_err());
    assert!(root.join("maps/two.level").exists());
}

#[gpui::test]
fn a_delete_of_several_is_all_or_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root = dir.path();
    open_in_an_editor(root.join("assets/things/tree.thing"), cx);
    let tools = host(root, cx);
    let error = tools
        .delete(&json!({"paths": ["maps/two.level", "assets/things/tree.thing"]}))
        .unwrap_err();
    assert!(error.contains("open in an editor"), "{error}");
    let error = tools
        .delete(&json!({"paths": ["maps/two.level", "assets/none.thing"]}))
        .unwrap_err();
    assert!(error.contains("does not exist"), "{error}");
    assert!(root.join("maps/two.level").exists());
    assert!(tools.delete(&json!({"paths": []})).is_err());
}
