use std::sync::Mutex;

use gpui::{AppContext as _, Context, Entity, TestAppContext, VisualTestContext, Window};
use pulsar_lsp::{path_key, LspTextEdit};
use ui::ContextModal as _;

use super::*;
use crate::components::FileManagerDrawer;
use crate::utils::history::{handle_redo, handle_undo};

struct Tab {
    path: PathBuf,
    unsaved: bool,
}

/// Stands in for the code editor: tabs follow a rename and close on a delete,
/// unless they have unsaved edits.
#[derive(Default)]
struct Tabs(Mutex<Vec<Tab>>);

impl Tabs {
    fn open(&self, path: PathBuf, unsaved: bool) {
        self.0.lock().unwrap().push(Tab { path, unsaved });
    }

    fn paths(&self) -> Vec<PathBuf> {
        let tabs = self.0.lock().unwrap();
        tabs.iter().map(|tab| tab.path.clone()).collect()
    }
}

impl BufferEdits<App> for Tabs {
    fn text(&self, path: &Path, _: &mut App) -> Option<String> {
        let open = |tab: &PathBuf| path_key(tab) == path_key(path);
        self.paths().iter().any(open).then(String::new)
    }

    fn open_in(&self, path: &Path, _: &mut App) -> Option<PathBuf> {
        self.paths().into_iter().find(|tab| tab.starts_with(path))
    }

    fn apply(&self, _: &Path, _: &[LspTextEdit], _: &mut App) -> Result<(), String> {
        Err("these tests edit nothing".to_string())
    }

    fn renamed(&self, from: &Path, to: &Path, _: &mut App) {
        assert!(to.exists(), "told once it is done");
        for tab in self.0.lock().unwrap().iter_mut() {
            if let Ok(rest) = tab.path.strip_prefix(from) {
                // Joining an empty rest would add a slash.
                let inside = !rest.as_os_str().is_empty();
                tab.path = if inside { to.join(rest) } else { to.into() };
            }
        }
    }

    fn deleted(&self, path: &Path, _: &mut App) {
        assert!(!path.exists(), "told once it is done");
        let mut tabs = self.0.lock().unwrap();
        tabs.retain(|tab| tab.unsaved || !tab.path.starts_with(path));
    }
}

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    tabs: Arc<Tabs>,
    drawer: Entity<FileManagerDrawer>,
}

