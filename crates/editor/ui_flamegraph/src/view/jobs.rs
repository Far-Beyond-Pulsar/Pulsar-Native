//! One panel's background query: at most one runs at a time per panel, a new
//! request cancels the old one, and the last result stays shown until the new
//! one arrives.

use std::io;
use std::sync::Arc;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{Context, Task};
use profiling_store::Progress;
use ui_common::in_task::InTask as _;

pub struct Job<K, T> {
    /// What was last asked for.
    asked: Option<K>,
    /// The last result and what it answers.
    pub done: Option<(K, Arc<T>)>,
    pub error: Option<String>,
    progress: Arc<Progress>,
    running: bool,
    task: Option<Task<()>>,
}

impl<K, T> Default for Job<K, T> {
    fn default() -> Self {
        Self {
            asked: None,
            done: None,
            error: None,
            progress: Arc::default(),
            running: false,
            task: None,
        }
    }
}

impl<K, T> Job<K, T> {
    pub fn running(&self) -> bool {
        self.running
    }

    /// How far the running query is (0 to 1), where it can tell.
    pub fn fraction(&self) -> f32 {
        self.progress.fraction()
    }

    pub fn value(&self) -> Option<&Arc<T>> {
        self.done.as_ref().map(|d| &d.1)
    }
}

impl<K, T> Drop for Job<K, T> {
    fn drop(&mut self) {
        // The pooled work cannot be dropped; this makes it stop early.
        self.progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl<K: PartialEq + Clone + 'static, T: Send + Sync + 'static> Job<K, T> {
    /// Whether the shown result answers `key`.
    pub fn is_current(&self, key: &K) -> bool {
        self.done.as_ref().is_some_and(|d| d.0 == *key)
    }

    /// Run `work` for `key` unless it already ran or is running. `field`
    /// finds this job again in the view the result comes back to.
    /// `work` returns `None` when it was cancelled.
    pub fn ensure<V: 'static>(
        &mut self,
        key: K,
        title: &str,
        cx: &mut Context<V>,
        work: impl FnOnce(&Progress) -> io::Result<Option<T>> + Send + 'static,
        field: fn(&mut V) -> &mut Job<K, T>,
    ) {
        if self.asked.as_ref() == Some(&key) {
            return;
        }
        self.progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.progress = Arc::default();
        self.asked = Some(key.clone());
        self.running = true;
        self.error = None;
        let progress = Arc::clone(&self.progress);
        let description = TaskDescription::new(title, "profiler", TaskDuration::Short);
        // Replacing the task drops the old one, so a stale result is never
        // applied.
        self.task = Some(cx.try_in_task(
            description,
            move |_| work(&progress).map_err(|e| e.to_string()),
            move |view: &mut V, result, cx| {
                let job = field(view);
                job.running = false;
                match result.unwrap_or_else(|failed| Err(failed.to_string())) {
                    Ok(Some(value)) => job.done = Some((key, Arc::new(value))),
                    Ok(None) => job.asked = None,
                    Err(e) => {
                        tracing::warn!("profiler query failed: {e}");
                        job.error = Some(e);
                    }
                }
                cx.notify();
            },
        ));
    }

    /// Forget the result and stop what runs.
    pub fn reset(&mut self) {
        self.progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.progress = Arc::default();
        self.asked = None;
        self.done = None;
        self.running = false;
        self.task = None;
        self.error = None;
    }
}
