use super::*;
use crate::providers::FsProvider;
use crate::virtual_fs;
use std::sync::OnceLock;

// A fixture plugin whose root is this test crate, so `origin!()` here is
// its origin.
const DESCRIPTOR: &str = "id = \"test.provider\"\nname = \"Test provider\"\ndescription = \"A fixture that provides files\"\nenabled_by_default = true\nrequires = []\nroot = \"engine_fs\"\n";

pulsar_plugins::inventory::submit! {
    pulsar_plugins::InstalledPlugin {
        descriptor: DESCRIPTOR,
        root: env!("CARGO_PKG_NAME"),
        build: None,
        cargo: pulsar_plugins::InstalledCargo::EMPTY,
    }
}

const FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        path: "templates/one.txt",
        bytes: b"one",
    },
    EmbeddedFile {
        path: "templates/deep/two.txt",
        bytes: b"two!",
    },
];

static FOLDER: OnceLock<Arc<MemoryFolder>> = OnceLock::new();

fn open(folder: PluginFolder) -> Arc<dyn FolderSource> {
    let memory = Arc::new(MemoryFolder::with_files(folder, FILES));
    let _ = FOLDER.set(Arc::clone(&memory));
    memory
}

pulsar_plugins::inventory::submit! {
    FileProvider {
        origin: pulsar_plugins::origin!(),
        open,
        in_game: InGame::Snapshot,
    }
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    virtual_fs::write_file(&dir.path().join("own.txt"), b"mine").unwrap();
    mount_project(dir.path());
    dir
}

fn names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = virtual_fs::list_dir(path)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

#[test]
fn a_providing_plugin_gets_its_folder_with_its_files() {
    let dir = project();
    let root = dir.path();
    let folder = root.join("plugins/Test provider");
    assert_eq!(
        virtual_fs::read_file(&folder.join("templates/one.txt")).unwrap(),
        b"one"
    );
    assert_eq!(
        virtual_fs::read_to_string(&folder.join("templates/deep/two.txt")).unwrap(),
        "two!"
    );
    assert!(virtual_fs::is_dir(&folder.join("templates/deep")));
    assert!(!virtual_fs::exists(&folder.join("templates/none.txt")).unwrap());
    assert!(names(root).contains(&"plugins".to_owned()));
    assert!(names(root).contains(&"own.txt".to_owned()));
    assert!(names(&root.join("plugins")).contains(&"Test provider".to_owned()));
    assert_eq!(names(&folder.join("templates")), ["deep", "one.txt"]);
    let manifest: Vec<String> = virtual_fs::manifest(root)
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert!(manifest.contains(&"plugins/Test provider/templates/deep/two.txt".to_owned()));
    assert!(manifest.contains(&"own.txt".to_owned()));
    assert_eq!(
        mount_of(&folder.join("templates/one.txt")).as_deref(),
        Some("plugins/Test provider")
    );
    assert_eq!(mount_of(&root.join("own.txt")), None);
}

#[test]
fn the_owner_changes_its_folder_at_runtime_and_the_change_is_announced() {
    let dir = project();
    let folder = dir.path().join("plugins/Test provider");
    // Mounting opened the provider.
    assert!(virtual_fs::exists(&folder).unwrap());
    let memory = FOLDER.get().expect("opened when mounted");
    let mut events = crate::events::subscribe();
    memory.write("generated/made.txt", b"made".to_vec());
    assert_eq!(
        virtual_fs::read_to_string(&folder.join("generated/made.txt")).unwrap(),
        "made"
    );
    // Every mounted project hears it; this one's path is among them.
    let wanted = folder.join("generated/made.txt");
    let event = loop {
        match events.try_recv() {
            Ok(event) if event.path == wanted => break event,
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(error) => panic!("the write was not announced: {error}"),
        }
    };
    assert_eq!(event.kind, FsChangeKind::Created);
    memory.delete("generated");
    assert!(!virtual_fs::exists(&folder.join("generated/made.txt")).unwrap());
}

