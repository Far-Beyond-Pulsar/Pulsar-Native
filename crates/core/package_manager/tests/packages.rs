//! Add, remove, update and restore against repositories made here. No network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use git2::{Oid, Repository, Signature};
use package_manager::{
    add, mount_installed, plan_add, remove, restore, status, update, AddRequest, Context, Error,
    Limits, Remotes, Status, Version,
};

const PROJECT: &str = "# mine\n[project]\nname = \"Test\"\n";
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

    /// A release of the content package `acme.<name>` with one file.
    fn package(&self, name: &str, version: &str, data: &str, more: &str) -> Oid {
        let manifest =
            format!("id = \"acme.{name}\"\nversion = \"{version}\"\ncontent = \"content\"\n{more}");
        self.release(
            name,
            &format!("v{version}"),
            &[
                ("pulsar-package.toml", manifest.as_bytes(), FILE),
                ("content/data.txt", data.as_bytes(), FILE),
            ],
        )
    }

    fn add(&self, name: &str, version: Option<&str>) -> package_manager::Result<()> {
        let request = AddRequest {
            github: format!("acme/{name}"),
            version: version.map(str::to_owned),
            ..AddRequest::default()
        };
        self.with(|ctx| add(ctx, &self.project(), &request).map(drop))
    }

    /// Every file of the project and its bytes.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        read_all(&self.project(), &mut found);
        found
    }

    fn text(&self, file: &str) -> String {
        std::fs::read_to_string(self.project().join(file)).unwrap()
    }

    /// The one data file of the installed version of `acme.<name>`.
    fn data(&self, name: &str) -> String {
        let installed = package_manager::installed(&self.cache(), &self.project()).unwrap();
        let package = installed
            .iter()
            .find(|p| p.id == format!("acme.{name}"))
            .unwrap();
        std::fs::read_to_string(package.content.join("data.txt")).unwrap()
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
fn add_update_and_remove_write_the_project() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    assert!(world.text("Pulsar.toml").starts_with(PROJECT));
    assert!(world.text("Pulsar.lock").contains("acme.pack"));
    assert!(world.text(".gitignore").contains("/.pulsar/packages/"));
    assert_eq!(world.data("pack"), "one");
    assert_eq!(
        status(&world.cache(), &world.project()).unwrap(),
        Status::Ready
    );

    world.package("pack", "1.1.0", "two", "");
    world.package("pack", "2.0.0", "three", "");
    // A new release changes nothing until asked.
    world.with(|ctx| restore(ctx, &world.project(), true).unwrap());
    assert_eq!(world.data("pack"), "one");
    world.with(|ctx| update(ctx, &world.project(), None).unwrap());
    assert_eq!(world.data("pack"), "two");
    assert!(world.text("Pulsar.toml").contains("1.1.0"));
    let store = world.project().join(".pulsar/packages");
    let folders = std::fs::read_dir(&store)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("acme.")
        })
        .count();
    assert_eq!(folders, 1, "the old version's folder is removed");

    world.with(|ctx| remove(ctx, &world.project(), "acme.pack").unwrap());
    assert!(!world.project().join("Pulsar.lock").exists());
    assert!(!world.text("Pulsar.toml").contains("acme.pack"));
}

#[test]
fn the_lock_gives_the_same_files_whatever_the_tag_says_now() {
    let world = World::new();
    let first = world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    // The same tag on other files.
    world.package("pack", "1.0.0", "moved", "");
    std::fs::remove_dir_all(world.project().join(".pulsar")).unwrap();
    std::fs::remove_dir_all(world.cache()).unwrap();
    assert_eq!(
        status(&world.cache(), &world.project()).unwrap(),
        Status::Missing(vec!["acme.pack".into()])
    );
    world.with(|ctx| restore(ctx, &world.project(), true).unwrap());
    assert_eq!(world.data("pack"), "one");
    assert!(world.text("Pulsar.lock").contains(&first.to_string()));
}

#[test]
fn restore_verifies_the_files_and_needs_no_network_when_they_are_cached() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    let data = package_manager::installed(&world.cache(), &world.project()).unwrap()[0]
        .content
        .join("data.txt");
    std::fs::write(&data, "edited").unwrap();
    assert!(matches!(
        status(&world.cache(), &world.project()).unwrap(),
        Status::Missing(_)
    ));

    let cancel = AtomicBool::new(false);
    let offline = Context {
        remotes: Remotes::offline(world.cache()),
        engine: Version::new(0, 3, 3),
        limits: Limits::default(),
        cancel: &cancel,
        progress: &|_| {},
    };
    restore(&offline, &world.project(), true).unwrap();
    assert_eq!(world.data("pack"), "one");

    // A lock whose hash is not that of the commit's files is refused.
    let lock = world.text("Pulsar.lock");
    let at = lock.find("sha256 = \"").unwrap() + "sha256 = \"".len();
    let mut wrong = lock.clone();
    wrong.replace_range(at..at + 64, &"0".repeat(64));
    std::fs::write(world.project().join("Pulsar.lock"), wrong).unwrap();
    assert!(matches!(
        restore(&offline, &world.project(), true),
        Err(Error::Refused(_))
    ));
}

