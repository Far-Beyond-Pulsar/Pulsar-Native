//! The folder with the objects of a split level.

use std::path::Path;

/// Whether a folder of this name holds the objects of a split level. The editor
/// shows such a level as one file, so a list of a project's files leaves the
/// folder out.
pub fn is_objects_folder(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension == "objects")
}