#[test]
fn everyone_else_gets_the_named_error() {
    let dir = project();
    let root = dir.path();
    let file = root.join("plugins/Test provider/templates/one.txt");
    let refused = |result: Result<()>| {
        let error = result.unwrap_err();
        assert!(is_read_only(&error), "{error:#}");
        assert!(
            error.to_string().contains("only its plugin can change"),
            "{error}"
        );
    };
    refused(virtual_fs::write_file(&file, b"x"));
    refused(virtual_fs::write_file_atomically(&file, b"x"));
    refused(virtual_fs::create_file(
        &root.join("plugins/Test provider/new.txt"),
        b"x",
    ));
    refused(virtual_fs::append_file(&file, b"x"));
    refused(virtual_fs::delete_path(&file));
    refused(virtual_fs::delete_path(&root.join("plugins")));
    refused(virtual_fs::rename(&file, &root.join("moved.txt")));
    refused(virtual_fs::rename(
        &root.join("own.txt"),
        &root.join("plugins/other/own.txt"),
    ));
    refused(virtual_fs::copy(&root.join("own.txt"), &file));
    refused(virtual_fs::create_dir_all(
        &root.join("plugins/Test provider/new_folder"),
    ));
    refused(virtual_fs::create_dir_all(
        &root.join("plugins/not_a_plugin"),
    ));
    refused(virtual_fs::open_write(&file).map(|_| ()));
    // Copying out of a plugin folder is reading it.
    virtual_fs::copy(&file, &root.join("copied.txt")).unwrap();
    assert_eq!(
        virtual_fs::read_file(&root.join("copied.txt")).unwrap(),
        b"one"
    );
    // The project's own files are the provider's as before.
    virtual_fs::write_file(&root.join("own.txt"), b"changed").unwrap();
}

#[test]
fn an_on_disk_plugins_folder_is_a_problem_and_is_shadowed() {
    let dir = tempfile::tempdir().unwrap();
    let disk = dir.path().join("plugins/stale.txt");
    crate::LocalFsProvider::new()
        .write_file(&disk, b"old")
        .unwrap();
    let problems = mount_problems(dir.path());
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("'plugins/'"), "{}", problems[0]);
    mount_project(dir.path());
    assert!(
        !virtual_fs::exists(&disk).unwrap(),
        "the virtual folder shadows it"
    );
    unmount_project(dir.path());
    assert!(virtual_fs::exists(&disk).unwrap());
}

#[test]
fn an_unmounted_project_is_the_providers_alone() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        !virtual_fs::exists(&dir.path().join("plugins/Test provider/templates/one.txt")).unwrap()
    );
    virtual_fs::write_file(&dir.path().join("plugins/real.txt"), b"x").unwrap();
}

#[test]
fn a_cache_folder_keeps_the_owners_writes_in_the_project() {
    let dir = project();
    let root = dir.path();
    let cache = CacheFolder::new(PluginFolder {
        owner: Arc::from("test.cache"),
        segment: Arc::from("test.cache"),
    });
    assert!(cache.list_dir(root, "").unwrap().is_empty(), "nothing yet");
    let mut events = crate::events::subscribe();
    cache.write(root, "downloads/pack.json", b"{}").unwrap();
    assert_eq!(cache.read_file(root, "downloads/pack.json").unwrap(), b"{}");
    assert!(
        crate::LocalFsProvider::new()
            .exists(&root.join(".pulsar/plugins/test.cache/downloads/pack.json"))
            .unwrap(),
        "kept in the project's .pulsar"
    );
    let wanted = root.join("plugins/test.cache/downloads/pack.json");
    loop {
        match events.try_recv() {
            Ok(event) if event.path == wanted => break,
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(error) => panic!("the write was not announced: {error}"),
        }
    }
    cache.delete(root, "downloads").unwrap();
    assert!(cache.metadata(root, "downloads/pack.json").is_none());
}

