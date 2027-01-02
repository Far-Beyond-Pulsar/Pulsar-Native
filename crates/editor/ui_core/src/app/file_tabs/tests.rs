use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    div, AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    Focusable, IntoElement, Render, TestAppContext, Window, WindowOptions,
};
use ui::dock::{LazyPanel, Panel, PanelEvent, PanelState, PanelView, TabPanel};
use ui_common::file_tabs::FileTabs as _;
use ui_file_manager::FileManagerDrawer;

use super::renamed_path;
use crate::app::PulsarApp;

/// A stand-in editor of one file.
struct Page {
    name: &'static str,
    file: Option<PathBuf>,
    unsaved: bool,
    focus: FocusHandle,
}

impl EventEmitter<PanelEvent> for Page {}

impl Focusable for Page {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for Page {
    fn panel_name(&self) -> &'static str {
        self.name
    }
    fn panel_file_path(&self, _: &App) -> Option<PathBuf> {
        self.file.clone()
    }
    fn tab_unsaved(&self, _: &App) -> bool {
        self.unsaved
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The editor window on a project of `files`.
struct Editor {
    project: tempfile::TempDir,
    window: AnyWindowHandle,
    drawer: Entity<FileManagerDrawer>,
    tabs: Entity<TabPanel>,
}

impl Editor {
    fn open(cx: &mut TestAppContext, files: &[&str]) -> Self {
        // As the engine binary does at startup, for the window's HTTP clients.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        engine_state::EngineContext::new().set_global();
        cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
        });
        cx.executor().allow_parking();
        let project = tempfile::tempdir().unwrap();
        for file in files {
            let path = project.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
        let root = project.path().to_path_buf();
        let mut parts = None;
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| {
                let view = cx.new(|cx| {
                    let mut app = PulsarApp::new_internal(Some(root), false, window, cx);
                    app.state.shown_welcome_notification = true;
                    app
                });
                let state = &view.read(cx).state;
                parts = Some((state.file_manager_drawer.clone(), state.center_tabs.clone()));
                cx.new(|cx| ui::Root::new(view.into(), window, cx))
            })
            .expect("window")
        });
        cx.run_until_parked();
        let (drawer, tabs) = parts.unwrap();
        Self {
            project,
            window: window.into(),
            drawer,
            tabs,
        }
    }

    fn path(&self, file: &str) -> PathBuf {
        file.split('/')
            .fold(self.project.path().to_path_buf(), |path, part| {
                path.join(part)
            })
    }

    fn add(&self, cx: &mut TestAppContext, change: impl FnOnce(&mut Page)) -> Entity<Page> {
        let page = cx.new(|cx| Page {
            name: "Test Editor",
            file: None,
            unsaved: false,
            focus: cx.focus_handle(),
        });
        page.update(cx, |page, _| change(page));
        self.add_panel(cx, Arc::new(page.clone()));
        page
    }

    /// A tab that was not shown yet.
    fn add_sleeping(&self, cx: &mut TestAppContext, file: &str) {
        let state = PanelState::default().with_file(self.path(file).to_string_lossy());
        let panel = cx.update(|cx| LazyPanel::sleeping(state, Arc::new(|_, _, _| None), cx));
        self.add_panel(cx, panel);
    }

    fn add_panel(&self, cx: &mut TestAppContext, panel: Arc<dyn PanelView>) {
        cx.update_window(self.window, |_, window, cx| {
            self.tabs
                .update(cx, |tabs, cx| tabs.add_panel(panel, window, cx))
        })
        .unwrap();
    }

    /// Rename in the drawer, from inside the window's update as a click does.
    fn rename(&self, cx: &mut TestAppContext, from: &str, to: &str) -> Result<PathBuf, String> {
        let from = self.path(from);
        let renamed = cx
            .update_window(self.window, |_, _, cx| {
                self.drawer
                    .update(cx, |drawer, cx| drawer.rename_path(&from, to, cx))
            })
            .unwrap();
        cx.run_until_parked();
        renamed
    }

    #[track_caller]
    fn assert_tabs(&self, cx: &mut TestAppContext, files: &[&str], active: usize) {
        let (open, shown) = cx.read(|cx| {
            let tabs = self.tabs.read(cx);
            let files: Vec<_> = tabs
                .all_panels()
                .iter()
                .map(|panel| panel.panel_file_path(cx))
                .collect();
            (files, tabs.active_tab_index())
        });
        let files: Vec<_> = files.iter().map(|file| Some(self.path(file))).collect();
        assert_eq!(open, files);
        assert_eq!(shown, Some(active));
    }
}

