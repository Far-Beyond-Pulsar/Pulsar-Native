//! The project's own plugins (`extensions/`): built into the game only once
//! the user allowed them, and a broken one never takes the sync with it.

use std::path::{Path, PathBuf};

use crate::common::{cargo, project, read, write, Engine};
use pulsar_project::local_plugins::{self, editor, TrustStore};
use pulsar_project::{sync_trusting, EngineSdk, SyncOptions, SyncReport};

struct Fixture {
    _dir: tempfile::TempDir,
    engine: Engine,
    project: PathBuf,
    trust: TrustStore,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(dir.path().join("engine"));
    let project_dir = dir.path().join("game");
    project(&project_dir);
    let trust = TrustStore::at(dir.path().join("appdata/trust.json"));
    Fixture {
        _dir: dir,
        engine,
        project: project_dir,
        trust,
    }
}

impl Fixture {
    fn sync(&self) -> SyncReport {
        let sdk = EngineSdk::at(&self.engine.root).expect("the fixture is an engine checkout");
        sync_trusting(&self.project, &sdk, SyncOptions::default(), &self.trust).expect("sync")
    }

    fn game_manifest(&self) -> String {
        read(&self.project.join(".pulsar/build/game/Cargo.toml"))
    }

    fn game_plugins(&self) -> String {
        read(&self.project.join(".pulsar/build/game/src/plugins.rs"))
    }
}

/// A plugin of one crate in `extensions/<folder>`.
fn plugin(project: &Path, folder: &str, id: &str, package: &str, dependencies: &str) {
    let dir = project.join("extensions").join(folder);
    write(
        &dir.join("pulsar-plugin.toml"),
        &format!("id = \"{id}\"\nname = \"{folder}\"\nroot = \"{package}\"\n"),
    );
    write(
        &dir.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\n{dependencies}"
        ),
    );
    write(&dir.join("src/lib.rs"), "");
}

fn spinner(project: &Path) {
    plugin(
        project,
        "spinner",
        "game.spinner",
        "spinner_plugin",
        "pulsar_game = { workspace = true }\n",
    );
}

