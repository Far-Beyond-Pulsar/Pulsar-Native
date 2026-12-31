//! The version of a TOML file a save is about to replace.

use std::path::Path;

use engine_fs::format_version::{self, NewerFormat};

/// Refuses to replace the file at `path` when its `version` is above
/// `supported`. A missing or unreadable file passes.
pub(crate) fn check_replaced(path: &Path, supported: u64) -> Result<(), NewerFormat> {
    let found = engine_fs::virtual_fs::read_to_string(path)
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|table| u64::try_from(table.get("version")?.as_integer()?).ok());
    format_version::check(path, found.unwrap_or(1), supported)
}