#[test]
fn a_locked_restore_fails_when_the_files_disagree() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.package("pack", "1.1.0", "two", "");
    world.add("pack", Some("1.0.0")).unwrap();
    let edited = world.text("Pulsar.toml").replace("1.0.0", "1.1.0");
    std::fs::write(world.project().join("Pulsar.toml"), edited).unwrap();
    assert!(matches!(
        status(&world.cache(), &world.project()).unwrap(),
        Status::Changed(_)
    ));
    let locked = world.with(|ctx| restore(ctx, &world.project(), true).map(drop));
    assert!(matches!(locked, Err(Error::Disagree(_))));
    world.with(|ctx| restore(ctx, &world.project(), false).unwrap());
    assert_eq!(world.data("pack"), "two");
}

#[test]
fn a_dependency_comes_along_and_removing_never_takes_it_back() {
    let world = World::new();
    world.package("base", "1.0.0", "old", "");
    world.package("base", "1.2.0", "new", "");
    let needs = |version: &str| {
        format!("[dependencies]\n\"acme.base\" = {{ github = \"acme/base\", version = \"{version}\" }}\n")
    };
    world.package("first", "1.0.0", "first", &needs("1.0.0"));
    world.package("second", "1.0.0", "second", &needs("1.2.0"));
    world.add("first", None).unwrap();
    assert_eq!(world.data("base"), "old");
    world.add("second", None).unwrap();
    assert_eq!(world.data("base"), "new");

    world.with(|ctx| remove(ctx, &world.project(), "acme.second").unwrap());
    assert_eq!(world.data("base"), "new");
    assert!(world.text("Pulsar.toml").contains("\"acme.base\""));
}

#[test]
fn what_is_not_content_is_refused_and_the_project_is_left_alone() {
    let manifest: &[u8] = b"id = \"acme.bad\"\nversion = \"1.0.0\"\ncontent = \"content\"\n";
    let plugins: &[u8] =
        b"id = \"acme.bad\"\nversion = \"1.0.0\"\ncontent = \"content\"\nplugins = [\"p\"]\n";
    let ok: (&str, &[u8], i32) = ("content/data.txt", b"x", FILE);
    let cases: &[&[(&str, &[u8], i32)]] = &[
        &[("pulsar-package.toml", plugins, FILE), ok],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("content/a.ts", b"x", FILE),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("Cargo.toml", b"x", FILE),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("content/link", b"/etc", 0o120000),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("content/sub", b"", 0o160000),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("content/DATA.txt", b"y", FILE),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("content/aux.txt", b"y", FILE),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            ok,
            ("content/tool", b"\x7fELF", FILE),
        ],
        &[
            ("pulsar-package.toml", manifest, FILE),
            (
                "content/big",
                b"version https://git-lfs.github.com/spec/v1\n",
                FILE,
            ),
        ],
    ];
    for (index, files) in cases.iter().enumerate() {
        let world = World::new();
        world.release("bad", "v1.0.0", files);
        let before = world.snapshot();
        let result = world.add("bad", None);
        assert!(
            matches!(result, Err(Error::Refused(_))),
            "case {index}: {result:?}"
        );
        assert_eq!(world.snapshot(), before, "case {index}");
    }
}

#[test]
fn a_cancelled_change_leaves_the_project_as_it_was() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    let before = world.snapshot();
    let cancel = AtomicBool::new(false);
    let ctx = Context {
        remotes: world.remotes(),
        engine: Version::new(0, 3, 3),
        limits: Limits::default(),
        cancel: &cancel,
        // Stops while the package's files are being written.
        progress: &|line| {
            if line.starts_with("writing") {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    };
    let request = AddRequest {
        github: "acme/pack".into(),
        ..AddRequest::default()
    };
    let result = add(&ctx, &world.project(), &request).map(drop);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(world.snapshot(), before);
}

#[test]
fn a_preview_changes_nothing_and_a_newer_engine_offers_an_older_release() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.package("pack", "1.1.0", "two", "engine = \"9.0.0\"\n");
    let before = world.snapshot();
    let request = AddRequest {
        github: "acme/pack".into(),
        ..AddRequest::default()
    };
    let plan = world.with(|ctx| plan_add(ctx, &world.project(), &request).unwrap());
    assert_eq!(world.snapshot(), before);
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.lock().packages[0].version, "1.0.0");
    assert!(plan.notes.iter().any(|note| note.contains("9.0.0")));
}

