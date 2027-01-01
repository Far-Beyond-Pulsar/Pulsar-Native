use super::registry::SHARED_FILE_INDEXES;
use super::*;
use crate::events::{FsChangeKind, FsEventSource};
use std::collections::HashMap;
use std::sync::Arc;

fn file(path: &str, is_dir: bool, size: u64, modified: Option<u64>) -> ManifestEntry {
    ManifestEntry {
        path: path.to_owned(),
        is_dir,
        size,
        modified,
    }
}

#[test]
fn a_durable_id_on_an_unlisted_file_does_not_fail_the_reopen() {
    // `target/` is left out of the manifest, but a picker can still give
    // a file there a durable id (it refreshes the file in first). The
    // next open's reconcile drops that row; restoring the id must not
    // then trip `asset_ids.path REFERENCES files(path)` and fail the open.
    let temp = tempfile::tempdir().unwrap();
    let root = crate::virtual_fs::canonicalize(temp.path()).unwrap();
    let root = normalize_absolute_path(root);
    let listed = root.join("Assets").join("wood.png");
    let unlisted = root.join("target").join("sky.hdr");
    for path in [&listed, &unlisted] {
        crate::virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::virtual_fs::write_file(path, b"x").unwrap();
    }
    let manifest = [
        file("Assets", true, 0, None),
        file("Assets/wood.png", false, 1, Some(1)),
    ];
    let listed_id;
    {
        let index = ProjectFileIndex::open(root.clone()).unwrap();
        index.reconcile(&manifest).unwrap();
        listed_id = index.ensure_typed_asset_id("texture", &listed).unwrap();
        index.ensure_typed_asset_id("texture", &unlisted).unwrap();
    }

    let index = ProjectFileIndex::open(root.clone()).unwrap();
    index.reconcile(&manifest).unwrap();
    index
        .restore_durable_asset_ids()
        .expect("an id on an unlisted file is skipped, not a failed open");
    let connection = index.connection.lock();
    let restored: Vec<(String, String)> = connection
        .prepare("SELECT asset_id, path FROM asset_ids WHERE kind = 'texture'")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(restored, vec![(listed_id, "Assets/wood.png".to_owned())]);
}

/// A build puts a copy of the engine and its plugins in the project. Listed,
/// each asset in it would claim its original's id, and neither would be found.
#[test]
fn what_a_build_generates_in_the_project_is_not_listed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let kept = [
        "Assets/sdk/a.mesh",
        "build/b.mesh",
        ".pulsar/import_db.json",
    ];
    let left = [".pulsar/sdk/plugins/a.mesh", ".pulsar/build/game/b.rs"];
    for path in kept.iter().chain(&left) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    let listed = crate::virtual_fs::manifest(&root).unwrap();
    let lists = |path: &str| listed.iter().any(|entry| entry.path == path);
    for path in kept {
        assert!(lists(path), "{path}");
        assert!(!is_unindexed_path(&root, &root.join(path)), "{path}");
    }
    for path in left {
        assert!(!lists(path), "{path}");
        assert!(is_unindexed_path(&root, &root.join(path)), "{path}");
    }
}

#[test]
fn persists_manifest_and_queries_filters_after_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let index = ProjectFileIndex::open(root.clone()).unwrap();
    index
        .reconcile(&[
            file("Assets", true, 0, None),
            file("Assets/wood.PNG", false, 4096, Some(100)),
            file("Assets/scene.json", false, 512, Some(200)),
            file(".pulsar/cache/files.db", false, 1, Some(300)),
        ])
        .unwrap();
    assert!(index.database_path().exists());
    let pngs = index
        .query(&FileIndexQuery {
            extension: Some(".PNG".to_owned()),
            folder: Some("Assets".to_owned()),
            modified_after: Some(100),
            min_size: Some(1000),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        pngs.iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["Assets/wood.PNG"]
    );
    drop(index);

    let reopened = ProjectFileIndex::open(root).unwrap();
    assert_eq!(reopened.query(&FileIndexQuery::default()).unwrap().len(), 2);
    assert_eq!(reopened.file_count().unwrap(), 3); // includes the Assets directory
}

