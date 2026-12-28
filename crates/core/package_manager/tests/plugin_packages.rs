//! Packages with plugins: listed with what they need, and added only by a
//! caller that says it will review their code.
//! Against repositories made here; no network.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use git2::{Oid, Repository, Signature};
use package_manager::{
    add, add_with_code, code_packages, installed, preview_add, record_crates, restore, update,
    AddRequest, Context, Limits, Lock, Preview, Remotes, Version,
};

const PROJECT: &str = "[project]\nname = \"Test\"\n\n[plugins]\n\"pulsar.ui\" = false\n";
const FILE: i32 = 0o100644;

struct World {
    temp: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let world = Self {
            temp: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.project()).unwrap();
        std::fs::write(world.project().join("Pulsar.toml"), PROJECT).unwrap();
        world
    }

    fn project(&self) -> PathBuf {
        self.temp.path().join("project")
    }

    fn cache(&self) -> PathBuf {
        self.temp.path().join("cache")
    }

    /// Every file and folder of the project.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        read_all(&self.project(), &mut found);
        found
    }

    fn remotes(&self) -> Remotes {
        Remotes::folder(self.cache(), self.temp.path().join("github"))
    }

    fn with<T>(&self, run: impl FnOnce(&Context<'_>) -> T) -> T {
        let cancel = AtomicBool::new(false);
        run(&Context {
            remotes: self.remotes(),
            engine: Version::new(0, 3, 3),
            limits: Limits::default(),
            cancel: &cancel,
            progress: &|_| {},
        })
    }

    fn repository(&self, name: &str) -> Repository {
        let path = self.temp.path().join("github").join("acme").join(name);
        Repository::open_bare(&path).unwrap_or_else(|_| Repository::init_bare(&path).unwrap())
    }

    /// A commit of exactly `files`, tagged `tag`.
    fn release(&self, name: &str, tag: &str, files: &[(&str, &[u8], i32)]) -> Oid {
        let repository = self.repository(name);
        let tree = repository.find_tree(tree(&repository, files)).unwrap();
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
                tag,
                &tree,
                &parent.iter().collect::<Vec<_>>(),
            )
            .unwrap();
        repository.set_head("refs/heads/main").unwrap();
        repository
            .reference(&format!("refs/tags/{tag}"), commit, true, "tag")
            .unwrap();
        commit
    }

    fn request(name: &str) -> AddRequest {
        AddRequest {
            github: format!("acme/{name}"),
            ..AddRequest::default()
        }
    }

    fn preview(&self, name: &str) -> package_manager::Result<Preview> {
        self.with(|ctx| preview_add(ctx, &self.project(), &Self::request(name)))
    }

    /// The release `v1.0.0` of the plugin package `acme.talk`, with `extra`
    /// files.
    fn talk(&self, name: &str, extra: &[(&str, &[u8], i32)]) {
        let mut files: Vec<(&str, &[u8], i32)> = vec![
            (
                "pulsar-package.toml",
                b"id = \"acme.talk\"\nversion = \"1.0.0\"\ncontent = \"content\"\nplugins = [\"plugin\"]\nrequires = [\"pulsar.ui\"]\n",
                FILE,
            ),
            ("content/data.txt", b"hello", FILE),
            (
                "plugin/pulsar-plugin.toml",
                b"id = \"acme.talk\"\nname = \"Talk\"\nroot = \"talk\"\n",
                FILE,
            ),
            (
                "plugin/Cargo.toml",
                b"[package]\nname = \"talk\"\nversion = \"1.0.0\"\n[dependencies]\nserde = \"1\"\n",
                FILE,
            ),
            ("plugin/src/lib.rs", b"#![forbid(unsafe_code)]\n", FILE),
            ("plugin/build.rs", b"fn main() {}\n", FILE),
        ];
        files.extend_from_slice(extra);
        self.release(name, "v1.0.0", &files);
    }
}

/// The tree of `files`, `/` separated.
fn tree(repository: &Repository, files: &[(&str, &[u8], i32)]) -> Oid {
    let mut builder = repository.treebuilder(None).unwrap();
    let mut folders: BTreeMap<&str, Vec<(&str, &[u8], i32)>> = BTreeMap::new();
    for &(path, data, mode) in files {
        match path.split_once('/') {
            Some((folder, rest)) => folders.entry(folder).or_default().push((rest, data, mode)),
            None => {
                // A submodule's entry names a commit this repository has not.
                let id = if mode == 0o160000 {
                    Oid::from_str("1111111111111111111111111111111111111111").unwrap()
                } else {
                    repository.blob(data).unwrap()
                };
                builder.insert(path, id, mode).unwrap();
            }
        }
    }
    for (folder, files) in folders {
        builder
            .insert(folder, tree(repository, &files), 0o040000)
            .unwrap();
    }
    builder.write().unwrap()
}

fn read_all(dir: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            into.insert(path.clone(), Vec::new());
            read_all(&path, into);
        } else {
            into.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
}

