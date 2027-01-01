//! The plugins of a package from GitHub: built into the game only once their
//! files, and the crates they bring in, are allowed.

use std::path::Path;

use crate::common::packages::Fixture;
use crate::common::{read, write};
use package_manager::update;
use pulsar_project::local_plugins::editor::{self, Plan};
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::{external, package_plugins, sync_trusting, SyncOptions, SyncReport};

/// A package whose plugin takes whatever `talk_sdk` 1 is there, added to the
/// project and allowed with version 1.0.0. `code` makes its files this test's own:
/// what is allowed for one run is allowed for the process.
fn allowed_with_a_crate(code: &str) -> Fixture {
    let f = Fixture::new();
    f.own_registry();
    f.publish("talk_sdk", "1.0.0");
    f.release_for("1.0.0", code, "", "talk_sdk = \"1\"\n");
    f.sync();
    f.add();
    allow(&f);
    f
}

fn allow(f: &Fixture) {
    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    f.trust.allow_package(&f.project, &review).unwrap();
}

fn sync(f: &Fixture, project: &Path, trust: &TrustStore) -> SyncReport {
    sync_trusting(project, &f.sdk(), SyncOptions::default(), trust).expect("sync")
}

/// The version of `talk_sdk` the game of `project` is built with.
fn built_with(project: &Path) -> Option<String> {
    let lock: toml::Table = read(&project.join("Cargo.lock")).parse().unwrap();
    lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"].as_str() == Some("talk_sdk"))
        .map(|package| package["version"].as_str().unwrap().to_owned())
}

#[test]
fn a_package_s_plugin_is_built_only_while_its_files_are_allowed() {
    let f = Fixture::new();
    f.release("1.0.0", "");
    f.sync();
    f.add();

    let report = f.sync();
    assert!(!f.game_manifest().contains("talk"));
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains("pulsar allow acme.talk")),
        "{:?}",
        report.problems
    );
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"]
    );

    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    assert_eq!(review.plugins, [("acme.talk".into(), "Talk".into())]);
    assert!(review.crates.is_empty(), "{:?}", review.crates);
    assert!(!f.project.join(".pulsar/package_review").exists());
    f.trust.allow_package(&f.project, &review).unwrap();

    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(report.packages_not_allowed.is_empty());
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());

    // Changed code asks again.
    f.release("1.0.1", "pub fn more() {}");
    f.with(|ctx, project| update(ctx, project, None)).unwrap();
    f.sync();
    assert!(!f.game_manifest().contains("talk"));
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"]
    );
}

/// Its editor feature may use engine crates that games do not get. That asks
/// for no more crates to be allowed.
#[test]
fn a_package_s_plugin_may_have_an_editor_tool() {
    let f = Fixture::new();
    f.release_for(
        "1.0.0",
        "// with an editor tool",
        "",
        "unused_editor = { workspace = true, optional = true }\n\n\
         [features]\neditor = [\"dep:unused_editor\"]\n",
    );
    f.sync();
    f.add();
    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    assert!(review.crates.is_empty(), "{:?}", review.crates);
    f.trust.allow_package(&f.project, &review).unwrap();

    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(report.packages_not_allowed.is_empty());
    assert!(f.game_manifest().contains("packages/acme.talk-"));
}

#[test]
fn the_editor_builds_a_package_s_plugin_only_once_it_is_allowed() {
    let f = Fixture::new();
    f.release("1.0.0", "");
    f.sync();
    f.add();
    f.sync();
    let plan = || editor::plan(&f.project, &f.trust, &[], &Default::default());
    assert_eq!(plan(), None);

    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    f.trust.allow_package(&f.project, &review).unwrap();
    // The project folder was never allowed: the package's permission is its
    // own. This plugin is not set up as a library, so it is refused by name.
    let Plan { build, refused } = plan().expect("the package is allowed");
    assert!(build.is_empty(), "{build:?}");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].why.contains("cdylib"), "{}", refused[0].why);
}