impl Project {
    /// The drawer of a project holding `files`, each with a tab.
    fn open<'a>(files: &[&str], cx: &'a mut TestAppContext) -> (Self, &'a mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let tabs = Arc::new(Tabs::default());
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, file).unwrap();
            tabs.open(path, false);
        }
        cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
            cx.set_global(EditHost(tabs.clone()));
        });
        let mut drawer = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| FileManagerDrawer::new(Some(root.clone()), window, cx));
            drawer = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let project = Self {
            _dir: dir,
            root,
            tabs,
            drawer: drawer.unwrap(),
        };
        (project, cx)
    }

    fn path(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    fn act<R>(
        &self,
        cx: &mut VisualTestContext,
        act: impl FnOnce(&mut FileManagerDrawer, &mut Window, &mut Context<FileManagerDrawer>) -> R,
    ) -> R {
        let done = self.drawer.update_in(cx, act);
        // Copies run on the writer thread.
        editor_task_queue::writes::wait();
        cx.run_until_parked();
        // Messages hide themselves: a timer holds them until then.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        cx.run_until_parked();
        done
    }

    /// Wait for what a move does in tasks, until `done`.
    #[track_caller]
    fn until(&self, cx: &mut VisualTestContext, done: impl Fn(&Self) -> bool) {
        for _ in 0..500 {
            editor_task_queue::writes::wait();
            cx.run_until_parked();
            if done(self) {
                self.act(cx, |_, _, _| {});
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("it was not done");
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.path(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn holds(&self, file: &str, text: &str) -> bool {
        std::fs::read_to_string(self.path(file)).is_ok_and(|held| held == text)
    }

    #[track_caller]
    fn assert_tabs(&self, files: &[&str]) {
        let files: Vec<PathBuf> = files.iter().map(|file| self.path(file)).collect();
        assert_eq!(self.tabs.paths(), files);
    }

    /// Give `file` unsaved edits and take it from the disk: its tab is all
    /// that is left of it.
    fn orphan(&self, file: &str) {
        std::fs::remove_file(self.path(file)).unwrap();
        for tab in self.tabs.0.lock().unwrap().iter_mut() {
            tab.unsaved |= tab.path == self.path(file);
        }
    }
}

#[gpui::test]
fn tabs_follow_a_rename(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt", "Maps/b.txt"], cx);
    project.act(cx, |drawer, _, cx| {
        let renamed = drawer.rename_path(&project.path("a.txt"), "c.txt", cx);
        assert_eq!(renamed, Ok(project.path("c.txt")));
        let folder = drawer.rename_path(&project.path("Maps"), "Levels", cx);
        assert_eq!(folder, Ok(project.path("Levels")));
    });
    project.assert_tabs(&["c.txt", "Levels/b.txt"]);

    // The file is not in its own way when only the case of its name changes.
    project.act(cx, |drawer, _, cx| {
        let renamed = drawer.rename_path(&project.path("c.txt"), "C.txt", cx);
        assert_eq!(renamed, Ok(project.path("C.txt")));
    });
}

#[gpui::test]
fn tabs_follow_a_cut_and_not_a_copy(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt", "b.txt", "Maps/b.txt"], cx);
    let paste = |cx: &mut VisualTestContext, file: &str, cut: bool| {
        project.act(cx, |drawer, _, cx| {
            drawer.set_clipboard(vec![project.path(file)], cut);
            drawer.paste_into(&project.path("Maps"), cx)
        })
    };
    assert_eq!(paste(cx, "a.txt", false), [project.path("Maps/a.txt")]);
    project.assert_tabs(&["a.txt", "b.txt", "Maps/b.txt"]);
    assert_eq!(paste(cx, "b.txt", true), [project.path("Maps/b copy.txt")]);
    project.assert_tabs(&["a.txt", "Maps/b copy.txt", "Maps/b.txt"]);
}

#[gpui::test]
fn tabs_follow_a_drop(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt", "b.txt", "Maps/b.txt"], cx);
    // The second has its name taken there: it stays, the first has moved.
    let dropped = [project.path("a.txt"), project.path("b.txt")];
    project.act(cx, |drawer, window, cx| {
        drawer.handle_drop_on_folder_new(&project.path("Maps"), &dropped, window, cx);
    });
    project.until(cx, |project| project.path("Maps/a.txt").exists());
    project.assert_tabs(&["Maps/a.txt", "b.txt", "Maps/b.txt"]);
}

#[gpui::test]
fn a_drop_from_outside_replaces_nothing(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt", "b.txt"], cx);
    project.orphan("b.txt");
    let outside = tempfile::tempdir().unwrap();
    let dropped = ["a.txt", "b.txt", "c.txt"].map(|name| outside.path().join(name));
    for path in &dropped {
        std::fs::write(path, "outside").unwrap();
    }
    project.act(cx, |drawer, window, cx| {
        drawer.handle_external_drop_on_folder(&project.root, &dropped, window, cx);
    });
    let text = |file: &str| std::fs::read_to_string(project.path(file)).ok();
    assert_eq!(text("a.txt").as_deref(), Some("a.txt"), "not replaced");
    assert_eq!(text("b.txt"), None, "an open tab holds the name");
    assert_eq!(text("c.txt").as_deref(), Some("outside"));
    assert!(dropped[0].exists() && dropped[1].exists() && !dropped[2].exists());

    // Two with one name: the first comes in.
    let same = ["x/d.txt", "y/d.txt"].map(|name| outside.path().join(name));
    for path in &same {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, path.to_str().unwrap()).unwrap();
    }
    project.act(cx, |drawer, window, cx| {
        drawer.selected_folder = Some(project.root.clone());
        drawer.import_files(&same, window, cx);
    });
    assert_eq!(text("d.txt").as_deref(), same[0].to_str());

    // The notifications hide themselves.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(20));
    cx.run_until_parked();
}

#[gpui::test]
fn copies_still_running_keep_their_names(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt", "Maps/b.txt"], cx);
    let maps = project.path("Maps");
    // Both pastes are asked for before either file is there.
    let pasted = project.act(cx, |drawer, _, cx| {
        drawer.set_clipboard(vec![project.path("a.txt")], false);
        let mut pasted = drawer.paste_into(&maps, cx);
        pasted.extend(drawer.paste_into(&maps, cx));
        pasted
    });
    assert_eq!(
        pasted,
        [project.path("Maps/a.txt"), project.path("Maps/a copy.txt")]
    );
    for path in &pasted {
        assert_eq!(std::fs::read_to_string(path).unwrap(), "a.txt");
    }
}

#[gpui::test]
fn tabs_close_on_a_delete_and_when_it_is_redone(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt", "b.txt", "Maps/c.txt"], cx);
    let gone = [project.path("a.txt"), project.path("Maps")];
    project.act(cx, |drawer, window, cx| {
        drawer.delete_paths(&gone, window, cx);
    });
    project.assert_tabs(&["b.txt"]);

    project.act(cx, handle_undo);
    project.tabs.open(project.path("a.txt"), false);
    project.act(cx, handle_redo);
    project.assert_tabs(&["b.txt"]);

    // What is deleted in the trash is gone for good.
    let old = project.root.join(asset_import::TRASH_DIR).join("old.txt");
    std::fs::write(&old, "old").unwrap();
    project.tabs.open(old.clone(), false);
    project.act(cx, |drawer, window, cx| {
        drawer.delete_paths(&[old], window, cx);
    });
    project.assert_tabs(&["b.txt"]);

    // The notification of the delete hides itself.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(20));
    cx.run_until_parked();
}

#[gpui::test]
fn a_new_file_takes_no_name_of_an_open_tab(cx: &mut TestAppContext) {
    let files = ["untitled.txt", "a.txt", "a copy.txt"];
    let (project, cx) = Project::open(&files, cx);
    project.orphan("untitled.txt");
    project.orphan("a copy.txt");
    project.act(cx, |drawer, window, cx| {
        drawer.selected_folder = Some(project.root.clone());
        drawer.start_new_file(window, cx);
        drawer.selected_items = [project.path("a.txt")].into_iter().collect();
        crate::handlers::handle_duplicate_item(drawer, cx);
    });
    for (file, there) in [
        ("untitled.txt", false),
        ("untitled (1).txt", true),
        ("a copy.txt", false),
        ("a copy 2.txt", true),
    ] {
        assert_eq!(project.path(file).exists(), there, "{file}");
    }
    project.assert_tabs(&files);
}

#[gpui::test]
fn a_duplicate_keeps_its_file_type_and_takes_its_own_class_id(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["rock.mesh", "Hero.class/prefab.json"], cx);
    let original = pulsar_class::id::assign_fresh_class_id(&project.path("Hero.class")).unwrap();
    project.act(cx, |drawer, _, cx| {
        drawer.selected_items = [project.path("rock.mesh"), project.path("Hero.class")]
            .into_iter()
            .collect();
        crate::handlers::handle_duplicate_item(drawer, cx);
    });

    assert!(project.path("rock copy.mesh").is_file());
    assert!(project.path("Hero copy.class/prefab.json").is_file());
    let id = |class: &str| pulsar_class::id::read_class_id(&project.path(class)).unwrap();
    assert_eq!(id("Hero.class"), original, "the original keeps its id");
    assert_ne!(id("Hero copy.class"), original);
}

#[gpui::test]
fn a_new_asset_takes_no_name_of_an_open_tab(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["NewNote.note", "NewKit.kit/kit.json"], cx);
    project.orphan("NewNote.note");
    project.orphan("NewKit.kit/kit.json");
    std::fs::remove_dir(project.path("NewKit.kit")).unwrap();
    let file_type = |name: &str, structure| plugin_editor_api::FileTypeDefinition {
        id: plugin_editor_api::FileTypeId::new(name),
        extension: name.to_lowercase(),
        display_name: name.into(),
        icon: ui::IconName::Cube,
        color: gpui::Hsla::default(),
        structure,
        default_content: serde_json::Value::Null,
        categories: Vec::new(),
        creation_directory: None,
        cook: plugin_editor_api::copy_file_for_cook,
    };
    let kit = plugin_editor_api::FileStructure::FolderBased {
        marker_file: "kit.json".into(),
        template_structure: Vec::new(),
    };
    project.act(cx, |drawer, _, cx| {
        drawer.selected_folder = Some(project.root.clone());
        drawer.registered_file_types = vec![
            file_type("Note", plugin_editor_api::FileStructure::Standalone),
            file_type("Kit", kit),
        ];
        assert!(drawer.create_asset_of_type("Note", cx));
        assert!(drawer.create_asset_of_type("Kit", cx));
    });
    for (file, there) in [
        ("NewNote.note", false),
        ("NewNote_1.note", true),
        ("NewKit.kit", false),
        ("NewKit_1.kit/kit.json", true),
    ] {
        assert_eq!(project.path(file).exists(), there, "{file}");
    }
}

#[gpui::test]
fn a_new_asset_is_made_on_the_writer_thread(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&["a.txt"], cx);
    // Held, so nothing asked for after it can have been written yet.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holding = editor_task_queue::writes::write("Hold the writer", move || {
        let _ = held.recv();
    });
    let note = plugin_editor_api::FileTypeDefinition {
        id: plugin_editor_api::FileTypeId::new("Note"),
        extension: "note".into(),
        display_name: "Note".into(),
        icon: ui::IconName::Cube,
        color: gpui::Hsla::default(),
        structure: plugin_editor_api::FileStructure::Standalone,
        default_content: serde_json::Value::Null,
        categories: Vec::new(),
        creation_directory: None,
        cook: plugin_editor_api::copy_file_for_cook,
    };
    project.drawer.update_in(cx, |drawer, _, cx| {
        drawer.selected_folder = Some(project.root.clone());
        drawer.registered_file_types = vec![note];
        assert!(drawer.create_asset_of_type("Note", cx));
    });
    assert!(
        !project.path("NewNote.note").exists(),
        "not on the UI thread"
    );

    release.send(()).unwrap();
    drop(holding);
    project.act(cx, |_, _, _| ());
    assert!(project.path("NewNote.note").exists());
}

