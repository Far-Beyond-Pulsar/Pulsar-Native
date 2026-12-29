//! The edit gate and write-through hook in the filesystem layer. Its own
//! process: it uses the engine's one status store.

use std::io::Write;

use engine_fs::sync::is_edit_locked;
use engine_fs::sync_status::{store, FileState};
use engine_fs::virtual_fs as vfs;

#[test]
fn a_participant_writes_nothing_until_synced_and_then_every_write_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("src/a.txt");
    vfs::write_file(&file, b"before").unwrap();
    let cache = root.join(".pulsar/cache/thing");

    store().begin(root);
    assert!(!store().may_edit());
    let refused = [
        vfs::write_file(&file, b"x"),
        vfs::write_file_atomically(&file, b"x"),
        vfs::change_files(&[(file.clone(), &b"x"[..])], &[]),
        vfs::change_files(&[], std::slice::from_ref(&file)),
        vfs::create_file(&root.join("new"), b"x"),
        vfs::append_file(&file, b"x"),
        vfs::copy(&file, &root.join("copy")),
        vfs::rename(&file, &root.join("moved")),
        vfs::delete_path(&file),
        vfs::delete_path(&root.join("src")),
        vfs::create_dir_all(&root.join("folder")),
        vfs::open_write(&file).map(drop),
        vfs::write_file(&root.join("src/../src/a.txt"), b"x"),
        vfs::provider().write_file(&file, b"x"),
    ];
    for (at, result) in refused.into_iter().enumerate() {
        assert!(
            is_edit_locked(&result.expect_err(&format!("write {at} passed"))),
            "{at}"
        );
    }
    let database = engine_fs::sync::external_write(&file, || -> anyhow::Result<()> {
        panic!("ran while locked")
    });
    assert!(is_edit_locked(&database.unwrap_err()));
    assert_eq!(vfs::read_file(&file).unwrap(), b"before");
    assert!(store().take_writes().is_empty());
    // What stays on this machine is not the session's, and existing folders
    // need no creating.
    vfs::write_file(&cache, b"cached").unwrap();
    vfs::create_dir_all(&root.join("src")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    vfs::write_file(&outside.path().join("elsewhere"), b"x").unwrap();
    assert!(store().take_writes().is_empty());

    store().set_ready(true);
    store().set_state(&file, FileState::Cached);
    vfs::write_file(&file, b"after").unwrap();
    assert_eq!(store().file(&file).unwrap().state, FileState::Modified);
    let mut stream = vfs::open_write(&root.join("streamed")).unwrap();
    stream.write_all(b"in two ").unwrap();
    assert!(!root.join("streamed").exists(), "nobody sees half a save");
    stream.write_all(b"parts").unwrap();
    stream.finish().unwrap();
    assert_eq!(
        vfs::read_file(&root.join("streamed")).unwrap(),
        b"in two parts"
    );
    vfs::rename(&root.join("streamed"), &root.join("renamed")).unwrap();
    assert_eq!(
        store().take_writes(),
        ["src/a.txt", "streamed", "streamed", "renamed"]
    );
    let gone = root.join("renamed");
    vfs::change_files(
        &[(file.clone(), &b"again"[..])],
        std::slice::from_ref(&gone),
    )
    .unwrap();
    assert_eq!(vfs::read_file(&file).unwrap(), b"again");
    assert!(!gone.exists());
    assert_eq!(store().take_writes(), ["src/a.txt", "renamed"]);
    // A writer outside the filesystem layer asks and reports the same way.
    engine_fs::sync::external_write(&file, || Ok(())).unwrap();
    assert_eq!(store().take_writes(), ["src/a.txt"]);

    store().end();
    assert!(store().may_edit());
    vfs::write_file(&file, b"free").unwrap();
    assert!(store().take_writes().is_empty());

    // The authority is never held back.
    store().begin_authority(root);
    vfs::write_file(&file, b"host").unwrap();
    assert_eq!(store().take_writes(), ["src/a.txt"]);
    store().end();
}
