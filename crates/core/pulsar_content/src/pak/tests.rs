use std::collections::BTreeMap;
use std::path::Path;

use super::*;

fn key() -> ContentKey {
    ContentKey([42u8; 32])
}

fn small() -> PackSettings {
    PackSettings {
        container_size: 64 * 1024,
        block_size: 4 * 1024,
        compression_level: 3,
        max_dead_ratio: 0.5,
    }
}

/// Half noise (incompressible), half runs: compression helps, sizes stay
/// close to the raw size.
fn payload(seed: u32, len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_u32 ^ seed.wrapping_mul(0x85eb_ca6b);
    (0..len)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if (i / 64) % 2 == 0 {
                state as u8
            } else {
                (i / 64) as u8
            }
        })
        .collect()
}

fn files() -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    files.insert("Pulsar/project.json".into(), br#"{"name":"x"}"#.to_vec());
    files.insert("assets/meshes/big.mesh".into(), payload(1, 100_000));
    files.insert("assets/meshes/a.mesh".into(), payload(2, 30_000));
    files.insert("scene/default.level".into(), payload(3, 20_000));
    files.insert("empty.txt".into(), Vec::new());
    files
}

fn pack(
    dir: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    settings: PackSettings,
) -> (PackReport, Vec<PackEvent>) {
    let mut events = Vec::new();
    let report = write_pak_set(
        dir,
        files,
        key(),
        settings,
        &mut |e| events.push(e),
        &|| false,
    )
    .unwrap();
    (report, events)
}

fn read_all(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let set = PakSet::open(dir, key()).unwrap();
    set.entries()
        .keys()
        .map(|path| ((*path).to_owned(), set.read(path).unwrap()))
        .collect()
}

fn dir_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_set_round_trips_split_into_bounded_containers() {
    let dir = tempfile::tempdir().unwrap();
    let files = files();
    let (report, _) = pack(dir.path(), &files, small());
    assert!(report.rewritten && report.written == files.len());
    assert!(report.containers.len() >= 2, "{:?}", report.containers);
    assert!(report.written_stored < report.written_raw, "compressed");
    assert_eq!(read_all(dir.path()), files);

    let set = PakSet::open(dir.path(), key()).unwrap();
    assert_eq!(set.entry("assets\\meshes/a.mesh").unwrap().len, 30_000);
    assert!(set.contains_dir("assets/meshes") && !set.contains_dir("asset"));
    assert_eq!(
        set.list_dir(""),
        vec![
            ("Pulsar".into(), true, 0),
            ("assets".into(), true, 0),
            ("empty.txt".into(), false, 0),
            ("scene".into(), true, 0)
        ]
    );
    assert!(matches!(set.read("nope"), Err(PakError::Missing(_))));
    // Each container stays within the bound unless one entry alone is bigger.
    for name in &report.containers {
        let len = std::fs::metadata(dir.path().join(name)).unwrap().len();
        assert!(
            len <= small().container_size || len > 100_000 / 4,
            "{name}: {len}"
        );
    }
}

#[test]
fn an_open_entry_reads_any_part_of_it() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let files = files();
    pack(dir.path(), &files, small());
    let set = std::sync::Arc::new(PakSet::open(dir.path(), key()).unwrap());
    for (path, want) in &files {
        let mut all = Vec::new();
        set.open_entry(path).unwrap().read_to_end(&mut all).unwrap();
        assert_eq!(&all, want, "{path}");
    }
    let want = &files["assets/meshes/big.mesh"];
    let mut file = set.open_entry("assets/meshes/big.mesh").unwrap();
    assert_eq!(file.seek(SeekFrom::End(0)).unwrap(), want.len() as u64);
    assert_eq!(file.read(&mut [0; 8]).unwrap(), 0);
    // Within a block, over the edge of one, and back.
    for start in [50_000, 4_090, 99_990, 0] {
        let mut part = [0; 10];
        file.seek(SeekFrom::Start(start)).unwrap();
        file.read_exact(&mut part).unwrap();
        assert_eq!(part, want[start as usize..][..10], "{start}");
    }
    assert!(file.seek(SeekFrom::Current(-20)).is_err());
    assert!(matches!(set.open_entry("nope"), Err(PakError::Missing(_))));
}