#[test]
fn reconcile_removes_stale_paths_and_refresh_can_delete_subtree() {
    let temp = tempfile::tempdir().unwrap();
    let index = ProjectFileIndex::open(temp.path()).unwrap();
    index
        .reconcile(&[
            file("Assets", true, 0, None),
            file("Assets/a.png", false, 10, Some(1)),
            file("Assets/b.png", false, 20, Some(2)),
        ])
        .unwrap();
    index
        .reconcile(&[
            file("Assets", true, 0, None),
            file("Assets/b.png", false, 21, Some(3)),
        ])
        .unwrap();
    assert_eq!(index.query(&FileIndexQuery::default()).unwrap().len(), 1);
    index.remove_path(&temp.path().join("Assets")).unwrap();
    assert!(index
        .query(&FileIndexQuery {
            include_directories: true,
            ..Default::default()
        })
        .unwrap()
        .is_empty());
}

#[test]
fn query_name_search_treats_percent_as_literal_and_sorts() {
    let temp = tempfile::tempdir().unwrap();
    let index = ProjectFileIndex::open(temp.path()).unwrap();
    index
        .reconcile(&[
            file("z/100%.txt", false, 1, Some(1)),
            file("a/100x.txt", false, 2, Some(2)),
        ])
        .unwrap();
    let result = index
        .query(&FileIndexQuery {
            name_contains: Some("100%".to_owned()),
            sort: FileIndexSort::Name,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].path, "z/100%.txt");
}

#[test]
fn direct_children_and_duplicate_asset_ids_are_indexed() {
    let temp = tempfile::tempdir().unwrap();
    let index = ProjectFileIndex::open(temp.path()).unwrap();
    index
        .reconcile(&[
            file("Assets", true, 0, None),
            file("Assets/a.widget", false, 100, Some(1)),
            file("Assets/nested", true, 0, None),
            file("Assets/nested/b.widget", false, 100, Some(1)),
        ])
        .unwrap();
    let entries = index
        .query(&FileIndexQuery {
            direct_children_of: Some("Assets".to_owned()),
            include_directories: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| entry.path == "Assets/nested"));

    index
        .record_asset_id("widget-1", &temp.path().join("Assets/a.widget"))
        .unwrap();
    index
        .record_asset_id("widget-1", &temp.path().join("Assets/nested/b.widget"))
        .unwrap();
    assert_eq!(index.paths_for_asset_id("widget-1").unwrap().len(), 2);
    index
        .remove_path(&temp.path().join("Assets/nested/b.widget"))
        .unwrap();
    assert_eq!(index.paths_for_asset_id("widget-1").unwrap().len(), 1);
}

#[test]
fn a_batch_resolves_like_one_lookup_per_id() {
    let temp = tempfile::tempdir().unwrap();
    let index = ProjectFileIndex::open(temp.path()).unwrap();
    index
        .reconcile(&[
            file("a.tex", false, 1, Some(1)),
            file("b.tex", false, 1, Some(1)),
            file("c.tex", false, 1, Some(1)),
            file("m.mesh", false, 1, Some(1)),
        ])
        .unwrap();
    let path = |name: &str| temp.path().join(name);
    index
        .record_typed_asset_id("texture", "t1", &path("a.tex"))
        .unwrap();
    // Claimed twice: ambiguous, so absent (as a single lookup answers None).
    index
        .record_typed_asset_id("texture", "t2", &path("b.tex"))
        .unwrap();
    index
        .record_typed_asset_id("texture", "t2", &path("c.tex"))
        .unwrap();
    // Another kind.
    index
        .record_typed_asset_id("mesh", "m1", &path("m.mesh"))
        .unwrap();

    let found = index
        .paths_for_asset_ids_kind("texture", ["t1", "t2", "m1", "missing", "t1"])
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found["t1"], path("a.tex"));
    for id in ["t1", "t2", "m1", "missing"] {
        assert_eq!(
            found.get(id).cloned(),
            index.path_for_asset_id_kind("texture", id).unwrap(),
            "{id}"
        );
    }
}

