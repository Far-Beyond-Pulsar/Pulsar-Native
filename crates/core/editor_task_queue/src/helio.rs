//! The task system as Helio's task host (`helio_tasks::TaskHost`).
//!
//! Helio and the plugins' feature and world crates cannot depend on this
//! crate, so they start their threads and jobs through `helio_tasks`. The
//! engine installs [`install`] at startup: from then on each such thread is
//! a persistent task here (listed with its role and owner, a heartbeat, a
//! log) and each job a blocking task on the dedicated pool.

use crate::threads::{ThreadRole, ThreadSpec};
use crate::{
    global, ServiceDescription, ServiceHandle, TaskContext, TaskDescription, TaskDuration,
};
use std::sync::Arc;

/// Runs Helio-layer threads and jobs as tasks of the global queue.
pub struct EditorTaskHost;

/// Makes the global queue Helio's task host. Call once at startup, before
/// any renderer or voxel world starts; later calls do nothing.
pub fn install() {
    let _ = helio_tasks::install(Arc::new(EditorTaskHost));
}

/// Helio's task host of a running game, which has no task queue to list in:
/// named std threads, as with no host, but a job's thread lets all others go
/// first. Its jobs are pipeline compiles and mesh loads, as many at once as
/// are asked for, which at the frame's own priority take the cores from the
/// tick and the render thread.
struct GameTaskHost;

/// Makes [`GameTaskHost`] Helio's task host. A process that has one already
/// (the editor's [`install`]) keeps it.
pub fn install_for_game() {
    let _ = helio_tasks::install(Arc::new(GameTaskHost));
}

impl helio_tasks::TaskHost for GameTaskHost {
    fn spawn_service(
        &self,
        spec: helio_tasks::ServiceSpec,
        work: helio_tasks::ServiceWork,
    ) -> std::io::Result<helio_tasks::Service> {
        helio_tasks::StdThreads.spawn_service(spec, work)
    }

    fn submit(&self, spec: helio_tasks::JobSpec, work: helio_tasks::JobWork) {
        helio_tasks::StdThreads.submit(
            spec,
            Box::new(move |ctx| {
                helio_tasks::let_others_go_first();
                work(ctx);
            }),
        );
    }
}

struct Hooks(TaskContext);

impl helio_tasks::ContextHooks for Hooks {
    fn heartbeat(&self) {
        self.0.heartbeat();
    }

    fn set_idle(&self, idle: bool) {
        self.0.set_idle(idle);
    }

    fn set_phase(&self, phase: &str) {
        self.0.set_phase(phase);
    }

    fn stop_requested(&self) -> bool {
        self.0.is_cancelled()
    }
}

fn context(ctx: &TaskContext) -> helio_tasks::TaskContext {
    helio_tasks::TaskContext::new(Arc::new(Hooks(ctx.clone())))
}

struct Join(ServiceHandle<()>);

impl helio_tasks::ServiceJoin for Join {
    fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    fn request_stop(&self) {
        self.0.request_stop();
    }

    fn join(self: Box<Self>) -> std::thread::Result<()> {
        self.0.join()
    }
}

fn role(role: helio_tasks::Role) -> ThreadRole {
    match role {
        helio_tasks::Role::Service => ThreadRole::Service,
        helio_tasks::Role::Compute => ThreadRole::Compute,
        helio_tasks::Role::Io => ThreadRole::Io,
    }
}

impl helio_tasks::TaskHost for EditorTaskHost {
    fn spawn_service(
        &self,
        spec: helio_tasks::ServiceSpec,
        work: helio_tasks::ServiceWork,
    ) -> std::io::Result<helio_tasks::Service> {
        let mut thread = ThreadSpec::new(spec.thread, role(spec.role)).owner(spec.owner);
        if let Some(pool) = spec.pool {
            thread = thread.pool(pool);
        }
        if let Some(bytes) = spec.stack_size {
            thread = thread.stack_size(bytes);
        }
        let mut description = ServiceDescription::new(
            spec.title,
            spec.category,
            String::new(),
            ThreadRole::Service,
        );
        description.thread = thread;
        description.heartbeat = spec.heartbeat;
        let handle = global().spawn_service(description, move |ctx| work(&context(ctx)))?;
        Ok(helio_tasks::Service::new(Box::new(Join(handle))))
    }

    fn parallelism(&self) -> usize {
        rayon::current_num_threads()
    }

    fn parallel(&self, lanes: usize, work: &(dyn Fn(usize) + Sync)) {
        // The engine's compute pool (`pools`), not threads of Helio's own.
        rayon::scope(|scope| {
            for lane in 1..lanes.max(1) {
                scope.spawn(move |_| work(lane));
            }
            work(0);
        });
    }

    fn compute(&self, job: Box<dyn FnOnce() + Send>) {
        // The compute pool, as `parallel`: a long worker each would hold the
        // queue's few, and a task each would list hundreds.
        crate::pools::spawn_compute(job);
    }