#[gpui::test]
fn tabs_whose_editor_is_not_built_follow_a_renamed_file_and_folder(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    let files = ["a.mat", "Maps/b.level", "c.mat"];
    let editor = Editor::open(cx, &[&files[..], &["shown.mat"]].concat());
    for file in files {
        editor.add_sleeping(cx, file);
    }
    let shown = editor.path("shown.mat");
    let page = editor.add(cx, |page| page.file = Some(shown));
    let list = cx.new(|cx| cx.focus_handle());
    let list = list.read_with(cx, |list, _| list.clone());
    cx.update_window(editor.window, |_, window, cx| window.focus(&list, cx))
        .unwrap();

    editor.rename(cx, "a.mat", "a2.mat").unwrap();
    editor.rename(cx, "Maps", "Levels").unwrap();
    editor.rename(cx, "a2.mat", "a3.mat").unwrap();
    editor.assert_tabs(cx, &["a3.mat", "Levels/b.level", "c.mat", "shown.mat"], 3);
    let tabs = cx.read(|cx| editor.tabs.read(cx).all_panels());
    assert_eq!(tabs[3].view().entity_id(), page.entity_id());
    cx.update_window(editor.window, |_, window, cx| {
        assert_eq!(window.focused(cx), Some(list), "the focus stays")
    })
    .unwrap();
}