#[test]
fn the_snapshot_holds_the_folders_files_and_a_packaged_copy_serves_them() {
    let dir = project();
    let snapshot = plugin_snapshot(dir.path());
    let ours: Vec<&(String, Vec<u8>)> = snapshot
        .iter()
        .filter(|(path, _)| path.starts_with("plugins/Test provider/templates/"))
        .collect();
    assert!(ours
        .iter()
        .any(|(path, bytes)| path == "plugins/Test provider/templates/one.txt" && bytes == b"one"));
    assert!(ours
        .iter()
        .any(|(path, _)| path == "plugins/Test provider/templates/deep/two.txt"));

    // What a game serves: the snapshot written into its content.
    let game = tempfile::tempdir().unwrap();
    for (path, bytes) in &snapshot {
        crate::LocalFsProvider::new()
            .write_file(&game.path().join(path), bytes)
            .unwrap();
    }
    let packaged = PackagedFolder {
        owner: "test.provider".into(),
        segment: "Test provider".into(),
        content_root: Some(game.path().to_path_buf()),
    };
    let asset_cache = tempfile::tempdir().unwrap();
    assert_eq!(
        packaged
            .read_file(asset_cache.path(), "templates/one.txt")
            .unwrap(),
        b"one"
    );
    let names: Vec<String> = packaged
        .list_dir(asset_cache.path(), "templates")
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(names.contains(&"deep".to_owned()) && names.contains(&"one.txt".to_owned()));
}

