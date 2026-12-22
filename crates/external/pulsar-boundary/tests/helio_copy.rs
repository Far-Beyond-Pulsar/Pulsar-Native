//! SceneDB and the profiler name this crate by a path outside their own
//! repositories, so Helio carries a copy to resolve its workspace on its own
//! (Helio's root `Cargo.toml` patches it in). The two must stay the same.

use std::path::{Path, PathBuf};

fn files(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::from("Cargo.toml")];
    for entry in std::fs::read_dir(root.join("src")).expect("a src folder") {
        found.push(Path::new("src").join(entry.expect("a readable entry").file_name()));
    }
    found.sort();
    found
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

#[test]
fn helio_has_the_same_copy() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let copy = here.join("../../renderer/helio/vendor/pulsar-boundary");
    assert_eq!(
        files(here),
        files(&copy),
        "copy src/ and Cargo.toml to {copy:?}"
    );
    for file in files(here) {
        assert_eq!(
            text(&here.join(&file)),
            text(&copy.join(&file)),
            "{} differs: copy it to {}",
            file.display(),
            copy.display()
        );
    }
}
