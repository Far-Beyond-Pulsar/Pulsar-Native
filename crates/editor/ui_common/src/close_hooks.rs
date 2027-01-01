//! Work to do before a window is closed from its own title bar.
//!
//! The title bar's close button removes the window outright
//! (`Window::remove_window`), which does not go through
//! `Window::on_window_should_close`: that callback only runs for close requests
//! the platform makes. A window that must save state while everything it owns is
//! still alive (the editor window flushing its layout, pop-outs included)
//! registers a hook here, and every title-bar close button runs the hooks first.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Global, SharedString, Task, Window, WindowId};

type Hook = Rc<dyn Fn(&mut Window, &mut App)>;
type Guard = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

#[derive(Default)]
struct CloseHooks(HashMap<WindowId, Vec<Hook>>);

impl Global for CloseHooks {}

#[derive(Default)]
struct CloseGuards(HashMap<WindowId, Vec<Guard>>);

impl Global for CloseGuards {}

type Unsaved = Rc<dyn Fn(&App) -> Option<SharedString>>;

/// Writes what a window would lose, and says how it went.
pub type SaveWindow = Rc<dyn Fn(&mut Window, &mut App) -> Task<Result<(), String>>>;

#[derive(Default)]
struct UnsavedWindows(HashMap<WindowId, (Unsaved, Option<(AnyWindowHandle, SaveWindow)>)>);

impl Global for UnsavedWindows {}

/// Tell the editor what `window` would lose if it quit now: `unsaved` names
/// it, or returns `None` when there is nothing to lose (or the window is
/// gone). A window asks for its own close itself; this is for quitting.
pub fn report_unsaved(
    window: &Window,
    unsaved: impl Fn(&App) -> Option<SharedString> + 'static,
    cx: &mut App,
) {
    let id = window.window_handle().window_id();
    cx.default_global::<UnsavedWindows>()
        .0
        .insert(id, (Rc::new(unsaved), None));
}

/// [`report_unsaved`], for a window that can save: quitting then offers to.
pub fn report_savable(
    window: &Window,
    unsaved: impl Fn(&App) -> Option<SharedString> + 'static,
    save: impl Fn(&mut Window, &mut App) -> Task<Result<(), String>> + 'static,
    cx: &mut App,
) {
    let handle = window.window_handle();
    cx.default_global::<UnsavedWindows>().0.insert(
        handle.window_id(),
        (Rc::new(unsaved), Some((handle, Rc::new(save)))),
    );
}