#[test]
fn a_plugin_package_is_listed_and_never_added() {
    let world = World::new();
    world.talk("talk", &[]);
    let before = world.snapshot();

    let preview = world.preview("talk").unwrap();
    let plugin = &preview.plugins[0];
    assert_eq!(
        (plugin.id.as_str(), plugin.folder.as_str()),
        ("acme.talk", "plugin")
    );
    assert_eq!(
        plugin.crates[0].build_script.as_deref(),
        Some("plugin/build.rs")
    );
    assert_eq!(plugin.registry_crates.iter().next().unwrap().name, "serde");
    assert_eq!(preview.turn_on, ["pulsar.ui"]);
    assert_eq!(preview.changes[0].id, "acme.talk");
    let locked = preview.lock.get("acme.talk").unwrap();
    assert_eq!(locked.version, "1.0.0");
    assert_eq!(locked.sha256.len(), 64);

    let error = world
        .with(|ctx| add(ctx, &world.project(), &World::request("talk")))
        .unwrap_err();
    assert!(error.to_string().contains("has plugins"), "{error}");
    assert_eq!(world.snapshot(), before, "neither wrote into the project");
}

#[test]
fn a_previewed_lock_is_the_one_adding_writes() {
    let world = World::new();
    world.release(
        "pack",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.pack\"\nversion = \"1.0.0\"\ncontent = \"content\"\n",
                FILE,
            ),
            ("content/data.txt", b"one", FILE),
        ],
    );
    let preview = world.preview("pack").unwrap();
    assert!(preview.plugins.is_empty());
    world
        .with(|ctx| add(ctx, &world.project(), &World::request("pack")))
        .unwrap();
    let written = std::fs::read_to_string(world.project().join("Pulsar.lock")).unwrap();
    assert_eq!(Lock::parse(&written).unwrap(), preview.lock);
}

#[test]
fn what_is_not_source_is_refused() {
    let cases: [(&str, &[u8]); 9] = [
        ("plugin/bin/talk.dll", b"x"),
        ("plugin/data.bin", b"\x7fELF\x02"),
        ("plugin/libtalk.rlib", b"x"),
        ("plugin/blob.bin", b"!<arch>\n"),
        ("plugin/run.sh", b"echo"),
        (
            "plugin/.cargo/config.toml",
            b"[build]\nrustc-wrapper = \"x\"\n",
        ),
        ("rust-toolchain.toml", b"[toolchain]\n"),
        // Code outside every plugin and crate folder.
        ("tools/gen.rs", b"fn main() {}\n"),
        ("content/code.rs", b"fn main() {}\n"),
    ];
    for (n, (path, data)) in cases.into_iter().enumerate() {
        let world = World::new();
        let name = format!("talk{n}");
        world.talk(&name, &[(path, data, FILE)]);
        assert!(world.preview(&name).is_err(), "{path}");
    }
}

#[test]
fn a_plugin_the_project_already_has_is_refused() {
    let world = World::new();
    world.talk("talk", &[]);
    let own = world.project().join("extensions/own");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(
        own.join("pulsar-plugin.toml"),
        "id = \"acme.talk\"\nname = \"Mine\"\nroot = \"mine\"\n",
    )
    .unwrap();
    let error = world.preview("talk").unwrap_err();
    assert!(error.to_string().contains("acme.talk"), "{error}");
}

#[test]
fn adding_with_code_writes_the_source_and_shows_only_the_content() {
    let world = World::new();
    world.talk("talk", &[]);
    let plan = world
        .with(|ctx| add_with_code(ctx, &world.project(), &World::request("talk")))
        .unwrap();
    assert!(
        plan.notes.iter().any(|n| n.contains("pulsar allow")),
        "{:?}",
        plan.notes
    );

    let code = code_packages(&world.cache(), &world.project()).unwrap();
    assert_eq!(code.len(), 1);
    assert_eq!(code[0].plugins, ["plugin"]);
    assert_eq!(code[0].crates, ["plugin"]);
    assert!(code[0].folder.join("plugin/src/lib.rs").is_file());
    let shown = installed(&world.cache(), &world.project()).unwrap();
    assert_eq!(shown[0].content, code[0].folder.join("content"));

    // A file changed by hand is not the source that was fetched.
    std::fs::write(code[0].folder.join("plugin/src/lib.rs"), "fn changed() {}").unwrap();
    assert!(code_packages(&world.cache(), &world.project())
        .unwrap()
        .is_empty());
}

const CRATE: &str = "serde 1.0.0 registry+https://github.com/rust-lang/crates.io-index \
                     0123456789012345678901234567890123456789012345678901234567890123";

