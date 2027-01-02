//! Add, remove, update and restore against repositories made here. No network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use git2::{Oid, Repository, Signature};
use package_manager::{
    add, apply, edit_in_project, mount_installed, new_in_project, peek_add, plan_add, plan_return,
    registry_of, remove, restore, status, update, AddRequest, Context, Error, Limits, Registry,
    Remotes, Status, Version,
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
    let mut wrong = lock;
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

/// A person decides about a package's code by the repository and commit they
/// are shown, so files verified as one repository's are not shown as another's.
#[test]
fn a_lock_cannot_say_that_verified_files_are_from_elsewhere() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    let ready = || status(&world.cache(), &world.project()).unwrap() == Status::Ready;
    assert!(ready());

    let (lock, listed) = (world.text("Pulsar.lock"), world.text("Pulsar.toml"));
    let write = |name: &str, text: &str| std::fs::write(world.project().join(name), text).unwrap();
    let elsewhere = |text: &str| text.replace("acme/pack", "trusted/pack");
    assert_ne!(elsewhere(&lock), lock);
    write("Pulsar.lock", &elsewhere(&lock));
    write("Pulsar.toml", &elsewhere(&listed));
    assert_eq!(
        status(&world.cache(), &world.project()).unwrap(),
        Status::Missing(vec!["acme.pack".into()])
    );
    assert!(package_manager::installed(&world.cache(), &world.project())
        .unwrap()
        .is_empty());
    // That repository does not have the commit, so restoring does not help.
    assert!(world
        .with(|ctx| restore(ctx, &world.project(), true))
        .is_err());

    // GitHub ignores case, so this is the same place.
    write("Pulsar.lock", &lock.replace("acme/pack", "Acme/Pack"));
    write("Pulsar.toml", &listed);
    assert!(ready());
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

/// A package being written is written to, so a link must not lead out of the
/// project: not where one is made or copied to, and not in one that is there.
#[cfg(unix)]
#[test]
fn a_package_of_the_project_is_not_reached_through_a_link() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    let project = world.project();
    world.package("rocks", "1.0.0", "one", "");
    world.add("rocks", None).unwrap();
    let outside = world.temp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, project.join("packages")).unwrap();
    let before = world.snapshot();
    for refused in [
        world.with(|ctx| new_in_project(ctx, &project, "me.kit")),
        world.with(|ctx| edit_in_project(ctx, &project, "acme.rocks")),
    ] {
        assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
    }
    assert_eq!(world.snapshot(), before);
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);

    // One that was made here, and whose content then became a link.
    std::fs::remove_file(project.join("packages")).unwrap();
    world
        .with(|ctx| new_in_project(ctx, &project, "me.kit"))
        .unwrap();
    let content = project.join("packages/me.kit/content");
    std::fs::rename(&content, outside.join("content")).unwrap();
    symlink(outside.join("content"), &content).unwrap();
    let refused = world.with(|ctx| restore(ctx, &project, true));
    assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
}

#[test]
fn an_install_trims_the_cache_of_downloads() {
    let world = World::new();
    world.package("rocks", "1.0.0", "one", "");
    std::fs::create_dir_all(world.cache()).unwrap();
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86400);
    // More than the 512 downloads that are kept.
    for number in 0..520 {
        let file = std::fs::File::create(world.cache().join(format!("old-{number}"))).unwrap();
        file.set_modified(long_ago).unwrap();
    }
    world.add("rocks", None).unwrap();
    assert_eq!(std::fs::read_dir(world.cache()).unwrap().count(), 512);
    assert_eq!(world.data("rocks"), "one");
}

