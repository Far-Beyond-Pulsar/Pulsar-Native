//! A package with a plugin, in a repository made here, and a project that adds
//! it. The engine is the fixture's, so no network.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use git2::{Repository, Signature};
use package_manager::{add_with_code, restore, AddRequest, Context, Limits, Remotes, Version};
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::{sync_trusting, EngineSdk, SyncOptions, SyncReport};

use super::{project, read, write, Engine};

/// A project, an engine and a repository of packages, in a temp directory.
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub engine: Engine,
    pub project: PathBuf,
    pub trust: TrustStore,
}

impl Fixture {
    pub fn new() -> Self {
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

    pub fn sdk(&self) -> EngineSdk {
        EngineSdk::at(&self.engine.root).expect("the fixture is an engine checkout")
    }

    pub fn sync(&self) -> SyncReport {
        let options = SyncOptions::default();
        sync_trusting(&self.project, &self.sdk(), options, &self.trust).expect("sync")
    }

    pub fn game_manifest(&self) -> String {
        read(&self.project.join(".pulsar/build/game/Cargo.toml"))
    }

    /// Release `version` of the package `acme.talk`, whose plugin says `code`.
    pub fn release(&self, version: &str, code: &str) {
        self.release_for(version, code, "", "");
    }

    /// [`Self::release`] with `more` lines in the package's manifest, and
    /// `dependencies` in the plugin's.
    pub fn release_for(&self, version: &str, code: &str, more: &str, dependencies: &str) {
        self.release_with(version, code, more, dependencies, "");
    }

    /// [`Self::release_for`] with `descriptor` at the end of the plugin's own.
    pub fn release_with(
        &self,
        version: &str,
        code: &str,
        more: &str,
        dependencies: &str,
        descriptor: &str,
    ) {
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
                blob(&format!(
                    "id = \"acme.talk\"\nname = \"Talk\"\nroot = \"talk\"\n{descriptor}"
                )),
                0o100644,
            ),
            (
                "Cargo.toml",
                blob(&format!(
                    "[package]\nname = \"talk\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n\
                     [dependencies]\npulsar_game = {{ workspace = true }}\n{dependencies}",
                )),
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

    /// What crates.io has, for everything below the fixture's folder: exactly
    /// the crates [`Self::publish`] was called for and [`Self::yank`] was not.
    pub fn own_registry(&self) {
        let crates = self.dir.path().join("crates.io");
        std::fs::create_dir_all(&crates).unwrap();
        write(
            &self.dir.path().join(".cargo/config.toml"),
            &format!(
                "[source.crates-io]\nreplace-with = \"here\"\n\n[source.here]\ndirectory = {:?}\n",
                crates
            ),
        );
    }

    /// Put `name` `version` into [`Self::own_registry`].
    pub fn publish(&self, name: &str, version: &str) {
        let folder = self.dir.path().join(format!("crates.io/{name}-{version}"));
        write(
            &folder.join("Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
        );
        write(&folder.join("src/lib.rs"), "");
        // A checksum of its own for each version; the files are not looked at.
        let sum: String = version.bytes().map(|b| format!("{b:02x}")).collect();
        write(
            &folder.join(".cargo-checksum.json"),
            &format!("{{\"files\":{{}},\"package\":\"{sum:0<64}\"}}"),
        );
    }

    pub fn yank(&self, name: &str, version: &str) {
        std::fs::remove_dir_all(self.dir.path().join(format!("crates.io/{name}-{version}")))
            .unwrap();
    }

    /// The project on another machine, with the files of this one that are
    /// committed. It has its own app data and has allowed nothing.
    pub fn cloned(&self, name: &str) -> (PathBuf, TrustStore) {
        let project_dir = self.dir.path().join(name).join("game");
        project(&project_dir);
        for file in ["Pulsar.toml", "Pulsar.lock"] {
            std::fs::copy(self.project.join(file), project_dir.join(file)).unwrap();
        }
        let trust = TrustStore::at(self.dir.path().join(name).join("appdata/trust.json"));
        self.with_cache(
            &self.dir.path().join(name).join("appdata/packages"),
            |ctx| restore(ctx, &project_dir, true),
        )
        .unwrap();
        (project_dir, trust)
    }

    pub fn with<T>(&self, run: impl FnOnce(&Context<'_>, &Path) -> T) -> T {
        self.with_cache(&self.dir.path().join("appdata/packages"), |ctx| {
            run(ctx, &self.project)
        })
    }

    fn with_cache<T>(&self, cache: &Path, run: impl FnOnce(&Context<'_>) -> T) -> T {
        let cancel = AtomicBool::new(false);
        let context = Context {
            remotes: Remotes::folder(cache.to_owned(), self.dir.path().join("github")),
            engine: Version::new(0, 4, 0),
            limits: Limits::default(),
            cancel: &cancel,
            progress: &|_| {},
        };
        run(&context)
    }

    pub fn add(&self) {
        let request = AddRequest {
            github: "acme/talk".into(),
            ..AddRequest::default()
        };
        self.with(|ctx, project| add_with_code(ctx, project, &request))
            .unwrap();
    }
}