#[test]
fn a_damaged_entry_fails_when_it_is_read_in_parts() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let (report, _) = pack(dir.path(), &files(), small());
    for name in &report.containers {
        let path = dir.path().join(name);
        let mut bytes = std::fs::read(&path).unwrap();
        for at in (100..bytes.len()).step_by(1000) {
            bytes[at] ^= 1;
        }
        std::fs::write(&path, bytes).unwrap();
    }
    let set = std::sync::Arc::new(PakSet::open(dir.path(), key()).unwrap());
    let mut file = set.open_entry("assets/meshes/big.mesh").unwrap();
    assert!(file.read_to_end(&mut Vec::new()).is_err());
}

#[test]
fn nothing_is_stored_in_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = files();
    files.insert(
        "secret/plain.txt".into(),
        b"THE-PLAINTEXT-MARKER the-plaintext-marker".to_vec(),
    );
    pack(dir.path(), &files, small());
    for name in dir_files(dir.path()) {
        let bytes = std::fs::read(dir.path().join(&name)).unwrap();
        for needle in [
            &b"secret/plain"[..],
            b"THE-PLAINTEXT-MARKER",
            b"default.level",
            b"big.mesh",
        ] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "{name} holds {}",
                String::from_utf8_lossy(needle)
            );
        }
    }
}

#[test]
fn an_unchanged_set_writes_nothing_and_a_change_writes_only_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = files();
    let (first, _) = pack(dir.path(), &files, small());

    let (same, events) = pack(dir.path(), &files, small());
    assert_eq!(
        (same.written, same.reused, same.rewritten),
        (0, files.len(), false)
    );
    assert!(!events
        .iter()
        .any(|e| matches!(e, PackEvent::ContainerWritten { .. })));
    assert_eq!(same.containers, first.containers);

    files.insert("scene/default.level".into(), payload(9, 20_000));
    files.insert("assets/new.mesh".into(), payload(5, 1_000));
    let (patched, _) = pack(dir.path(), &files, small());
    assert_eq!((patched.written, patched.rewritten), (2, false));
    assert_eq!(patched.reused, files.len() - 2);
    let new: Vec<_> = patched
        .containers
        .iter()
        .filter(|c| !first.containers.contains(c))
        .collect();
    assert_eq!(
        new.len(),
        1,
        "the changes went to one new container: {:?}",
        patched.containers
    );
    assert_eq!(read_all(dir.path()), files);
}

#[test]
fn removing_entries_drops_containers_nothing_uses() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = files();
    pack(dir.path(), &files, small());
    files.remove("assets/meshes/big.mesh");
    let mut settings = small();
    settings.max_dead_ratio = 1.0;
    let (report, _) = pack(dir.path(), &files, settings);
    assert!(!report.rewritten);
    assert_eq!(read_all(dir.path()), files);
    let on_disk: Vec<String> = dir_files(dir.path())
        .into_iter()
        .filter(|n| n.ends_with(".pak"))
        .collect();
    assert_eq!(
        on_disk, report.containers,
        "no container nobody reads is left"
    );
}

#[test]
fn too_much_dead_content_rewrites_the_whole_set() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = files();
    let (first, _) = pack(dir.path(), &files, small());
    // Replacing the big entry leaves ~40% of the set dead: above 30%.
    let mut settings = small();
    settings.max_dead_ratio = 0.3;
    files.insert("assets/meshes/big.mesh".into(), payload(77, 100_000));
    let (report, events) = pack(dir.path(), &files, settings);
    assert!(report.rewritten, "{events:?}");
    assert!(report
        .containers
        .iter()
        .all(|c| !first.containers.contains(c)));
    assert_eq!(report.removed.len(), first.containers.len());
    assert_eq!(read_all(dir.path()), files);
}

