//! Reading and writing an editor's document off the UI thread.
//!
//! Every editor that holds a file keeps two rules, which these two functions
//! are built for:
//!
//! * While [`read`] runs, the document is not shown for editing and cannot be
//!   saved: there is nothing yet to edit, and what it holds is not the file.
//! * A [`write`] marks nothing as saved until the file has it. Edits made while
//!   it was being written leave the document unsaved.

use std::path::{Path, PathBuf};

use gpui::{Context, Task, Window};

/// Run `read` on the file at `path` off the UI thread, after the writes of it
/// asked for before, then hand what it returned to `apply`. Keep the returned
/// task: dropping it, as replacing it with a newer read does, skips `apply`, so
/// an older read never lands on a newer one.
pub fn read<V: 'static, R: Send + 'static>(
    cx: &mut Context<V>,
    path: &Path,
    read: impl FnOnce(&Path) -> R + Send + 'static,
    apply: impl FnOnce(&mut V, R, &mut Context<V>) + 'static,
) -> Task<()> {
    let path = path.to_path_buf();
    let read = cx.background_executor().spawn(async move {
        editor_task_queue::writes::wait_for(&path);
        read(&path)
    });
    cx.spawn(async move |view, cx| {
        let read = read.await;
        let _ = view.update(cx, |view, cx| apply(view, read, cx));
    })
}

/// Run `work`, which writes the file at `path`, after the writes asked for
/// before, then tell the view how it went. The view is held until then, so
/// closing it loses neither the write nor its outcome, and quitting waits for
/// the write.
pub fn write<V: 'static>(
    cx: &mut Context<V>,
    path: PathBuf,
    work: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    done: impl FnOnce(&mut V, Result<(), String>, &mut Context<V>) + 'static,
) {
    crate::close_hooks::wait_for_writes_on_quit(cx);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let title = format!("Save {name}");
    let target = path.clone();
    let written = editor_task_queue::writes::write_to(vec![path], title, move || {
        // Also logged: while the editor quits no view hears of it.
        work(&target).inspect_err(|error| tracing::error!("{}: {error}", target.display()))
    });
    let view = cx.entity();
    cx.spawn(async move |_, cx| {
        let written = written
            .await
            .unwrap_or_else(|_| Err("the save did not finish".to_owned()));
        view.update(cx, |view, cx| done(view, written, cx));
    })
    .detach();
}

/// [`read`], for a view that needs its window to take what was read.
pub fn read_in<V: 'static, R: Send + 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    path: &Path,
    read: impl FnOnce(&Path) -> R + Send + 'static,
    apply: impl FnOnce(&mut V, R, &mut Window, &mut Context<V>) + 'static,
) -> Task<()> {
    let path = path.to_path_buf();
    let read = cx.background_executor().spawn(async move {
        editor_task_queue::writes::wait_for(&path);
        read(&path)
    });
    cx.spawn_in(window, async move |view, cx| {
        let read = read.await;
        let _ = view.update_in(cx, |view, window, cx| apply(view, read, window, cx));
    })
}

/// [`write`], for a view that needs its window to report how it went.
pub fn write_in<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    path: PathBuf,
    work: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    done: impl FnOnce(&mut V, Result<(), String>, &mut Window, &mut Context<V>) + 'static,
) {
    let handle = window.window_handle();
    write(cx, path, work, move |_, written, cx| {
        let view = cx.entity();
        // After this update of the view: the window updates it again.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |view, cx| done(view, written, window, cx));
            });
        });
    });
}

/// Block until every write asked for is done: for tests, which then let the
/// views hear of it.
pub fn wait_for_writes() {
    editor_task_queue::writes::wait();
}

/// What an editor shows in place of its document while [`read`] runs: nothing
/// in it can be edited before the file is there.
pub fn loading_view(cx: &gpui::App) -> gpui::AnyElement {
    use gpui::{IntoElement as _, ParentElement as _, Styled as _};
    use ui::ActiveTheme as _;

    gpui::div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(cx.theme().background)
        .text_color(cx.theme().muted_foreground)
        .child("Loading…")
        .into_any_element()
}
