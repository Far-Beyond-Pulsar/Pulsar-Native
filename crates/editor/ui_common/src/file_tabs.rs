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

use gpui::{AnyWindowHandle, App, Global};
use ui::notification::Notification;
use ui::ContextModal as _;

pub trait FileTabs {
    /// Why `path`, a file or a folder, must keep its name for now.
    fn rename_refused(&self, path: &Path, cx: &App) -> Option<String>;
    /// `from`, a file or a folder, is now `to` on disk.
    fn renamed(&self, from: &Path, to: &Path, cx: &mut App);
}

struct Installed {
    tabs: Rc<dyn FileTabs>,
    /// The editor windows: other windows draw no messages.
    windows: Vec<AnyWindowHandle>,
}

impl Global for Installed {}

/// Called by every editor window for itself.
pub fn install(tabs: impl FileTabs + 'static, window: AnyWindowHandle, cx: &mut App) {
    let installed = cx.try_global::<Installed>();
    let mut windows = installed.map_or_else(Vec::new, |installed| installed.windows.clone());
    let open = cx.windows();
    windows.retain(|other| open.contains(other) && *other != window);
    windows.push(window);
    let tabs = Rc::new(tabs);
    cx.set_global(Installed { tabs, windows });
}

/// Why `path`, a file or a folder, must keep its name for now: an editor
/// has it open, or a file in it.
pub fn rename_refused(path: &Path, cx: &App) -> Option<String> {
    let installed = cx.try_global::<Installed>()?;
    installed.tabs.rename_refused(path, cx)
}

/// Show `reason` for a rename or move that did not happen: in the editor window
/// in use, or in all of them while a window of another kind or program is.
pub fn say_refused(reason: String, cx: &mut App) {
    // Often called inside an update of that window.
    cx.defer(move |cx| {
        let open = cx.windows();
        let mut windows = cx
            .try_global::<Installed>()
            .map(|installed| installed.windows.clone())
            .unwrap_or_default();
        windows.retain(|window| open.contains(window));
        let in_use = cx.active_window().filter(|it| windows.contains(it));
        if let Some(window) = in_use {
            windows = vec![window];
        }
        if windows.is_empty() {
            tracing::warn!("no window can show a refused rename: {reason}");
        }
        for window in windows {
            // Nobody may be looking: then it stays until it is dismissed.
            let message = Notification::warning(reason.clone()).autohide(in_use.is_some());
            let shown = window.update(cx, |_, window, cx| {
                if window.root::<ui::Root>().flatten().is_some() {
                    window.push_notification(message, cx);
                }
            });
            if let Err(error) = shown {
                tracing::warn!("a refused rename could not be shown: {error}");
            }
        }
    });
}

/// `from`, a file or a folder, is now `to` on disk.
pub fn renamed(from: &Path, to: &Path, cx: &mut App) {
    if let Some(tabs) = cx.try_global::<Installed>().map(|it| it.tabs.clone()) {
        tabs.renamed(from, to, cx);
    }
}
