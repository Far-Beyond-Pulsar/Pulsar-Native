//! Tests of the import window.

use std::any::TypeId;

use gpui::{
    point, px, size, AnyWindowHandle, AppContext as _, Bounds, Empty, TestAppContext,
    VisualTestContext, WindowBounds, WindowOptions,
};
use pulsar_reflection::{RuntimeTypeInfo, TypeStructure, RUNTIME_TYPE_REGISTRY};
use ui::ContextModal as _;
use ui_common::PulsarWindowExt as _;

// Not `super::*`: with it comes gpui's `test`, which shadows the built-in one.
use super::{
    announce_import, editor_value, name_and_folder, stored_value, ImportConfigurator,
    ImportConfiguratorParams, ImportField, OptionsSchema, Path, PathBuf,
};

fn field(key: &str, label: &str, doc: &str) -> ImportField {
    ImportField {
        key: key.into(),
        label: label.into(),
        doc: doc.into(),
        type_info: RUNTIME_TYPE_REGISTRY.get::<bool>().expect("bool"),
        default: Box::new(false),
        constraints: Default::default(),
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

/// A choice option as an importer declares it: its default is a name.
fn choice_type() -> &'static RuntimeTypeInfo {
    static CHOICE: RuntimeTypeInfo = RuntimeTypeInfo {
        type_id: TypeId::of::<u64>(),
        type_name: "enum:Normal map convention",
        size: 8,
        align: 8,
        structure: TypeStructure::Enum {
            variants: &["opengl", "directx"],
        },
        color: None,
    };
    &CHOICE
}

#[test]
fn a_choice_is_edited_by_index_and_stored_by_name() {
    let choice = choice_type();
    let index = |json: serde_json::Value| {
        editor_value(choice, json).and_then(|value| value.downcast_ref::<u64>().copied())
    };
    assert_eq!(index("opengl".into()), Some(0));
    assert_eq!(index("directx".into()), Some(1));
    assert_eq!(index(1.into()), Some(1), "a record that holds an index");
    assert_eq!(index("unknown".into()), None);

    let stored = stored_value(choice, Box::new(1_u64));
    assert_eq!(stored.downcast_ref::<String>().unwrap(), "directx");
    // What is not a choice is stored as it is.
    let bool_type = RUNTIME_TYPE_REGISTRY.get::<bool>().expect("bool");
    let stored = stored_value(bool_type, Box::new(true));
    assert_eq!(stored.downcast_ref::<bool>(), Some(&true));
}

/// The window has a name, Escape closes it, and closing it that way
/// neither imports the files nor stops offering them.
#[gpui::test]
fn escape_closes_the_window_and_leaves_the_files_alone(cx: &mut TestAppContext) {
    walk(cx, None);
}

/// The same steps with real fonts, saving a PNG of the window, when
/// `PULSAR_IMPORT_SHOTS` names a folder and a GPU adapter is available.
#[test]
fn import_window_screenshot() {
    let Some(dir) = std::env::var_os("PULSAR_IMPORT_SHOTS").map(PathBuf::from) else {
        return;
    };
    let mut cx = TestAppContext::with_real_text_system();
    walk(&mut cx, Some(dir));
}

/// Set up the app and open the window an import is offered from.
fn open_host(cx: &mut TestAppContext) -> AnyWindowHandle {
    cx.update(|cx| {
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
    })
}

/// The import window closes as an import starts, so the window it was offered
/// from has to say so.
#[gpui::test]
fn the_window_that_offered_the_import_says_it_started(cx: &mut TestAppContext) {
    let host = open_host(cx);
    cx.update(|cx| announce_import(host, 3, cx));
    let shown = host
        .update(cx, |_, window, cx| window.notifications(cx).len())
        .unwrap();
    assert_eq!(shown, 1);
    // It hides itself, on a timer that holds it until then.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
}

fn walk(cx: &mut TestAppContext, shots: Option<PathBuf>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let folder = root.join("assets").join("props");
    std::fs::create_dir_all(&folder).unwrap();
    let sources: Vec<PathBuf> = ["banner", "crate", "gate", "lamp", "rock", "tree"]
        .iter()
        .map(|name| folder.join(format!("{name}.fbx")))
        .collect();
    for source in &sources {
        std::fs::write(source, b"model").unwrap();
    }
    let host = open_host(cx);
    cx.update(|cx| {
        ImportConfigurator::open(
            ImportConfiguratorParams {
                project_root: root.clone(),
                sources: sources.clone(),
                ext: "fbx".into(),
                schema: OptionsSchema {
                    fields: vec![
                        field(
                            "combine_meshes",
                            "Combine meshes",
                            "Write one mesh asset with a material slot per source material, \
                             instead of one asset per source mesh.",
                        ),
                        field("flip_uv_v", "Flip UV (V)", "Flip the vertical coordinate."),
                        ImportField {
                            type_info: choice_type(),
                            // Not the first one: a default that does not decode
                            // would show as that.
                            default: Box::new("directx".to_owned()),
                            ..field(
                                "normals",
                                "Normal map convention",
                                "Which way green points.",
                            )
                        },
                    ],
                },
                companions: Vec::new(),
                host,
            },
            cx,
        )
    });
    let window = cx
        .update(|cx| cx.windows())
        .into_iter()
        .find(|window| window.window_id() != host.window_id())
        .expect("the import window");
    if let Some(dir) = &shots {
        let headless = gpui::headless::HeadlessWindow::attach(window, cx).expect("a GPU");
        for _ in 0..3 {
            headless.draw(cx, true);
        }
        let _ = headless.settle(cx);
        let (width, height) = headless.size();
        std::fs::create_dir_all(dir).unwrap();
        image::RgbaImage::from_raw(width, height, headless.presented())
            .expect("frame size")
            .save(dir.join("import-window.png"))
            .unwrap();
    }
    let mut cx = VisualTestContext::from_window(window, cx);
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(cx.window_title().as_deref(), Some("Import files"));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let open = cx.cx.update(|cx| cx.windows().len());
    assert_eq!(open, 1, "only the host window is left");
    let db = asset_import::ImportDb::load(&root);
    assert!(db.records.is_empty() && db.ignored.is_empty());
}