#[test]
fn local_vfs_events_update_only_already_open_indexes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let index = Arc::new(ProjectFileIndex::open(root.clone()).unwrap());
    SHARED_FILE_INDEXES
        .get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
        .lock()
        .insert(root.clone(), index.clone());
    let file_path = root.join("created.widget");
    std::fs::write(&file_path, "{}").unwrap();

    crate::events::emit_with_source(
        file_path.clone(),
        FsChangeKind::Created,
        FsEventSource::Local,
    );
    assert!(index
        .query(&FileIndexQuery {
            extension: Some("widget".to_owned()),
            ..Default::default()
        })
        .unwrap()
        .iter()
        .any(|entry| entry.path == "created.widget"));
    assert!(
        project_file_index_for_path(&file_path).is_some_and(|found| Arc::ptr_eq(&found, &index))
    );

    crate::events::emit_with_source(
        file_path.clone(),
        FsChangeKind::Deleted,
        FsEventSource::Remote,
    );
    assert_eq!(index.query(&FileIndexQuery::default()).unwrap().len(), 1);

    crate::events::emit_with_source(
        file_path.clone(),
        FsChangeKind::Deleted,
        FsEventSource::Local,
    );
    assert!(index.query(&FileIndexQuery::default()).unwrap().is_empty());
    SHARED_FILE_INDEXES.get().unwrap().lock().remove(&root);
}

#[test]
fn local_vfs_rename_moves_rows_and_preserves_stable_ids() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let old_path = root.join("Widgets/Before.widget");
    let new_path = root.join("Widgets/After.widget");
    std::fs::create_dir_all(old_path.parent().unwrap()).unwrap();
    std::fs::write(&old_path, "widget").unwrap();
    let index = Arc::new(ProjectFileIndex::open(root.clone()).unwrap());
    index
        .reconcile(&crate::virtual_fs::manifest(&root).unwrap())
        .unwrap();
    index
        .record_asset_id("widget-stable-id", &old_path)
        .unwrap();
    SHARED_FILE_INDEXES
        .get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
        .lock()
        .insert(root.clone(), index.clone());

    crate::virtual_fs::rename(&old_path, &new_path).unwrap();

    assert_eq!(
        index.paths_for_asset_id("widget-stable-id").unwrap(),
        [normalize_absolute_path(new_path.clone())]
    );
    assert!(index
        .query(&FileIndexQuery::default())
        .unwrap()
        .iter()
        .any(|entry| entry.path == "Widgets/After.widget"));
    SHARED_FILE_INDEXES.get().unwrap().lock().remove(&root);
}

#[test]
fn refreshing_a_directory_preserves_ids_and_removes_deleted_descendants() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let assets = root.join("Assets");
    let existing = assets.join("existing.widget");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(&existing, "{}").unwrap();

    let index = ProjectFileIndex::open(root).unwrap();
    index.refresh_path(&assets).unwrap();
    index.record_asset_id("widget-id", &existing).unwrap();

    std::fs::write(assets.join("new.widget"), "{}").unwrap();
    index.refresh_path(&assets).unwrap();
    assert_eq!(
        index.paths_for_asset_id("widget-id").unwrap(),
        vec![normalize_absolute_path(existing.clone())]
    );
    assert!(index
        .query(&FileIndexQuery {
            extension: Some("widget".to_owned()),
            ..Default::default()
        })
        .unwrap()
        .iter()
        .any(|entry| entry.path == "Assets/new.widget"));

    std::fs::remove_file(&existing).unwrap();
    index.refresh_path(&assets).unwrap();
    assert!(index.paths_for_asset_id("widget-id").unwrap().is_empty());
}

#[test]
fn refreshing_an_unchanged_directory_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let assets = root.join("Assets");
    std::fs::create_dir_all(assets.join("nested")).unwrap();
    for name in ["a.widget", "nested/b.widget"] {
        std::fs::write(assets.join(name), "{}").unwrap();
    }
    let index = ProjectFileIndex::open(root).unwrap();
    index.refresh_path(&assets).unwrap();
    let rows_written = || -> i64 {
        index
            .connection
            .lock()
            .query_row("SELECT total_changes()", [], |row| row.get(0))
            .unwrap()
    };

    let before = rows_written();
    index.refresh_path(&assets).unwrap();
    index.refresh_path(&assets.join("a.widget")).unwrap();
    assert_eq!(rows_written(), before);

    std::fs::write(assets.join("a.widget"), "{ }").unwrap();
    index.refresh_path(&assets).unwrap();
    assert_eq!(rows_written(), before + 1, "only the changed file's row");
}

