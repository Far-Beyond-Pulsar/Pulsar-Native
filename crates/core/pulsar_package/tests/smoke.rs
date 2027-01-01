//! Packaging smoke test.
//!
//! Packages `tests/fixtures/smoke_project` (one level, a `Spawner` class
//! whose `begin_play` spawns a `Minion` and broadcasts `Spawner.Ping`,
//! which its own handler counts, plus a `GameRules` global script), copies
//! the output to a fresh directory, deletes the project copy it was built
//! from, and runs the packaged content headlessly for a few frames through
//! `pulsar_game::standalone::run_with`, the function the generated game's
//! `main()` calls. It then checks that `begin_play` ran, the spawn happened
//! and the event handler fired, from the pak and from loose files, and that
//! no shipped file names an absolute path or `CARGO_MANIFEST_DIR`.
//!
//! The game executable itself is not built here (`skip_build`): a release
//! build of a generated project compiles the whole engine. The binary runs
//! this same code path (`standalone::run`), so this is the packaged
//! runtime minus process start-up.

#![expect(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

use pulsar_content::BuildProfile;
use pulsar_game::prelude::TickLoop;
use pulsar_game::standalone::{run_with, HeadlessReport, LaunchOptions};
use pulsar_script_vm::{
    BinOp, Constant, EventDecl, EventField, EventRef, Function, Import, Instr, Module, Param,
    Signature, Subscription, SubscriptionScope, Type, Variable,
};

static STANDALONE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/smoke_project")
}

// ---- the fixture's compiled modules ------------------------------------------
//
// Hand-assembled engine modules (the format every language compiles to), so
// the smoke test needs no scripting-language plugin. The test stores them in
// the project copy's module store before packaging (`install_modules`).

fn function(
    name: &str,
    exported: bool,
    params: Vec<Type>,
    extra: Vec<Type>,
    code: Vec<Instr>,
) -> Function {
    let mut registers = params.clone();
    registers.extend(extra);
    Function {
        name: name.into(),
        exported,
        params,
        ret: Type::Unit,
        registers,
        code,
        debug: None,
    }
}

fn import(name: &str, params: Vec<Type>, ret: Type) -> Import {
    Import {
        name: name.into(),
        sig: Signature::new(params.into_iter().map(Param::new), ret),
    }
}

