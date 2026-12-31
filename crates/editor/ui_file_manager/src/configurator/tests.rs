//! Tests of the import window.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use asset_import::{Choice, FieldKind, ImportDb, ImportField, ImportMode, OptionsSchema};
use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, Empty, Entity, TestAppContext, VisualTestContext,
    WindowBounds, WindowOptions, point, px, size,
};
use serde_json::{Value, json};
use ui::ContextModal as _;

// Not `super::*`: with it comes gpui's `test`, which shadows the built-in one.
use super::{
    ImportConfigurator, Path, PathBuf, import_with_last_settings, name_and_folder, offer_import,
    open_window, results::State,
};
use crate::utils::import_scan::{announce_new_files, open_new_files};

/// An importer of `.demo` and `.demo2` files, which writes what the file
/// holds. A file that says `broken` fails, and one that says `bare` lacks a texture.
struct DemoFormats;

fn demo_fields() -> Vec<ImportField> {
    let field = |group: &str, key: &str, label: &str, doc: &str, kind, default| ImportField {
        key: key.into(),
        label: label.into(),
        doc: doc.into(),
        group: group.into(),
        kind,
        default,
    };
    let choice = |value: &str, label: &str| Choice {
        value: value.into(),
        label: label.into(),
    };
    let scale = FieldKind::Float {
        min: Some(0.0001),
        max: Some(10000.0),
        step: Some(0.01),
    };
    let normals = FieldKind::Choice(vec![
        choice("opengl", "Green is up (OpenGL)"),
        choice("directx", "Green is down (DirectX)"),
    ]);
    vec![
        field(
            "Size",
            "scale",
            "Scale",
            "Multiplies the size. For a file made in centimetres, use 0.01.",
            scale,
            json!(1.0),
        ),
        field(
            "Meshes",
            "combine",
            "Combine meshes",
            "Makes one mesh asset of the whole file, with a slot for each material.",
            FieldKind::Bool,
            json!(false),
        ),
        field(
            "Materials and textures",
            "normals",
            "Normal maps",
            "Which way green points in them. If dents look like bumps, choose the other one.",
            normals,
            // Not the first one, which a default that does not decode shows as.
            json!("directx"),
        ),
    ]
}

impl asset_import::Importer for DemoFormats {
    fn id(&self) -> &'static str {
        "demo"
    }
    fn handles(&self, ext: &str) -> bool {
        matches!(ext, "demo" | "demo2")
    }
    fn options_schema(&self, ext: &str) -> Option<OptionsSchema> {
        (ext == "demo").then(|| OptionsSchema {
            fields: demo_fields(),
        })
    }
    fn asset_path(&self, dir: &Path, source: &Path) -> PathBuf {
        dir.join(source.file_stem().unwrap()).with_extension("out")
    }
    fn previews(&self) -> bool {
        true
    }
    fn preview(
        &self,
        source: &Path,
        _options: &asset_import::OptionValues,
    ) -> Result<Vec<(String, String)>, String> {
        let content = std::fs::read_to_string(source).unwrap();
        match content.as_str() {
            "broken" => Err("the file ends too early".into()),
            _ => Ok(vec![("Length".into(), content.len().to_string())]),
        }
    }
    fn stored_options(
        &self,
        _asset: &Path,
        _ext: &str,
        saved: Option<&Value>,
    ) -> asset_import::OptionValues {
        let saved: Box<dyn std::any::Any + Send> = Box::new(saved.cloned().unwrap_or_default());
        [("all".to_owned(), saved)].into()
    }
    fn serialize_options(&self, options: &asset_import::OptionValues) -> Value {
        let all = options
            .get("all")
            .and_then(|all| all.downcast_ref::<Value>());
        all.cloned().unwrap_or_default()
    }
    fn import(
        &self,
        source: &Path,
        asset: &Path,
        _options: &asset_import::OptionValues,
        _previous: &asset_import::Previous,
    ) -> Result<asset_import::Imported, String> {
        let content = std::fs::read_to_string(source).unwrap();
        if content == "broken" {
            return Err("the file ends too early".into());
        }
        let missing = match content.as_str() {
            "bare" => vec!["texture wood.png".to_owned()],
            _ => Vec::new(),
        };
        std::fs::write(asset, content).unwrap();
        Ok(asset_import::Imported {
            asset: asset.to_path_buf(),
            outputs: Vec::new(),
            surfaces: Vec::new(),
            parts: Vec::new(),
            model: Vec::new(),
            lamps: Vec::new(),
            missing,
        })
    }
}