/// What the window lists and previews: the files before anything changes, a
/// newer release by its tag alone, and a package whose files are gone.
#[test]
fn a_preview_lists_the_files_and_an_overview_says_how_each_package_stands() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "name = \"Pack\"\n");
    let request = AddRequest {
        github: "acme/pack".into(),
        ..AddRequest::default()
    };
    let plan = world.with(|ctx| plan_add(ctx, &world.project(), &request).unwrap());
    // Planned in one task and applied in another.
    fn sendable<T: Send>(_: &T) {}
    sendable(&plan);
    let incoming = plan.incoming();
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0].name, "Pack");
    assert_eq!(incoming[0].source, "acme/pack");
    let files: Vec<&str> = incoming[0].files.iter().map(|(p, _)| p.as_str()).collect();
    assert!(files.contains(&"content/data.txt"), "{files:?}");
    assert!(incoming[0].files.contains(&("content/data.txt".into(), 3)));

    world.with(|ctx| package_manager::apply(ctx, &plan).unwrap());
    let updates = |world: &World| {
        world.with(|ctx| package_manager::available_updates(ctx, &world.project()).unwrap())
    };
    assert!(updates(&world).is_empty());
    world.package("pack", "1.2.0", "two", "");
    world.package("pack", "2.0.0", "three", "");
    let before = world.snapshot();
    assert_eq!(updates(&world).get("acme.pack").unwrap(), "1.2.0");
    assert_eq!(world.snapshot(), before);

    let listed = || package_manager::overview(&world.cache(), &world.project()).unwrap();
    let package = listed().packages.remove(0);
    assert!(package.downloaded && package.listed && !package.pinned);
    assert_eq!(
        (package.name.as_str(), package.version.as_deref()),
        ("Pack", Some("1.0.0"))
    );
    std::fs::remove_dir_all(world.project().join(".pulsar")).unwrap();
    let missing = listed();
    assert!(!missing.packages[0].downloaded);
    assert_eq!(missing.packages[0].name, "acme.pack");
    assert_eq!(missing.disagreement, None);
}

/// Opening a project shows its packages; one without any has nothing written
/// into it.
#[test]
fn opening_a_project_mounts_what_it_has_and_writes_nothing_without_packages() {
    let world = World::new();
    let before = world.snapshot();
    package_manager::mount_project_packages(&world.cache(), &world.project()).unwrap();
    let _lease = mount_installed(&world.cache(), &world.project()).unwrap();
    assert_eq!(world.snapshot(), before);

    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    package_manager::mount_project_packages(&world.cache(), &world.project()).unwrap();
    let file = world.project().join("plugins/acme.pack/data.txt");
    assert_eq!(engine_fs::virtual_fs::read_file(&file).unwrap(), b"one");

    world.with(|ctx| remove(ctx, &world.project(), "acme.pack").unwrap());
    package_manager::mount_project_packages(&world.cache(), &world.project()).unwrap();
    assert!(engine_fs::virtual_fs::read_file(&file).is_err());
    engine_fs::virtual_fs::unmount_project(&world.project());
}

#[test]
fn a_listed_package_moves_to_another_major_version_when_asked() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    world.package("pack", "2.0.0", "two", "");
    world.add("pack", Some("2.0.0")).unwrap();
    assert_eq!(world.data("pack"), "two");
    assert!(world.text("Pulsar.toml").contains("2.0.0"));
    world.add("pack", Some("1.0.0")).unwrap();
    assert_eq!(world.data("pack"), "one");
}

#[test]
fn removing_names_what_uses_the_package_and_plugins_are_turned_on_only_when_asked() {
    let world = World::new();
    std::fs::write(
        world.project().join("Pulsar.toml"),
        format!("{PROJECT}\n[plugins]\n\"pulsar.ui\" = false\n"),
    )
    .unwrap();
    world.package("pack", "1.0.0", "one", "requires = [\"pulsar.ui\"]\n");
    let request = AddRequest {
        github: "acme/pack".into(),
        ..AddRequest::default()
    };
    world.with(|ctx| {
        let mut plan = plan_add(ctx, &world.project(), &request).unwrap();
        assert_eq!(plan.turn_on, ["pulsar.ui"]);
        plan.turn_on_plugins().unwrap();
        package_manager::apply(ctx, &plan).unwrap();
    });
    assert!(world.text("Pulsar.toml").contains("\"pulsar.ui\" = true"));

    std::fs::write(
        world.project().join("main.level"),
        "{\"mesh\":\"plugins/acme.pack/data.txt\"}",
    )
    .unwrap();
    let plan =
        world.with(|ctx| package_manager::plan_remove(ctx, &world.project(), "acme.pack").unwrap());
    assert_eq!(plan.used_by, ["acme.pack: main.level"]);
    assert!(!plan.used_by_incomplete);
}