/// `begin_play`: spawn a `Minion` at the origin into `minion`, then
/// broadcast `Spawner.Ping(1)`. `on_ping(amount)`: `pings += amount`.
fn spawner() -> Module {
    let mut m = Module::new("Spawner");
    m.variables = vec![
        Variable {
            name: "minion".into(),
            ty: Type::Entity,
            default: None,
            id: None,
        },
        Variable {
            name: "pings".into(),
            ty: Type::Int,
            default: Some(Constant::Int(0)),
            id: None,
        },
    ];
    m.constants = vec![
        Constant::Str("Minion".into()),
        Constant::Float(0.0),
        Constant::Str("Spawner.Ping".into()),
        Constant::Int(1),
    ];
    m.imports = vec![
        import(
            "world::spawn",
            vec![Type::Str, Type::Float, Type::Float, Type::Float],
            Type::Entity,
        ),
        import("event::emit", vec![Type::Str, Type::Int], Type::Unit),
    ];
    m.events = vec![EventDecl {
        name: "Spawner.Ping".into(),
        fields: vec![EventField::new("amount", Type::Int)],
    }];
    m.functions = vec![
        function(
            "begin_play",
            true,
            vec![],
            vec![Type::Str, Type::Float, Type::Entity, Type::Str, Type::Int],
            vec![
                Instr::Const { dst: 0, index: 0 },
                Instr::Const { dst: 1, index: 1 },
                Instr::CallNative {
                    import: 0,
                    args: vec![0, 1, 1, 1],
                    dst: Some(2),
                },
                Instr::StoreVar { var: 0, src: 2 },
                Instr::Const { dst: 3, index: 2 },
                Instr::Const { dst: 4, index: 3 },
                Instr::CallNative {
                    import: 1,
                    args: vec![3, 4],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        ),
        function(
            "on_ping",
            false,
            vec![Type::Int],
            vec![Type::Int],
            vec![
                Instr::LoadVar { dst: 1, var: 1 },
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 1,
                    a: 1,
                    b: 0,
                },
                Instr::StoreVar { var: 1, src: 1 },
                Instr::Return { value: None },
            ],
        ),
    ];
    m.subscriptions = vec![Subscription {
        event: EventRef::Name("Spawner.Ping".into()),
        handler: 1,
        scope: SubscriptionScope::Global,
    }];
    m
}

/// `begin_play`: `alive = true`.
fn minion() -> Module {
    let mut m = Module::new("Minion");
    m.variables = vec![Variable {
        name: "alive".into(),
        ty: Type::Bool,
        default: None,
        id: None,
    }];
    m.constants = vec![Constant::Bool(true)];
    m.functions = vec![function(
        "begin_play",
        true,
        vec![],
        vec![Type::Bool],
        vec![
            Instr::Const { dst: 0, index: 0 },
            Instr::StoreVar { var: 0, src: 0 },
            Instr::Return { value: None },
        ],
    )];
    m
}

/// Global script. `tick`: `ticks += 1`.
fn game_rules() -> Module {
    let mut m = Module::new("GameRules");
    m.variables = vec![Variable {
        name: "ticks".into(),
        ty: Type::Int,
        default: None,
        id: None,
    }];
    m.constants = vec![Constant::Int(1)];
    m.functions = vec![function(
        "tick",
        true,
        vec![Type::Float],
        vec![Type::Int, Type::Int],
        vec![
            Instr::LoadVar { dst: 1, var: 0 },
            Instr::Const { dst: 2, index: 0 },
            Instr::Binary {
                op: BinOp::Add,
                dst: 1,
                a: 1,
                b: 2,
            },
            Instr::StoreVar { var: 0, src: 1 },
            Instr::Return { value: None },
        ],
    )];
    m
}

fn fixture_modules() -> Vec<(&'static str, Module)> {
    vec![
        ("Spawner", spawner()),
        ("Minion", minion()),
        ("GameRules", game_rules()),
    ]
}

/// Store the fixture's modules in `project`'s module store, as a language
/// compiling its classes would.
fn install_modules(project: &Path) {
    for (class, module) in fixture_modules() {
        let dir = project.join("src/classes").join(class);
        let (entry, store) = pulsar_class::ModuleStore::for_class_dir(&dir).unwrap();
        store
            .write(
                &entry,
                "test",
                String::new(),
                module.to_json().unwrap().as_bytes(),
            )
            .unwrap();
    }
}

// ---- helpers --------------------------------------------------------------------

/// The run's log, as a CI job reading the game's output would see it.
#[derive(Clone, Default)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Log {
    type Writer = Log;
    fn make_writer(&'a self) -> Log {
        self.clone()
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Remove the project's files. The cook leaves this process's file index of
/// the project open, and Windows refuses to delete an open database, so the
/// index's cache (`.pulsar/cache`, nothing a game reads) is left to the
/// temporary folder.
fn remove_project(project: &Path) {
    fn remove(path: &Path) {
        if path.is_dir() {
            std::fs::remove_dir_all(path).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
    }
    for entry in std::fs::read_dir(project).unwrap().flatten() {
        if entry.file_name() != ".pulsar" {
            remove(&entry.path());
            continue;
        }
        for kept in std::fs::read_dir(entry.path()).unwrap().flatten() {
            if kept.file_name() != "cache" {
                remove(&kept.path());
            }
        }
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// What the generated `engine_main::setup()` does for a project with no
/// native actors: turn on scripting for the installed content.
fn generated_setup(game: &mut TickLoop) -> Result<(), String> {
    game.enable_project_scripting()?;
    Ok(())
}

fn run_packaged(content: &Path, frames: u64) -> HeadlessReport {
    let options = LaunchOptions {
        headless: true,
        frames: Some(frames),
        content: Some(content.to_path_buf()),
        ..LaunchOptions::default()
    };
    let report = run_with(options, generated_setup)
        .expect("headless run")
        .expect("a headless report");
    eprintln!(
        "{}{}",
        pulsar_game::standalone::HEADLESS_REPORT_PREFIX,
        report.to_json()
    );
    report
}

fn int_var(report: &HeadlessReport, class: &str, var: &str) -> i64 {
    let instance = report
        .instance_of(class)
        .unwrap_or_else(|| panic!("one {class} instance: {report:#?}"));
    instance
        .variables
        .get(var)
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| panic!("{class}.{var}: {instance:?}"))
}

fn check_report(report: &HeadlessReport, pak: bool, frames: u64) {
    assert!(report.ok(), "script problems: {:#?}", report.problems);
    assert!(report.packaged);
    assert_eq!(report.pak, pak);
    assert_eq!(report.profile, "shipping");
    assert_eq!(
        report.level.as_deref(),
        Some("scenes/main.level"),
        "startup level from the cooked settings"
    );
    assert_eq!(report.frames, frames);
    // begin_play ran on the placed Spawner and on the Minion it spawned.
    assert!(
        report.scripts.started >= 3,
        "Spawner, Minion and GameRules started: {:?}",
        report.scripts
    );
    assert_eq!(
        report.scripts.spawned, 1,
        "Spawner's begin_play spawned one Minion"
    );
    let minion = report
        .instance_of("Minion")
        .expect("the spawned Minion runs its script");
    assert_eq!(
        minion.variables.get("alive"),
        Some(&serde_json::json!(true)),
        "Minion begin_play ran"
    );
    // The event handler fired once, for the one broadcast.
    assert_eq!(
        int_var(report, "Spawner", "pings"),
        1,
        "Spawner.Ping handler ran"
    );
    // The global script ticked every frame after its first.
    assert!(int_var(report, "GameRules", "ticks") >= (frames as i64) - 1);
    // Bound to the placed object, with its stable id.
    let spawner = report.instance_of("Spawner").unwrap();
    assert!(spawner.id.starts_with("spawner::"), "{}", spawner.id);
}

// ---- the smoke test ---------------------------------------------------------------

#[test]
fn packaged_game_runs_from_a_clean_directory() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let log = Log::default();
    let _ = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .try_init();
    let work = tempfile::tempdir().unwrap();
    // Package a copy, so class-id or slot-id bookkeeping never touches the
    // source tree.
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);

    let mut options = pulsar_package::PackageOptions::new(&project, work.path().join("out-pak"));
    options.profile = BuildProfile::Shipping;
    options.skip_build = true;
    let report = pulsar_package::package(&options).expect("package (pak)");
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert_eq!(report.levels, ["scenes/main.level"]);
    assert_eq!(report.startup_level.as_deref(), Some("scenes/main.level"));
    // The mesh the level names, and the widget an installed plugin's class shows.
    assert_eq!(report.assets, 2, "{:#?}", report.files.keys());
    assert!(report.files.contains_key("assets/meshes/glass_red.mesh"));
    assert!(report
        .files
        .contains_key("Pulsar/modules/762f7d93-1e8c-44dd-b20d-0707e5506e5f.pvm"));
    assert!(
        !report.files.keys().any(|f| f.ends_with("module.json")),
        "shipped modules are binary"
    );

    let mut loose = options.clone();
    loose.out = work.path().join("out-loose");
    loose.loose = true;
    pulsar_package::package(&loose).expect("package (loose)");

    // Copy the packages somewhere else and remove the project: the games
    // must not need it.
    let shipped = tempfile::tempdir().unwrap();
    copy_dir(&work.path().join("out-pak"), &shipped.path().join("pak"));
    copy_dir(
        &work.path().join("out-loose"),
        &shipped.path().join("loose"),
    );
    // The game binary holds the project's content key (its generated code
    // installs it); this test is that binary.
    let key = pulsar_content::ContentKey::load_or_create(&project).unwrap();
    pulsar_content::install_content_key(key);
    remove_project(&project);
    drop(work);

    // Shipped data: no machine paths, a registry for the asset, cooked levels.
    let pak_content = shipped.path().join("pak/Content");
    let pak = pulsar_content::PakSet::open(&pak_content, key).unwrap();
    for path in pak.entries().keys() {
        let bytes = pak.read(path).unwrap();
        if let Some(problem) = pulsar_package::machine_path_in(path, &bytes, &project) {
            panic!("{problem}");
        }
        assert!(!String::from_utf8_lossy(&bytes).contains("CARGO_MANIFEST_DIR"));
    }
    let registry =
        pulsar_content::AssetRegistry::from_json(&pak.read("Pulsar/asset_registry.json").unwrap())
            .unwrap();
    let mesh = registry
        .get("assets/meshes/glass_red.mesh")
        .expect("registered asset");
    assert_eq!(
        pak.entry("assets/meshes/glass_red.mesh").map(|e| e.len),
        Some(mesh.size),
        "the registered asset is packed"
    );
    let level: serde_json::Value =
        serde_json::from_slice(&pak.read("scenes/main.level").unwrap()).unwrap();
    assert!(level.get("editor").is_none(), "editor camera dropped");
    assert!(
        level["objects"][0].get("locked").is_none(),
        "lock flag dropped"
    );
    assert_eq!(
        level["objects"][0]["component_instances"][0]["data"]["class"],
        "762f7d93-1e8c-44dd-b20d-0707e5506e5f",
        "class GUID resolved"
    );
    // The mesh path lives in the component; the load migration drops the
    // stale `props` copy.
    assert_eq!(
        level["objects"][1]["component_instances"][0]["data"]["mesh_asset"],
        "assets/meshes/glass_red.mesh"
    );
    assert!(level["objects"][1]["props"].get("mesh_asset").is_none());
    let scripting: serde_json::Value =
        serde_json::from_slice(&pak.read("Pulsar/scripting.json").unwrap()).unwrap();
    assert_eq!(
        scripting["global_scripts"][0],
        "7234fdfc-d1c3-4404-bf65-2f434d11b654"
    );

    // The packaged game finds its content next to its executable.
    let found =
        pulsar_content::ContentRoot::discover_from(&shipped.path().join("pak"), None).unwrap();
    assert!(found.is_packaged() && found.pak().is_some());

    // Run it: from the pak, then from loose files.
    std::env::set_var("PULSAR_ASSET_CACHE", shipped.path().join("asset-cache"));
    let frames = 10;
    let report = run_packaged(&pak_content, frames);
    check_report(&report, true, frames);
    // Pak assets were unpacked for Helio's file-based mesh loader, and the
    // level's and the spawned Minion's meshes are bound from there. They
    // name the same file, which loads once and is shared.
    let cache = shipped.path().join("asset-cache");
    assert!(std::fs::read_dir(&cache).unwrap().next().is_some());
    // The meshes plugin's line of the report (`ContentReportRegistration`).
    let meshes = &report.world["meshes"];
    let (components, bound) = (meshes["components"].as_u64(), meshes["bound"].as_u64());
    assert!(
        components.is_some_and(|components| components >= 2) && bound == components,
        "floor and minion meshes bound: {meshes}"
    );
    let text = log.text();
    let loaded: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("StaticMeshComponent: loaded"))
        .collect();
    assert!(!loaded.is_empty(), "the mesh loaded:\n{text}");
    // The logged source is the canonical path (`\\?\C:\...` on Windows).
    assert!(
        loaded
            .iter()
            .map(|l| l.replace('\\', "/"))
            .all(|l| { l.contains("assets/meshes/glass_red.mesh") && l.contains("asset-cache") }),
        "{loaded:?}"
    );
    assert!(!text.contains("failed to load mesh"), "{text}");

    let report = run_packaged(&shipped.path().join("loose/Content"), frames);
    check_report(&report, false, frames);
}

#[test]
fn selected_plugin_render_pipeline_is_cooked_as_a_referenced_asset() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);
    std::fs::write(
        project.join("Pulsar.toml"),
        "[plugins]\n\"pulsar.default_pipelines\" = true\n",
    )
    .unwrap();

    let level_path = project.join("scenes/main.level");
    let mut level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level_path).unwrap()).unwrap();
    level["world_settings"] = serde_json::json!({
        "pipeline_version": 1,
        "render_pipeline": "plugins/Default Pipelines/default/Deferred.rendergraph"
    });
    std::fs::write(&level_path, serde_json::to_vec_pretty(&level).unwrap()).unwrap();

    let mut options = pulsar_package::PackageOptions::new(&project, work.path().join("out"));
    options.skip_build = true;
    let report = pulsar_package::package(&options).expect("selected pipeline is packaged");

    let pipeline = "plugins/Default Pipelines/default/Deferred.rendergraph";
    assert!(report.files.contains_key(pipeline));
    assert_eq!(
        report.assets,
        3,
        "the mesh, the selected pipeline and the plugin class's widget are counted: {:#?}",
        report.files.keys()
    );
    let pak = pulsar_content::PakSet::open(
        report.out.join("Content"),
        pulsar_content::ContentKey::load_or_create(&project).unwrap(),
    )
    .unwrap();
    let registry =
        pulsar_content::AssetRegistry::from_json(&pak.read("Pulsar/asset_registry.json").unwrap())
            .unwrap();
    assert!(
        registry.get(pipeline).is_some(),
        "pipeline has an asset record"
    );

    // Standalone startup extracts `assets/` to a cache and points the engine's
    // project path there. Plugin snapshots remain in the package Content root;
    // the VFS must still serve them through that split.
    let content_key = pulsar_content::ContentKey::load_or_create(&project).unwrap();
    pulsar_game::standalone::install_content_key(content_key);
    let content = pulsar_content::ContentRoot::packaged(report.out.join("Content")).unwrap();
    content.install();
    let asset_root = content
        .asset_root_in(&work.path().join("asset-cache"))
        .unwrap();
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(asset_root.display().to_string());
    let runtime_path = asset_root.join(pipeline);
    assert_eq!(
        engine_fs::virtual_fs::read_file(&runtime_path).unwrap(),
        pak.read(pipeline).unwrap(),
        "packaged plugin snapshot resolves with the extracted asset cache as project root"
    );
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
}

