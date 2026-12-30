//! The whole files gate: what a person would miss is saved with
//! `virtual_fs::save_file`, which a crash or a full disk cannot leave half
//! written. A plain `write_file` empties the file first, so each source file that
//! uses one says in the allow list why its file can be lost. See
//! `docs/public/docs/engine-dev/foundations/filesystem.md`.

use std::collections::BTreeSet;

use super::disk_budget_gate::{allow_list, sources};

const ALLOW_LIST: &str = "architecture/plain-writes-allowed.txt";

/// The other plugins have their own repositories, and are not checked yet.
const CHECKED: &[&str] = &["crates/", "plugins/vendor/blueprint_editor/"];

/// Whether `code` calls the plain write, of `virtual_fs` or of a provider.
fn writes_plainly(code: &str) -> bool {
    code.match_indices("write_file(").any(|(at, _)| {
        let before = &code[..at];
        !before.ends_with("fn ") && (before.ends_with("::") || before.ends_with('.'))
    })
}

#[test]
fn plain_writes_only_shrink() {
    let allowed = allow_list(ALLOW_LIST);
    let found: BTreeSet<String> = sources()
        .into_iter()
        .filter(|(file, _)| CHECKED.iter().any(|root| file.starts_with(root)))
        .filter(|(_, code)| writes_plainly(code))
        .map(|(file, _)| file)
        .collect();

    let new: Vec<&String> = found.iter().filter(|f| !allowed.contains_key(*f)).collect();
    let stale: Vec<&String> = allowed.keys().filter(|f| !found.contains(*f)).collect();
    assert!(
        new.is_empty(),
        "a crash in the middle of these writes leaves an empty or cut file. Save with \
         engine_fs::virtual_fs::save_file: {new:#?}"
    );
    assert!(
        stale.is_empty(),
        "remove these from {ALLOW_LIST} (it only shrinks): {stale:#?}"
    );
}

#[test]
fn a_plain_write_is_told_from_a_whole_one() {
    assert!(writes_plainly("virtual_fs::write_file(path, b\"\")"));
    assert!(writes_plainly("provider\n.write_file(path, b\"\")"));
    assert!(!writes_plainly("virtual_fs::save_file(path, b\"\")"));
    assert!(!writes_plainly("fn write_file(&self, path: &Path) {}"));
}
