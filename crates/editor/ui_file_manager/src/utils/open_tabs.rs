//! The open editor tabs of files the drawer renames, moves or deletes: they
//! follow the file, or close. Untold, a tab would save to the old path and
//! write the old file again.
//!
//! The code editor hears of it through its [`EditHost`], the tabs of every other
//! editor through [`ui_common::file_tabs`]. Without them nothing is open, so there
//! is nobody to tell.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::App;
use pulsar_lsp::{BufferEdits, EditHost};
use ui_common::file_tabs;

fn host(cx: &App) -> Option<Arc<dyn BufferEdits<App>>> {
    cx.try_global::<EditHost>().map(|host| host.0.clone())
}

/// `from`, a file or a folder, is now `to` on disk.
pub(crate) fn renamed(from: &Path, to: &Path, cx: &mut App) {
    if let Some(host) = host(cx) {
        host.renamed(from, to, cx);
    }
    file_tabs::renamed(from, to, cx);
}

/// `paths`, files or folders, are gone from where they were.
pub(crate) fn deleted(paths: &[PathBuf], cx: &mut App) {
    if let Some(host) = host(cx) {
        for path in paths {
            host.deleted(path, cx);
        }
    }
}

/// Why `path`, a file or a folder, may not be deleted: an editor has it open,
/// or a file in it.
pub(crate) fn delete_refused(path: &Path, cx: &mut App) -> Option<String> {
    file_tabs::delete_refused(path, cx).or_else(|| {
        let open = host(cx)?.open_in(path, cx)?;
        Some(format!(
            "{} is open in the code editor: close its tab before deleting it",
            open.display()
        ))
    })
}

/// Why `from`, a file or a folder, may not be renamed or moved to `to`.
pub(crate) fn rename_refused(from: &Path, to: &Path, cx: &mut App) -> Option<String> {
    hold_name(to, cx).or_else(|| file_tabs::rename_refused(from, cx))
}

/// Why nothing may be renamed or moved to `path`, though nothing is there: a
/// tab outlived its file, for its unsaved edits, and the file was `path` or in
/// it. Another file must not take the name, or saving the tab would replace it.
pub(crate) fn hold_name(path: &Path, cx: &mut App) -> Option<String> {
    if engine_fs::virtual_fs::exists(path).unwrap_or(true) {
        return None;
    }
    let open = host(cx)?.open_in(path, cx)?;
    Some(format!("{} is still open in an editor", open.display()))
}

/// Those of `paths` that an editor tab has open, or has files open in: for a
/// name chosen off the UI thread, which cannot ask the tabs itself. Asks the
/// disk nothing.
pub(crate) fn open_among(paths: impl Iterator<Item = PathBuf>, cx: &mut App) -> HashSet<PathBuf> {
    let Some(host) = host(cx) else {
        return HashSet::new();
    };
    paths
        .filter(|path| host.open_in(path, cx).is_some())
        .collect()
}

/// Whether a new file or folder may not be called `path`: one has the name, or
/// a tab that outlived its file ([`hold_name`]).
pub(crate) fn is_taken(path: &Path, cx: &mut App) -> bool {
    engine_fs::virtual_fs::exists(path).unwrap_or(false) || hold_name(path, cx).is_some()
}

#[cfg(test)]
mod tests;
