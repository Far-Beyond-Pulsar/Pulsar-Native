//! Refusing what a newer engine wrote.
//!
//! A reader that does not know a file's format reads it as much as it can, or
//! not at all and uses defaults, and the next save then loses what the newer
//! engine put there. Every format a project keeps therefore carries a version
//! number, and nothing reads past or writes over a higher one. A file without
//! the number is version 1. The rules are in
//! `docs/public/docs/engine-dev/scene-data/file-formats.md`.

use std::path::{Path, PathBuf};

use crate::virtual_fs;

/// A file of a format this engine is too old for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewerFormat {
    pub path: PathBuf,
    pub found: u64,
    pub supported: u64,
}

impl std::fmt::Display for NewerFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} was saved by a newer Pulsar (format {}; this one reads up to {}). \
             Open the project with that version.",
            self.path.display(),
            self.found,
            self.supported
        )
    }
}

impl std::error::Error for NewerFormat {}

/// Whether the file at `path`, of format `found`, can be used.
pub fn check(path: &Path, found: u64, supported: u64) -> Result<(), NewerFormat> {
    if found <= supported {
        return Ok(());
    }
    Err(NewerFormat {
        path: path.to_path_buf(),
        found,
        supported,
    })
}

/// [`check`] for a JSON document whose version is the number in `key`.
pub fn check_json(path: &Path, bytes: &[u8], key: &str, supported: u64) -> Result<(), NewerFormat> {
    let found = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|document| document.get(key)?.as_u64());
    check(path, found.unwrap_or(1), supported)
}

/// [`check_json`] on the file a save is about to replace. A missing or
/// unreadable file passes: what to do with those is the caller's choice.
pub fn check_replaced_json(path: &Path, key: &str, supported: u64) -> Result<(), NewerFormat> {
    match virtual_fs::read_file(path) {
        Ok(bytes) => check_json(path, &bytes, key, supported),
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_number_is_version_one_and_a_higher_one_is_refused() {
        let path = Path::new("file.json");
        assert!(check_json(path, br#"{}"#, "version", 1).is_ok());
        assert!(check_json(path, br#"{"version":1}"#, "version", 1).is_ok());
        assert!(check_json(path, b"not json", "version", 1).is_ok());
        let error = check_json(path, br#"{"version":2}"#, "version", 1).unwrap_err();
        assert_eq!((error.found, error.supported), (2, 1));
    }
}