inventory::submit! {
    asset_import::ImporterRegistration {
        origin: concat!("engine:", env!("CARGO_PKG_NAME")),
        importer: &DemoFormats,
    }
}

#[test]
fn a_file_is_named_with_its_folder_in_the_project() {
    let root = Path::new("/project");
    assert_eq!(
        name_and_folder(root, &root.join("assets/props/crate.fbx")),
        ("crate.fbx".into(), "assets/props".into())
    );
    assert_eq!(
        name_and_folder(root, &root.join("crate.fbx")),
        ("crate.fbx".into(), String::new())
    );
}

/// A project, and the editor window its imports are offered from.
struct Setup {
    dir: tempfile::TempDir,
    host: AnyWindowHandle,
}

impl Setup {
    /// A project with `files` (name and content) in `assets/props`.
    fn new(cx: &mut TestAppContext, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("assets").join("props");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, content) in files {
            std::fs::write(folder.join(name), content).unwrap();
        }
        // The disk is read, and files are imported, on other threads.
        cx.executor().allow_parking();
        let host = cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
            crate::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(400.), px(300.)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let empty = cx.new(|_| Empty);
                cx.new(|cx| ui::Root::new(empty.into(), window, cx))
            })
            .expect("host window")
            .into()
        });
        Self { dir, host }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().to_path_buf()
    }

    fn by_ext(&self, names: &[&str]) -> BTreeMap<String, Vec<PathBuf>> {
        let mut by_ext: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for name in names {
            let ext = name.rsplit_once('.').unwrap().1.to_owned();
            let path = self.dir.path().join("assets").join("props").join(name);
            by_ext.entry(ext).or_default().push(path);
        }
        by_ext
    }

    fn offer(&self, names: &[&str], cx: &mut TestAppContext) {
        let (root, files, host) = (self.root(), self.by_ext(names), self.host);
        cx.update(|cx| offer_import(root, files, host, cx));
    }

    /// The import window, once it shows `count` files.
    fn window(
        &self,
        count: usize,
        cx: &mut TestAppContext,
    ) -> (Entity<ImportConfigurator>, AnyWindowHandle) {
        let root = self.root();
        wait_for(cx, |cx| {
            let (view, window) = cx.update(|cx| open_window(&root, cx))?;
            let shown: usize = view.read_with(cx, |view, _| {
                view.formats.iter().map(|format| format.files.len()).sum()
            });
            (count == shown).then_some((view, window))
        })
    }

    fn messages(&self, cx: &mut TestAppContext) -> usize {
        self.host
            .update(cx, |_, window, cx| window.notifications(cx).len())
            .unwrap()
    }

    /// Let the tasks end while the project is there: one that still saves the
    /// presets would fail without its folder, and say so in the host. Then let
    /// messages that hide themselves do so: a timer holds them until then.
    fn finish(self, cx: &mut TestAppContext) {
        wait_for(cx, |_| {
            // Also those of tests that run at the same time: they end too.
            let tasks = editor_task_queue::global().snapshots();
            tasks
                .iter()
                .filter(|task| task.category.eq_ignore_ascii_case("import"))
                .all(|task| task.status.is_finished())
                .then_some(())
        });
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
    }
}

/// Run the app until `check` gives something.
fn wait_for<T>(
    cx: &mut TestAppContext,
    mut check: impl FnMut(&mut TestAppContext) -> Option<T>,
) -> T {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        if let Some(found) = check(cx) {
            return found;
        }
        assert!(started.elapsed().as_secs() < 30, "it did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn press(window: AnyWindowHandle, keys: &str, cx: &mut TestAppContext) {
    let mut cx = VisualTestContext::from_window(window, cx);
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// The names and end states of the results, once all ended.
fn results(view: &Entity<ImportConfigurator>, cx: &mut TestAppContext) -> Vec<(String, bool)> {
    wait_for(cx, |cx| {
        view.read_with(cx, |view, _| {
            let states = view.result_states();
            let ended = !states.is_empty()
                && states
                    .iter()
                    .all(|(_, state)| !matches!(state, State::Waiting | State::Running(_)));
            ended.then(|| {
                states
                    .iter()
                    .map(|(name, state)| ((*name).to_owned(), matches!(state, State::Imported(_))))
                    .collect()
            })
        })
    })
}

/// The window has a name, Escape closes it, and closing it that way neither
/// imports the files nor stops offering them.
#[gpui::test]
fn escape_closes_the_window_and_leaves_the_files_alone(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("crate.demo", "a")]);
    setup.offer(&["crate.demo"], cx);
    let (view, window) = setup.window(1, cx);
    drop(view);
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.update(|window, cx| window.draw(cx).clear());
    assert_eq!(visual.window_title().as_deref(), Some("Import files"));
    press(window, "escape", cx);
    assert_eq!(
        cx.update(|cx| cx.windows().len()),
        1,
        "only the host is left"
    );
    let db = ImportDb::load(&setup.root());
    assert!(db.records.is_empty() && db.ignored.is_empty());
    setup.finish(cx);
}