#[test]
fn an_owners_runtime_write_reaches_the_project_file_index_the_drawer_lists() {
    let dir = project();
    let root = dir.path().canonicalize().unwrap();
    mount_project(&root);
    let index = crate::open_project_file_index(&root)
        .unwrap()
        .expect("a local project has a file index");
    let listed = |name: &str| {
        index
            .query(&crate::FileIndexQuery {
                name_contains: Some(name.to_owned()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .any(|file| file.path == format!("plugins/Test provider/live/{name}"))
    };
    assert!(!listed("index_probe.txt"));
    let memory = FOLDER.get().expect("opened when mounted");
    memory.write("live/index_probe.txt", b"probe".to_vec());
    assert!(
        listed("index_probe.txt"),
        "the write's event updated the index"
    );
    memory.delete("live/index_probe.txt");
    assert!(!listed("index_probe.txt"), "and so did the delete's");
}

#[test]
fn opening_a_projects_file_index_mounts_it_and_lists_the_plugin_folders() {
    // Not mounted first: the editor's loading screen opens the index before
    // the project path is published.
    let dir = tempfile::tempdir().unwrap();
    virtual_fs::write_file(&dir.path().join("own.txt"), b"mine").unwrap();
    let index = crate::open_project_file_index(dir.path())
        .unwrap()
        .expect("a local project has a file index");
    let paths: Vec<String> = index
        .query(&crate::FileIndexQuery::default())
        .unwrap()
        .into_iter()
        .map(|file| file.path)
        .collect();
    assert!(paths.contains(&"own.txt".to_owned()), "{paths:?}");
    assert!(
        paths.contains(&"plugins/Test provider/templates/one.txt".to_owned()),
        "{paths:?}"
    );
    unmount_project(dir.path());
}

#[test]
fn a_verbatim_canonical_path_is_the_same_project() {
    // Mounted by its plain path, asked by its canonical (verbatim on Windows).
    let dir = project();
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    assert_eq!(
        virtual_fs::read_file(&canonical.join("plugins/Test provider/templates/one.txt")).unwrap(),
        b"one"
    );
    assert!(names(&canonical).contains(&"plugins".to_owned()));
    unmount_project(dir.path());
}

// ── Friendly names and the id alias ──────────────────────────────────────────

#[test]
fn a_folder_shows_the_display_name_and_the_listing_has_no_id_folder() {
    let dir = project();
    let listed = names(&dir.path().join("plugins"));
    assert!(listed.contains(&"Test provider".to_owned()), "{listed:?}");
    assert!(!listed.contains(&"test.provider".to_owned()), "{listed:?}");
    assert_eq!(
        folder_segments().get("test.provider").map(String::as_str),
        Some("Test provider")
    );
    // The engine's is friendly too.
    assert_eq!(
        folder_segments().get(ENGINE_FOLDER).map(String::as_str),
        Some("Pulsar")
    );
    // The owner's capability announces the visible path.
    let memory = FOLDER.get().expect("opened when mounted");
    assert_eq!(memory.folder().owner(), "test.provider");
    assert_eq!(memory.folder().segment(), "Test provider");
}

#[test]
fn the_plugin_id_still_resolves_as_a_legacy_alias() {
    let dir = project();
    let root = dir.path();
    let by_id = root.join("plugins/test.provider/templates/one.txt");
    assert_eq!(virtual_fs::read_file(&by_id).unwrap(), b"one");
    assert!(virtual_fs::exists(&root.join("plugins/test.provider")).unwrap());
    // Writes through the alias are refused like any other, and the mount
    // reported is the visible one.
    let error = virtual_fs::write_file(&by_id, b"x").unwrap_err();
    assert!(is_read_only(&error), "{error:#}");
    assert_eq!(mount_of(&by_id).as_deref(), Some("plugins/Test provider"));
    // Either spelling canonicalizes to the visible one; others are untouched.
    assert_eq!(
        canonical_mount_path("plugins/test.provider/templates/one.txt"),
        "plugins/Test provider/templates/one.txt"
    );
    assert_eq!(
        canonical_mount_path(r"plugins\Test provider\a.txt"),
        "plugins/Test provider/a.txt"
    );
    assert_eq!(
        canonical_mount_path("plugins/test.provider"),
        "plugins/Test provider"
    );
    assert_eq!(canonical_mount_path("own.txt"), "own.txt");
    assert_eq!(
        canonical_mount_path("plugins/unknown/x"),
        "plugins/unknown/x"
    );
    assert_eq!(
        mount_owner_id("Test provider").as_deref(),
        Some("test.provider")
    );
    assert_eq!(
        mount_owner_id("test.provider").as_deref(),
        Some("test.provider")
    );
}

#[test]
fn a_packaged_copy_reads_an_older_package_made_under_the_id() {
    let game = tempfile::tempdir().unwrap();
    crate::LocalFsProvider::new()
        .write_file(&game.path().join("plugins/test.provider/a.txt"), b"old")
        .unwrap();
    let packaged = PackagedFolder {
        owner: "test.provider".into(),
        segment: "Test provider".into(),
        content_root: Some(game.path().to_path_buf()),
    };
    let asset_cache = tempfile::tempdir().unwrap();
    assert_eq!(
        packaged.read_file(asset_cache.path(), "a.txt").unwrap(),
        b"old"
    );
}

#[test]
fn only_a_valid_path_segment_is_a_folder_name() {
    for good in ["Blueprints", "Default Pipelines", "Pulsar 2", "a.b"] {
        assert!(valid_segment(good), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        ".hidden",
        "ends.",
        "a/b",
        r"a\b",
        "a:b",
        "a*b",
        "a?b",
        "a\"b",
        "a<b",
        "a|b",
        "tab\there",
        "CON",
        "nul",
        "com1",
        "Lpt9.txt",
    ] {
        assert!(!valid_segment(bad), "{bad:?}");
    }
    assert!(!valid_segment(&"x".repeat(81)));
}

// ── Windows 8.3 short paths ──────────────────────────────────────────────────

/// A project folder with a long name, as `(long, short)` paths, made here so
/// the test does not depend on how the machine spells `TEMP`. `None`, with a
/// message, where the volume keeps no short names.
#[cfg(windows)]
fn short_and_long(parent: &Path) -> Option<(PathBuf, PathBuf)> {
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};

    #[link(name = "kernel32")]
    extern "system" {
        fn GetShortPathNameW(long: *const u16, short: *mut u16, length: u32) -> u32;
    }

    let folder = parent.join("A project folder with a long name");
    virtual_fs::write_file(&folder.join("own.txt"), b"mine").unwrap();
    let canonical = std::fs::canonicalize(&folder).unwrap();
    let long = PathBuf::from(canonical.to_str().unwrap().trim_start_matches(r"\\?\"));
    let wide: Vec<u16> = long.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buffer = vec![0u16; 1024];
    // SAFETY: `wide` is NUL-terminated and `buffer` holds the length passed.
    let written =
        unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) }
            as usize;
    assert!(written > 0 && written < buffer.len(), "GetShortPathNameW");
    let short = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..written]));
    if short.file_name() == long.file_name() {
        eprintln!(
            "skipped: the volume of {} has no 8.3 short names",
            long.display()
        );
        return None;
    }
    Some((long, short))
}

