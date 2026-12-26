//! The editor tabs of files that are renamed or moved while they are open.
//!
//! A tab keeps the path of its file, so untold it would save under the old
//! name and write the old file again. Whoever renames a file asks
//! [`rename_refused`] before and calls [`renamed`] after. The code editor's
//! tabs hear of it from the language server's `EditHost`, not from here.
//!
//! The editor window installs the one [`FileTabs`]; without it no tab is open.

use std::path::Path;
use std::rc::Rc;

use gpui::{App, Global};
use ui::notification::Notification;
use ui::ContextModal as _;

pub trait FileTabs {
    /// Why `path`, a file or a folder, must keep its name for now.
    fn rename_refused(&self, path: &Path, cx: &App) -> Option<String>;
    /// `from`, a file or a folder, is now `to` on disk.
    fn renamed(&self, from: &Path, to: &Path, cx: &mut App);
}

struct Installed(Rc<dyn FileTabs>);

impl Global for Installed {}

pub fn install(tabs: impl FileTabs + 'static, cx: &mut App) {
    cx.set_global(Installed(Rc::new(tabs)));
}

/// Why `path`, a file or a folder, must keep its name for now: an editor
/// has it open, or a file in it.
pub fn rename_refused(path: &Path, cx: &App) -> Option<String> {
    cx.try_global::<Installed>()?.0.rename_refused(path, cx)
}

/// Show `reason` for a rename or move that did not happen, in the window in use.
pub fn say_refused(reason: String, cx: &mut App) {
    // Often called inside an update of that window.
    cx.defer(move |cx| {
        let Some(window) = cx.active_window() else {
            return;
        };
        let shown = window.update(cx, |_, window, cx| {
            if window.root::<ui::Root>().flatten().is_some() {
                window.push_notification(Notification::warning(reason), cx);
            }
        });
        if let Err(error) = shown {
            tracing::warn!("a refused rename could not be shown: {error}");
        }
    });
}

/// `from`, a file or a folder, is now `to` on disk.
pub fn renamed(from: &Path, to: &Path, cx: &mut App) {
    if let Some(tabs) = cx.try_global::<Installed>().map(|tabs| tabs.0.clone()) {
        tabs.renamed(from, to, cx);
    }
}