/// A package's plugin gets a vendor's files the way the project's own does:
/// once its code is allowed the license is asked about, and the game is built
/// without it until the files are here.
#[test]
fn a_package_s_plugin_waits_for_its_vendor_s_files() {
    let f = Fixture::new();
    let sha = "0".repeat(64);
    let os = external::HOST;
    f.release_with(
        "1.0.0",
        "pub fn with_an_sdk() {}",
        "",
        "",
        &format!(
            "[[external]]\nid = \"sdk\"\nname = \"Example SDK\"\nvendor = \"Example\"\n\
             version = \"2\"\nurl = \"https://x.test/2\"\n\
             license = {{ path = \"LICENSE.txt\", size = 5, sha256 = \"{sha}\" }}\n\
             files = [{{ path = \"bin/x.lib\", size = 7, sha256 = \"{sha}\", os = \"{os}\", \
             ship = true }}]\n"
        ),
    );
    f.sync();
    f.add();
    f.sync();
    let needing = || package_plugins::needing_files(&f.project, &f.trust);
    assert!(needing().is_empty(), "its code is not allowed yet");

    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    let asks = &review.external[0];
    assert_eq!((asks.host.as_str(), asks.bytes), ("x.test", 12));
    f.trust.allow_package(&f.project, &review).unwrap();

    let report = f.sync();
    assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
    assert!(report.problems[0].contains("accepted its license"));
    assert!(!f.game_manifest().contains("talk"));
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());
    let beside = || external::beside_game(&f.project, &f.trust, os);
    assert!(beside().is_empty());

    let [(package, plugin)] = &needing()[..] else {
        panic!("{:?}", needing());
    };
    assert_eq!(package, "acme.talk");
    let (store, sdk) = (f.trust.external(), &plugin.external[0]);
    store.accept(&plugin.id, sdk).unwrap();
    assert!(f.sync().problems[0].contains("not downloaded"));
    let here = store.dir(&plugin.id, sdk);
    write(&here.join("LICENSE.txt"), "terms");
    write(&here.join("bin/x.lib"), "library");
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    let names: Vec<String> = beside().into_iter().map(|(_, name)| name).collect();
    assert_eq!(names, ["x.lib", "Licenses/acme.talk-sdk.txt"]);

    // The version before it, last asked for in 1970, goes while the project is
    // open; the one in use stays.
    let old = here.with_file_name("1");
    write(&old.join("~asked"), "0");
    let installed = [pulsar_plugins::PluginDescriptor::parse(
        "id = \"x.other\"\nname = \"Other\"\nroot = \"other\"\n",
    )
    .unwrap()];
    let prune = |project| external::prune_superseded(&installed, &f.trust, project).unwrap();
    assert!(prune(None).is_empty());
    assert_eq!(prune(Some(f.project.as_path())), [old]);
    assert!(here.join("bin/x.lib").exists());

    f.trust.take_back_package(&f.project, "acme.talk").unwrap();
    assert!(needing().is_empty() && beside().is_empty());
}

#[test]
fn a_permission_that_is_taken_back_takes_the_plugin_out_again() {
    let f = allowed_with_a_crate("// taken back");
    f.sync();
    assert!(f.game_manifest().contains("talk"));
    let plan = || editor::plan(&f.project, &f.trust, &[], &Default::default());
    let planned = plan();
    editor::mark_needs_build(&f.project, "acme.talk", "talk");
    editor::forget_unplanned(&f.project, planned.as_ref());
    assert_eq!(editor::statuses(&f.project).len(), 1);

    let take_back = |id| f.trust.take_back_package(&f.project, id);
    assert!(take_back("acme.none").is_err());
    take_back("acme.talk").unwrap();
    assert!(take_back("acme.talk").is_err(), "nothing allows it now");

    // The crates stay in the lock, and allow nothing.
    let lock = read(&f.project.join("Pulsar.lock"));
    assert!(lock.contains("talk_sdk 1.0.0"), "{lock}");
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"]
    );
    f.sync();
    assert!(!f.game_manifest().contains("talk"));
    assert_eq!(plan(), None);
    editor::forget_unplanned(&f.project, None);
    assert!(editor::statuses(&f.project).is_empty());

    allow(&f);
    f.sync();
    assert!(f.game_manifest().contains("talk"));
}