#[gpui::test]
fn a_file_open_in_an_editor_keeps_its_name(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    let editor = Editor::open(cx, &["Maps/b.level", "Old/x.txt", "c.txt"]);
    let (file, maps, old, c) = (
        editor.path("Maps/b.level"),
        editor.path("Maps"),
        editor.path("Old"),
        editor.path("c.txt"),
    );
    editor.add(cx, |page| page.file = Some(file.clone()));

    for (from, to) in [("Maps/b.level", "c.level"), ("Maps", "Levels")] {
        let refused = editor.rename(cx, from, to).unwrap_err();
        assert!(refused.contains("b.level"), "says which file: {refused}");
        assert!(refused.contains("another"), "the last tab stays: {refused}");
    }
    cx.update_window(editor.window, |_, window, cx| {
        editor.drawer.update(cx, |drawer, cx| {
            drawer.handle_drop_on_folder_new(&old, std::slice::from_ref(&maps), window, cx);
            drawer.handle_external_drop_on_folder(&old, std::slice::from_ref(&file), window, cx);
            assert!(!old.join("b.level").exists(), "nor copied");
            drawer.set_clipboard(vec![maps.clone()], true);
            assert!(drawer.paste_into(&old, cx).is_empty());
            // It is in the folder already: no reason to keep the other one.
            drawer.handle_drop_on_folder_new(&maps, &[file.clone(), c.clone()], window, cx);
        })
    })
    .unwrap();
    // What uses the file is looked for before it moves.
    for _ in 0..500 {
        cx.run_until_parked();
        if maps.join("c.txt").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(file.exists() && maps.join("c.txt").exists());
    assert!(!old.join("Maps").exists());
    editor.assert_tabs(cx, &["Maps/b.level"], 0);

    let panel = cx.read(|cx| editor.tabs.read(cx).all_panels().remove(0));
    cx.update_window(editor.window, |_, window, cx| {
        editor
            .tabs
            .update(cx, |tabs, cx| tabs.remove_panel(panel, window, cx));
        // Still on the clipboard.
        editor.drawer.update(cx, |drawer, cx| {
            assert_eq!(drawer.paste_into(&old, cx), [old.join("Maps")]);
        })
    })
    .unwrap();
    cx.run_until_parked();
    // Messages hide themselves: a timer holds them until then.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
}

#[gpui::test]
fn an_open_document_that_uses_a_file_holds_its_name(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    let door = ["Door.class/class.json", "Door.class/prefab.json"];
    let files = ["one.level", "two.mat", "three.mat", door[0], door[1]];
    let editor = Editor::open(cx, &files);
    let refused = |cx: &mut TestAppContext, user: &str| {
        let user = editor.path(user);
        cx.read(|cx| super::DockTabs.update_refused(&[user], cx))
    };
    editor.add_sleeping(cx, "three.mat");
    let level = editor.path("one.level");
    let level = editor.add(cx, |page| page.file = Some(level));
    for file in ["two.mat", "Door.class/class.json"] {
        let file = editor.path(file);
        editor.add(cx, |page| page.file = Some(file));
    }
    assert_eq!(
        refused(cx, "three.mat"),
        None,
        "it is read when it is shown"
    );
    assert_eq!(refused(cx, "one.level"), None, "it follows its files");
    level.update(cx, |page, _| page.unsaved = true);
    let reason = refused(cx, "one.level").expect("it would be saved with the old path");
    assert!(
        reason.contains("one.level") && reason.contains("save"),
        "{reason}"
    );
    let reason = refused(cx, "two.mat").expect("an editor does not follow its file");
    assert!(
        reason.contains("two.mat") && reason.contains("close"),
        "{reason}"
    );
    assert!(refused(cx, door[1]).is_some(), "its class is open");
}

#[gpui::test]
fn a_tab_that_was_not_shown_yet_keeps_its_file_from_a_delete(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    let editor = Editor::open(cx, &["ui/a.widget", "ui/b.widget"]);
    editor.add_sleeping(cx, "ui/a.widget");
    for path in ["ui/a.widget", "ui"] {
        let path = editor.path(path);
        let refused = cx.read(|cx| super::DockTabs.delete_refused(&path, cx));
        let refused = refused.expect("its tab holds it");
        assert!(refused.contains("a.widget"), "{refused}");
        // It would follow a rename.
        assert_eq!(
            cx.read(|cx| super::DockTabs.rename_refused(&path, cx)),
            None
        );
    }
    let other = editor.path("ui/b.widget");
    assert_eq!(
        cx.read(|cx| super::DockTabs.delete_refused(&other, cx)),
        None
    );
}

#[gpui::test]
fn an_open_class_keeps_every_file_in_it(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    let files = ["Door.class/class.json", "Door.class/prefab.json", "a.mat"];
    let editor = Editor::open(cx, &files);
    let file = editor.path(files[0]);
    editor.add(cx, |page| page.file = Some(file));
    let inner = editor.path(files[1]);
    assert!(cx.read(|cx| super::DockTabs.delete_refused(&inner, cx)).is_some());
    assert!(cx.read(|cx| super::DockTabs.rename_refused(&inner, cx)).is_some());
    let other = editor.path(files[2]);
    assert_eq!(cx.read(|cx| super::DockTabs.delete_refused(&other, cx)), None);
}

/// They keep their text and history: the code editor moves them itself.
#[gpui::test]
fn a_code_editor_tab_is_not_built_again(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    let editor = Editor::open(cx, &["a.rs"]);
    let file = editor.path("a.rs");
    let page = editor.add(cx, |page| {
        page.name = "Script Editor";
        page.file = Some(file);
    });
    editor.rename(cx, "a.rs", "b.rs").unwrap();
    let tabs = cx.read(|cx| editor.tabs.read(cx).all_panels());
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].view().entity_id(), page.entity_id());
}

#[test]
fn only_the_file_and_what_is_in_the_folder_get_a_new_path() {
    let renamed =
        |file: &str, from: &str| renamed_path(Path::new(file), Path::new(from), Path::new("p/New"));
    assert_eq!(renamed("p/Old", "p/Old"), Some(PathBuf::from("p/New")));
    assert_eq!(
        renamed("p/Old/a/b.txt", "p/Old/"),
        Some(Path::new("p/New").join("a").join("b.txt"))
    );
    assert_eq!(renamed("p/Older/b.txt", "p/Old"), None);
    assert_eq!(renamed("p", "p/Old"), None);
}