#[test]
fn a_sample_is_copied_once_and_never_over_what_is_there() {
    let world = World::new();
    world.release(
        "pack",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.pack\"\nversion = \"1.0.0\"\ncontent = \"content\"\n[[samples]]\nname = \"Hall\"\npath = \"samples/hall\"\n",
                FILE,
            ),
            ("content/data.txt", b"x", FILE),
            ("samples/hall/hall.level", b"level", FILE),
        ],
    );
    world.add("pack", None).unwrap();
    let copy = || {
        world.with(|ctx| {
            package_manager::copy_sample(ctx, &world.project(), "acme.pack", "samples/hall")
        })
    };
    copy().unwrap();
    assert_eq!(world.text("samples/acme.pack/hall/hall.level"), "level");
    assert!(matches!(copy(), Err(Error::Refused(_))));
    assert!(world
        .with(|ctx| package_manager::copy_sample(ctx, &world.project(), "acme.pack", "content"))
        .is_err());
}

/// A project with `acme.pack`, whose sample `path` holds the one file `file`.
fn with_sample(path: &str, file: &str, data: &[u8]) -> World {
    let world = World::new();
    let manifest = format!(
        "id = \"acme.pack\"\nversion = \"1.0.0\"\ncontent = \"content\"\n[[samples]]\npath = \"{path}\"\n"
    );
    world.release(
        "pack",
        "v1.0.0",
        &[
            ("pulsar-package.toml", manifest.as_bytes(), FILE),
            ("content/data.txt", b"x", FILE),
            (&format!("{path}/{file}"), data, FILE),
        ],
    );
    world.add("pack", None).unwrap();
    world
}

#[test]
fn a_sample_that_is_itself_a_class_is_not_copied_over_a_class_of_that_name() {
    let world = with_sample(
        "samples/Rock.class",
        "class.json",
        b"{\"class_id\":\"theirs\"}",
    );
    let class = world.project().join("Rock.class");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join("class.json"), "{\"class_id\":\"mine\"}").unwrap();
    let before = world.snapshot();
    let copied = world.with(|ctx| {
        package_manager::copy_sample(ctx, &world.project(), "acme.pack", "samples/Rock.class")
    });
    assert!(matches!(copied, Err(Error::Refused(_))));
    assert_eq!(world.snapshot(), before);
}

#[cfg(unix)]
#[test]
fn a_sample_is_not_copied_through_a_link_the_project_brought() {
    let world = with_sample("samples/hall", "hall.level", b"level");
    let outside = world.temp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let parent = world.project().join("samples/acme.pack");
    std::fs::create_dir_all(&parent).unwrap();
    // Every name the copy could be staged under.
    let pid = std::process::id();
    let names = (0..100).map(|n| format!(".copy-{pid}-{n}"));
    for name in names.chain([format!(".copy-{pid}")]) {
        std::os::unix::fs::symlink(&outside, parent.join(name)).unwrap();
    }
    world
        .with(|ctx| {
            package_manager::copy_sample(ctx, &world.project(), "acme.pack", "samples/hall")
        })
        .unwrap();
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert_eq!(world.text("samples/acme.pack/hall/hall.level"), "level");
}

#[test]
fn a_file_kept_with_git_lfs_is_written_whole_and_checked() {
    use sha2::{Digest, Sha256};
    let world = World::new();
    let data = vec![7u8; 4096];
    let oid: String = Sha256::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {}\n",
        data.len()
    );
    world.release(
        "pack",
        "v1.0.0",
        &[
            (
                "pulsar-package.toml",
                b"id = \"acme.pack\"\nversion = \"1.0.0\"\ncontent = \"content\"\n",
                FILE,
            ),
            ("content/big.bin", pointer.as_bytes(), FILE),
        ],
    );
    let objects = world.temp.path().join("github/acme/pack/lfs-objects");
    std::fs::create_dir_all(&objects).unwrap();
    std::fs::write(objects.join(&oid), b"not it").unwrap();
    let before = world.snapshot();
    assert!(world.add("pack", None).is_err());
    assert_eq!(world.snapshot(), before);

    std::fs::write(objects.join(&oid), &data).unwrap();
    world.add("pack", None).unwrap();
    let installed = package_manager::installed(&world.cache(), &world.project()).unwrap();
    assert_eq!(
        std::fs::read(installed[0].content.join("big.bin")).unwrap(),
        data
    );
}