#[test]
fn native_code_written_for_an_older_engine_waits_to_be_tried() {
    let f = Fixture::new();
    f.release_for("1.0.0", "", "engine = \"0.0.1\"\n", "");
    f.sync();
    f.add();
    f.sync();
    // A build machine's yes is for the files, not for another engine.
    package_plugins::allow_for_this_run(&f.project, &f.trust);
    let report = f.sync();
    assert!(!f.game_manifest().contains("talk"));
    assert!(
        report.problems.iter().any(|p| p.contains("try anyway")),
        "{:?}",
        report.problems
    );
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"]
    );

    // The person's yes, which the window labels "Try anyway".
    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    assert!(review.other_engine);
    f.trust.allow_package(&f.project, &review).unwrap();
    f.sync();
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());
}

#[test]
fn every_machine_takes_the_crates_pulsar_lock_records() {
    let f = allowed_with_a_crate("// every machine");
    let lock = read(&f.project.join("Pulsar.lock"));
    assert!(lock.contains("talk_sdk 1.0.0 registry+"), "{lock}");
    f.sync();
    assert_eq!(built_with(&f.project).as_deref(), Some("1.0.0"));

    // A newer version comes out, and a teammate clones the project.
    f.publish("talk_sdk", "1.1.0");
    let (project, trust) = f.cloned("teammate");
    // The record is no permission.
    let report = sync(&f, &project, &trust);
    assert_eq!(built_with(&project), None, "{:?}", report.problems);
    assert_eq!(package_plugins::awaiting(&project, &trust), ["acme.talk"]);

    let review = package_plugins::review(&project, &f.sdk(), &trust, "acme.talk").unwrap();
    let crates: Vec<&String> = review.crates.iter().collect();
    assert_eq!(crates.len(), 1, "{crates:?}");
    assert!(crates[0].starts_with("talk_sdk 1.0.0 "), "{crates:?}");
    trust.allow_package(&project, &review).unwrap();
    let report = sync(&f, &project, &trust);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(built_with(&project).as_deref(), Some("1.0.0"));
    assert_eq!(
        read(&project.join("Pulsar.lock")),
        lock,
        "the same crates change nothing in the committed file"
    );
}

#[test]
fn a_build_machine_builds_only_the_crates_pulsar_lock_names() {
    let f = allowed_with_a_crate("// build machine");
    let (project, trust) = f.cloned("machine");
    package_plugins::allow_for_this_run(&project, &trust);
    let report = sync(&f, &project, &trust);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(built_with(&project).as_deref(), Some("1.0.0"));
    let game = project.join("Cargo.toml");
    package_plugins::check_build(&project, &game, &trust).unwrap();

    // The version the lock names is gone, so another would be built.
    f.yank("talk_sdk", "1.0.0");
    f.publish("talk_sdk", "1.1.0");
    std::fs::remove_file(project.join("Cargo.lock")).unwrap();
    let error = package_plugins::check_build(&project, &game, &trust).unwrap_err();
    assert!(error.contains("talk_sdk 1.1.0"), "{error}");
    let report = sync(&f, &project, &trust);
    assert_eq!(report.packages_not_allowed, ["acme.talk"]);
    let problems = report.problems.join("\n");
    assert!(problems.contains("talk_sdk 1.1.0"), "{problems}");
    assert!(problems.contains("commit Pulsar.lock"), "{problems}");
    let game = read(&project.join(".pulsar/build/game/Cargo.toml"));
    assert!(!game.contains("talk"), "{game}");
}

#[test]
fn a_lock_that_names_no_crates_lets_a_build_machine_build_none() {
    let f = Fixture::new();
    f.own_registry();
    f.publish("talk_sdk", "1.0.0");
    f.release_for("1.0.0", "// nobody looked", "", "talk_sdk = \"1\"\n");
    f.sync();
    f.add();
    package_plugins::allow_for_this_run(&f.project, &f.trust);
    let report = f.sync();
    assert_eq!(report.packages_not_allowed, ["acme.talk"]);
    assert!(!f.game_manifest().contains("talk"));
}