#[test]
fn a_copy_of_a_project_class_is_refused() {
    let world = World::new();
    let class = world.project().join("classes/Rock.class");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join("class.json"), "{\"class_id\":\"mine\"}").unwrap();
    world.release(
        "pack",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.pack\"\nversion = \"1.0.0\"\ncontent = \"content\"\n",
                FILE,
            ),
            (
                "content/Other.class/class.json",
                b"{\"class_id\":\"mine\"}",
                FILE,
            ),
        ],
    );
    let before = world.snapshot();
    assert!(matches!(world.add("pack", None), Err(Error::Refused(_))));
    assert_eq!(world.snapshot(), before);
}

#[test]
fn installed_content_is_read_at_plugins_and_cannot_be_written() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    let _lease = mount_installed(&world.cache(), &world.project()).unwrap();
    let file = world.project().join("plugins/acme.pack/data.txt");
    assert_eq!(engine_fs::virtual_fs::read_file(&file).unwrap(), b"one");
    assert!(engine_fs::virtual_fs::write_file(&file, b"two").is_err());
    engine_fs::virtual_fs::unmount_project(&world.project());
}

/// Restore from the cache only.
fn restore_offline(world: &World, project: &Path) -> package_manager::Result<()> {
    let cancel = AtomicBool::new(false);
    let ctx = Context {
        remotes: Remotes::offline(world.cache()),
        engine: Version::new(0, 3, 3),
        limits: Limits::default(),
        cancel: &cancel,
        progress: &|_| {},
    };
    restore(&ctx, project, true).map(drop)
}

fn copy_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_all(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

#[test]
fn a_store_that_came_with_the_project_is_not_shown_until_it_is_verified() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    // A clone that carries the store along, with other content in it.
    let clone = world.temp.path().join("clone");
    copy_all(&world.project(), &clone);
    let store = clone.join(".pulsar/packages");
    let folder = std::fs::read_dir(&store)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("acme.")
        })
        .unwrap();
    std::fs::write(folder.join("content/data.txt"), "two").unwrap();
    // Even a lock that fits those files proves nothing; here it does not.
    assert!(package_manager::installed(&world.cache(), &clone)
        .unwrap()
        .is_empty());
    assert!(matches!(
        status(&world.cache(), &clone).unwrap(),
        Status::Missing(_)
    ));
    restore_offline(&world, &clone).unwrap();
    let installed = package_manager::installed(&world.cache(), &clone).unwrap();
    let data = std::fs::read_to_string(installed[0].content.join("data.txt")).unwrap();
    assert_eq!(data, "one");
}

#[test]
fn a_lock_cannot_move_a_dependency_or_misstate_a_size() {
    let world = World::new();
    let base = world.package("base", "1.0.0", "base", "");
    let other = world.release(
        "other",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.base\"\nversion = \"1.0.0\"\ncontent = \"content\"\n",
                FILE,
            ),
            ("content/data.txt", b"base", FILE),
        ],
    );
    world.package(
        "first",
        "1.0.0",
        "first",
        "[dependencies]\n\"acme.base\" = { github = \"acme/base\", version = \"1.0.0\" }\n",
    );
    world.add("first", None).unwrap();
    let lock = world.text("Pulsar.lock");
    let moved = lock
        .replace("acme/base", "acme/other")
        .replace(&base.to_string(), &other.to_string());
    let sized = lock.replace("bytes = ", "bytes = 1");
    for edited in [moved, sized] {
        std::fs::write(world.project().join("Pulsar.lock"), edited).unwrap();
        let result = world.with(|ctx| restore(ctx, &world.project(), true).map(drop));
        assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
    }
}

#[test]
fn files_that_are_not_leases_are_left_alone() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    let leases = world.project().join(".pulsar/packages/.leases");
    std::fs::create_dir_all(&leases).unwrap();
    std::fs::write(leases.join("notes.txt"), "mine").unwrap();
    world.package("pack", "1.1.0", "two", "");
    world.with(|ctx| update(ctx, &world.project(), None).map(drop).unwrap());
    assert!(leases.join("notes.txt").exists());
}

/// Making a link needs a privilege on Windows.
#[cfg(unix)]
#[test]
fn links_where_the_engine_writes_are_refused() {
    use std::os::unix::fs::symlink;
    for link in [
        ".gitignore",
        "Pulsar.lock",
        ".pulsar/packages/.leases",
        ".pulsar/packages/.lock",
    ] {
        let world = World::new();
        world.package("pack", "1.0.0", "one", "");
        let outside = world.temp.path().join("outside");
        std::fs::write(&outside, "secret").unwrap();
        let at = world.project().join(link);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        symlink(&outside, &at).unwrap();
        assert!(
            matches!(world.add("pack", None), Err(Error::Refused(_))),
            "{link}"
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret");
    }
}