/// A game has its translations and the fonts of its languages: the project's
/// own, and none for a server, which draws nothing.
#[test]
fn a_packaged_game_has_its_languages_and_their_fonts() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);
    let write = |name: &str, bytes: &[u8]| {
        let path = project.join("localization").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    write("ja.json", r#"{ "Play": "遊ぶ" }"#.as_bytes());
    write("fonts/ja.ttf", b"a font");
    let package = |server: bool| {
        let out = work.path().join(if server { "server" } else { "game" });
        let mut options = pulsar_package::PackageOptions::new(&project, out);
        options.skip_build = true;
        options.server = server;
        pulsar_package::package(&options).expect("it is packaged")
    };
    let shipped = |report: &pulsar_package::PackageReport| -> Vec<String> {
        let named = |file: &&String| file.starts_with("localization/");
        report.files.keys().filter(named).cloned().collect()
    };
    assert_eq!(
        shipped(&package(false)),
        ["localization/fonts/ja.ttf", "localization/ja.json"]
    );
    assert_eq!(shipped(&package(true)), ["localization/ja.json"]);
    let key = pulsar_content::ContentKey::load_or_create(&project).unwrap();
    pulsar_content::install_content_key(key);
    remove_project(&project);

    // The player picks a language, and the next run starts in it.
    let saves = work.path().join("saves");
    let run = |pick: Option<&str>| {
        let mut scene = None;
        let options = LaunchOptions {
            headless: true,
            frames: Some(3),
            content: Some(work.path().join("game/Content")),
            ..LaunchOptions::default()
        };
        run_with(options, |game| {
            game.set_save_dir(&saves);
            scene = Some(game.scene_store.clone());
            generated_setup(game)?;
            game.tick_once();
            if let Some(pick) = pick {
                pulsar_localization::of(&game.scene_store.read().world).set(pick)?;
            }
            Ok(())
        })
        .expect("headless run");
        let scene = scene.expect("the game's world");
        let texts = pulsar_localization::of(&scene.read().world);
        texts
    };
    run(Some("ja-JP"));
    let texts = run(None);
    assert_eq!(texts.available(), ["en", "ja"]);
    assert_eq!(texts.language().code(), "ja", "the choice was kept");
    assert_eq!(texts.language().translate("Play"), "遊ぶ");
    let fonts = texts.fonts();
    assert_eq!(fonts.len(), 1);
    assert_eq!(fonts[0].read().unwrap().as_ref(), b"a font");
}

/// A project that ships only what it uses of its packages: the game has the
/// mesh its level names, once, and not the file nothing names.
#[test]
fn a_game_can_leave_out_the_package_files_it_does_not_use() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);
    let package = work.path().join("kit");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::rename(
        project.join("assets/meshes/glass_red.mesh"),
        package.join("floor.mesh"),
    )
    .unwrap();
    std::fs::write(package.join("spare.bin"), [0xff, 0, 0xfe]).unwrap();
    for file in ["scenes/main.level", "src/classes/Minion/prefab.json"] {
        let text = std::fs::read_to_string(project.join(file)).unwrap();
        assert!(text.contains("meshes/glass_red.mesh"), "{file}");
        let text = text
            .replace("assets/meshes/glass_red.mesh", "meshes/glass_red.mesh")
            .replace("meshes/glass_red.mesh", "plugins/acme.kit/floor.mesh");
        std::fs::write(project.join(file), text).unwrap();
    }
    engine_fs::virtual_fs::set_package_mounts(
        &project,
        &[engine_fs::virtual_fs::PackageMount {
            id: "acme.kit".into(),
            dir: package,
            writable: false,
        }],
    )
    .unwrap();

    let ship = |out: &str| {
        let mut options = pulsar_package::PackageOptions::new(&project, work.path().join(out));
        options.profile = BuildProfile::Shipping;
        options.skip_build = true;
        options.loose = true;
        let report = pulsar_package::package(&options).expect("package");
        assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
        report
    };
    let of_the_package = |report: &pulsar_package::PackageReport| -> Vec<String> {
        let named = |file: &&String| file.contains("acme.kit") || file.ends_with("packages.list");
        report.files.keys().filter(named).cloned().collect()
    };
    assert_eq!(
        of_the_package(&ship("all")),
        [
            "assets/plugins/acme.kit/floor.mesh",
            "plugins/acme.kit/floor.mesh",
            "plugins/acme.kit/spare.bin",
            "plugins/packages.list",
        ]
    );
    pulsar_content::edit_project_file(&project, |file| {
        file.insert("only_used_package_files".into(), true.into());
    })
    .unwrap();
    assert_eq!(
        of_the_package(&ship("used")),
        ["assets/plugins/acme.kit/floor.mesh"]
    );

    engine_fs::virtual_fs::unmount_project(&project);
    let frames = 3;
    let report = run_packaged(&work.path().join("used/Content"), frames);
    check_report(&report, false, frames);
    let meshes = &report.world["meshes"];
    assert!(
        meshes["components"].as_u64() >= Some(2) && meshes["bound"] == meshes["components"],
        "the package's mesh is drawn: {meshes}"
    );
}