#[test]
fn a_package_that_drops_out_of_the_game_waits_until_its_crates_are_allowed() {
    let f = allowed_with_a_crate("// drops out");
    f.sync();
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());

    f.yank("talk_sdk", "1.0.0");
    f.publish("talk_sdk", "1.1.0");
    let report = f.sync();
    assert!(!f.game_manifest().contains("talk"));
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"],
        "{:?}",
        report.problems
    );
    assert!(package_plugins::unchecked(&f.project, &f.trust).is_empty());
    // The editor does not offer a build that would be refused.
    let plan = || editor::plan(&f.project, &f.trust, &[], &Default::default());
    assert_eq!(plan(), None);

    // Allowing ends the wait, before the next sync too: `pulsar package`
    // asks first.
    allow(&f);
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());
    assert!(plan().is_some());
    f.sync();
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    assert_eq!(built_with(&f.project).as_deref(), Some("1.1.0"));
}

/// The checkout the editor is built from locks its own versions, so building
/// for the editor can take a crate that the game does not.
#[test]
fn a_build_refused_for_its_crates_is_not_offered_until_they_are_allowed() {
    let library = "talk_sdk = \"1\"\n\n[lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n\
                   [features]\ndll = []\n";
    let f = Fixture::new();
    f.own_registry();
    f.publish("talk_sdk", "1.0.0");
    f.release_for("1.0.0", "// other crates for the editor", "", library);
    f.sync();
    f.add();
    allow(&f);
    let plan = || editor::plan(&f.project, &f.trust, &[], &Default::default()).unwrap();
    let failed = [editor::Status {
        id: "acme.talk".to_owned(),
        dir: String::new(),
        state: editor::LoadState::Failed("refused".to_owned()),
    }];
    let planned = plan();
    assert_eq!(planned.to_build(&failed).len(), 1, "{planned:?}");

    let package = planned.build[0].package.clone().unwrap();
    let allowed = package.crates.first().unwrap();
    let newer = allowed.replace("talk_sdk 1.0.0", "talk_sdk 1.1.0");
    let check = |crates: &[&String]| {
        let crates = crates.iter().map(|line| (*line).clone()).collect();
        package_plugins::check_editor_build(&package.sha256, &package.crates, crates)
    };
    check(&[allowed]).unwrap();
    assert_eq!(plan(), planned);
    let why = check(&[&newer]).unwrap_err();
    assert!(why.contains("(talk_sdk 1.1.0)"), "{why}");

    let Plan { build, refused } = plan();
    assert!(build.is_empty(), "{build:?}");
    assert_eq!(refused[0].why, why);
    assert_eq!(refused[0].review.as_deref(), Some("acme.talk"));
    // The game is still built with what was allowed.
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());

    // The review lists that crate, and allowing it brings the build back.
    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    assert!(!review.crates.contains(&newer));
    assert!(review.editor_crates.contains(&newer));
    f.trust.allow_package(&f.project, &review).unwrap();
    assert_eq!(plan().to_build(&failed).len(), 1);
    f.sync();
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    assert_eq!(built_with(&f.project).as_deref(), Some("1.0.0"));
    let lock = read(&f.project.join("Pulsar.lock"));
    assert!(!lock.contains("talk_sdk 1.1.0"), "{lock}");
}

#[test]
fn a_package_whose_crates_cannot_be_found_out_is_named() {
    let f = allowed_with_a_crate("// not found out");
    f.sync();
    f.yank("talk_sdk", "1.0.0");
    f.sync();
    assert!(!f.game_manifest().contains("talk"));
    // There is nothing to allow, so it is not said to wait for that.
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());
    let unchecked = package_plugins::unchecked(&f.project, &f.trust);
    assert!(unchecked["acme.talk"].contains("talk_sdk"), "{unchecked:?}");

    f.publish("talk_sdk", "1.0.0");
    f.sync();
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    assert!(package_plugins::unchecked(&f.project, &f.trust).is_empty());
}