/// Cargo resolves the generated game.
fn assert_resolves(project: &Path) {
    let output = cargo()
        .args([
            "metadata",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(project.join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo metadata:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_project_plugin_is_built_only_once_the_project_is_allowed() {
    let f = fixture();
    spinner(&f.project);

    let report = f.sync();
    assert!(!f.game_manifest().contains("spinner_plugin"));
    assert!(!f.game_plugins().contains("spinner_plugin"));
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains("game.spinner") && p.contains("not been allowed")),
        "{:?}",
        report.problems
    );
    assert_eq!(local_plugins::awaiting_consent(&f.project, &f.trust), 1);
    // Left out is not missing: the game builds without it.
    report.ready_to_build().unwrap();

    f.trust.allow(&f.project).unwrap();
    assert_eq!(local_plugins::awaiting_consent(&f.project, &f.trust), 0);
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(f
        .game_manifest()
        .contains("spinner_plugin = { path = \"../../../extensions/spinner\" }"));
    assert!(f.game_plugins().contains("use spinner_plugin as _;"));
    assert_resolves(&f.project);

    f.trust.revoke(&f.project).unwrap();
    f.sync();
    assert!(!f.game_manifest().contains("spinner_plugin"));
}

/// A plugin's editor library feature reaches packages only the engine has, some
/// by a repository the engine patches. Cargo resolves every feature of a
/// workspace's member, on or off, and must not go looking for those.
#[test]
fn a_plugin_s_editor_library_feature_does_not_reach_outside_the_sdk() {
    let f = fixture();
    let manifest = f.engine.root.join("crates/pulsar_game/Cargo.toml");
    let with_feature = read(&manifest).replace(
        "[features]\n",
        "[features]\nshared-libraries = [\"dep:shared_ui\"]\n",
    );
    write(
        &manifest,
        &format!(
            "{with_feature}\n[dependencies.shared_ui]\npackage = \"unused_editor\"\n\
             git = \"https://example.com/upstream\"\noptional = true\n"
        ),
    );
    spinner(&f.project);
    let plugin = f.project.join("extensions/spinner/Cargo.toml");
    write(
        &plugin,
        &format!(
            "{}\n[features]\ndll = [\"pulsar_game/shared-libraries\"]\n",
            read(&plugin)
        ),
    );
    f.trust.allow(&f.project).unwrap();
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_resolves(&f.project);
}

/// `spinner` with an entry of the editor in a feature, some of it in a crate of
/// its own. Both use an engine crate that games do not get.
fn spinner_with_an_editor_tool(project: &Path) {
    spinner(project);
    let dir = project.join("extensions/spinner");
    let manifest = dir.join("Cargo.toml");
    write(
        &manifest,
        &format!(
            "{}unused_editor = {{ workspace = true, optional = true, features = [\"icons\"] }}\n\
             spinner_editor = {{ path = \"editor\", optional = true }}\n\n\
             [features]\ndefault = [\"gpu\"]\ngpu = []\n\
             editor = [\"dep:unused_editor\", \"dep:spinner_editor\"]\n\
             dll = [\"editor\", \"unused_editor/shared\"]\n",
            read(&manifest)
        ),
    );
    write(
        &dir.join("editor/Cargo.toml"),
        "[package]\nname = \"spinner_editor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nunused_editor = { workspace = true }\n",
    );
    write(&dir.join("editor/src/lib.rs"), "");
}

fn cargo_in(project: &Path, args: &[&str]) -> (bool, String) {
    let output = cargo()
        .args(args)
        .arg("--offline")
        .current_dir(project)
        .env("CARGO_TARGET_DIR", project.join("target"))
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

/// The game is built with the plugin and without its editor tool, which needs
/// an engine crate the SDK does not have.
#[test]
fn a_plugin_with_an_editor_tool_is_built_into_the_game_without_it() {
    let f = fixture();
    spinner(&f.project);
    f.trust.allow(&f.project).unwrap();
    f.sync();
    let root = f.project.join("Cargo.toml");
    let without = read(&root);

    spinner_with_an_editor_tool(&f.project);
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(f.game_manifest().contains("spinner_plugin"));
    assert!(!f.project.join(".pulsar/sdk/crates/unused_editor").exists());
    let stand_in = f.project.join(".pulsar/build/editor/unused_editor");
    let manifest = read(&stand_in.join("Cargo.toml"));
    assert!(
        manifest.contains("icons = []") && manifest.contains("shared = []"),
        "{manifest}"
    );
    assert_resolves(&f.project);
    assert!(!f.sync().changed(), "a second sync has nothing to do");

    let (ok, tree) = cargo_in(&f.project, &["tree", "-p", &report.package]);
    assert!(ok && tree.contains("spinner_plugin"), "{tree}");
    assert!(!tree.contains("editor"), "{tree}");
    let (ok, text) = cargo_in(&f.project, &["check", "-p", "spinner_plugin"]);
    assert!(ok, "{text}");
    let editor = ["check", "-p", "spinner_plugin", "--features", "editor"];
    let (ok, text) = cargo_in(&f.project, &editor);
    assert!(!ok && text.contains("is part of the editor"), "{text}");

    // Gone with the tool.
    std::fs::remove_dir_all(f.project.join("extensions/spinner")).unwrap();
    spinner(&f.project);
    f.sync();
    assert!(!stand_in.exists());
    assert_eq!(read(&root), without);
}

/// The plugin's crate of editor tools is a member of the game's workspace, and
/// so is a crate whose default features, off in the game, need the editor.
/// Compiling all of it stops at a stand-in, and works without those crates.
#[test]
fn the_whole_workspace_compiles_without_the_crates_that_need_the_editor() {
    let f = fixture();
    // The fixture's engine is empty, which the generated game does not compile with.
    let check = |more: &[&str]| {
        let args = ["check", "--workspace", "--exclude", "star_fall"];
        let play = ["--exclude", "star_fall_play"];
        cargo_in(&f.project, &[&args[..], &play, more].concat())
    };
    spinner_with_an_editor_tool(&f.project);
    let dir = f.project.join("extensions/spinner");
    let manifest = read(&dir.join("Cargo.toml")).replace(
        "[dependencies]\n",
        "[dependencies]\nspinner_part = { path = \"part\", default-features = false }\n",
    );
    write(&dir.join("Cargo.toml"), &manifest);
    write(
        &dir.join("part/Cargo.toml"),
        "[package]\nname = \"spinner_part\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nunused_editor = { workspace = true, optional = true }\n\n\
         [features]\ndefault = [\"dep:unused_editor\"]\n",
    );
    write(&dir.join("part/src/lib.rs"), "");
    let left_out = || local_plugins::left_out_of_workspace_builds(&f.project, &f.trust);
    assert!(left_out().is_empty(), "not allowed, so not a member");
    f.trust.allow(&f.project).unwrap();
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    let names: Vec<String> = left_out().into_iter().collect();
    assert_eq!(names, ["spinner_editor", "spinner_part"]);
    for name in &names {
        let (ok, text) = check(&["--exclude", name]);
        assert!(!ok && text.contains("is part of the editor"), "{text}");
    }
    let (ok, text) = check(&["--exclude", &names[0], "--exclude", &names[1]]);
    assert!(ok, "{text}");
}

/// The scripts crate stays in: the plugin with a crate of its name is not in
/// the game.
#[test]
fn a_scripts_crate_named_as_a_plugin_s_editor_crate_is_not_left_out() {
    let f = fixture();
    spinner_with_an_editor_tool(&f.project);
    let dir = f.project.join("extensions/spinner");
    for file in ["Cargo.toml", "editor/Cargo.toml"] {
        let text = read(&dir.join(file)).replace("spinner_editor", "fall_scripts");
        write(&dir.join(file), &text);
    }
    f.trust.allow(&f.project).unwrap();
    assert!(!f.sync().problems.is_empty());
    let left_out = local_plugins::left_out_of_workspace_builds(&f.project, &f.trust);
    assert!(left_out.is_empty(), "{left_out:?}");
}

/// What the game would compile has to be there, whatever feature asks for it,
/// and so has the crate itself in the engine.
#[test]
fn an_editor_crate_that_the_game_would_compile_is_refused() {
    let f = fixture();
    f.trust.allow(&f.project).unwrap();
    let refused = |features: &str, crate_name: &str| {
        plugin(
            &f.project,
            "spinner",
            "game.spinner",
            "spinner_plugin",
            &format!(
                "{crate_name} = {{ workspace = true, optional = true }}\n\n[features]\n{features}"
            ),
        );
        let problems = f.sync().problems;
        assert!(!f.game_manifest().contains("spinner_plugin"));
        assert!(!f.project.join(".pulsar/build/editor").exists());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains(crate_name) && problems[0].contains("does not provide to games"),
            "{problems:?}"
        );
    };
    refused(
        "default = [\"editor\"]\neditor = [\"dep:unused_editor\"]\n",
        "unused_editor",
    );
    refused("editor = [\"dep:not_a_crate\"]\n", "not_a_crate");
}

/// Wherever a manifest may name a dependency, an engine crate that games do not
/// get leaves out that plugin alone, and never stops Cargo from loading the game.
#[test]
fn an_editor_crate_is_found_in_every_table_of_a_manifest() {
    let f = fixture();
    f.trust.allow(&f.project).unwrap();
    for table in [
        "dev-dependencies",
        "dev_dependencies",
        "build-dependencies",
        "build_dependencies",
        "target.'cfg(windows)'.dependencies",
        "target.'cfg(windows)'.dev-dependencies",
        "target.'cfg(windows)'.build-dependencies",
    ] {
        plugin(
            &f.project,
            "spinner",
            "game.spinner",
            "spinner_plugin",
            &format!("\n[{table}]\nunused_editor = {{ workspace = true }}\n"),
        );
        let problems = f.sync().problems;
        assert_eq!(problems.len(), 1, "{table}: {problems:?}");
        assert!(problems[0].contains("unused_editor"), "{problems:?}");
        assert!(!f.game_manifest().contains("spinner_plugin"), "{table}");
    }
    assert_resolves(&f.project);
}

/// A plugin's own crate under another name, whose default features need the
/// editor: used only as far as the root crate turns them on.
#[test]
fn a_renamed_crate_of_a_plugin_is_followed_with_its_default_features() {
    let f = fixture();
    f.trust.allow(&f.project).unwrap();
    let with_tools = |more: &str| {
        plugin(
            &f.project,
            "spinner",
            "game.spinner",
            "spinner_plugin",
            &format!("tools = {{ path = \"tools\", package = \"spinner_tools\"{more} }}\n"),
        );
        let tools = f.project.join("extensions/spinner/tools");
        write(
            &tools.join("Cargo.toml"),
            "[package]\nname = \"spinner_tools\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nunused_editor = { workspace = true, optional = true }\n\n\
             [features]\ndefault = [\"ui\"]\nui = [\"dep:unused_editor\"]\n",
        );
        write(&tools.join("src/lib.rs"), "");
        f.sync().problems
    };
    let problems = with_tools("");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("`spinner_tools` depends on `unused_editor`"));

    let problems = with_tools(", default-features = false");
    assert!(problems.is_empty(), "{problems:?}");
    assert!(f.game_manifest().contains("spinner_plugin"));
    assert_resolves(&f.project);
}

/// The game's package never has the name of a stand-in: Cargo would refuse two
/// packages of one name and version.
#[test]
fn a_game_named_as_an_editor_crate_gets_another_package_name() {
    let f = fixture();
    write(
        &f.project.join("Pulsar.toml"),
        "[project]\nname = \"unused_editor\"\nversion = \"0.0.0\"\n",
    );
    spinner_with_an_editor_tool(&f.project);
    f.trust.allow(&f.project).unwrap();
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_ne!(report.package, "unused_editor");
    assert_resolves(&f.project);
}

/// The game is built without a plugin whose vendor's files are not here, and
/// says what to do; turned off, it says nothing.
#[test]
fn a_plugin_that_lacks_its_vendor_s_files_is_left_out() {
    let f = fixture();
    spinner(&f.project);
    let descriptor = f.project.join("extensions/spinner/pulsar-plugin.toml");
    let sha = "0".repeat(64);
    write(
        &descriptor,
        &format!(
            "{}\n[[external]]\nid = \"sdk\"\nname = \"Example SDK\"\nvendor = \"Example\"\n\
             version = \"1\"\nurl = \"https://x.test\"\n\
             license = {{ path = \"LICENSE.txt\", size = 5, sha256 = \"{sha}\" }}\n\
             files = [{{ path = \"x.h\", size = 6, sha256 = \"{sha}\" }}]\n",
            read(&descriptor)
        ),
    );
    f.trust.allow(&f.project).unwrap();
    let report = f.sync();
    assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
    assert!(report.problems[0].contains("accepted its license"));
    assert!(!f.game_manifest().contains("spinner_plugin"));

    let project = f.project.join("Pulsar.toml");
    let on = read(&project);
    write(
        &project,
        "[project]\nname = \"Star Fall\"\n\n[plugins]\n\"game.spinner\" = false\n",
    );
    assert!(f.sync().problems.is_empty());
    write(&project, &on);

    let plugin = pulsar_plugins::PluginDescriptor::parse(&read(&descriptor)).unwrap();
    let (store, external) = (f.trust.external(), &plugin.external[0]);
    store.accept(&plugin.id, external).unwrap();
    assert!(f.sync().problems[0].contains("not downloaded"));
    let dir = store.dir(&plugin.id, external);
    write(&dir.join("LICENSE.txt"), "terms");
    write(&dir.join("x.h"), "header");
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(f.game_manifest().contains("spinner_plugin"));
}

/// The loading screen credits what the game is built with, from the plugin's
/// folder, and nothing of a plugin that is not in it.
#[test]
fn a_project_plugin_s_credits_are_shown_while_it_is_in_the_game() {
    let f = fixture();
    spinner(&f.project);
    let folder = f.project.join("extensions/spinner");
    let descriptor = folder.join("pulsar-plugin.toml");
    write(
        &descriptor,
        &format!(
            "{}\n[[credits]]\nname = \"Example\"\nlogo = \"credits/x.svg\"\n\
             [[credits]]\nname = \"No image\"\nlogo = \"credits/none.png\"\n",
            read(&descriptor)
        ),
    );
    write(&folder.join("credits/x.svg"), "<svg/>");
    let shown = |listed| pulsar_project::credits::shown(Some(&f.project), &listed, &f.trust);
    let on = pulsar_plugins::ProjectPlugins::default;
    assert!(shown(on()).is_empty(), "not allowed");

    f.trust.allow(&f.project).unwrap();
    let credits = shown(on());
    assert_eq!(credits.len(), 2);
    assert_eq!(
        credits[0].logo,
        Some((pulsar_plugins::IconFormat::Svg, b"<svg/>".to_vec()))
    );
    assert_eq!(
        (credits[1].name.as_str(), &credits[1].logo),
        ("No image", &None)
    );
    assert!(shown(on().with(&["game.spinner"], false)).is_empty());
}

#[test]
fn a_disabled_project_plugin_is_not_built() {
    let f = fixture();
    spinner(&f.project);
    f.trust.allow(&f.project).unwrap();
    write(
        &f.project.join("Pulsar.toml"),
        "[project]\nname = \"Star Fall\"\n\n[plugins]\n\"game.spinner\" = false\n",
    );
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(!f.game_manifest().contains("spinner_plugin"));
}

#[test]
fn a_broken_project_plugin_is_left_out_and_the_others_are_built() {
    let f = fixture();
    spinner(&f.project);
    write(
        &f.project.join("extensions/garbled/pulsar-plugin.toml"),
        "id = ",
    );
    // Takes an engine plugin's id.
    plugin(&f.project, "lamps", "pulsar.lights", "lamps_plugin", "");
    // Needs something the engine does not give games.
    plugin(
        &f.project,
        "needy",
        "game.needy",
        "needy_plugin",
        "unused_editor = { workspace = true }\n",
    );
    // Would be a workspace of its own.
    plugin(&f.project, "own", "game.own", "own_plugin", "[workspace]\n");
    // The descriptor names another package.
    plugin(&f.project, "renamed", "game.renamed", "renamed_plugin", "");
    write(
        &f.project.join("extensions/renamed/pulsar-plugin.toml"),
        "id = \"game.renamed\"\nname = \"Renamed\"\nroot = \"other_plugin\"\n",
    );
    // Not a plugin at all.
    write(&f.project.join("extensions/notes/readme.txt"), "notes");

    f.trust.allow(&f.project).unwrap();
    let report = f.sync();
    for folder in ["garbled", "lamps", "needy", "own", "renamed"] {
        let dir = format!("extensions/{folder}:");
        assert!(
            report.problems.iter().any(|p| p.starts_with(&dir)),
            "{folder}: {:?}",
            report.problems
        );
    }
    assert_eq!(report.problems.len(), 5, "{:?}", report.problems);
    let manifest = f.game_manifest();
    assert!(manifest.contains("spinner_plugin"), "{manifest}");
    for left_out in [
        "lamps_plugin",
        "needy_plugin",
        "own_plugin",
        "renamed_plugin",
    ] {
        assert!(!manifest.contains(left_out), "{left_out}: {manifest}");
    }
}

#[test]
fn nothing_in_a_project_allows_its_own_plugins() {
    let f = fixture();
    spinner(&f.project);
    write(
        &f.project.join(".pulsar").join(local_plugins::TRUST_FILE),
        "{}",
    );
    assert!(!f.trust.allows(&f.project));

    // Allowing one project allows no other, and a damaged list allows none.
    let other = f.project.parent().unwrap().join("other");
    project(&other);
    f.trust.allow(&other).unwrap();
    assert!(!f.trust.allows(&f.project));
    write(
        &f.project.parent().unwrap().join("appdata/trust.json"),
        "not json",
    );
    assert!(!f.trust.allows(&other));
}

/// A plugin that waits for its vendor's files is refused with what to do, and
/// the others are still offered for building; once it has them it is offered
/// too, whatever was said of it before.
#[test]
fn a_blocked_plugin_does_not_hold_the_others_from_building_for_the_editor() {
    let f = fixture();
    let library = |folder: &str, id: &str, package: &str| {
        plugin(&f.project, folder, id, package, "");
        let manifest = f.project.join(format!("extensions/{folder}/Cargo.toml"));
        write(
            &manifest,
            &format!(
                "{}\n[lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n[features]\ndll = []\n",
                read(&manifest)
            ),
        );
    };
    library("ready", "game.ready", "ready_plugin");
    library("vendor", "game.vendor", "vendor_plugin");
    let descriptor = f.project.join("extensions/vendor/pulsar-plugin.toml");
    let sha = "0".repeat(64);
    write(
        &descriptor,
        &format!(
            "{}\n[[external]]\nid = \"sdk\"\nname = \"Stand-in SDK\"\nvendor = \"Nobody\"\n\
             version = \"1\"\nurl = \"https://x.test\"\n\
             license = {{ path = \"LICENSE.txt\", size = 5, sha256 = \"{sha}\" }}\n\
             files = [{{ path = \"x.h\", size = 6, sha256 = \"{sha}\" }}]\n",
            read(&descriptor)
        ),
    );
    f.trust.allow(&f.project).unwrap();
    let plan = || editor::plan(&f.project, &f.trust, &[], &Default::default()).unwrap();
    let ids = |plan: &editor::Plan| -> Vec<String> {
        plan.build.iter().map(|plugin| plugin.id.clone()).collect()
    };
    let status = |id: &str, state| editor::Status {
        id: id.to_owned(),
        dir: String::new(),
        state,
    };
    let refused = status("game.vendor", editor::LoadState::Failed("license".into()));

    let blocked = plan();
    assert_eq!(ids(&blocked), ["game.ready"]);
    assert_eq!(blocked.refused[0].id, "game.vendor");
    assert!(blocked.refused[0].why.contains("accepted its license"));
    assert!(blocked.to_build(std::slice::from_ref(&refused)).is_empty());
    let waiting = status("game.ready", editor::LoadState::NeedsBuild);
    let offered = blocked.to_build(&[refused.clone(), waiting]);
    assert_eq!(offered, [&blocked.build[0]], "only the one it can build");

    let parsed = pulsar_plugins::PluginDescriptor::parse(&read(&descriptor)).unwrap();
    let (store, external) = (f.trust.external(), &parsed.external[0]);
    store.accept(&parsed.id, external).unwrap();
    let dir = store.dir(&parsed.id, external);
    write(&dir.join("LICENSE.txt"), "terms");
    write(&dir.join("x.h"), "header");
    let ready = plan();
    assert_eq!(ids(&ready), ["game.ready", "game.vendor"]);
    assert_eq!(ready.to_build(std::slice::from_ref(&refused)).len(), 1);

    editor::set_status(
        &f.project,
        "game.vendor",
        "extensions/vendor",
        editor::LoadState::Failed("license".into()),
    );
    editor::mark_needs_build(&f.project, "game.vendor", "extensions/vendor");
    assert_eq!(
        editor::statuses(&f.project)[0].state,
        editor::LoadState::NeedsBuild
    );
}