#[test]
fn the_crates_that_were_allowed_stay_in_the_lock_until_the_files_change() {
    let world = World::new();
    let project = world.project();
    world.talk("talk", &[]);
    world
        .with(|ctx| add_with_code(ctx, &project, &World::request("talk")))
        .unwrap();
    let recorded = || {
        let packages = code_packages(&world.cache(), &project).unwrap();
        let crates = packages[0].locked_crates.iter().cloned();
        crates.collect::<Vec<String>>()
    };
    assert!(recorded().is_empty());

    let sha256 = code_packages(&world.cache(), &project).unwrap()[0]
        .sha256
        .clone();
    let crates = BTreeSet::from([CRATE.to_owned()]);
    assert!(
        record_crates(&project, "acme.talk", &"0".repeat(64), &crates).is_err(),
        "a person was shown other files"
    );
    record_crates(&project, "acme.talk", &sha256, &crates).unwrap();
    assert_eq!(recorded(), [CRATE]);

    // Other changes of the project's packages keep it.
    world.release(
        "rocks",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.rocks\"\nversion = \"1.0.0\"\ncontent = \"content\"\n",
                FILE,
            ),
            ("content/rock.txt", b"rock", FILE),
        ],
    );
    world
        .with(|ctx| add(ctx, &project, &World::request("rocks")))
        .unwrap();
    world.with(|ctx| restore(ctx, &project, true)).unwrap();
    assert_eq!(recorded(), [CRATE]);

    // Other files are something else to look at.
    let repository = world.repository("talk");
    let manifest = b"id = \"acme.talk\"\nversion = \"1.1.0\"\nplugins = [\"plugin\"]\n";
    let old = repository
        .find_reference("refs/tags/v1.0.0")
        .and_then(|tag| tag.peel_to_tree())
        .unwrap();
    let plugin = |name: &str| {
        let entry = old.get_path(Path::new(name)).unwrap();
        repository.find_blob(entry.id()).unwrap().content().to_vec()
    };
    world.release(
        "talk",
        "v1.1.0",
        &[
            ("pulsar-package.toml", manifest, FILE),
            (
                "plugin/pulsar-plugin.toml",
                &plugin("plugin/pulsar-plugin.toml"),
                FILE,
            ),
            ("plugin/Cargo.toml", &plugin("plugin/Cargo.toml"), FILE),
            ("plugin/src/lib.rs", b"pub fn more() {}\n", FILE),
        ],
    );
    world.with(|ctx| update(ctx, &project, None)).unwrap();
    assert!(recorded().is_empty(), "{:?}", recorded());
}

#[test]
fn a_lock_with_a_crate_that_is_not_one_is_refused() {
    let world = World::new();
    world.talk("talk", &[]);
    world
        .with(|ctx| add_with_code(ctx, &world.project(), &World::request("talk")))
        .unwrap();
    let text = std::fs::read_to_string(world.project().join("Pulsar.lock")).unwrap();
    let with = |line: &str| Lock::parse(&format!("{text}crates = [{line:?}]\n"));
    assert!(with(CRATE).is_ok());
    assert!(with(
        "cc 1.0.0 git+https://github.com/a/cc?rev=01#0123456789012345678901234567890123456789"
    )
    .is_ok());
    for line in [
        "",
        "serde",
        "serde 1.0.0",
        "serde one registry+https://github.com/rust-lang/crates.io-index",
        "../serde 1.0.0 registry+https://github.com/rust-lang/crates.io-index",
        "serde 1.0.0 path+file:///etc",
        "serde 1.0.0 registry+https://github.com/rust-lang/crates.io-index short",
    ] {
        assert!(with(line).is_err(), "{line:?}");
    }
}

#[test]
fn a_package_of_plugins_alone_shows_no_folder() {
    let world = World::new();
    world.release(
        "tool",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.tool\"\nversion = \"1.0.0\"\nplugins = [\"plugin\"]\n",
                FILE,
            ),
            (
                "plugin/pulsar-plugin.toml",
                b"id = \"acme.tool\"\nname = \"Tool\"\nroot = \"tool\"\n",
                FILE,
            ),
            (
                "plugin/Cargo.toml",
                b"[package]\nname = \"tool\"\nversion = \"1.0.0\"\n",
                FILE,
            ),
            ("plugin/src/lib.rs", b"", FILE),
        ],
    );
    world
        .with(|ctx| add_with_code(ctx, &world.project(), &World::request("tool")))
        .unwrap();
    assert_eq!(
        code_packages(&world.cache(), &world.project())
            .unwrap()
            .len(),
        1
    );
    assert!(installed(&world.cache(), &world.project())
        .unwrap()
        .is_empty());
}

#[test]
fn a_plugin_that_downloads_from_a_vendor_says_what_it_asks_for() {
    let world = World::new();
    let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let descriptor = format!(
        r#"id = "acme.talk"
name = "Talk"
root = "talk"
[[external]]
id = "sdk"
name = "Example SDK"
vendor = "Example"
version = "1.2.3"
url = "https://x.test/1.2.3"
license = {{ path = "LICENSE.txt", size = 3, sha256 = "{sha}" }}
files = [{{ path = "x.dll", size = 4, sha256 = "{sha}" }}]
"#
    );
    world.talk(
        "talk",
        &[("plugin/pulsar-plugin.toml", descriptor.as_bytes(), FILE)],
    );
    let preview = world
        .with(|ctx| preview_add(ctx, &world.project(), &World::request("talk")))
        .unwrap();
    let asks = &preview.plugins[0].external[0];
    assert_eq!(
        (asks.vendor.as_str(), asks.host.as_str(), asks.bytes),
        ("Example", "x.test", 7)
    );
    world
        .with(|ctx| add_with_code(ctx, &world.project(), &World::request("talk")))
        .unwrap();
}