/// What the windows that [`report_unsaved`] would lose.
pub fn unsaved_windows(cx: &App) -> Vec<SharedString> {
    unsaved_windows_to_save(cx)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// [`unsaved_windows`], each with its window and save where it has one.
pub fn unsaved_windows_to_save(
    cx: &App,
) -> Vec<(SharedString, Option<(AnyWindowHandle, SaveWindow)>)> {
    let mut windows: Vec<_> = cx
        .try_global::<UnsavedWindows>()
        .map(|windows| {
            windows
                .0
                .values()
                .filter_map(|(unsaved, save)| Some((unsaved(cx)?, save.clone())))
                .collect()
        })
        .unwrap_or_default();
    windows.sort_by(|a, b| a.0.cmp(&b.0));
    windows
}

/// Let `guard` refuse to close `window` from its title bar, by returning
/// `false`. A guard that asks first closes with [`close_window_now`] once the
/// answer is yes.
pub fn on_close_guard(
    window: &Window,
    guard: impl Fn(&mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    if !cx.has_global::<CloseGuards>() {
        cx.set_global(CloseGuards::default());
    }
    cx.global_mut::<CloseGuards>()
        .0
        .entry(window.window_handle().window_id())
        .or_default()
        .push(Rc::new(guard));
}

/// Run `hook` when `window` is closed from its title bar, before it goes away.
pub fn on_before_close(
    window: &Window,
    hook: impl Fn(&mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    if !cx.has_global::<CloseHooks>() {
        cx.set_global(CloseHooks::default());
    }
    cx.global_mut::<CloseHooks>()
        .0
        .entry(window.window_handle().window_id())
        .or_default()
        .push(Rc::new(hook));
}

/// Close `window` from its title bar, unless one of its guards refuses.
pub fn close_window(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let guards = cx
        .try_global::<CloseGuards>()
        .and_then(|guards| guards.0.get(&id).cloned())
        .unwrap_or_default();
    if guards.iter().any(|guard| !guard(window, cx)) {
        return;
    }
    close_window_now(window, cx);
}

#[derive(Default)]
struct QuitWaits;

impl Global for QuitWaits {}

/// How long quitting waits for files still being written. A large copy takes a
/// while; one that takes longer is stuck, on a drive that went away, say.
const QUIT_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Have quitting wait for the saves still being written
/// (`editor_task_queue::writes`). The editor calls it at start. A plugin that
/// saves calls it too: built as a library of its own it has its own writer,
/// which the editor's wait does not know.
pub fn wait_for_writes_on_quit(cx: &mut App) {
    if cx.has_global::<QuitWaits>() {
        return;
    }
    cx.set_global(QuitWaits);
    cx.on_app_quit(|_| {
        // Waited here, not in the future: quitting gives that 100 ms.
        if !editor_task_queue::writes::wait_timeout(QUIT_WRITE_LIMIT) {
            tracing::error!(
                "Quitting after {} s with a file still being written; it may be incomplete",
                QUIT_WRITE_LIMIT.as_secs()
            );
        }
        async {}
    })
    .detach();
}

type Discard = Rc<dyn Fn(&mut App) -> bool>;

#[derive(Default)]
struct DiscardHooks(Vec<(WindowId, Discard)>);

impl Global for DiscardHooks {}

/// Run `hook` when the person throws away the unsaved changes of `window` (it
/// closes, or the editor quits). A hook returns `false` once what it belongs to
/// is gone, and is dropped.
pub fn on_discard(window: &Window, hook: impl Fn(&mut App) -> bool + 'static, cx: &mut App) {
    cx.default_global::<DiscardHooks>()
        .0
        .push((window.window_handle().window_id(), Rc::new(hook)));
}

/// Tell the hooks of `window`, or of every window, that its changes go.
pub fn discarding(window: Option<WindowId>, cx: &mut App) {
    let hooks = std::mem::take(&mut cx.default_global::<DiscardHooks>().0);
    let kept: Vec<_> = hooks
        .into_iter()
        .filter(|(of, hook)| window.is_some_and(|window| window != *of) || hook(cx))
        .collect();
    cx.default_global::<DiscardHooks>().0.extend(kept);
}

/// Run `window`'s hooks and remove it, asking no guard.
pub fn close_window_now(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let hooks = cx
        .try_global::<CloseHooks>()
        .and_then(|hooks| hooks.0.get(&id).cloned())
        .unwrap_or_default();
    for hook in hooks {
        hook(window, cx);
    }
    if cx.has_global::<CloseHooks>() {
        cx.global_mut::<CloseHooks>().0.remove(&id);
    }
    if cx.has_global::<CloseGuards>() {
        cx.global_mut::<CloseGuards>().0.remove(&id);
    }
    if cx.has_global::<UnsavedWindows>() {
        cx.global_mut::<UnsavedWindows>().0.remove(&id);
    }
    window.remove_window();
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{Empty, TestAppContext};

    use super::*;

    #[gpui::test]
    fn quitting_waits_for_the_saves_being_written(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let written = Arc::new(AtomicBool::new(false));
        let done = written.clone();
        cx.update(wait_for_writes_on_quit);
        drop(editor_task_queue::writes::write("A slow save", move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            done.store(true, Ordering::SeqCst);
        }));
        cx.update(|cx| cx.shutdown());
        assert!(written.load(Ordering::SeqCst));
    }

    #[gpui::test]
    fn quitting_hears_of_every_window_with_something_to_lose(cx: &mut TestAppContext) {
        let dirty = Rc::new(Cell::new(true));
        let window = cx.add_window(|_, _| Empty);
        let asked = dirty.clone();
        window
            .update(cx, |_, window, cx| {
                report_unsaved(
                    window,
                    move |_| asked.get().then(|| "Project Settings".into()),
                    cx,
                )
            })
            .unwrap();

        assert_eq!(
            cx.update(|cx| unsaved_windows(cx)),
            vec![SharedString::from("Project Settings")]
        );
        dirty.set(false);
        assert!(cx.update(|cx| unsaved_windows(cx)).is_empty());
    }
}