#[test]
fn an_open_index_is_found_again_without_asking_the_disk() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_path_buf();
    super::registry::open_project_file_index(&path)
        .unwrap()
        .expect("a local project has an index");
    let from_registry = || {
        editor_task_queue::blocking_snapshots()
            .iter()
            .filter(|site| site.location.file().ends_with("registry.rs"))
            .map(|site| site.count)
            .sum::<u64>()
    };
    let before = from_registry();
    let ui = editor_task_queue::ThreadSpec::new("test-ui", editor_task_queue::ThreadRole::Main);
    editor_task_queue::spawn_named(ui, move || {
        for _ in 0..3 {
            assert!(super::registry::open_project_file_index(&path)
                .unwrap()
                .is_some());
        }
    })
    .join()
    .unwrap();
    assert_eq!(from_registry(), before);
}

#[test]
fn a_packages_ids_stay_in_its_own_table() {
    use crate::virtual_fs::{self, set_package_mounts, PackageMount};

    let temp = tempfile::tempdir().unwrap();
    let root = normalize_absolute_path(temp.path().canonicalize().unwrap());
    let real = root.join("packages").join("me.kit").join("content");
    virtual_fs::write_file(&real.join("a.png"), b"a").unwrap();
    virtual_fs::write_file(
        &real.join("asset_ids.json"),
        &asset_id_manifest([("a.png", "texture", "id-of-a")]),
    )
    .unwrap();
    let mount = |writable| {
        set_package_mounts(
            &root,
            &[PackageMount {
                id: "me.kit".into(),
                dir: real.clone(),
                writable,
            }],
        )
        .unwrap();
    };
    mount(true);
    let index = ProjectFileIndex::open(root.clone()).unwrap();
    index
        .reconcile(&virtual_fs::manifest(&root).unwrap())
        .unwrap();
    index.restore_durable_asset_ids().unwrap();
    let shown = root.join("plugins").join("me.kit");
    assert_eq!(
        index.paths_for_asset_id("id-of-a").unwrap(),
        [shown.join("a.png")]
    );

    virtual_fs::write_file(&shown.join("b.png"), b"b").unwrap();
    let id = index
        .ensure_typed_asset_id("texture", &shown.join("b.png"))
        .unwrap();
    // The real path is the same file.
    assert_eq!(
        index
            .ensure_typed_asset_id("texture", &real.join("b.png"))
            .unwrap(),
        id
    );
    let table = virtual_fs::read_to_string(&real.join("asset_ids.json")).unwrap();
    assert!(table.contains(&id), "{table}");
    assert!(!virtual_fs::exists(&root.join(ASSET_ID_MANIFEST)).unwrap());

    // Taking the folder away deletes none of its ids.
    index.remove_path(&shown).unwrap();
    assert_eq!(
        virtual_fs::read_to_string(&real.join("asset_ids.json")).unwrap(),
        table
    );

    mount(false);
    virtual_fs::write_file(&real.join("c.png"), b"c").unwrap();
    index
        .reconcile(&virtual_fs::manifest(&root).unwrap())
        .unwrap();
    assert!(index
        .ensure_typed_asset_id("texture", &shown.join("c.png"))
        .is_err());
    virtual_fs::unmount_project(&root);
}

/// A writable package `me.kit` with `a.png`, its id in the package's table, and
/// the project's index open as the editor opens it, so that file events reach
/// it.
fn open_writable_package(temp: &std::path::Path) -> (PathBuf, PathBuf, Arc<ProjectFileIndex>) {
    use crate::virtual_fs::{self, set_package_mounts, PackageMount};

    let root = normalize_absolute_path(temp.canonicalize().unwrap());
    let real = root.join("packages").join("me.kit").join("content");
    virtual_fs::write_file(&real.join("a.png"), b"a").unwrap();
    virtual_fs::write_file(
        &real.join("asset_ids.json"),
        &asset_id_manifest([("a.png", "texture", "id-of-a")]),
    )
    .unwrap();
    set_package_mounts(
        &root,
        &[PackageMount {
            id: "me.kit".into(),
            dir: real.clone(),
            writable: true,
        }],
    )
    .unwrap();
    let index = super::registry::open_project_file_index(&root)
        .unwrap()
        .unwrap();
    (root, real, index)
}