#[gpui::test]
fn a_folder_takes_no_name_an_open_tab_was_in(cx: &mut TestAppContext) {
    let files = ["Maps/b.txt", "Levels/b.txt", "Old/Maps/b.txt"];
    let (project, cx) = Project::open(&files, cx);
    let (maps, old) = (project.path("Maps"), project.path("Old"));
    for (file, folder) in [("Levels/b.txt", "Levels"), ("Old/Maps/b.txt", "Old/Maps")] {
        project.orphan(file);
        std::fs::remove_dir(project.path(folder)).unwrap();
    }

    project.act(cx, |drawer, window, cx| {
        let refused = drawer.rename_path(&maps, "Levels", cx).unwrap_err();
        assert!(refused.contains("b.txt"), "says which file: {refused}");
        drawer.handle_drop_on_folder_new(&old, std::slice::from_ref(&maps), window, cx);
    });
    assert!(maps.join("b.txt").exists(), "neither renamed nor moved");
    project.assert_tabs(&files);

    project.act(cx, |drawer, _, cx| {
        drawer.set_clipboard(vec![maps.clone()], true);
        drawer.paste_into(&old, cx);
    });
    project.assert_tabs(&["Old/Maps copy/b.txt", "Levels/b.txt", "Old/Maps/b.txt"]);
}

