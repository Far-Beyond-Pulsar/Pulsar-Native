//! The web `TaskPool`: a browser gives no threads, so the event loop runs the
//! futures (`wasm_bindgen_futures`). Same API as `task.rs`.

use async_task::Task;
use std::future::Future;

pub struct TaskPool;

impl TaskPool {
    /// `_thread_count` is ignored: there is one thread.
    pub fn new(_thread_count: usize) -> Self {
        Self
    }

    pub fn spawn<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> Task<T> {
        let (runnable, task) = async_task::spawn(future, |runnable: async_task::Runnable| {
            wasm_bindgen_futures::spawn_local(async move {
                runnable.run();
            });
        });
        runnable.schedule();
        task
    }

    pub fn fire<T: Send + 'static>(&self, future: impl Future<Output = T> + Send + 'static) {
        self.spawn(future).detach();
    }
}
