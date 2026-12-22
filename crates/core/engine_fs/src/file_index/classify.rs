//! What the file index's native and web forms both need: which paths are not
//! indexed and how a file's type is named.

use std::path::Path;

/// Whether `path`, below `project_root`, is inside an
/// [`UNINDEXED_DIRS`](crate::providers::UNINDEXED_DIRS) directory (`target/`,
/// `.git/`, ...), which the full manifest skips. The project watcher and the
/// file manager ignore changes there: a build writes tens of thousands of
/// files under `target/`. (A file there can still be indexed on request, when
/// a picker gives it a durable id.)
pub fn is_unindexed_path(project_root: &Path, path: &Path) -> bool {
    path.strip_prefix(project_root).is_ok_and(|relative| {
        relative
            .components()
            .any(|part| crate::providers::is_unindexed_dir(&part.as_os_str().to_string_lossy()))
    })
}

/// Names a path's registered file type for the index's `file_type` column.
/// The editor's file-type registry submits one (`plugin_manager`); without it
/// (a game, a tool) files are indexed with no type. Must not block: an editor
/// may refresh the index while holding the registry's lock.
pub struct FileTypeClassifier {
    pub origin: &'static str,
    pub id: &'static str,
    pub classify: fn(&Path) -> Option<String>,
}

impl pulsar_plugins::Contribution for FileTypeClassifier {
    const CATEGORY: &'static str = "fs.file_types";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_owned()
    }
}

pulsar_plugins::registration!(FileTypeClassifier);

// Only the SQLite index names types.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) fn registered_file_type(path: &Path) -> Option<String> {
    pulsar_plugins::registered::<FileTypeClassifier>()
        .find_map(|classifier| (classifier.classify)(path))
}