/// What the packager cannot see ships when the project asks for it, what a
/// component names under any key ships by itself, and the record of the build
/// says why.
#[test]
fn a_game_has_what_its_components_name_and_what_it_always_includes() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);
    for (file, bytes) in [
        ("effects/fire.particles", r#"{"emitters":[]}"#),
        ("lights/lamp.ies", "IESNA"),
        ("sprites/hero.sprite", "{}"),
        ("sprites/hero.sheet.png", "not decoded by the cook"),
        ("assets/doors/door_1.png", "one"),
        ("assets/doors/door_2.png", "two"),
        ("assets/doors/sketch.png", "not asked for"),
        ("data/items.csv", "a,b"),
    ] {
        let path = project.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let level_path = project.join("scenes/main.level");
    std::fs::copy(&level_path, project.join("scenes/cave.level")).unwrap();
    let mut level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level_path).unwrap()).unwrap();
    level["objects"][1]["props"]["effect"] = "effects/fire.particles".into();
    level["objects"][1]["props"]["ies_profile"] = "lights/lamp.ies".into();
    level["objects"][1]["props"]["sprite"] = "sprites/hero.sprite".into();
    std::fs::write(&level_path, serde_json::to_vec_pretty(&level).unwrap()).unwrap();
    pulsar_content::edit_project_file(&project, |file| {
        let always = [
            "assets/doors/door_*.png",
            "data",
            "scenes/cave.level",
            "gone/**",
        ];
        file.insert("always_include".into(), serde_json::json!(always));
    })
    .unwrap();

    let mut options = pulsar_package::PackageOptions::new(&project, work.path().join("game"));
    options.skip_build = true;
    options.loose = true;
    let report = pulsar_package::package(&options).expect("it is packaged");
    assert_eq!(report.warnings.len(), 1, "{:#?}", report.warnings);
    assert!(
        report.warnings[0].contains("`gone/**`"),
        "{:?}",
        report.warnings
    );
    for file in [
        "assets/data/items.csv",
        "assets/doors/door_1.png",
        "assets/doors/door_2.png",
        "assets/effects/fire.particles",
        "assets/lights/lamp.ies",
        "assets/sprites/hero.sheet.png",
        "assets/sprites/hero.sprite",
        "scenes/cave.level",
    ] {
        assert!(report.files.contains_key(file), "{file}");
    }
    assert!(!report.files.contains_key("assets/doors/sketch.png"));

    let graph = std::fs::read(project.join(".pulsar/build/cook/graph.json")).unwrap();
    let graph: serde_json::Value = serde_json::from_slice(&graph).unwrap();
    let why = |item: &str, key: &str| graph["items"][item][0][key].clone();
    assert_eq!(why("scenes/main.level", "via"), "startup_level");
    assert_eq!(
        why("assets/effects/fire.particles", "from"),
        "scenes/main.level"
    );
    assert_eq!(
        why("assets/sprites/hero.sheet.png", "from"),
        "assets/sprites/hero.sprite"
    );
    assert_eq!(
        why("assets/doors/door_1.png", "via"),
        "always_include assets/doors/door_*.png"
    );
}

