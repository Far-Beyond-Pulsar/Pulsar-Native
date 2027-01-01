//! "Do this once the changes stop": a search after typing pauses, a save after
//! a drag ends.
//!
//! ```ignore
//! // Each call replaces the pending task, and dropping it cancels its run.
//! self.search = Some(ui_common::after_pause(TYPING_PAUSE, cx, |this, cx| this.search_now(cx)));
//! ```

use std::time::Duration;

use gpui::{Context, Task};

/// How long after the last key a search over a long list runs.
pub const TYPING_PAUSE: Duration = Duration::from_millis(100);

/// Runs `run` on this view after `delay`, unless the returned task is dropped
/// first. Keep it, and replace it on the next change.
#[must_use = "dropping the task cancels the run"]
pub fn after_pause<T: 'static>(
    delay: Duration,
    cx: &mut Context<T>,
    run: impl FnOnce(&mut T, &mut Context<T>) + 'static,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        let _ = this.update(cx, run);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    struct View {
        runs: Vec<u32>,
        pending: Option<Task<()>>,
    }

    #[gpui::test]
    fn only_the_last_of_a_burst_runs(cx: &mut TestAppContext) {
        let view = cx.new(|_| View {
            runs: Vec::new(),
            pending: None,
        });
        for key in 1..=3 {
            view.update(cx, |view, cx| {
                view.pending = Some(after_pause(TYPING_PAUSE, cx, move |view, _| {
                    view.runs.push(key);
                }));
            });
            cx.executor().advance_clock(TYPING_PAUSE / 2);
        }
        assert!(view.read_with(cx, |view, _| view.runs.is_empty()));
        cx.executor().advance_clock(TYPING_PAUSE);
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.runs.clone()), [3]);
    }
}
