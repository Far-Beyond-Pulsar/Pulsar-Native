//! The plugins of a package from GitHub: built into the game only once their
//! files, and the crates they bring in, are allowed. Against a repository made
//! here; the engine is the fixture's, so no network.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::common::{project, read, Engine};
use git2::{Repository, Signature};
use package_manager::{add_with_code, update, AddRequest, Context, Limits, Remotes, Version};
use pulsar_project::local_plugins::editor::{self, Plan};
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::{package_plugins, sync_trusting, EngineSdk, SyncOptions, SyncReport};

struct Fixture {
    dir: tempfile::TempDir,
    engine: Engine,
    project: PathBuf,
    trust: TrustStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(dir.path().join("engine"));
        let project_dir = dir.path().join("game");
        project(&project_dir);
        // The download cache the trust store looks in is beside it.
        let trust = TrustStore::at(dir.path().join("appdata/trust.json"));
        Fixture {
            engine,
            project: project_dir,
            trust,
            dir,
        }
    }

    fn sdk(&self) -> EngineSdk {
        EngineSdk::at(&self.engine.root).expect("the fixture is an engine checkout")
    }

    fn sync(&self) -> SyncReport {
        let options = SyncOptions::default();
        sync_trusting(&self.project, &self.sdk(), options, &self.trust).expect("sync")
    }

    fn game_manifest(&self) -> String {
        read(&self.project.join(".pulsar/build/game/Cargo.toml"))
    }

    /// Release `version` of the package `acme.talk`, whose plugin says `code`.
    fn release(&self, version: &str, code: &str) {
        self.release_for(version, code, "");
    }

    /// [`Self::release`] with `more` lines in the package's manifest.
    fn release_for(&self, version: &str, code: &str, more: &str) {
        let path = self.dir.path().join("github/acme/talk");
        let repository =
            Repository::open_bare(&path).unwrap_or_else(|_| Repository::init_bare(&path).unwrap());
        let manifest =
            format!("id = \"acme.talk\"\nversion = \"{version}\"\nplugins = [\"plugin\"]\n{more}");
        let blob = |text: &str| repository.blob(text.as_bytes()).unwrap();
        let tree = |entries: &[(&str, git2::Oid, i32)]| {
            let mut builder = repository.treebuilder(None).unwrap();
            for (name, id, mode) in entries {
                builder.insert(name, *id, *mode).unwrap();
            }
            builder.write().unwrap()
        };
        let source = tree(&[("lib.rs", blob(code), 0o100644)]);
        let plugin = tree(&[
            (
                "pulsar-plugin.toml",
                blob("id = \"acme.talk\"\nname = \"Talk\"\nroot = \"talk\"\n"),
                0o100644,
            ),
            (
                "Cargo.toml",
                blob(
                    "[package]\nname = \"talk\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n\
                     [dependencies]\npulsar_game = { workspace = true }\n",
                ),
                0o100644,
            ),
            ("src", source, 0o040000),
        ]);
        let root = tree(&[
            ("pulsar-package.toml", blob(&manifest), 0o100644),
            ("plugin", plugin, 0o040000),
        ]);
        let signature = Signature::now("t", "t@example.invalid").unwrap();
        let parent = repository
            .refname_to_id("refs/heads/main")
            .ok()
            .map(|id| repository.find_commit(id).unwrap());
        let commit = repository
            .commit(
                Some("refs/heads/main"),
                &signature,
                &signature,
                version,
                &repository.find_tree(root).unwrap(),
                &parent.iter().collect::<Vec<_>>(),
            )
            .unwrap();
        repository.set_head("refs/heads/main").unwrap();
        repository
            .reference(&format!("refs/tags/v{version}"), commit, true, "tag")
            .unwrap();
    }

    fn with<T>(&self, run: impl FnOnce(&Context<'_>, &Path) -> T) -> T {
        let cancel = AtomicBool::new(false);
        let context = Context {
            remotes: Remotes::folder(
                self.dir.path().join("appdata/packages"),
                self.dir.path().join("github"),
            ),
            engine: Version::new(0, 4, 0),
            limits: Limits::default(),
            cancel: &cancel,
            progress: &|_| {},
        };
        run(&context, &self.project)
    }

    fn add(&self) {
        let request = AddRequest {
            github: "acme/talk".into(),
            ..AddRequest::default()
        };
        self.with(|ctx, project| add_with_code(ctx, project, &request))
            .unwrap();
    }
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
    f.trust.allow_package(&review).unwrap();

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
    f.trust.allow_package(&review).unwrap();
    // The project folder was never allowed: the package's permission is its
    // own. This plugin is not set up as a library, so it is refused by name.
    let Plan { build, refused } = plan().expect("the package is allowed");
    assert!(build.is_empty(), "{build:?}");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].why.contains("cdylib"), "{}", refused[0].why);
}

#[test]
fn native_code_written_for_an_older_engine_waits_to_be_tried() {
    let f = Fixture::new();
    f.release_for("1.0.0", "", "engine = \"0.0.1\"\n");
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
    f.trust.allow_package(&review).unwrap();
    f.sync();
    assert!(f.game_manifest().contains("packages/acme.talk-"));
    assert!(package_plugins::awaiting(&f.project, &f.trust).is_empty());
}