#[test]
fn a_new_package_passes_its_check_and_a_published_id_may_not_go() {
    let world = World::new();
    let folder = world.temp.path().join("authoring");
    package_manager::new_package(&folder, "acme.new").unwrap();
    assert!(package_manager::new_package(&folder, "acme.new").is_err());
    let check = || world.with(|ctx| package_manager::check_package(ctx, &folder).unwrap());
    // As made, before its author puts anything in it.
    assert!(check().problems.is_empty());
    let class = folder.join("content/Rock.class");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join("class.json"), "{\"class_id\":\"first\"}").unwrap();
    assert!(check().problems.is_empty());

    let repository = Repository::init(&folder).unwrap();
    let mut index = repository.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    let tree = repository.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = Signature::now("t", "t@example.invalid").unwrap();
    let commit = repository
        .commit(Some("HEAD"), &signature, &signature, "one", &tree, &[])
        .unwrap();
    repository
        .reference("refs/tags/v0.1.0", commit, false, "tag")
        .unwrap();
    assert!(check().problems.is_empty());
    // A class that moved kept its id.
    let moved = folder.join("content/Stone.class");
    std::fs::rename(&class, &moved).unwrap();
    assert_eq!(check().problems, Vec::<String>::new());
    std::fs::rename(&moved, &class).unwrap();
    std::fs::write(class.join("class.json"), "{\"class_id\":\"second\"}").unwrap();
    assert!(check().problems.iter().any(|p| p.contains("first")));
}

#[test]
fn a_check_reads_what_a_commit_would_hold() {
    let world = World::new();
    let folder = world.temp.path().join("authoring");
    package_manager::new_package(&folder, "acme.new").unwrap();
    let repository = Repository::init(&folder).unwrap();
    // A program that stays out of the repository is nobody else's.
    std::fs::write(folder.join(".gitignore"), "target/\n").unwrap();
    std::fs::create_dir_all(folder.join("content/target")).unwrap();
    std::fs::write(folder.join("content/target/built.dll"), "MZ").unwrap();
    let check = || world.with(|ctx| package_manager::check_package(ctx, &folder));
    assert!(check().unwrap().problems.is_empty());

    // One that git tracks all the same is published.
    let mut index = repository.index().unwrap();
    index
        .add_path(Path::new("content/target/built.dll"))
        .unwrap();
    index.write().unwrap();
    assert!(matches!(check(), Err(Error::Refused(why)) if why.contains("built.dll")));
}

#[test]
fn a_renamed_content_folder_does_not_hide_a_lost_id() {
    let world = World::new();
    let folder = world.temp.path().join("authoring");
    package_manager::new_package(&folder, "acme.new").unwrap();
    let class = folder.join("content/Rock.class");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join("class.json"), "{\"class_id\":\"first\"}").unwrap();
    let repository = Repository::init(&folder).unwrap();
    let mut index = repository.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    let tree = repository.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = Signature::now("t", "t@example.invalid").unwrap();
    let commit = repository
        .commit(Some("HEAD"), &signature, &signature, "one", &tree, &[])
        .unwrap();
    repository
        .reference("refs/tags/v0.1.0", commit, false, "tag")
        .unwrap();

    std::fs::rename(folder.join("content"), folder.join("assets")).unwrap();
    let manifest = folder.join("pulsar-package.toml");
    let renamed = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("content = \"content\"", "content = \"assets\"");
    std::fs::write(&manifest, renamed).unwrap();
    let check = || world.with(|ctx| package_manager::check_package(ctx, &folder).unwrap());
    assert_eq!(check().problems, Vec::<String>::new());
    std::fs::remove_dir_all(folder.join("assets/Rock.class")).unwrap();
    assert!(check().problems.iter().any(|p| p.contains("first")));
}

#[test]
fn a_check_refuses_a_file_that_adding_would() {
    let world = World::new();
    let folder = world.temp.path().join("authoring");
    package_manager::new_package(&folder, "acme.new").unwrap();
    std::fs::write(folder.join("content/big.bin"), vec![0u8; 4096]).unwrap();
    let checked = world.with(|ctx| {
        let limits = Limits {
            file_bytes: 1024,
            ..ctx.limits
        };
        let ctx = Context {
            remotes: world.remotes(),
            engine: ctx.engine.clone(),
            limits,
            cancel: ctx.cancel,
            progress: ctx.progress,
        };
        package_manager::check_package(&ctx, &folder)
    });
    assert!(matches!(checked, Err(Error::Refused(why)) if why.contains("big.bin")));
}