#[test]
fn another_key_is_refused_and_rewritten_over() {
    let dir = tempfile::tempdir().unwrap();
    let files = files();
    pack(dir.path(), &files, small());
    assert!(matches!(
        PakSet::open(dir.path(), ContentKey([1u8; 32])),
        Err(PakError::WrongKey)
    ));
    let report = write_pak_set(
        dir.path(),
        &files,
        ContentKey([1u8; 32]),
        small(),
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    assert!(report.rewritten, "a set under another key is not built on");
}

#[test]
fn a_modified_block_is_caught() {
    let dir = tempfile::tempdir().unwrap();
    let files = files();
    let (report, _) = pack(dir.path(), &files, small());
    for name in &report.containers {
        let path = dir.path().join(name);
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x5a;
        std::fs::write(&path, &bytes).unwrap();
    }
    let set = PakSet::open(dir.path(), key()).unwrap();
    let broken = files
        .keys()
        .filter(|path| !files[*path].is_empty())
        .filter(|path| set.read(path).is_err())
        .count();
    assert!(broken >= 1);
}

#[test]
fn a_cancelled_write_leaves_the_previous_set() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = files();
    let (first, _) = pack(dir.path(), &files, small());
    files.insert("scene/default.level".into(), payload(11, 20_000));
    let result = write_pak_set(dir.path(), &files, key(), small(), &mut |_| {}, &|| true);
    assert!(result.is_err());
    let set = PakSet::open(dir.path(), key()).unwrap();
    assert_eq!(set.read("scene/default.level").unwrap(), payload(3, 20_000));
    let paks: Vec<String> = dir_files(dir.path())
        .into_iter()
        .filter(|n| n.ends_with(".pak"))
        .collect();
    assert_eq!(paks, first.containers);
}

#[test]
fn only_the_entries_to_write_are_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = files();
    pack(dir.path(), &files, small());
    let loaded = std::cell::RefCell::new(Vec::new());
    let write = |files: &BTreeMap<String, Vec<u8>>| {
        loaded.borrow_mut().clear();
        let inputs = files
            .iter()
            .map(|(path, bytes)| {
                let load = || {
                    loaded.borrow_mut().push(path.clone());
                    Ok(bytes.as_slice().into())
                };
                let input = PakInput::deferred(bytes.len() as u64, content_hash(bytes), load);
                (path.as_str(), input)
            })
            .collect();
        write_pak_set_from(dir.path(), &inputs, key(), small(), &mut |_| {}, &|| false).unwrap();
        assert_eq!(&read_all(dir.path()), files);
        loaded.borrow().clone()
    };
    assert!(write(&files).is_empty());

    files.insert("scene/default.level".into(), payload(12, 20_000));
    assert_eq!(write(&files), ["scene/default.level"]);

    // The whole set is written again: everything is needed.
    std::fs::remove_file(dir.path().join(container_file_name(0))).unwrap();
    assert_eq!(write(&files).len(), files.len());
}

#[test]
fn an_input_that_changed_fails_and_leaves_the_previous_set() {
    let dir = tempfile::tempdir().unwrap();
    let files = files();
    let (first, _) = pack(dir.path(), &files, small());
    let inputs = BTreeMap::from([(
        "scene/default.level",
        PakInput::deferred(3, content_hash(b"new"), || Ok(b"now".as_slice().into())),
    )]);
    let result = write_pak_set_from(dir.path(), &inputs, key(), small(), &mut |_| {}, &|| false);
    assert!(matches!(result, Err(PakError::Changed(path)) if path == "scene/default.level"));
    assert_eq!(read_all(dir.path()), files);
    let paks: Vec<String> = dir_files(dir.path())
        .into_iter()
        .filter(|n| n.ends_with(".pak"))
        .collect();
    assert_eq!(paks, first.containers);
}

#[test]
fn container_names_parse_back() {
    assert_eq!(container_index(&container_file_name(7)), Some(7));
    assert_eq!(container_index(&container_file_name(12_345)), Some(12_345));
    assert_eq!(container_index("game_7.pak"), None);
    assert_eq!(container_index("game_00a1.pak"), None);
    assert_eq!(container_index("game.pak"), None);
}

fn stored() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/pak/fixtures/v{PAK_VERSION}"))
}

/// What the stored set holds. Compressed blocks, a block that is stored raw, several blocks and
/// containers, and an empty file.
fn stored_files() -> BTreeMap<String, Vec<u8>> {
    [
        ("scene/main.level", b"{\"objects\":[]}".repeat(300)),
        ("meshes/noise.mesh", payload(7, 6_000)),
        ("empty.txt", Vec::new()),
    ]
    .map(|(path, bytes)| (path.to_owned(), bytes))
    .into()
}

