//! The open editor tabs of files the drawer renames, moves or deletes: they
//! follow the file, or close. Untold, a tab would save to the old path and
//! write the old file again.
//!
//! Without an [`EditHost`] (no code editor yet) nothing is open, so there is
//! nobody to tell.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::App;
use pulsar_lsp::{BufferEdits, EditHost};

fn host(cx: &App) -> Option<Arc<dyn BufferEdits<App>>> {
    cx.try_global::<EditHost>().map(|host| host.0.clone())
}

/// `from`, a file or a folder, is now `to` on disk.
pub(crate) fn renamed(from: &Path, to: &Path, cx: &mut App) {
    if let Some(host) = host(cx) {
        host.renamed(from, to, cx);
    }
}

/// `paths`, files or folders, are gone from where they were.
pub(crate) fn deleted(paths: &[PathBuf], cx: &mut App) {
    if let Some(host) = host(cx) {
        for path in paths {
            host.deleted(path, cx);
        }
    }
}

/// Whether a tab has `path` open though no file is there: it outlived its file,
/// for its unsaved edits. Another file must not take the name, or saving the
/// tab would replace it.
pub(crate) fn hold_name(path: &Path, cx: &mut App) -> bool {
    let gone = !engine_fs::virtual_fs::exists(path).unwrap_or(true);
    gone && host(cx).is_some_and(|host| host.text(path, cx).is_some())
}

/// Whether a new file may not be called `path`: a file has the name, or a tab
/// that outlived its file ([`hold_name`]).
pub(crate) fn is_taken(path: &Path, cx: &mut App) -> bool {
    engine_fs::virtual_fs::exists(path).unwrap_or(false) || hold_name(path, cx)
}

#[cfg(test)]
mod tests;