#[test]
fn a_new_package_is_in_the_project_and_writable() {
    let world = World::new();
    let project = world.project();
    world
        .with(|ctx| new_in_project(ctx, &project, "me.kit"))
        .unwrap();
    assert!(world.text("Pulsar.toml").starts_with("# mine\n"));
    assert!(world
        .text("Pulsar.toml")
        .contains("path = \"packages/me.kit\""));
    assert!(world
        .text("Pulsar.lock")
        .contains("path = \"packages/me.kit\""));
    assert_eq!(status(&world.cache(), &project).unwrap(), Status::Ready);
    // The same files as `new_package` makes, outside a project.
    let outside = world.temp.path().join("outside");
    package_manager::new_package(&outside, "me.kit").unwrap();
    for file in ["pulsar-package.toml", "README.md", "content/asset_ids.json"] {
        assert_eq!(
            world.text(&format!("packages/me.kit/{file}")),
            std::fs::read_to_string(outside.join(file)).unwrap(),
            "{file}"
        );
    }

    let _lease = mount_installed(&world.cache(), &project).unwrap();
    let shown = project.join("plugins/me.kit/data.txt");
    engine_fs::virtual_fs::write_file(&shown, b"made here").unwrap();
    assert_eq!(world.text("packages/me.kit/content/data.txt"), "made here");
    engine_fs::virtual_fs::unmount_project(&project);

    // Not twice, and not over a folder that is there.
    assert!(world
        .with(|ctx| new_in_project(ctx, &project, "me.kit"))
        .is_err());
    world.with(|ctx| remove(ctx, &project, "me.kit")).unwrap();
    assert!(!world.text("Pulsar.toml").contains("me.kit"));
    assert_eq!(world.text("packages/me.kit/content/data.txt"), "made here");
    assert!(world
        .with(|ctx| new_in_project(ctx, &project, "me.kit"))
        .is_err());
}

#[test]
fn a_package_whose_folder_was_deleted_can_be_removed() {
    let world = World::new();
    let project = world.project();
    world
        .with(|ctx| new_in_project(ctx, &project, "me.kit"))
        .unwrap();
    std::fs::remove_dir_all(project.join("packages")).unwrap();
    world.with(|ctx| remove(ctx, &project, "me.kit")).unwrap();
    assert!(!world.text("Pulsar.toml").contains("me.kit"));
    assert_eq!(
        status(&world.cache(), &project).unwrap(),
        Status::NoPackages
    );
}

#[test]
fn a_downloaded_package_is_read_only_until_it_is_copied_into_the_project() {
    let world = World::new();
    let project = world.project();
    world.package("rocks", "1.0.0", "one", "");
    world.add("rocks", None).unwrap();
    let shown = project.join("plugins/acme.rocks/data.txt");
    let lease = mount_installed(&world.cache(), &project).unwrap();
    assert!(engine_fs::virtual_fs::write_file(&shown, b"no").is_err());

    world
        .with(|ctx| edit_in_project(ctx, &project, "acme.rocks"))
        .unwrap();
    drop(lease);
    assert_eq!(status(&world.cache(), &project).unwrap(), Status::Ready);
    let _lease = mount_installed(&world.cache(), &project).unwrap();
    engine_fs::virtual_fs::write_file(&shown, b"changed").unwrap();
    assert_eq!(
        world.text("packages/acme.rocks/content/data.txt"),
        "changed"
    );
    // Editing its files does not make the two files disagree.
    world.with(|ctx| restore(ctx, &project, true)).unwrap();
    engine_fs::virtual_fs::unmount_project(&project);
}

#[test]
fn restore_refuses_a_package_that_needs_a_newer_engine() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "engine = \"0.3.3\"\n");
    world.add("pack", None).unwrap();
    let before = world.snapshot();
    let cancel = AtomicBool::new(false);
    let older = Context {
        remotes: world.remotes(),
        engine: Version::new(0, 3, 2),
        limits: Limits::default(),
        cancel: &cancel,
        progress: &|_| {},
    };
    let error = restore(&older, &world.project(), true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("needs engine 0.3.3"), "{error}");
    assert_eq!(world.snapshot(), before);
}