struct NoTabs;

impl file_tabs::FileTabs for NoTabs {
    fn rename_refused(&self, _: &Path, _: &App) -> Option<String> {
        None
    }

    fn update_refused(&self, _: &[PathBuf], _: &App) -> Option<String> {
        None
    }
    fn renamed(&self, _: &Path, _: &Path, _: &mut App) {}
}

#[gpui::test]
fn a_refusal_is_shown_while_another_program_is_in_use(cx: &mut TestAppContext) {
    // Opened before the editor window, and draws no messages.
    cx.update(ui::init);
    cx.update(ui::themes::init);
    let settings = cx.add_window(|window, cx| {
        let view = cx.new(|_| gpui::Empty);
        ui::Root::new(view.into(), window, cx)
    });
    let settings = gpui::AnyWindowHandle::from(settings);
    let (project, cx) = Project::open(&["a.txt", "b.txt"], cx);
    cx.update(|window, cx| file_tabs::install(NoTabs, window.window_handle(), cx));
    project.orphan("b.txt");
    cx.deactivate_window();
    let shown = |cx: &mut VisualTestContext| cx.update(|w, cx| w.notifications(cx).len());
    assert_eq!(shown(cx), 0);
    project.drawer.update_in(cx, |drawer, _, cx| {
        let renamed = drawer.rename_path(&project.path("a.txt"), "b.txt", cx);
        assert!(renamed.is_err());
    });
    cx.run_until_parked();
    assert_eq!(shown(cx), 1);

    // Nobody saw it yet, so it does not hide itself.
    project.act(cx, |_, _, _| ());
    assert_eq!(shown(cx), 1);
    let elsewhere = settings.update(cx, |_, w, cx| w.notifications(cx).len());
    assert_eq!(elsewhere.unwrap(), 0);
    cx.update(|window, cx| window.clear_notifications(cx));
    project.act(cx, |_, _, _| ());
}