/// All formats are in one window, more files join it, and Enter imports the
/// checked ones with the settings of their format.
#[gpui::test]
fn enter_imports_the_checked_files_of_every_format(cx: &mut TestAppContext) {
    let setup = Setup::new(
        cx,
        &[
            ("a.demo", "a"),
            ("b.demo", "b"),
            ("c.demo2", "c"),
            ("bad.demo2", "broken"),
        ],
    );
    setup.offer(&["a.demo", "b.demo"], cx);
    let (view, window) = setup.window(2, cx);
    view.update(cx, |view, cx| {
        view.formats[0].files[1].checked = false;
        view.files_changed(cx);
    });
    setup.offer(&["c.demo2", "bad.demo2"], cx);
    setup.window(4, cx);
    assert_eq!(cx.update(|cx| cx.windows().len()), 2, "no second window");
    view.read_with(cx, |view, _| assert_eq!(view.checked_count(), 3));

    press(window, "enter", cx);
    let mut ended = results(&view, cx);
    ended.sort();
    let expected = [("a.demo", true), ("bad.demo2", false), ("c.demo2", true)];
    assert_eq!(ended, expected.map(|(name, ok)| (name.to_owned(), ok)));

    let db = ImportDb::load(&setup.root());
    let record = db.find_source("assets/props/a.demo").expect("linked");
    assert_eq!(
        record.options,
        Some(json!({"scale": 1.0, "combine": false, "normals": "directx"}))
    );
    assert!(db.find_source("assets/props/b.demo").is_none());
    assert_eq!(db.records.len(), 2);

    // The failed one can be tried again.
    let folder = setup.dir.path().join("assets").join("props");
    std::fs::write(folder.join("bad.demo2"), "mended").unwrap();
    view.update(cx, |view, cx| {
        let request = asset_import::ImportRequest {
            project_root: view.project_root.clone(),
            sources: vec![folder.join("bad.demo2")],
            mode: ImportMode::Link,
            options: Value::Null,
            companions: Vec::new(),
        };
        view.run(vec![request], cx)
    });
    assert!(results(&view, cx).iter().all(|(_, imported)| *imported));
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

/// An import that did without something says what, before those that are whole.
#[gpui::test]
fn an_incomplete_import_says_what_is_missing(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a"), ("b.demo", "bare")]);
    setup.offer(&["a.demo", "b.demo"], cx);
    let (view, window) = setup.window(2, cx);
    press(window, "enter", cx);
    assert_eq!(results(&view, cx).len(), 2);
    view.read_with(cx, |view, _| {
        let states: BTreeMap<_, _> = view.result_states().into_iter().collect();
        let missing = |name: &str| match states[name] {
            State::Imported(written) => written.missing.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(missing("a.demo"), Vec::<String>::new());
        assert_eq!(missing("b.demo"), ["texture wood.png"]);
        assert!(states["b.demo"].rank() < states["a.demo"].rank());
    });
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.update(|window, cx| window.draw(cx).clear());
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

/// Enter in a number field takes the number; what is not allowed is not
/// taken, and blocks the import while it stands there.
#[gpui::test]
fn enter_in_a_number_field_does_not_import(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a")]);
    setup.offer(&["a.demo"], cx);
    let (view, window) = setup.window(1, cx);
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.update(|window, cx| window.draw(cx).clear());
    visual.update(|window, cx| view.update(cx, |view, cx| view.focus_input("scale", window, cx)));
    let mut type_text = |text: &str| {
        visual.simulate_keystrokes("ctrl-a");
        visual.simulate_input(text);
        visual.run_until_parked();
    };
    type_text("0");
    view.read_with(cx, |view, _| assert!(!view.can_import()));
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.simulate_keystrokes("ctrl-a");
    visual.simulate_input("0.01");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.results.is_none(), "nothing was imported");
        assert!(view.can_import());
        assert_eq!(view.formats[0].options()["scale"], json!(0.01));
    });
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

/// Two files that become the same asset cannot be imported together.
#[gpui::test]
fn files_that_write_the_same_asset_block_the_import(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a"), ("a.demo2", "b")]);
    setup.offer(&["a.demo", "a.demo2"], cx);
    let (view, window) = setup.window(2, cx);
    view.update(cx, |view, cx| {
        assert!(!view.can_import());
        view.formats[1].files[0].checked = false;
        view.files_changed(cx);
        assert!(view.can_import());
    });
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

#[gpui::test]
fn dont_offer_again_ignores_only_the_checked_files(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a"), ("b.demo", "b")]);
    setup.offer(&["a.demo", "b.demo"], cx);
    let (view, window) = setup.window(2, cx);
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.formats[0].files[1].checked = false;
            view.files_changed(cx);
            view.ignore_checked(window, cx);
        })
    });
    view.read_with(cx, |view, _| assert_eq!(view.formats[0].files.len(), 1));
    let db = ImportDb::load(&setup.root());
    assert!(db.is_ignored("assets/props/a.demo"));
    assert!(!db.is_ignored("assets/props/b.demo"));
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

