//! Resolving a path against the workspace root, by the one shared path check
//! ([`engine_fs::project_path`]).

use anyhow::Context;
use engine_fs::project_path::{in_project, Access};
use std::path::{Path, PathBuf};

/// `rel_or_abs` in the workspace (empty for the root itself), in canonical
/// form; it must exist.
pub(crate) fn resolve_workspace_path(root: &Path, rel_or_abs: &str) -> anyhow::Result<PathBuf> {
    let path = checked(root, rel_or_abs, Access::Read)?;
    engine_fs::virtual_fs::canonicalize(&path)
        .with_context(|| format!("Path does not exist: {}", path.display()))
}

/// [`resolve_workspace_path`] for a path that need not exist yet.
pub(crate) fn resolve_workspace_path_soft(
    root: &Path,
    rel_or_abs: &str,
) -> anyhow::Result<PathBuf> {
    let path = checked(root, rel_or_abs, Access::Read)?;
    Ok(engine_fs::virtual_fs::canonicalize(&path).unwrap_or(path))
}

/// `root` as a full path, before a path inside it is made from it: a relative
/// one would be joined a second time. A remote project's stays as it is.
pub(crate) fn full_root(root: &Path) -> PathBuf {
    if engine_fs::virtual_fs::is_cloud_path(root) {
        return root.to_path_buf();
    }
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

/// `rel_or_abs` as the shared check accepts it for `access`.
pub(crate) fn checked(root: &Path, rel_or_abs: &str, access: Access) -> anyhow::Result<PathBuf> {
    let named = if rel_or_abs.is_empty() {
        "."
    } else {
        rel_or_abs
    };
    Ok(in_project(root, Path::new(named), access)?.path)
}