/// Writing the table reports the file, and that report reads the table.
#[test]
fn an_id_is_made_in_a_package_of_an_open_project_without_deadlock() {
    let temp = tempfile::tempdir().unwrap();
    let (root, real, index) = open_writable_package(temp.path());
    let shown = root.join("plugins").join("me.kit");
    let (done, waited) = std::sync::mpsc::channel();
    let spec = editor_task_queue::ThreadSpec::new(
        "package asset id test",
        editor_task_queue::ThreadRole::Io,
    )
    .owner("engine_fs");
    editor_task_queue::spawn_named(spec, move || {
        crate::virtual_fs::write_file(&shown.join("b.png"), b"b").unwrap();
        let id = index.ensure_typed_asset_id("texture", &shown.join("b.png"));
        done.send(id.unwrap()).unwrap();
    });
    let id = waited
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("making an id in a package did not return");
    let table = crate::virtual_fs::read_to_string(&real.join("asset_ids.json")).unwrap();
    assert!(table.contains(&id), "{table}");
    crate::virtual_fs::unmount_project(&root);
}

#[test]
fn a_packages_ids_follow_renames_and_removals() {
    let temp = tempfile::tempdir().unwrap();
    let (root, real, index) = open_writable_package(temp.path());
    let shown = root.join("plugins").join("me.kit");
    let table = || crate::virtual_fs::read_to_string(&real.join("asset_ids.json")).unwrap();

    // Renamed in the editor: the event names the files on disk.
    crate::virtual_fs::rename(&shown.join("a.png"), &shown.join("z.png")).unwrap();
    assert_eq!(
        index.paths_for_asset_id("id-of-a").unwrap(),
        [shown.join("z.png")]
    );
    assert!(table().contains("z.png"), "{}", table());

    // Renamed by another program, as the watcher tells it.
    std::fs::rename(real.join("z.png"), real.join("y.png")).unwrap();
    index
        .move_path(&real.join("z.png"), &real.join("y.png"))
        .unwrap();
    assert_eq!(
        index.paths_for_asset_id("id-of-a").unwrap(),
        [shown.join("y.png")]
    );

    // Out of the package: the id moves to the project's table.
    crate::virtual_fs::rename(&shown.join("y.png"), &root.join("y.png")).unwrap();
    assert!(!table().contains("id-of-a"), "{}", table());
    let project = crate::virtual_fs::read_to_string(&root.join(ASSET_ID_MANIFEST)).unwrap();
    assert!(project.contains("id-of-a"), "{project}");

    // And back, then removed by another program.
    crate::virtual_fs::rename(&root.join("y.png"), &shown.join("y.png")).unwrap();
    assert!(table().contains("id-of-a"), "{}", table());
    std::fs::remove_file(real.join("y.png")).unwrap();
    index.remove_path(&real.join("y.png")).unwrap();
    // The project's own watcher may still be telling of the renames, and have the
    // row elsewhere for a moment. It then tells of the removal as well.
    for _ in 0..500 {
        if index.paths_for_asset_id("id-of-a").unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(index.paths_for_asset_id("id-of-a").unwrap().is_empty());
    assert!(!table().contains("id-of-a"), "{}", table());
    crate::virtual_fs::unmount_project(&root);
}

/// The watcher tells of a move only after the file was moved back.
#[test]
fn a_late_report_of_a_move_takes_no_ids_away() {
    let temp = tempfile::tempdir().unwrap();
    let (root, real, index) = open_writable_package(temp.path());
    let (inside, outside) = (root.join("plugins/me.kit/a.png"), root.join("a.png"));
    let place = || index.paths_for_asset_id("id-of-a").unwrap();
    crate::virtual_fs::rename(&inside, &outside).unwrap();
    crate::virtual_fs::rename(&outside, &inside).unwrap();
    let before = place();
    assert_eq!(before.len(), 1);

    index.follow_move(&inside, &outside).unwrap();
    assert_eq!(place(), before);
    let table = crate::virtual_fs::read_to_string(&real.join("asset_ids.json")).unwrap();
    assert!(table.contains("id-of-a"), "{table}");

    // One that did happen is followed.
    std::fs::rename(real.join("a.png"), root.join("a.png")).unwrap();
    index.follow_move(&inside, &outside).unwrap();
    assert_eq!(place(), [outside]);
    crate::virtual_fs::unmount_project(&root);
}

/// The watcher saw the file, and before it reads it, it is renamed: the rename,
/// told next, takes the ids along.
#[test]
fn a_file_renamed_while_the_watcher_looks_at_it_keeps_its_ids() {
    let temp = tempfile::tempdir().unwrap();
    let index = ProjectFileIndex::open(temp.path().to_path_buf()).unwrap();
    let (old, new) = (temp.path().join("old.png"), temp.path().join("new.png"));
    std::fs::write(&old, "a picture").unwrap();
    index.refresh_path(&old).unwrap();
    index
        .record_typed_asset_id("texture", "id-of-old", &old)
        .unwrap();

    std::fs::rename(&old, &new).unwrap();
    index.refresh_if_there(&old).unwrap();
    index.follow_move(&old, &new).unwrap();
    assert_eq!(index.paths_for_asset_id("id-of-old").unwrap(), [new]);
}

/// The watcher listed the file a save writes to, and tells of its rename over
/// the asset only after whoever saved recorded the asset's id.
#[test]
fn a_late_report_of_a_save_takes_no_ids_away() {
    let temp = tempfile::tempdir().unwrap();
    let index = ProjectFileIndex::open(temp.path().to_path_buf()).unwrap();
    let staging = temp.path().join(".person.skmesh.1.0.tmp");
    let person = temp.path().join("person.skmesh");
    std::fs::write(&staging, "a person").unwrap();
    index.refresh_path(&staging).unwrap();
    std::fs::rename(&staging, &person).unwrap();
    index.refresh_path(&person).unwrap();
    index
        .record_typed_asset_id("skmesh", "id-of-person", &person)
        .unwrap();

    index.follow_move(&staging, &person).unwrap();
    assert_eq!(index.paths_for_asset_id("id-of-person").unwrap(), [person]);
    assert!(!index.lists(&staging).unwrap());
}

/// Listing a folder of the project as a package hides its files from the
/// project's rows; that deletes none of the ids the project recorded.
#[test]
fn hiding_a_folder_behind_a_package_keeps_the_projects_ids() {
    use crate::virtual_fs::{self, set_package_mounts, PackageMount};

    let temp = tempfile::tempdir().unwrap();
    let root = normalize_absolute_path(temp.path().canonicalize().unwrap());
    let real = root.join("packages").join("me.kit").join("content");
    virtual_fs::write_file(&real.join("a.png"), b"a").unwrap();
    let table = asset_id_manifest([("packages/me.kit/content/a.png", "texture", "id-of-a")]);
    virtual_fs::write_file(&root.join(ASSET_ID_MANIFEST), &table).unwrap();
    let index = super::registry::open_project_file_index(&root)
        .unwrap()
        .unwrap();
    set_package_mounts(
        &root,
        &[PackageMount {
            id: "me.kit".into(),
            dir: real.clone(),
            writable: true,
        }],
    )
    .unwrap();
    assert_eq!(
        virtual_fs::read_file(&root.join(ASSET_ID_MANIFEST)).unwrap(),
        table
    );
    drop(index);
    virtual_fs::unmount_project(&root);
}

/// The project's copy of a plugin's file keeps the id, so what names the asset
/// gets the copy. Two files of the project's own still claim it twice.
#[test]
fn a_project_copy_of_a_plugins_asset_stands_in_for_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = normalize_absolute_path(temp.path().canonicalize().unwrap());
    let shipped = root.join("plugins/me.kit/examples/hero.skmesh");
    let copy = root.join("Assets/hero.skmesh");
    for path in [&shipped, &copy] {
        crate::virtual_fs::write_file(path, b"mesh").unwrap();
    }
    let index = ProjectFileIndex::open(root.clone()).unwrap();
    index
        .reconcile(&crate::virtual_fs::manifest(&root).unwrap())
        .unwrap();
    let find = || {
        index
            .path_for_asset_id_kind("skeletal_mesh", "hero")
            .unwrap()
    };
    let record = |path| {
        index
            .record_typed_asset_id("skeletal_mesh", "hero", path)
            .unwrap()
    };

    record(&shipped);
    assert_eq!(find(), Some(shipped.clone()));
    record(&copy);
    assert_eq!(find(), Some(copy.clone()));
    assert_eq!(
        index.assets_of_kind("skeletal_mesh").unwrap(),
        [("hero".to_owned(), copy.clone())]
    );
    assert_eq!(
        index
            .paths_for_asset_ids_kind("skeletal_mesh", ["hero"])
            .unwrap()["hero"],
        copy
    );

    let second = root.join("Assets/hero 2.skmesh");
    crate::virtual_fs::write_file(&second, b"mesh").unwrap();
    index.refresh_path(&second).unwrap();
    record(&second);
    assert_eq!(find(), None, "the project's own two still claim it twice");

    for path in [&copy, &second] {
        crate::virtual_fs::delete_path(path).unwrap();
        index.remove_path(path).unwrap();
    }
    assert_eq!(find(), Some(shipped));
}