#[test]
fn restore_says_when_a_tag_moved_or_went_and_installs_the_locked_commit() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    let store = world.project().join(".pulsar");
    let notes = || {
        std::fs::remove_dir_all(&store).unwrap();
        world.with(|ctx| restore(ctx, &world.project(), true).unwrap().notes)
    };
    assert!(notes().is_empty());

    world.package("pack", "1.0.0", "moved", "");
    let moved = notes();
    assert!(moved[0].contains("names another commit"), "{moved:?}");
    assert_eq!(world.data("pack"), "one");

    world
        .repository("pack")
        .find_reference("refs/tags/v1.0.0")
        .unwrap()
        .delete()
        .unwrap();
    let gone = notes();
    assert!(gone[0].contains("no longer has a tag"), "{gone:?}");

    // Nothing to download: nothing is asked of the repository.
    let here = world.with(|ctx| restore(ctx, &world.project(), true).unwrap().notes);
    assert!(here.is_empty(), "{here:?}");
    // Without the network there is nothing to say, and it still restores.
    std::fs::remove_dir_all(&store).unwrap();
    restore_offline(&world, &world.project()).unwrap();
    assert_eq!(world.data("pack"), "one");
}

#[test]
fn a_copy_returns_to_the_published_package_and_its_folder_goes_to_the_trash() {
    let world = World::new();
    let manifest = "id = \"acme.pack\"\nversion = \"1.0.0\"\ncontent = \"content\"\n";
    let commit = world.release(
        "pack",
        "v1.0.0",
        &[
            ("pulsar-package.toml", manifest.as_bytes(), FILE),
            ("content/data.txt", b"one", FILE),
            // The copy holds this class too: it must not refuse the return.
            (
                "content/Rock.class/class.json",
                b"{\"class_id\":\"rock\"}",
                FILE,
            ),
        ],
    );
    world.add("pack", None).unwrap();
    let lock = world.text("Pulsar.lock");
    let project = world.project();
    world
        .with(|ctx| edit_in_project(ctx, &project, "acme.pack"))
        .unwrap();
    assert!(world.text("Pulsar.toml").contains(&commit.to_string()));
    let copy = project.join("packages/acme.pack");
    std::fs::write(copy.join("content/data.txt"), "mine").unwrap();
    std::fs::write(copy.join("content/new.txt"), "new").unwrap();

    let plan = world
        .with(|ctx| plan_return(ctx, &project, "acme.pack"))
        .unwrap();
    assert_eq!(
        plan.lost,
        [
            "packages/acme.pack/content/data.txt",
            "packages/acme.pack/content/new.txt"
        ]
    );
    assert!(plan.notes.is_empty(), "{:?}", plan.notes);
    assert!(copy.is_dir(), "planning takes nothing away");
    world.with(|ctx| apply(ctx, &plan)).unwrap();

    assert!(!copy.exists());
    let trashed = project.join(".pulsar/trash/packages/acme.pack-1/content/data.txt");
    assert_eq!(std::fs::read_to_string(trashed).unwrap(), "mine");
    assert!(!world.text("Pulsar.toml").contains("path ="));
    assert_eq!(world.text("Pulsar.lock"), lock);
    assert_eq!(world.data("pack"), "one");

    // One made in the project has nothing to return to.
    world
        .with(|ctx| new_in_project(ctx, &project, "me.kit"))
        .unwrap();
    assert!(world
        .with(|ctx| plan_return(ctx, &project, "me.kit"))
        .is_err());
}

