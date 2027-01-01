//! The engine's rayon pools and its one tokio runtime.
//!
//! Library code that parallelises or spawns async work without naming a pool
//! (`par_iter`, `rayon::join`, `tokio::spawn`, `Handle::current()`) ends up on
//! these, so it is our threads doing the work, registered in the thread
//! registry with a role and a pool name, whatever the library meant to use.
//!
//! What this cannot capture: code that builds its **own** pool or runtime
//! (`ThreadPoolBuilder::new().build()`, `Runtime::new()`, `reqwest::blocking`).
//! Those threads are invisible here by construction. The raw-thread ratchet
//! (`tests/raw_threads.rs`) lists the sites in our own code that still do.
//!
//! Visibility differs by library:
//!
//! * tokio gives start, stop, park and unpark hooks, so each worker is
//!   registered and its running/parked state is exact. Per-task hooks need
//!   `--cfg tokio_unstable` and are not enabled (see `docs/public/docs/engine-dev/foundations/editor-tasks.md`).
//! * rayon gives start and exit only, so its workers are registered with
//!   [`ThreadState::Unknown`](crate::ThreadState).

#[cfg(not(target_arch = "wasm32"))]
use crate::threads::ThreadGuard;
use crate::threads::{self, ThreadRole, ThreadSpec};
use std::any::Any;
#[cfg(not(target_arch = "wasm32"))]
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe, Location};
use std::sync::OnceLock;

/// Pool name shown for rayon workers.
pub const RAYON_POOL: &str = "rayon";
/// Pool name shown for tokio workers.
pub const TOKIO_POOL: &str = "tokio";

/// Pool name shown for the workers of [`spawn_background`].
pub const BACKGROUND_POOL: &str = "rayon-background";

/// Make rayon's global pool ours. Call once at startup, before anything uses
/// rayon (the first `par_iter` would otherwise create the default pool, whose
/// threads we cannot see). `threads: None` keeps rayon's default width.
///
/// A job of `rayon::spawn` that panics is reported
/// ([`report_survived_panic`](crate::report_survived_panic)) and the process
/// goes on; rayon's own pool would abort it. What the job owned is dropped, so
/// a receiver of its result learns that none will come.
///
/// Fails if the global pool already exists.
pub fn install_rayon_global(threads: Option<usize>) -> Result<(), String> {
    let mut builder = rayon::ThreadPoolBuilder::new()
        .thread_name(|index| format!("rayon-{index}"))
        .panic_handler(|payload| job_panicked("A job of the compute pool", &*payload))
        .spawn_handler(|thread| start_worker(thread, RAYON_POOL, "rayon global pool"));
    if let Some(threads) = threads {
        builder = builder.num_threads(threads);
    }
    builder
        .build_global()
        .map_err(|error| format!("rayon's global pool was already created: {error}"))
}

/// Where a detached job was started, and by which task: a panic reported
/// later, on a pool's thread, still names both.
#[track_caller]
fn started_from() -> String {
    let from = Location::caller();
    match crate::current() {
        Some(task) => format!("{from} (task {})", task.id().0),
        None => from.to_string(),
    }
}

/// `rayon::spawn` on the compute pool, for a job no task waits on: a panic
/// in it is reported with where it was started and by which task.
#[track_caller]
pub fn spawn_compute(work: impl FnOnce() + Send + 'static) {
    let from = started_from();
    rayon::spawn(move || {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(work)) {
            job_panicked(&format!("The compute job of {from}"), &*payload);
        }
    });
}

/// Run long parallel work that no frame waits for (building a navmesh while
/// the game plays), on a pool of its own with half of the cores, whose threads
/// let all others go first. Every `par_iter` inside `work` runs there too.
///
/// A frame waits for each `par_iter` of its own, and rayon's workers finish
/// what they are at first: work of many milliseconds given to the global
/// pool holds up every frame until it is done.
///
/// A panic in `work` is reported, with where it was started and by which task,
/// and ends nothing
/// but `work`. It drops what it owned: whoever waits for a result has to take
/// a channel that closed for a job that failed.
#[track_caller]
pub fn spawn_background(work: impl FnOnce() + Send + 'static) {
    let from = started_from();
    background_pool().spawn(move || {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(work)) {
            job_panicked(&format!("The background job of {from}"), &*payload);
        }
    });
}

/// Run `work` on the pool of [`spawn_background`] and wait for it: for a
/// thread of its own that loads something while the game plays. The
/// `par_iter`s inside stay off the global pool, which the game's tick waits
/// on. A panic in `work` goes on in the caller.
pub fn in_background<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    background_pool().install(work)
}

