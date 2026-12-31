use smol::{Executor, Task};
use std::future::Future;
use std::sync::Arc;

pub struct TaskPool {
    executor: Arc<Executor<'static>>,
    threads: Vec<std::thread::JoinHandle<()>>,
    /// Closing this ends every worker's `run`.
    stop: smol::channel::Sender<()>,
}

impl TaskPool {
    pub fn new(thread_count: usize) -> Self {
        let executor = Arc::new(Executor::new());
        // Workers park instead of spinning, and the first park initialises
        // smol's global reactor. Do that here so it is not a lazy allocation
        // in the middle of the game loop.
        smol::block_on(smol::Timer::after(std::time::Duration::from_millis(1)));
        let (stop_tx, stop_rx) = smol::channel::bounded::<()>(1);
        // Thread creation does not mean the executor is initialized. Wait for
        // each worker to start so lazy thread-local/queue allocations cannot
        // appear later in the game loop's steady-state memory measurements.
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);

        let threads = (0..thread_count.max(1))
            .map(|i| {
                let ex = executor.clone();
                let stop = stop_rx.clone();
                let ready = ready_tx.clone();
                editor_task_queue::spawn_thread(
                    editor_task_queue::ThreadSpec::new(
                        format!("pulsar-task-{i}"),
                        editor_task_queue::ThreadRole::Compute,
                    )
                    .pool("pulsar-task")
                    .owner("pulsar_core"),
                    move || {
                        // Parks the thread while there is no work (a spinning
                        // worker burns a whole core per thread, per process);
                        // returns once the pool is dropped.
                        smol::block_on(ex.run(async move {
                            let mut closed = Box::pin(stop.recv());
                            // One poll registers the listener, so the worker
                            // has done its lazy allocation before the
                            // constructor is released.
                            let _ = smol::future::poll_once(&mut closed).await;
                            ready
                                .send(())
                                .expect("task pool constructor must wait for workers");
                            drop(ready);
                            let _ = closed.await;
                        }));
                    },
                )
                .expect("failed to spawn task pool thread")
            })
            .collect();

        drop(ready_tx);
        for _ in 0..thread_count.max(1) {
            ready_rx
                .recv()
                .expect("task pool worker failed during initialization");
        }

        // Let the workers reach their first park (a one-off sleeper
        // registration) before returning, again so it is not a lazy
        // allocation inside the game loop.
        std::thread::sleep(std::time::Duration::from_millis(3));

        Self {
            executor,
            threads,
            stop: stop_tx,
        }
    }

    pub fn spawn<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> Task<T> {
        self.executor.spawn(future)
    }

    pub fn fire<T: Send + 'static>(&self, future: impl Future<Output = T> + Send + 'static) {
        self.executor.spawn(future).detach();
    }
}

/// Joins the workers, so that no task of the pool runs once it is gone. Tasks
/// still waiting are cancelled: their futures are dropped with the executor.
impl Drop for TaskPool {
    fn drop(&mut self) {
        self.stop.close();
        let current = std::thread::current().id();
        for thread in self.threads.drain(..) {
            // A task may hold the pool's last owner; its own thread cannot
            // wait for itself.
            if thread.thread().id() != current && thread.join().is_err() {
                tracing::error!("a task pool worker ended with a panic");
            }
        }
    }
}