    fn submit(&self, spec: helio_tasks::JobSpec, work: helio_tasks::JobWork) {
        global().submit(
            TaskDescription::new(spec.title, spec.category, TaskDuration::Long),
            move |ctx| {
                work(&context(&ctx));
                Ok(())
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    /// A service that waits for work on purpose — like Helio's encoder-finish
    /// pool, which blocks in `ctx.wait(|| rx.recv())` between frames — must
    /// not be reported stalled while it is idle (Pulsar-Native#2309).
    #[test]
    fn an_idle_service_waiting_for_work_is_not_stalled() {
        let host = EditorTaskHost;
        let (jobs, inbox) = mpsc::channel::<u32>();
        let service = helio_tasks::TaskHost::spawn_service(
            &host,
            helio_tasks::ServiceSpec::new("Helio idle finisher", "helio-idle-finisher")
                .owner("tests")
                .role(helio_tasks::Role::Compute)
                .pool("helio-encoder-finish")
                .heartbeat(Duration::from_millis(300)),
            Box::new(move |ctx| while let Ok(_job) = ctx.wait(|| inbox.recv()) {}),
        )
        .unwrap();
        // Far longer than the heartbeat: the loop waits for work the whole time.
        std::thread::sleep(Duration::from_millis(1_000));
        let snapshot = global()
            .snapshots()
            .into_iter()
            .find(|task| task.title == "Helio idle finisher")
            .expect("the service is listed");
        assert!(snapshot.idle, "the loop waits for work on purpose");
        assert_eq!(
            snapshot.stall, None,
            "idle with no work reported stalled: {:?}",
            snapshot.stall
        );
        drop(jobs);
        service.join().unwrap();
    }

    /// A pool whose workers all wait for work inside `wait` — the shape
    /// Helio's encoder-finish pool keeps (Pulsar-Native#2309): every worker
    /// of the pool waits at the same time, so an idle pool is idle to the
    /// host and no worker is reported stalled. (A worker blocked anywhere
    /// else — a mutex a sibling holds, say — is outside any wait and would
    /// be reported stalled while the pool has no work.)
    #[test]
    fn a_pool_of_waiting_workers_is_not_stalled_while_idle() {
        let host = EditorTaskHost;
        // One queue every worker waits on: a condvar releases its mutex, so
        // all four wait at the same time, as the pool's workers do.
        let queue: Arc<(Mutex<Vec<Option<u32>>>, Condvar)> =
            Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let mut services = Vec::new();
        for i in 0..4 {
            let queue = Arc::clone(&queue);
            let service = helio_tasks::TaskHost::spawn_service(
                &host,
                helio_tasks::ServiceSpec::new(
                    format!("Helio pool waiter {i}"),
                    format!("helio-pool-waiter-{i}"),
                )
                .owner("tests")
                .role(helio_tasks::Role::Compute)
                .pool("helio-encoder-finish")
                .heartbeat(Duration::from_millis(300)),
                Box::new(move |ctx| loop {
                    let job = ctx.wait(|| {
                        let (lock, cond) = &*queue;
                        let mut items = lock.lock().unwrap();
                        while items.is_empty() {
                            items = cond.wait(items).unwrap();
                        }
                        items.remove(0)
                    });
                    // `None` is the pool being gone: every worker ends with it.
                    if job.is_none() {
                        break;
                    }
                }),
            )
            .unwrap();
            services.push(service);
        }
        // Far longer than the heartbeat: the pool has no work the whole time.
        std::thread::sleep(Duration::from_millis(1_000));
        let snapshots: Vec<_> = global()
            .snapshots()
            .into_iter()
            .filter(|task| task.title.starts_with("Helio pool waiter"))
            .collect();
        assert_eq!(snapshots.len(), 4, "every worker of the pool is listed");
        let stalled: Vec<_> = snapshots
            .iter()
            .filter(|task| task.stall.is_some())
            .map(|task| (task.title.clone(), task.stall.clone().unwrap().message))
            .collect();
        assert!(
            stalled.is_empty(),
            "idle pool workers reported stalled: {stalled:?}"
        );
        for task in &snapshots {
            assert!(task.idle, "{} waits for work on purpose", task.title);
        }
        // End the pool: every worker takes a `None` and ends.
        let (lock, cond) = &*queue;
        let mut items = lock.lock().unwrap();
        for _ in 0..4 {
            items.push(None);
        }
        drop(items);
        cond.notify_all();
        for service in services {
            service.join().unwrap();
        }
    }

    #[test]
    fn a_games_jobs_run() {
        let (done, finished) = mpsc::channel();
        helio_tasks::TaskHost::submit(
            &GameTaskHost,
            helio_tasks::JobSpec::new("Game test job"),
            Box::new(move |_| done.send(()).unwrap()),
        );
        finished.recv().unwrap();
    }

    #[test]
    fn helio_services_and_jobs_are_tasks() {
        let host = EditorTaskHost;
        let (jobs, inbox) = mpsc::channel::<u32>();
        let (outbox, results) = mpsc::channel();
        let service = helio_tasks::TaskHost::spawn_service(
            &host,
            helio_tasks::ServiceSpec::new("Helio test service", "helio-test-service")
                .owner("tests"),
            Box::new(move |ctx: &helio_tasks::TaskContext| {
                while let Ok(n) = ctx.wait(|| inbox.recv()) {
                    outbox.send(n + 1).unwrap();
                }
            }),
        )
        .unwrap();
        jobs.send(1).unwrap();
        assert_eq!(results.recv().unwrap(), 2);
        assert!(global()
            .snapshots()
            .iter()
            .any(|task| task.title == "Helio test service"));
        let (done, finished) = mpsc::channel();
        helio_tasks::TaskHost::submit(
            &host,
            helio_tasks::JobSpec::new("Helio test job"),
            Box::new(move |_| done.send(()).unwrap()),
        );
        finished.recv().unwrap();
        assert!(global()
            .snapshots()
            .iter()
            .any(|task| task.title == "Helio test job"));
        drop(jobs);
        service.join().unwrap();
    }
}