/// A convert-in-place import, the file manager and a session sync keep
/// replaced files under `.pulsar/trash/`. A copy there has its original's id,
/// and must not stop the original resolving.
#[test]
fn a_copy_in_the_trash_does_not_claim_its_originals_id() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::virtual_fs::canonicalize(temp.path()).unwrap();
    let root = normalize_absolute_path(root);
    let original = root.join("Assets/hero.skmesh");
    let copy = root.join(".pulsar/trash/1/Assets/hero.skmesh");
    for path in [&original, &copy] {
        crate::virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::virtual_fs::write_file(path, b"x").unwrap();
    }
    let manifest = crate::virtual_fs::manifest(&root).unwrap();
    {
        let index = ProjectFileIndex::open(root.clone()).unwrap();
        index.reconcile(&manifest).unwrap();
        for path in [&original, &copy] {
            index.record_typed_asset_id("skmesh", "hero", path).unwrap();
        }
    }

    // Reopened: the rows are ones an existing index already holds.
    let index = ProjectFileIndex::open(root.clone()).unwrap();
    index.reconcile(&manifest).unwrap();
    let only = vec![original.clone()];
    assert_eq!(
        index.path_for_asset_id_kind("skmesh", "hero").unwrap(),
        Some(original.clone())
    );
    assert_eq!(
        index.paths_for_asset_ids_kind("skmesh", ["hero"]).unwrap()["hero"],
        original
    );
    assert_eq!(
        index.paths_for_asset_id_kind("skmesh", "hero").unwrap(),
        only
    );
    assert_eq!(index.paths_for_asset_id("hero").unwrap(), only);
    assert_eq!(
        index.assets_of_kind("skmesh").unwrap(),
        vec![("hero".to_owned(), original.clone())]
    );
    assert_eq!(index.all_asset_ids().unwrap().len(), 1);
}

/// An asset moved to the trash stops resolving, and resolves again with the
/// same id when it is moved back.
#[test]
fn an_asset_keeps_its_id_through_the_trash() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::virtual_fs::canonicalize(temp.path()).unwrap();
    let root = normalize_absolute_path(root);
    let original = root.join("wood.png");
    let trashed = root.join(".pulsar/trash/1/wood.png");
    crate::virtual_fs::create_dir_all(trashed.parent().unwrap()).unwrap();
    crate::virtual_fs::write_file(&original, b"x").unwrap();
    let index = ProjectFileIndex::open(root.clone()).unwrap();
    index
        .reconcile(&crate::virtual_fs::manifest(&root).unwrap())
        .unwrap();
    let id = index.ensure_typed_asset_id("texture", &original).unwrap();

    crate::virtual_fs::rename(&original, &trashed).unwrap();
    index.move_path(&original, &trashed).unwrap();
    assert_eq!(index.path_for_asset_id_kind("texture", &id).unwrap(), None);

    crate::virtual_fs::rename(&trashed, &original).unwrap();
    index.move_path(&trashed, &original).unwrap();
    assert_eq!(
        index.path_for_asset_id_kind("texture", &id).unwrap(),
        Some(original)
    );
}