#[cfg(windows)]
fn template(root: &Path) -> PathBuf {
    root.join("plugins")
        .join("Test provider")
        .join("templates")
        .join("one.txt")
}

#[cfg(windows)]
#[test]
fn a_short_path_and_its_long_path_are_the_same_project() {
    let dir = tempfile::tempdir().unwrap();
    let Some((long, short)) = short_and_long(dir.path()) else {
        return;
    };
    let mounted = |root: &Path| virtual_fs::exists(&template(root)).unwrap();

    // Mounted by the short path, asked by the long one and the verbatim one.
    mount_project(&short);
    assert!(mounted(&short));
    assert!(mounted(&long));
    assert!(mounted(&std::fs::canonicalize(&short).unwrap()));
    assert!(names(&long).contains(&"plugins".to_owned()));
    // Closed by the other spelling, both are gone.
    unmount_project(&long);
    assert!(!mounted(&short));
    assert!(!mounted(&long));

    // Mounted again by the long path: the short one is learnt by mounting it,
    // and closing by it closes the project.
    mount_project(&long);
    assert!(mounted(&long));
    mount_project(&short);
    assert!(mounted(&short));
    unmount_project(&short);
    assert!(!mounted(&short));
    assert!(!mounted(&long));

    // Closed by a spelling that was never mounted.
    mount_project(&long);
    unmount_project(&short);
    assert!(!mounted(&long));

    // And mounted once more after all that.
    mount_project(&short);
    assert!(mounted(&long));
    unmount_project(&short);
}

#[cfg(windows)]
#[test]
fn the_file_index_of_a_short_path_follows_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let Some((long, short)) = short_and_long(dir.path()) else {
        return;
    };
    let index = crate::open_project_file_index(&short)
        .unwrap()
        .expect("a local project has a file index");
    let listed = |path: &str| {
        index
            .query(&crate::FileIndexQuery::default())
            .unwrap()
            .into_iter()
            .any(|file| file.path == path)
    };
    assert!(listed("own.txt"));
    assert!(listed("plugins/Test provider/templates/one.txt"));

    // A plugin's write is announced under the path the project was mounted by,
    // and a removed file has no canonical path left.
    let memory = FOLDER.get().expect("opened when mounted");
    memory.write("live/short_probe.txt", b"probe".to_vec());
    assert!(listed("plugins/Test provider/live/short_probe.txt"));
    memory.delete("live/short_probe.txt");
    assert!(!listed("plugins/Test provider/live/short_probe.txt"));

    virtual_fs::write_file(&short.join("added.txt"), b"x").unwrap();
    assert!(listed("added.txt"));
    virtual_fs::delete_path(&short.join("added.txt")).unwrap();
    assert!(!listed("added.txt"));
    unmount_project(&long);
}