/// A private key or token among what ships refuses a Shipping game and warns
/// in any other, without the text of it in either.
#[test]
fn a_secret_in_the_content_is_reported_and_never_shipped_to_players() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);
    // Put together here, so that no file of the repository looks like a secret.
    let secret = format!("ghp_{}", "a1".repeat(18));
    std::fs::create_dir_all(project.join("data")).unwrap();
    std::fs::write(project.join("data/notes.csv"), format!("token,{secret}")).unwrap();
    pulsar_content::edit_project_file(&project, |file| {
        file.insert("always_include".into(), serde_json::json!(["data"]));
    })
    .unwrap();

    let mut options = pulsar_package::PackageOptions::new(&project, work.path().join("game"));
    options.skip_build = true;
    options.profile = pulsar_content::BuildProfile::Dev;
    // Twice: the second cook may not read a file that did not change.
    for _ in 0..2 {
        let report = pulsar_package::package(&options).expect("a test build is packaged");
        let warned = report
            .warnings
            .iter()
            .filter(|w| w.contains("data/notes.csv holds an access token"))
            .count();
        assert_eq!(warned, 1, "{:#?}", report.warnings);
        assert!(!report.warnings.iter().any(|w| w.contains(&secret)));
    }

    options.profile = pulsar_content::BuildProfile::Shipping;
    options.out = work.path().join("shipping");
    let error = pulsar_package::package(&options).expect_err("players would get the token");
    let message = error.to_string();
    assert!(message.contains("data/notes.csv"), "{message}");
    assert!(!message.contains(&secret), "{message}");
    assert!(!options.out.join("Content").exists(), "nothing was written");
}