#[test]
fn crates_a_pulled_lock_adds_are_asked_for_before_anything_is_synced() {
    let f = allowed_with_a_crate("// pulled");
    f.sync();
    let path = f.project.join("Pulsar.lock");
    let pulled = read(&path).replace("talk_sdk 1.0.0", "talk_sdk 1.1.0");
    std::fs::write(&path, pulled).unwrap();
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"]
    );
}

#[test]
fn a_crate_of_the_game_that_needs_a_newer_version_asks_again() {
    let f = allowed_with_a_crate("// newer");
    f.sync();
    f.publish("talk_sdk", "1.1.0");
    let manifest = f.project.join("scripts/fall/Cargo.toml");
    let needs = format!("{}talk_sdk = \"1.1\"\n", read(&manifest));
    std::fs::write(&manifest, needs).unwrap();

    let report = f.sync();
    assert_eq!(report.packages_not_allowed, ["acme.talk"]);
    let problems = report.problems.join("\n");
    assert!(problems.contains("talk_sdk 1.1.0"), "{problems}");
    allow(&f);
    let report = f.sync();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(built_with(&f.project).as_deref(), Some("1.1.0"));
    let lock = read(&f.project.join("Pulsar.lock"));
    assert!(
        lock.contains("talk_sdk 1.1.0") && !lock.contains("talk_sdk 1.0.0"),
        "{lock}"
    );
}

#[test]
fn a_review_says_what_is_new_since_the_package_was_last_allowed() {
    let f = Fixture::new();
    f.own_registry();
    f.publish("talk_sdk", "1.0.0");
    f.release_for("1.0.0", "// first", "", "talk_sdk = \"1\"\n");
    f.sync();
    f.add();
    let review = || package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    let first = review();
    assert_eq!(first.origin.github, "acme/talk");
    assert_eq!(first.origin.commit.len(), 40);
    assert_eq!(first.before, None);
    assert!(first.new_crates().is_empty(), "nothing to compare with");
    assert_eq!(first.comparison(), None);
    f.trust.allow_package(&f.project, &first).unwrap();

    // Other code, one crate more, and the other as it was.
    f.publish("spy", "0.1.0");
    let dependencies = "talk_sdk = \"1\"\nspy = \"0.1\"\n";
    f.release_for("1.0.1", "// second", "", dependencies);
    f.with(|ctx, project| update(ctx, project, None)).unwrap();
    let mut second = review();
    let before = second.before.clone().expect("1.0.0 was allowed");
    assert_eq!(before.version, "1.0.0");
    assert_eq!(before.origin, first.origin);
    let new: Vec<String> = second.new_crates().into_iter().collect();
    assert!(
        matches!(&new[..], [only] if only.starts_with("spy 0.1.0 ")),
        "{new:?}"
    );
    assert_eq!(
        second.comparison().unwrap(),
        format!(
            "https://github.com/acme/talk/compare/{}...{}",
            first.origin.commit, second.origin.commit
        )
    );
    assert_eq!(second.moved_from(), None);
    assert_eq!(
        package_plugins::awaiting(&f.project, &f.trust),
        ["acme.talk"],
        "what was allowed before allows nothing of this"
    );

    // The same package from another repository has no comparison.
    second.origin.github = "somebody/talk".into();
    assert_eq!(second.moved_from(), Some("acme/talk"));
    assert_eq!(second.comparison(), None);
}

#[test]
fn a_permission_from_before_origins_were_kept_still_holds() {
    let f = allowed_with_a_crate("// an older editor");
    let file = f.trust.permissions_file();
    let mut kept: serde_json::Value = serde_json::from_str(&read(&file)).unwrap();
    let removed = kept["allowed"][0].as_object_mut().unwrap().remove("of");
    assert!(removed.is_some(), "{kept}");
    write(&file, &kept.to_string());
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());
    let review = package_plugins::review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap();
    assert_eq!(review.before, None);
}