#[test]
fn what_a_release_says_is_read_without_downloading_it() {
    let world = World::new();
    let manifest = |version: &str, engine: &str| {
        format!("id = \"acme.pack\"\nname = \"Pack\"\nversion = \"{version}\"\ncontent = \"content\"\nengine = \"{engine}\"\n")
    };
    let release = |version: &str, engine: &str| {
        world.release(
            "pack",
            &format!("v{version}"),
            &[
                (
                    "pulsar-package.toml",
                    manifest(version, engine).as_bytes(),
                    FILE,
                ),
                ("README.md", b"# Pack\nRocks.\n", FILE),
                ("content/data.txt", version.as_bytes(), FILE),
            ],
        )
    };
    let fitting = release("1.0.0", "0.3.0");
    release("1.1.0", "9.0.0");
    let before = world.snapshot();
    let request = AddRequest {
        github: "acme/pack".into(),
        ..AddRequest::default()
    };
    let peek = world.with(|ctx| peek_add(ctx, &request)).unwrap();
    assert_eq!(
        (peek.id.as_str(), peek.name.as_str(), peek.version.as_str()),
        ("acme.pack", "Pack", "1.0.0")
    );
    assert_eq!(peek.commit, fitting.to_string());
    assert_eq!(peek.readme.as_deref(), Some("# Pack\nRocks.\n"));
    assert!(peek.newer_engine.is_none() && !peek.has_code && !peek.readme_cut);
    assert!(peek.notes[0].contains("1.1.0"), "{:?}", peek.notes);
    assert_eq!(world.snapshot(), before);
    // Nothing of the package was fetched.
    let cached = Repository::open_bare(world.cache().join("acme__pack.git")).unwrap();
    assert!(cached.find_commit(fitting).is_err());

    // Asked for by name, one the engine is too old for is shown as such.
    let newer = AddRequest {
        version: Some("1.1.0".into()),
        ..request
    };
    let peek = world.with(|ctx| peek_add(ctx, &newer)).unwrap();
    assert_eq!(peek.newer_engine.as_deref(), Some("9.0.0"));

    // One with plugins is shown, and says so.
    world.release(
        "code",
        "v1.0.0",
        &[(
            "pulsar-package.toml",
            b"id = \"acme.code\"\nversion = \"1.0.0\"\nplugins = [\"plugin\"]\n",
            FILE,
        )],
    );
    let code = AddRequest {
        github: "acme/code".into(),
        ..AddRequest::default()
    };
    let peek = world.with(|ctx| peek_add(ctx, &code)).unwrap();
    assert!(peek.has_code && peek.readme.is_none());
}

/// The registry says where a package is; the package is then added like one
/// whose repository was typed.
#[test]
fn a_package_is_found_in_the_registry_and_added() {
    let world = World::new();
    let list = |files: &[(&str, &[u8], i32)]| world.release("plugins", "listed", files);
    let read = |now: bool| world.with(|ctx| registry_of(ctx, "acme/plugins", now));
    let names = |registry: &Registry, text: &str| -> Vec<String> {
        let found = registry.search(text);
        found.iter().map(|listing| listing.name.clone()).collect()
    };
    // A registry with nothing in it yet.
    list(&[("plugins/sky.json", b"{}", FILE)]);
    assert_eq!(read(false).unwrap(), Registry::default());

    world.package("pack", "1.0.0", "one", "");
    let pack: &[u8] = br#"{ "id": "acme.pack", "name": "Rock pack", "author": "Acme",
        "description": "Grey rocks", "repo_url": "https://github.com/acme/pack", "tags": ["nature"] }"#;
    let talk: &[u8] = br#"{ "id": "acme.talk", "name": "Dialogue", "repo_url": "acme/talk" }"#;
    list(&[
        ("packages/pack.json", pack, FILE),
        ("packages/again.json", talk, FILE),
        ("packages/talk.json", talk, FILE),
        ("packages/broken.json", b"{", FILE),
        ("packages/README.md", b"how to list one", FILE),
    ]);
    // Read less than an hour ago: GitHub is asked only when told to.
    assert_eq!(read(false).unwrap(), Registry::default());
    let registry = read(true).unwrap();
    assert_eq!(names(&registry, ""), ["Dialogue", "Rock pack"]);
    assert_eq!(names(&registry, "NATURE grey"), ["Rock pack"]);
    assert!(names(&registry, "grey water").is_empty());
    assert_eq!(registry.problems.len(), 2, "{:?}", registry.problems);
    assert_eq!(read(false).unwrap(), registry);

    // Out of reach: what was read stays, and says so.
    let github = world.temp.path().join("github/acme/plugins");
    std::fs::rename(&github, world.temp.path().join("away")).unwrap();
    let outdated = read(true).unwrap();
    assert!(outdated.outdated.is_some());
    assert_eq!(outdated.packages, registry.packages);

    let request = registry.search("rock")[0].request();
    world
        .with(|ctx| add(ctx, &world.project(), &request))
        .unwrap();
    assert_eq!(world.data("pack"), "one");
}

