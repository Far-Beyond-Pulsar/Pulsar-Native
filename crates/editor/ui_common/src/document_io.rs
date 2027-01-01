//! Reading and writing an editor's document off the UI thread.
//!
//! Every editor that holds a file keeps two rules, which these two functions
//! are built for:
//!
//! * While [`read`] runs, the document is not shown for editing and cannot be
//!   saved: there is nothing yet to edit, and what it holds is not the file.
//! * A [`write`] marks nothing as saved until the file has it. Edits made while
//!   it was being written leave the document unsaved.

use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use gpui::{App, Context, Task, WeakEntity, Window};
use smol::channel::bounded;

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

/// [`write`], for a caller that waits to hear how it went: a panel's
/// `save_tab`. `done` has run when the task ends. Dropping the task does not
/// stop the write.
pub fn write_then<V: 'static>(
    cx: &mut Context<V>,
    path: PathBuf,
    work: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    done: impl FnOnce(&mut V, &Result<(), String>, &mut Context<V>) + 'static,
) -> Task<Result<(), String>> {
    let (answer, answered) = bounded(1);
    write(cx, path, work, move |view, written, cx| {
        done(view, &written, cx);
        let _ = answer.try_send(written);
    });
    cx.foreground_executor().spawn(async move {
        answered
            .recv()
            .await
            .unwrap_or_else(|_| Err("the save did not finish".to_owned()))
    })
}

/// A `save_tab` for a view whose save is one of its own methods: `save` runs
/// as soon as the caller's update of the view is over, since a view cannot be
/// given its own context from inside one.
pub fn save_later<V: 'static>(
    view: WeakEntity<V>,
    cx: &mut App,
    save: impl FnOnce(&mut V, &mut Context<V>) -> Task<Result<(), String>> + 'static,
) -> Task<Result<(), String>> {
    cx.spawn(async move |cx| {
        let save = view.update(cx, save).map_err(|error| error.to_string())?;
        save.await
    })
}

/// What a file held when a view last read or wrote it, for an editor that does
/// not follow its file: a save asked for on the person's behalf, as quitting
/// does, must not silently replace what someone else wrote since.
///
/// Clones share what they know, so the write job can [`check`](Self::check) and
/// [`note`](Self::note) off the UI thread.
#[derive(Clone, Debug, Default)]
pub struct Seen(Arc<Mutex<Option<u64>>>);

impl Seen {
    fn hash(bytes: &[u8]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        hasher.finish()
    }

    /// The file holds `bytes`: they were read from it or written to it.
    pub fn note(&self, bytes: &[u8]) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Self::hash(bytes));
    }

    /// Read the file at `path` and remember what it holds, if it can be read.
    /// Blocks.
    pub fn note_file(&self, path: &Path) {
        if let Ok(bytes) = engine_fs::virtual_fs::read_file(path) {
            self.note(&bytes);
        }
    }

    /// Fails when the file at `path` holds neither what was last noted nor
    /// `writing`. A file that is not there passes: the save makes it again.
    /// Blocks.
    pub fn check(&self, path: &Path, writing: &[u8]) -> Result<(), String> {
        match engine_fs::virtual_fs::read_file(path) {
            Ok(current) => {
                let seen = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
                if current == writing || seen == Some(Self::hash(&current)) {
                    Ok(())
                } else {
                    Err(changed_on_disk())
                }
            }
            Err(_) if !engine_fs::virtual_fs::exists(path).unwrap_or(true) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Why a save refused to replace a file someone else wrote.
pub fn changed_on_disk() -> String {
    rust_i18n::t!("DocumentIo.ChangedOnDisk").into_owned()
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

#[cfg(test)]
mod tests {
    use super::Seen;

    #[test]
    fn a_file_changed_since_it_was_seen_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("asset.json");
        let seen = Seen::default();
        // Not there yet: the save makes it.
        assert!(seen.check(&file, b"mine").is_ok());
        std::fs::write(&file, b"read").unwrap();
        // There, and never seen: someone else made it.
        assert!(seen.check(&file, b"mine").is_err());
        seen.note_file(&file);
        assert!(seen.check(&file, b"mine").is_ok());
        std::fs::write(&file, b"theirs").unwrap();
        assert!(seen.check(&file, b"mine").is_err());
        assert!(seen.check(&file, b"theirs").is_ok());
    }
}