fn background_pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        rayon::ThreadPoolBuilder::new()
            .num_threads((cores / 2).max(1))
            .thread_name(|index| format!("{BACKGROUND_POOL}-{index}"))
            .start_handler(|_| helio_tasks::let_others_go_first())
            .panic_handler(|payload| job_panicked("A background job", &*payload))
            .spawn_handler(|thread| start_worker(thread, BACKGROUND_POOL, "background work"))
            .build()
            .expect("the machine starts threads")
    })
}

fn job_panicked(job: &str, payload: &(dyn Any + Send)) {
    let message = crate::panic_message(payload);
    // A report names it in one line; the whole of it is in the log.
    let message = message.lines().next().unwrap_or_default();
    crate::report_survived_panic(&format!("{job} panicked and was given up: {message}"));
}

/// Start a rayon worker as a registered thread.
fn start_worker(
    thread: rayon::ThreadBuilder,
    pool: &'static str,
    owner: &'static str,
) -> std::io::Result<()> {
    let mut spawn = std::thread::Builder::new();
    if let Some(name) = thread.name() {
        spawn = spawn.name(name.to_owned());
    }
    if let Some(bytes) = thread.stack_size() {
        spawn = spawn.stack_size(bytes);
    }
    let name = thread.name().unwrap_or(pool).to_owned();
    spawn.spawn(move || {
        let _registered = threads::register_current_thread(
            ThreadSpec::new(name, ThreadRole::Compute)
                .pool(pool)
                .owner(owner),
        );
        // The registered state stays `Running`: rayon has no park hook,
        // so mark it unknown instead of claiming it is busy.
        if let Some(handle) = threads::current_thread() {
            handle.mark_unknown();
        }
        thread.run();
    })?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static TOKIO_GUARD: RefCell<Option<ThreadGuard>> = const { RefCell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
static TOKIO_HANDLE: OnceLock<tokio::runtime::Handle> = OnceLock::new();

#[cfg(not(target_arch = "wasm32"))]
/// Build the engine's tokio runtime with every worker registered. `on_start`
/// runs on each worker as it starts (profiler thread naming).
///
/// The first runtime built here becomes [`tokio_handle`]. Code that needs async
/// work and has no runtime of its own should use that handle instead of
/// building a runtime.
pub fn build_tokio_runtime(
    workers: usize,
    on_start: Option<fn()>,
) -> std::io::Result<tokio::runtime::Runtime> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("PulsarEngineRuntime")
        .on_thread_start(move || {
            let name = std::thread::current()
                .name()
                .unwrap_or("PulsarEngineRuntime")
                .to_owned();
            let guard = threads::register_current_thread(
                ThreadSpec::new(
                    format!("{name}-{:?}", std::thread::current().id()),
                    ThreadRole::Async,
                )
                .pool(TOKIO_POOL)
                .owner("engine tokio runtime"),
            );
            // Parked until the runtime hands this worker something.
            if let Some(handle) = threads::current_thread() {
                handle.mark_parked();
            }
            TOKIO_GUARD.with(|slot| *slot.borrow_mut() = Some(guard));
            if let Some(on_start) = on_start {
                on_start();
            }
        })
        .on_thread_stop(|| {
            TOKIO_GUARD.with(|slot| drop(slot.borrow_mut().take()));
        })
        .on_thread_park(|| {
            if let Some(handle) = threads::current_thread() {
                handle.mark_parked();
            }
        })
        .on_thread_unpark(|| {
            if let Some(handle) = threads::current_thread() {
                handle.mark_running();
            }
        })
        .enable_all()
        .build()?;
    let _ = TOKIO_HANDLE.set(runtime.handle().clone());
    Ok(runtime)
}

#[cfg(not(target_arch = "wasm32"))]
/// The engine's runtime, once [`build_tokio_runtime`] has run.
pub fn tokio_handle() -> Option<tokio::runtime::Handle> {
    TOKIO_HANDLE.get().cloned()
}

#[cfg(not(target_arch = "wasm32"))]
/// What the runtime says about itself.
#[derive(Clone, Copy, Debug)]
pub struct TokioMetrics {
    pub workers: usize,
    pub alive_tasks: usize,
    /// Tasks waiting in the runtime's injection queue.
    pub queue_depth: usize,
}

#[cfg(not(target_arch = "wasm32"))]
pub fn tokio_metrics() -> Option<TokioMetrics> {
    let metrics = TOKIO_HANDLE.get()?.metrics();
    Some(TokioMetrics {
        workers: metrics.num_workers(),
        alive_tasks: metrics.num_alive_tasks(),
        queue_depth: metrics.global_queue_depth(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rayon::prelude::*;

    #[test]
    fn parallel_work_in_background_stays_on_the_background_pool() {
        let threads: Vec<String> = in_background(|| {
            (0..64)
                .into_par_iter()
                .map(|_| std::thread::current().name().unwrap_or("").to_owned())
                .collect()
        });
        assert!(
            threads.iter().all(|name| name.starts_with(BACKGROUND_POOL)),
            "{threads:?}"
        );
    }
}