/// A game that is out is not packed again: this set was written by an earlier build. When this
/// fails, content that people have can no longer be read. Raise [`PAK_VERSION`], so that they
/// are told, and store a set of the new version (the ignored test below).
#[test]
fn a_set_an_earlier_build_wrote_still_opens() {
    let set = PakSet::open(stored(), key()).unwrap();
    assert!(set.entries().len() == 3 && dir_files(&stored()).len() >= 3);
    assert_eq!(read_all(&stored()), stored_files());
}

#[test]
fn a_set_an_earlier_build_wrote_can_be_updated() {
    let dir = tempfile::tempdir().unwrap();
    for name in dir_files(&stored()) {
        std::fs::copy(stored().join(&name), dir.path().join(&name)).unwrap();
    }
    let mut files = stored_files();
    files.insert("empty.txt".into(), b"no longer".to_vec());
    let (report, _) = pack(dir.path(), &files, stored_settings());
    assert_eq!(
        (report.reused, report.written, report.rewritten),
        (2, 1, false)
    );
    assert_eq!(read_all(dir.path()), files);
}

fn stored_settings() -> PackSettings {
    PackSettings {
        container_size: 2 * 1024,
        block_size: 1024,
        ..small()
    }
}

#[test]
#[ignore = "writes into the repository; run it after raising PAK_VERSION"]
fn write_the_set_of_this_version() {
    if !stored().exists() {
        std::fs::create_dir_all(stored()).unwrap();
        pack(&stored(), &stored_files(), stored_settings());
    }
}

#[test]
fn a_set_damaged_in_any_way_never_gives_other_content() {
    let dir = tempfile::tempdir().unwrap();
    let files = files();
    pack(dir.path(), &files, small());
    let names = dir_files(dir.path());
    let mut state = fuzz_seed();
    for round in 0..300 {
        let name = &names[round % names.len()];
        let path = dir.path().join(name);
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, damaged(&whole, &mut state)).unwrap();
        if let Ok(set) = PakSet::open(dir.path(), key()) {
            for (file, content) in &files {
                if let Ok(read) = set.read(file) {
                    assert!(read == *content, "round {round}: {name} changed {file}");
                }
            }
        }
        std::fs::write(&path, whole).unwrap();
    }
}

/// `bytes` damaged in a way `state` chooses: cut short, a few bits flipped, or
/// a run of it overwritten.
fn damaged(bytes: &[u8], state: &mut u64) -> Vec<u8> {
    let mut next = |below: usize| {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state % below.max(1) as u64) as usize
    };
    let mut bytes = bytes.to_vec();
    match next(3) {
        0 => bytes.truncate(next(bytes.len())),
        1 => {
            for _ in 0..=next(4) {
                let at = next(bytes.len());
                bytes[at] ^= 1 << next(8);
            }
        }
        _ => {
            let at = next(bytes.len());
            let end = (at + 1 + next(16)).min(bytes.len());
            let with = next(256) as u8;
            bytes[at..end].fill(with);
        }
    }
    bytes
}

/// The seed of the damage: `PULSAR_FUZZ_SEED`, printed so a failure can be run again.
fn fuzz_seed() -> u64 {
    let seed = std::env::var("PULSAR_FUZZ_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
        .filter(|seed| *seed != 0)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    println!("rerun with PULSAR_FUZZ_SEED={seed}");
    seed
}

#[test]
fn damaged_copies_of_a_table_of_contents_are_refused_not_crashed_on() {
    let key = key();
    let mut toc = format::Toc {
        block_size: 4096,
        containers: BTreeMap::from([(0, 9000)]),
        entries: BTreeMap::new(),
    };
    for path in ["a/b.mesh", "c.level"] {
        let block = format::Block {
            offset: 16,
            stored: 100,
            raw: 200,
            codec: format::Codec::Zstd,
        };
        let entry = format::TocEntry {
            len: 200,
            hash: 7,
            container: 0,
            blocks: vec![block],
        };
        toc.entries.insert(path.to_owned(), entry);
    }
    let valid = toc.encode(&key.0).unwrap();
    assert_eq!(format::Toc::decode(&valid, &key.0).unwrap(), toc);
    pulsar_fuzz::survives(&pulsar_fuzz::bytes(&valid, 500), |file| {
        let _ = format::Toc::decode(file, &key.0);
    });
}
