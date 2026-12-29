//! A web game's content: the packaged folder held in memory, with no disk
//! behind it, opened and read the way a game does. The process's
//! filesystem is replaced, so this is a test of its own.

#![expect(clippy::disallowed_methods)]

// std::fs allowed: the test makes the pak set on disk before it loads it
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use engine_fs::{virtual_fs, PackagedFsProvider};
use pulsar_content::pak::{write_pak_set, ContentKey, PackSettings, PakSet};
use pulsar_content::ContentFsProvider;

#[test]
fn a_pak_is_read_from_content_held_in_memory() {
    let disk = tempfile::tempdir().unwrap();
    let files: BTreeMap<String, Vec<u8>> =
        [("src/classes/A/prefab.json".to_string(), b"{}".to_vec())].into();
    write_pak_set(
        disk.path(),
        &files,
        ContentKey([3; 32]),
        PackSettings::DEV,
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    // No such folder exists on disk.
    let root = PathBuf::from("web-content");
    let mut fetched = PackagedFsProvider::new(&root);
    for entry in std::fs::read_dir(disk.path()).unwrap() {
        let entry = entry.unwrap();
        fetched
            .insert(
                entry.file_name().to_str().unwrap(),
                std::fs::read(entry.path()).unwrap(),
            )
            .unwrap();
    }
    drop(disk);

    virtual_fs::set_provider(Arc::new(fetched));
    let pak = Arc::new(PakSet::open(&root, ContentKey([3; 32])).unwrap());
    let content = ContentFsProvider::over(root.clone(), pak, virtual_fs::base_provider());
    virtual_fs::set_provider(Arc::new(content));

    assert_eq!(
        virtual_fs::read_file(&root.join("src/classes/A/prefab.json")).unwrap(),
        b"{}"
    );
    // Loose files are the fetched ones, not the disk's.
    assert!(virtual_fs::is_file(&root.join("game.toc")));
    assert!(virtual_fs::write_file(&root.join("game.toc"), b"x").is_err());
}