/// A scan opens no window: it shows one message, which later files join, and
/// whose button opens the window with those that can still be imported.
#[gpui::test]
fn new_files_are_announced_in_one_message(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a"), ("b.demo2", "b")]);
    for name in ["a.demo", "b.demo2", "gone.demo"] {
        let (root, files, host) = (setup.root(), setup.by_ext(&[name]), setup.host);
        cx.update(|cx| announce_new_files(root, files, Default::default(), host, cx));
        cx.run_until_parked();
        assert_eq!(setup.messages(cx), 1);
    }
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    let (root, host) = (setup.root(), setup.host);
    cx.update(|cx| open_new_files(root, host, cx));
    let (view, window) = setup.window(2, cx);
    drop(view);
    press(window, "escape", cx);
    let _ = setup.host.update(cx, |_, window, cx| {
        for message in window.notifications(cx).iter() {
            message.update(cx, |message, cx| message.dismiss(window, cx));
        }
    });
    setup.finish(cx);
}

/// A preset keeps the settings that show and gives them back.
#[gpui::test]
fn a_preset_brings_settings_back(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a")]);
    setup.offer(&["a.demo"], cx);
    let (view, window) = setup.window(1, cx);
    view.update(cx, |view, cx| view.set_option("scale", json!(0.01), cx));
    let kept = view.read_with(cx, |view, _| view.formats[0].settings());
    view.update(cx, |view, cx| view.reset(cx));
    view.update(cx, |view, cx| view.apply("demo", &kept, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.formats[0].options()["scale"], json!(0.01));
        assert!(view.formats[0].shows(&kept));
    });
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

/// "Import with last settings" starts at once, unless an asset is there.
#[gpui::test]
fn last_settings_do_not_replace_an_asset_unseen(cx: &mut TestAppContext) {
    for there in [false, true] {
        let setup = Setup::new(cx, &[("a.demo", "a")]);
        let (root, found, host) = (setup.root(), setup.by_ext(&["a.demo"]), setup.host);
        if there {
            let source = &found["demo"][0];
            let importer = asset_import::importer_for("demo").unwrap();
            let asset = importer.asset_path(source.parent().unwrap(), source);
            std::fs::write(asset, "mine").unwrap();
        }
        cx.update(|cx| import_with_last_settings(root, found, host, cx));
        let (view, window) = setup.window(1, cx);
        assert_eq!(view.read_with(cx, |view, _| view.results.is_none()), there);
        if !there {
            assert_eq!(results(&view, cx), [("a.demo".to_owned(), true)]);
        }
        drop(view);
        press(window, "escape", cx);
        setup.finish(cx);
    }
}