#[test]
fn return_moves_only_the_folder_of_the_package_itself() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.add("pack", None).unwrap();
    let project = world.project();
    world.with(|ctx| edit_in_project(ctx, &project, "acme.pack").unwrap());
    // `Pulsar.toml` and the lock name another folder of the project.
    for file in ["Pulsar.toml", "Pulsar.lock"] {
        let path = project.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("packages/acme.pack", "levels")).unwrap();
    }
    std::fs::create_dir_all(project.join("levels")).unwrap();
    std::fs::write(project.join("levels/mine.txt"), "mine").unwrap();
    assert!(world
        .with(|ctx| plan_return(ctx, &project, "acme.pack"))
        .is_err());
    assert_eq!(
        std::fs::read_to_string(project.join("levels/mine.txt")).unwrap(),
        "mine"
    );
}

/// Each package is read in full before the project's limit is checked, so a
/// long chain of dependencies would fill the disk first.
#[test]
fn a_chain_of_dependencies_stops_downloading_past_the_projects_limit() {
    let world = World::new();
    let data = "x".repeat(1000);
    let needs = |name: &str| {
        format!(
            "[dependencies]\n\"acme.{name}\" = {{ github = \"acme/{name}\", version = \"1.0.0\" }}\n"
        )
    };
    world.package("c", "1.0.0", &data, "");
    world.package("b", "1.0.0", &data, &needs("c"));
    world.package("a", "1.0.0", &data, &needs("b"));
    let cancel = AtomicBool::new(false);
    let context = Context {
        remotes: world.remotes(),
        engine: Version::new(0, 3, 3),
        limits: Limits {
            project_bytes: 1300,
            ..Limits::default()
        },
        cancel: &cancel,
        progress: &|_| {},
    };
    let request = AddRequest {
        github: "acme/a".to_owned(),
        ..AddRequest::default()
    };
    let before = world.snapshot();
    let error = plan_add(&context, &world.project(), &request).unwrap_err();
    assert!(error.to_string().contains("would download"), "{error}");
    assert_eq!(world.snapshot(), before);
}

/// A withdrawn release is not offered to a project that does not have it, and
/// a project with it in its lock still gets it.
#[test]
fn a_withdrawn_release_is_not_offered_and_still_restores() {
    let world = World::new();
    world.package("pack", "1.0.0", "one", "");
    world.package("pack", "1.1.0", "two", "");
    world.add("pack", None).unwrap();
    assert_eq!(world.data("pack"), "two");

    let list = world.temp.path().join("github/Far-Beyond-Pulsar/Plugins");
    let list = Repository::init_bare(list).unwrap();
    let index: &[u8] = br#"{ "packages": [ { "id": "acme.pack", "name": "Pack",
        "repo_url": "acme/pack", "withdrawn": ["1.1.0"] } ] }"#;
    let files = tree(&list, &[("index.json", index, FILE)]);
    let signature = Signature::now("t", "t@example.invalid").unwrap();
    list.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "listed",
        &list.find_tree(files).unwrap(),
        &[],
    )
    .unwrap();
    list.set_head("refs/heads/main").unwrap();

    // The project that has it keeps it, also with nothing downloaded.
    std::fs::remove_dir_all(world.project().join(".pulsar")).unwrap();
    world.with(|ctx| restore(ctx, &world.project(), true).unwrap());
    assert_eq!(world.data("pack"), "two");

    // A project that does not have it gets the release before it.
    world.with(|ctx| remove(ctx, &world.project(), "acme.pack").unwrap());
    world.add("pack", None).unwrap();
    assert_eq!(world.data("pack"), "one");
    // And is not updated to it.
    world.with(|ctx| update(ctx, &world.project(), None).unwrap());
    assert_eq!(world.data("pack"), "one");

    // Asked for by its version, it is added and said to be withdrawn.
    world.with(|ctx| remove(ctx, &world.project(), "acme.pack").unwrap());
    let request = AddRequest {
        github: "acme/pack".into(),
        version: Some("1.1.0".into()),
        ..AddRequest::default()
    };
    let plan = world.with(|ctx| plan_add(ctx, &world.project(), &request).unwrap());
    assert!(plan.notes.iter().any(|note| note.contains("withdrawn")));
}