/// A dedicated server gets the game's levels, scripts and meshes (physics makes
/// colliders of them), and nothing that is only seen: no texture, no pipeline.
#[test]
fn a_servers_content_leaves_out_what_only_a_client_shows() {
    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);
    let texture = "assets/textures/floor.png";
    std::fs::create_dir_all(project.join("assets/textures")).unwrap();
    std::fs::write(project.join(texture), b"not decoded by the cook").unwrap();
    let level_path = project.join("scenes/main.level");
    let mut level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level_path).unwrap()).unwrap();
    level["objects"][1]["props"]["texture"] = "textures/floor.png".into();
    level["objects"][1]["props"]["sound"] = "sounds/not_there.ogg".into();
    level["world_settings"] = serde_json::json!({
        "pipeline_version": 1,
        "render_pipeline": "plugins/Default Pipelines/default/Deferred.rendergraph"
    });
    std::fs::write(&level_path, serde_json::to_vec_pretty(&level).unwrap()).unwrap();

    let package = |server: bool| {
        let out = work.path().join(if server { "server" } else { "game" });
        let mut options = pulsar_package::PackageOptions::new(&project, out);
        options.skip_build = true;
        options.server = server;
        pulsar_package::package(&options).expect("it is packaged")
    };
    let (game, server) = (package(false), package(true));
    let has = |report: &pulsar_package::PackageReport, end: &str| {
        report.files.keys().any(|file| file.ends_with(end))
    };
    for shown in [texture, ".rendergraph"] {
        assert!(has(&game, shown), "{shown}: {:?}", game.files.keys());
        assert!(!has(&server, shown), "{shown}: {:?}", server.files.keys());
    }
    for (name, _) in game.files.iter().filter(|(name, _)| {
        !name.ends_with(texture) && !name.starts_with("plugins/") && !name.contains("/cache/")
    }) {
        assert!(server.files.contains_key(name), "the server lacks {name}");
    }
    assert!(server.files.contains_key("assets/meshes/glass_red.mesh"));
    assert!(
        !game.warnings.is_empty(),
        "the game says a sound is missing"
    );
    assert!(server.warnings.is_empty(), "{:?}", server.warnings);
}