/// New files of a format the user chose that for are imported without asking.
/// One that would replace an asset is asked about.
#[gpui::test]
fn new_files_can_be_imported_without_asking(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("a.demo", "a"), ("b.demo", "b"), ("c.demo2", "c")]);
    let root = setup.root();
    let found = setup.by_ext(&["a.demo", "b.demo", "c.demo2"]);
    let importer = asset_import::importer_for("demo").unwrap();
    let source = &found["demo"][1];
    let there = importer.asset_path(source.parent().unwrap(), source);
    std::fs::write(&there, "mine").unwrap();
    asset_import::ImportPresets::edit(&root, |presets| {
        let demo = presets.formats.entry("demo".into()).or_default();
        let options = json!({ "scale": 0.01 }).as_object().cloned().unwrap();
        demo.automatic = Some(asset_import::ImportSettings {
            options,
            companions: Vec::new(),
        });
    })
    .unwrap();
    let presets = asset_import::ImportPresets::load(&root);
    let (requests, ask) = presets.split_automatic(&root, found.clone());
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].sources, found["demo"][..1]);
    assert_eq!(requests[0].mode, ImportMode::Link);
    assert_eq!(requests[0].options["scale"], json!(0.01));
    assert_eq!(requests[0].options["combine"], json!(false));
    assert_eq!(ask["demo"], found["demo"][1..]);
    assert_eq!(ask["demo2"], found["demo2"]);
    assert_eq!(std::fs::read_to_string(there).unwrap(), "mine");
    setup.finish(cx);
}

/// Closing the window does not stop the import, and the editor window then
/// says how it ended.
#[gpui::test]
fn the_editor_window_hears_how_an_import_ended(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("bad.demo", "broken")]);
    setup.offer(&["bad.demo"], cx);
    let (view, window) = setup.window(1, cx);
    view.update(cx, |view, cx| view.start_import(cx));
    drop(view);
    press(window, "escape", cx);
    wait_for(cx, |cx| (setup.messages(cx) == 1).then_some(()));
    let _ = setup.host.update(cx, |_, window, cx| {
        for message in window.notifications(cx).iter() {
            message.update(cx, |message, cx| message.dismiss(window, cx));
        }
    });
    setup.finish(cx);
}

/// Pictures of the window with real fonts, when `PULSAR_IMPORT_SHOTS` names a
/// folder and a GPU adapter is available.
#[test]
fn import_window_screenshots() {
    let Some(dir) = std::env::var_os("PULSAR_IMPORT_SHOTS").map(PathBuf::from) else {
        return;
    };
    let cx = &mut TestAppContext::with_real_text_system();
    let files = [
        ("banner.demo", "broken"),
        ("crate.demo", "b"),
        ("gate.demo", "c"),
        ("lamp.demo", "d"),
        ("rock_a.demo2", "e"),
        ("rock_b.demo2", "f"),
    ];
    let setup = Setup::new(cx, &files);
    setup.offer(&files.map(|(name, _)| name), cx);
    let (view, window) = setup.window(6, cx);
    let headless = gpui::headless::HeadlessWindow::attach(window, cx).expect("a GPU");
    std::fs::create_dir_all(&dir).unwrap();
    let save = |name: &str, cx: &mut TestAppContext| {
        for _ in 0..3 {
            headless.draw(cx, true);
        }
        let _ = headless.settle(cx);
        let (width, height) = headless.size();
        image::RgbaImage::from_raw(width, height, headless.presented())
            .expect("frame size")
            .save(dir.join(name))
            .unwrap();
    };
    view.update(cx, |view, cx| view.set_option("scale", json!(0.01), cx));
    save("import-1-files.png", cx);
    view.update(cx, |view, cx| view.start_import(cx));
    results(&view, cx);
    save("import-2-results.png", cx);
    drop(view);
    press(window, "escape", cx);
    setup.finish(cx);
}

/// A preview is of the file and settings shown, writes nothing, and goes when
/// a setting changes.
#[gpui::test]
fn a_preview_follows_the_file_and_the_settings(cx: &mut TestAppContext) {
    let setup = Setup::new(cx, &[("crate.demo", "abc")]);
    setup.offer(&["crate.demo"], cx);
    let (view, window) = setup.window(1, cx);
    view.read_with(cx, |view, _| assert!(view.current_preview().is_none()));
    view.update(cx, |view, cx| view.request_preview(cx));
    let lines = wait_for(cx, |cx| {
        view.read_with(cx, |view, _| view.current_preview()?.lines.clone())
    });
    assert_eq!(lines, Ok(vec![("Length".to_owned(), "3".to_owned())]));
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.update(|window, cx| window.draw(cx).clear());
    assert!(!setup.root().join("assets/props/crate.out").exists());

    let field = demo_fields().remove(0);
    view.update(cx, |view, cx| {
        view.set_option(&field.key, field.default.clone(), cx);
        view.formats[0]
            .changed
            .insert(field.key.clone(), json!("other"));
        assert!(view.current_preview().is_none(), "of other settings");
    });
    setup.finish(cx);
}
