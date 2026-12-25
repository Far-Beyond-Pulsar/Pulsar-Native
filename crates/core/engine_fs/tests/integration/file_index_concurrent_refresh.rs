//! A folder's refresh lists it and then drops the rows of files that are gone.
//! A file made and indexed meanwhile (an import beside the watcher) is not gone:
//! its row, and with it its durable id, must stay.

use std::sync::atomic::{AtomicBool, Ordering};

/// Enough files that listing the folder takes a while.
const LISTED: usize = 400;
const MADE: usize = 200;

#[test]
fn a_file_indexed_while_its_folder_is_listed_keeps_its_row_and_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let assets = root.join("Assets");
    std::fs::create_dir_all(&assets).unwrap();
    for i in 0..LISTED {
        std::fs::write(assets.join(format!("listed_{i}.bin")), b"a").unwrap();
    }
    let Some(index) = engine_fs::open_project_file_index(&root).unwrap() else {
        return;
    };

    let done = AtomicBool::new(false);
    let (made, failed) = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                index.refresh_path(&assets).unwrap();
            }
        });
        let (mut made, mut failed) = (Vec::new(), Vec::new());
        for i in 0..MADE {
            let path = assets.join(format!("made_{i}.bin"));
            std::fs::write(&path, b"b").unwrap();
            match index.ensure_typed_asset_id("image", &path) {
                Ok(id) => made.push((path, id)),
                Err(error) => failed.push(format!("{}: {error:#}", path.display())),
            }
        }
        done.store(true, Ordering::Release);
        (made, failed)
    });

    assert!(
        failed.is_empty(),
        "{} got no id: {}",
        failed.len(),
        failed[0]
    );
    let lost: Vec<_> = made
        .iter()
        .filter(|(path, id)| index.ensure_typed_asset_id("image", path).unwrap() != *id)
        .collect();
    assert!(
        lost.is_empty(),
        "{} of {MADE} files lost their id",
        lost.len()
    );
}