/// The textures of a package are ready for the GPU, each as its material
/// samples it, and the game neither decodes nor compresses one. A build made to
/// iterate leaves that to the game.
#[test]
fn a_packaged_game_has_its_textures_ready_for_the_gpu() {
    use helio_textures::cooked_texture::{CookFormat, TextureUse};
    use helio_textures::shipped_textures::SHIPPED_TEXTURES_DIR;
    use helio_textures::texture_assets::{decode_image_file_for, set_preferred_cook_format};
    use helio_textures::texture_groups::{self, OVERRIDES_FILE};
    use plugin_editor_api::CookOptimization;

    let _standalone = STANDALONE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // The game finds its textures by the project path, which the engine holds.
    engine_state::EngineContext::new().set_global();
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    copy_dir(&fixture(), &project);
    install_modules(&project);

    // Two materials: one samples its texture as a colour, one as a normal map.
    let graph = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../../plugins/vendor/materials/examples_assets/TexturedTint.material/shader_graph_save.json",
    );
    let colour = std::fs::read_to_string(graph).unwrap();
    let normal = colour
        .replace("textures/albedo.png", "textures/bumps.png")
        .replace("\"base_color\"", "\"normal\"");
    for (name, graph) in [("Wall", &colour), ("Bumps", &normal)] {
        let folder = project.join(format!("materials/{name}.material"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("shader_graph_save.json"), graph).unwrap();
    }
    std::fs::create_dir_all(project.join("textures")).unwrap();
    for name in ["albedo", "bumps"] {
        image::RgbImage::from_fn(256, 128, |x, y| image::Rgb([x as u8, y as u8, 200]))
            .save(project.join(format!("textures/{name}.png")))
            .unwrap();
    }
    let level_path = project.join("scenes/main.level");
    let mut level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level_path).unwrap()).unwrap();
    level["objects"][1]["props"]["material"] = "materials/Wall.material".into();
    level["objects"][1]["props"]["other"] =
        serde_json::json!({ "material": "materials/Bumps.material" });
    std::fs::write(&level_path, serde_json::to_vec_pretty(&level).unwrap()).unwrap();

    // A rule for the folder, and an entry that adds to it.
    let overrides = serde_json::json!({
        "rules": [{ "glob": "textures/**", "max_size": 128 }],
        "textures": { "textures/bumps.png": { "max_size": 64, "coarse_size": 0 } },
    });
    std::fs::create_dir_all(project.join(".pulsar")).unwrap();
    std::fs::write(project.join(OVERRIDES_FILE), overrides.to_string()).unwrap();

    let mut options = pulsar_package::PackageOptions::new(&project, work.path().join("out"));
    options.skip_build = true;
    let prepared = |report: &pulsar_package::PackageReport| {
        let files = report.files.keys();
        files
            .filter(|f| f.starts_with(SHIPPED_TEXTURES_DIR))
            .count()
    };
    let fast = pulsar_package::package(&options).unwrap();
    assert_eq!(prepared(&fast), 0, "a build made to iterate prepares none");
    options.optimization = CookOptimization::Optimized;
    let report = pulsar_package::package(&options).unwrap();
    // The colour, whether it is opaque, and the normal map.
    assert_eq!(prepared(&report), 3, "{:#?}", report.files);
    assert_eq!(report.assets, fast.assets);

    pulsar_game::standalone::install_content_key(
        pulsar_content::ContentKey::load_or_create(&project).unwrap(),
    );
    let content = pulsar_content::ContentRoot::packaged(report.out.join("Content")).unwrap();
    let root = content.asset_root_in(&work.path().join("cache")).unwrap();
    engine_state::set_project_path(root.display().to_string());
    pulsar_scenedb::set_derived_cache_dir(Some(work.path().join("derived")));
    set_preferred_cook_format(CookFormat::Bc7);
    let before = pulsar_scenedb::derived_stats().misses;
    texture_groups::reload_overrides();
    let textures = [
        ("albedo", TextureUse::Color, 128),
        ("bumps", TextureUse::Normal, 64),
    ];
    for (name, usage, size) in textures {
        let path = root.join(format!("assets/textures/{name}.png"));
        let values = texture_groups::values_for(&path.to_string_lossy(), &[usage], &[]);
        assert_eq!(values.max_size, size, "the game follows the project's file");
        let loaded = decode_image_file_for(&path, usage).unwrap();
        let cooked = loaded.cooked_for(CookFormat::Bc7, usage).unwrap();
        assert_eq!((cooked.width, cooked.format), (size, CookFormat::Bc7));
    }
    assert_eq!(pulsar_scenedb::derived_stats().misses, before);
    pulsar_scenedb::set_derived_cache_dir(None);
}

