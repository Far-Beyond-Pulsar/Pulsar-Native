use std::collections::BTreeMap;
use std::path::Path;

use engine_fs::{FsProvider as _, LocalFsProvider};
use pulsar_content::{ContentKey, PackSettings, write_pak_set};
use pulsar_cook_builders::pack::Pack;

pub const KEY: ContentKey = ContentKey([7; 32]);

/// Text, noise, an empty file, and files larger than a block and than a piece.
pub fn content(salt: u64) -> BTreeMap<String, Vec<u8>> {
    let mut state = salt.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut noise = move |len: usize| -> Vec<u8> {
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect()
    };
    let mut files = BTreeMap::new();
    files.insert("assets/empty".to_owned(), Vec::new());
    files.insert("assets/large.bin".to_owned(), noise(700_000));
    files.insert("assets/large.txt".to_owned(), b"pulsar ".repeat(100_000));
    for at in 0..60 {
        files.insert(format!("assets/noise{at:02}"), noise(3_000 + at * 97));
        files.insert(
            format!("levels/level{at:02}.json"),
            format!("{{\"level\":{at},\"salt\":{salt}}}")
                .repeat(at + 1)
                .into_bytes(),
        );
    }
    files
}

/// Small blocks and containers, so that the content has many of both.
pub fn small(settings: PackSettings) -> PackSettings {
    PackSettings {
        block_size: 4 * 1024,
        container_size: 256 * 1024,
        ..settings
    }
}

fn read(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let disk = LocalFsProvider::new();
    disk.list_dir(dir)
        .unwrap()
        .into_iter()
        .map(|entry| {
            let bytes = disk.read_file(&dir.join(&entry.name)).unwrap();
            (entry.name, bytes)
        })
        .collect()
}

/// The set one job writes, and the set the shards write, are the same files.
pub fn same_set(files: &BTreeMap<String, Vec<u8>>, settings: PackSettings, shard_bytes: u64) {
    let one = tempfile::tempdir().unwrap();
    let report = write_pak_set(one.path(), files, KEY, settings, &mut |_| {}, &|| false).unwrap();

    let many = tempfile::tempdir().unwrap();
    let mut pack = Pack::with_shard_bytes(settings, shard_bytes);
    for (rel, bytes) in files {
        pack.add(rel.clone(), bytes).unwrap();
    }
    let sharded = pack.write(many.path(), KEY, || Ok(()), &|| false).unwrap();

    assert_eq!(sharded, report);
    let (one, many) = (read(one.path()), read(many.path()));
    assert_eq!(
        one.keys().collect::<Vec<_>>(),
        many.keys().collect::<Vec<_>>()
    );
    for (name, bytes) in &one {
        assert!(bytes == &many[name], "{name} differs");
    }
}