#[gpui::test]
fn a_name_an_open_tab_still_has_is_not_given_away(cx: &mut TestAppContext) {
    let files = ["a.txt", "b.txt", "Maps/a.txt"];
    let (project, cx) = Project::open(&files, cx);
    let (a, maps) = (project.path("a.txt"), project.path("Maps"));
    project.orphan("b.txt");
    project.orphan("Maps/a.txt");

    project.act(cx, |drawer, window, cx| {
        assert!(drawer.rename_path(&a, "b.txt", cx).is_err());
        drawer.handle_drop_on_folder_new(&maps, std::slice::from_ref(&a), window, cx);
    });
    assert!(a.exists(), "neither renamed nor moved");
    project.assert_tabs(&files);

    project.act(cx, |drawer, _, cx| {
        drawer.set_clipboard(vec![a.clone()], true);
        drawer.paste_into(&maps, cx);
    });
    project.assert_tabs(&["Maps/a copy.txt", "b.txt", "Maps/a.txt"]);
}

/// A level that uses `mesh`.
fn level(mesh: &str) -> String {
    format!(r#"{{"objects":[{{"mesh_asset": "{mesh}"}}], "id": 1.50}}"#)
}

#[gpui::test]
fn a_level_uses_a_mesh_that_is_renamed_or_moved(cx: &mut TestAppContext) {
    let (project, cx) = Project::open(&[], cx);
    project.write("assets/rocks/a.mesh", "mesh");
    project.write("assets/old/none.txt", "");
    project.write("maps/one.level", &level("rocks/a.mesh"));

    project.act(cx, |drawer, window, cx| {
        crate::utils::start_rename(drawer, project.path("assets/rocks/a.mesh"), window, cx);
        drawer
            .rename_input_state
            .update(cx, |input, cx| input.set_value("b.mesh", window, cx));
        drawer.commit_rename(cx);
    });
    project.until(cx, |it| it.holds("maps/one.level", &level("rocks/b.mesh")));

    let old = project.path("assets/old");
    let mesh = [project.path("assets/rocks/b.mesh")];
    project.act(cx, |drawer, window, cx| {
        drawer.handle_drop_on_folder_new(&old, &mesh, window, cx);
    });
    project.until(cx, |it| it.holds("maps/one.level", &level("old/b.mesh")));

    project.act(cx, |drawer, _, cx| {
        drawer.set_clipboard(vec![project.path("assets/old/b.mesh")], true);
        drawer.selected_folder = Some(project.path("assets/rocks"));
        crate::handlers::handle_paste(drawer, cx);
    });
    project.until(cx, |it| it.holds("maps/one.level", &level("rocks/b.mesh")));
}