/// Every file under `root`, by its path below it.
fn files_under(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                found.insert(name.replace('\\', "/"), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// The same project packages into the same bytes, wherever it is and whenever
/// it is built: a release can be checked against its sources, and an update
/// only carries what changed.
#[test]
fn the_same_project_packages_into_the_same_bytes() {
    let _standalone = STANDALONE_TEST_LOCK.lock().unwrap();
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    let work = tempfile::tempdir().unwrap();
    let first = work.path().join("first/project");
    copy_dir(&fixture(), &first);
    install_modules(&first);
    // The key is the project's own, and goes where the project goes.
    pulsar_content::ContentKey::load_or_create(&first).unwrap();
    let second = work.path().join("somewhere else/project");
    copy_dir(&first, &second);

    for loose in [false, true] {
        let build = |project: &Path, out: &str| {
            let mut options = pulsar_package::PackageOptions::new(project, work.path().join(out));
            options.profile = BuildProfile::Shipping;
            options.skip_build = true;
            options.loose = loose;
            pulsar_package::package(&options).expect("package");
            files_under(&options.out)
        };
        let one = build(&first, if loose { "one-loose" } else { "one" });
        // Past the second that a file's time is kept to.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let other = build(&second, if loose { "other-loose" } else { "other" });
        assert!(!one.is_empty());
        assert_eq!(
            one.keys().collect::<Vec<_>>(),
            other.keys().collect::<Vec<_>>()
        );
        let differ: Vec<&String> = one
            .keys()
            .filter(|name| one[*name] != other[*name])
            .collect();
        assert!(differ.is_empty(), "loose {loose}: {differ:?}");
    }
}
