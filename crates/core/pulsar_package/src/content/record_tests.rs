//! The record of file hashes ([`AssetHashes`]) as a cook uses it.

use super::asset_dependency_tests::PROCESS_LOCK;
use super::*;

/// The `(length, hash)` of every file a cook of `ids` ships, with the
/// record of the last cook or without, and the machine paths it found.
fn cooked(
    root: &Path,
    ids: &[&str],
    with_record: bool,
) -> (BTreeMap<String, (u64, u128)>, Vec<String>) {
    let resolver = cook::AssetResolver::new(root, None);
    let mut assets = cook::AssetSet::default();
    for id in ids {
        let (id, source) = resolver.resolve(id).unwrap();
        assets.assets.insert(id, source);
    }
    let mut cooked = CookedAssets {
        hashes: with_record.then(|| AssetHashes::read(root)),
        ..Default::default()
    };
    let mut options = PackageOptions::new(root, root.join("out"));
    options.optimization = plugin_editor_api::CookOptimization::Fast;
    collect_asset_dependencies(
        root,
        &options,
        &[],
        &resolver,
        &mut assets,
        &mut cooked,
        &crate::units::open(),
        &|| false,
    )
    .unwrap();
    if let Some(hashes) = cooked.hashes.take() {
        hashes.write(root);
    }
    let mut problems = Vec::new();
    let files = cooked
        .assets
        .into_values()
        .flat_map(|asset| asset.files)
        .map(|cooked| {
            problems.extend(cooked.problem);
            assert!(cooked.file.held_bytes().is_none(), "bytes are let go");
            let path = cooked.path.to_string_lossy().into_owned();
            (path, (cooked.file.len, cooked.file.hash))
        })
        .collect();
    (files, problems)
}

