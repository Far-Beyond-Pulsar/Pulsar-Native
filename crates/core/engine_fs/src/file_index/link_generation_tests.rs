//! The asset-link count moves on every change a resolved link can depend on.
//! It is process-wide and other tests move it too, so only increases are
//! asserted.

use super::*;

#[test]
fn recording_moving_and_removing_an_asset_id_moves_the_count() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let index = ProjectFileIndex::open(&root).unwrap();
    let file = root.join("body.skmesh");
    std::fs::write(&file, b"mesh").unwrap();
    index.refresh_path(&file).unwrap();

    let mut last = asset_link_generation();
    let mut moved = |what: &str| {
        let now = asset_link_generation();
        assert!(now > last, "{what} did not move the count");
        last = now;
    };

    index.record_typed_asset_id("kind", "id-1", &file).unwrap();
    moved("recording an id");

    let renamed = root.join("renamed.skmesh");
    std::fs::rename(&file, &renamed).unwrap();
    index.move_path(&file, &renamed).unwrap();
    moved("moving the file");

    std::fs::remove_file(&renamed).unwrap();
    index.remove_path(&renamed).unwrap();
    moved("removing the file");
}

#[test]
fn a_link_that_does_not_resolve_is_reported_once_until_it_does() {
    let id = "reported-once";
    assert!(first_unresolved("kind", id, false));
    assert!(!first_unresolved("kind", id, false));
    assert!(first_unresolved("other", id, false), "per kind");
    assert!(!first_unresolved("kind", id, true));
    assert!(first_unresolved("kind", id, false), "broken again");
}