/// Write a file last changed `age` seconds ago.
fn write_aged(path: &Path, bytes: &[u8], age: u64) {
    std::fs::write(path, bytes).unwrap();
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

#[test]
fn a_cook_with_a_record_ships_what_a_full_cook_ships() {
    let _lock = PROCESS_LOCK.lock().unwrap();
    engine_fs::virtual_fs::reset_to_local();
    engine_fs::virtual_fs::serve_packaged_folders(None);
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let assets = root.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let ids = ["assets/a.png", "assets/b.png", "assets/c.txt"];
    write_aged(&assets.join("a.png"), &[0xff, 1, 1], 60);
    write_aged(&assets.join("b.png"), &[0xff, 2, 2], 60);
    write_aged(&assets.join("c.txt"), b"plain", 60);
    let same = || {
        let with_record = cooked(root, &ids, true);
        assert_eq!(with_record, cooked(root, &ids, false));
        with_record
    };
    let first = same();
    assert_eq!(same(), first);

    // Another content of the same size, a touch, a longer file.
    write_aged(&assets.join("a.png"), &[0xff, 9, 9], 50);
    let edited = same();
    assert_ne!(edited, first);
    write_aged(&assets.join("a.png"), &[0xff, 9, 9], 40);
    assert_eq!(same(), edited);
    write_aged(&assets.join("b.png"), &[0xff, 2, 2, 2], 60);
    assert_ne!(same(), edited);

    // A text file is always checked, unchanged or not.
    write_aged(&assets.join("c.txt"), b"CARGO_MANIFEST_DIR", 30);
    assert_eq!(same().1.len(), 1);
    assert_eq!(same().1.len(), 1);

    // A record that cannot be read counts for nothing.
    let record = root.join(".pulsar/build/cook/hashes.json");
    std::fs::write(&record, b"{ broken").unwrap();
    same();
    AssetHashes::forget(root);
    assert!(!record.exists());
    same();
}

#[test]
fn an_unchanged_file_is_not_read_and_a_wrong_record_is_caught() {
    let _lock = PROCESS_LOCK.lock().unwrap();
    engine_fs::virtual_fs::reset_to_local();
    engine_fs::virtual_fs::serve_packaged_folders(None);
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::create_dir_all(root.join("assets")).unwrap();
    let path = root.join("assets/a.png");
    write_aged(&path, &[0xff, 1, 1], 60);
    let time = std::fs::metadata(&path).unwrap().modified().unwrap();
    let first = cooked(root, &["assets/a.png"], true);

    // Other bytes with the size and time of before: only a file that is
    // not read can still have the first hash.
    std::fs::write(&path, [0xff, 7, 7]).unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    assert_eq!(cooked(root, &["assets/a.png"], true), first);

    // Were those bytes needed, the write would refuse them.
    let time = FileTime::of(&path).unwrap();
    let shipped = AssetHashes::read(root)
        .unchanged(&cook::canonical(&path), time)
        .unwrap();
    let inputs = BTreeMap::from([("assets/a.png", shipped.pak_input())]);
    let out = tempfile::tempdir().unwrap();
    let result = pulsar_content::write_pak_set_from(
        out.path(),
        &inputs,
        pulsar_content::ContentKey::generate().unwrap(),
        pulsar_content::PackSettings::DEV,
        &mut |_| {},
        &|| false,
    );
    assert!(matches!(result, Err(pulsar_content::PakError::Changed(_))));
}

/// Other bytes on every call: a text file and a binary one.
fn restless_cook(
    context: &plugin_editor_api::CookContext<'_>,
) -> Result<plugin_editor_api::file_types::CookOutput, String> {
    use std::sync::atomic::{AtomicU8, Ordering};
    static CALLS: AtomicU8 = AtomicU8::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let file = |name: &str, bytes| plugin_editor_api::file_types::CookedFile {
        path: context.content_path.join(name),
        bytes,
    };
    Ok(plugin_editor_api::file_types::CookOutput::new(
        vec![
            file("a.json", format!("call {call}").into_bytes()),
            file("b.bin", vec![0xff, call]),
        ],
        Vec::new(),
    ))
}

#[test]
fn a_handler_that_is_not_repeatable_is_named_or_not_called_again() {
    let project = Path::new("project");
    let cook = AssetCook {
        handler: restless_cook,
        project: project.to_path_buf(),
        source: project.join("assets/restless.thing"),
        id: "assets/restless.thing".into(),
        optimization: plugin_editor_api::CookOptimization::Fast,
        again: Default::default(),
    };
    let mut files = cook.run().unwrap().files.into_iter();
    let mut next = || CookedFile::new(&cook, files.next().unwrap(), project).file;
    let (text, binary) = (next(), next());
    assert!(text.is(&text.load().unwrap()), "text is kept as first made");
    let error = binary.load().unwrap_err().to_string();
    assert!(error.contains("assets/restless.thing"), "{error}");
    assert!(error.contains("cook handler"), "{error}");
}

/// Counts its calls: three binary files, the same every time.
fn counted_cook(
    context: &plugin_editor_api::CookContext<'_>,
) -> Result<plugin_editor_api::file_types::CookOutput, String> {
    COUNTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let files = (0..3).map(|index| plugin_editor_api::file_types::CookedFile {
        path: context.content_path.join(format!("{index}.bin")),
        bytes: vec![0xff, index],
    });
    Ok(plugin_editor_api::file_types::CookOutput::new(
        files.collect(),
        Vec::new(),
    ))
}
static COUNTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[test]
fn an_asset_of_many_files_is_cooked_again_once_to_write_them() {
    let project = Path::new("project");
    let again = CookedAgain::default();
    let shipped = |id: &str| -> Vec<ShippedFile> {
        let cook = AssetCook {
            handler: counted_cook,
            project: project.to_path_buf(),
            source: project.join(id),
            id: id.into(),
            optimization: plugin_editor_api::CookOptimization::Fast,
            again: again.clone(),
        };
        let files = cook.run().unwrap().files.into_iter();
        files
            .map(|file| CookedFile::new(&cook, file, project).file)
            .collect()
    };
    let (a, b) = (shipped("assets/a.thing"), shipped("assets/b.thing"));
    let calls = || COUNTED.swap(0, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(calls(), 2);
    for file in a.iter().chain(&b) {
        assert!(file.is(&file.load().unwrap()));
    }
    assert_eq!(calls(), 2, "once for each asset");
    // Asked for the same file again, or for two assets by turns: still right.
    for file in [&a[0], &a[0], &b[1], &a[2]] {
        assert!(file.is(&file.load().unwrap()));
    }
}
