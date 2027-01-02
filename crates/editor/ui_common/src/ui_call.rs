//! Run a closure on the UI thread from any other thread, and wait for its result.
//!
//! The reverse of [`crate::in_task`]: that moves work off the UI thread and brings
//! the result back; this lets work that is already off it (an MCP request on a
//! server worker) do the one thing that must happen on the UI thread (start a
//! build with its window and notifications, move a viewport camera) and read
//! what it returned.
//!
//! The editor shell calls [`install`] once at startup. From then on [`call`]
//! queues the closure for the UI thread's executor and blocks the calling
//! thread, never the UI thread: calling it *from* the UI thread is refused (it
//! would wait for itself).
//!
//! A caller that gives up takes its closure back, so a request that failed for
//! want of time does nothing later and can be made again. A closure that has
//! begun cannot be taken back; the error then says so.
//!
//! An editor plugin cannot use [`call`]: a plugin library has its own copy of
//! this crate, and the shell installs the bridge in the editor's copy only. Its
//! tools reach the editor it opened over a channel of its own, and send jobs
//! made by [`request`], so that they give up by the same rule.

use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{App, AsyncApp};
use parking_lot::Mutex;

/// What a queue holds. `C` is what the receiving side hands the work: the app
/// for [`call`].
pub type Job<C = App> = Box<dyn FnOnce(&mut C) + Send>;

fn queue() -> &'static OnceLock<smol::channel::Sender<Job>> {
    static QUEUE: OnceLock<smol::channel::Sender<Job>> = OnceLock::new();
    &QUEUE
}

/// Start the bridge: a persistent editor task on the UI thread's executor takes
/// queued closures and runs each with the app. Calling it twice does nothing.
pub fn install(cx: &mut App) {
    let (send, receive) = smol::channel::unbounded::<Job>();
    if queue().set(send).is_err() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _task = editor_task_queue::global().persistent_task(
            editor_task_queue::TaskDescription::new(
                "UI thread bridge for tool calls",
                "ui",
                editor_task_queue::TaskDuration::Long,
            ),
            None,
        );
        while let Ok(job) = receive.recv().await {
            cx.update(|app| job(app));
        }
    })
    .detach();
}

/// The caller's side of a queued [`Job`].
///
/// `work` is the one copy of the closure. The UI thread takes it to run it, the
/// caller takes it to give up, and whoever finds it there has won. Dropping the
/// request without [`Self::wait`] leaves the work to run.
pub struct Request<W, R> {
    work: Arc<Mutex<Option<W>>>,
    answer: mpsc::Receiver<R>,
}

/// Split `work` into the job for the queue and the request its caller waits on.
pub fn request<C, W, R>(work: W) -> (Job<C>, Request<W, R>)
where
    W: FnOnce(&mut C) -> R + Send + 'static,
    R: Send + 'static,
{
    let (reply, answer) = mpsc::sync_channel(1);
    let work = Arc::new(Mutex::new(Some(work)));
    let queued = work.clone();
    let job = Box::new(move |cx: &mut C| {
        // Its own statement: the lock must not be held while the work runs.
        let taken = queued.lock().take();
        if let Some(work) = taken {
            let _ = reply.send(work(cx));
        }
    });
    (job, Request { work, answer })
}

impl<W, R> Request<W, R> {
    /// The job's answer, if it comes within `timeout`. Otherwise the work is
    /// taken back so that it never runs, and the error says whether it was.
    pub fn wait(self, timeout: Duration) -> Result<R, String> {
        let gave_up = match self.answer.recv_timeout(timeout) {
            Ok(answer) => return Ok(answer),
            Err(reason) => reason,
        };
        // Its own statement: what the closure holds is dropped after the lock.
        let withdrawn = self.work.lock().take();
        if withdrawn.is_some() {
            return Err(match gave_up {
                mpsc::RecvTimeoutError::Timeout => format!(
                    "the UI thread did not begin the request within {timeout:?}; it was \
                     withdrawn and will not run"
                ),
                mpsc::RecvTimeoutError::Disconnected => {
                    "the editor's UI bridge stopped before the request began; it did not run".into()
                }
            });
        }
        // It began, and may have ended since the time ran out.
        self.answer.try_recv().map_err(|reason| match reason {
            mpsc::TryRecvError::Empty => format!(
                "the UI thread began the request but did not finish it within {timeout:?}; it \
                 may still finish, so check before asking again"
            ),
            mpsc::TryRecvError::Disconnected => {
                "the request began on the UI thread but failed there (it panicked); part of it \
                 may have been done"
                    .into()
            }
        })
    }
}

/// Run `work` on the UI thread and return what it returned. `Err` when the
/// bridge is not installed, the caller is the UI thread, or there was no answer
/// within `timeout`. If the UI thread had not begun `work` by then, it never
/// runs; if it had, it may still finish, and the error says that.
pub fn call<R: Send + 'static>(
    timeout: Duration,
    work: impl FnOnce(&mut App) -> R + Send + 'static,
) -> Result<R, String> {
    if editor_task_queue::on_ui_thread() {
        return Err("ui_call::call was made on the UI thread; do the work directly".into());
    }
    let Some(sender) = queue().get() else {
        return Err("the editor's UI bridge is not running (no editor window yet)".into());
    };
    let (job, request) = request(work);
    sender
        .send_blocking(job)
        .map_err(|_| "the editor's UI bridge has stopped".to_owned())?;
    request.wait(timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the jobs of a test write to, in place of the app.
    type Log = Vec<u32>;

    const LONG: Duration = Duration::from_secs(60);

    fn add(number: u32) -> impl FnOnce(&mut Log) -> u32 + Send + 'static {
        move |log| {
            log.push(number);
            number
        }
    }

    #[test]
    fn a_job_that_ran_answers() {
        let (job, request) = request(add(1));
        let mut log = Log::new();
        job(&mut log);
        assert_eq!(request.wait(LONG), Ok(1));
        assert_eq!(log, [1]);
    }

    #[test]
    fn a_job_whose_caller_gave_up_is_dropped() {
        let held = Arc::new(());
        let in_work = held.clone();
        let (job, request) = request(move |log: &mut Log| {
            let _in_work = in_work;
            log.push(1);
        });
        let error = request.wait(Duration::ZERO).unwrap_err();
        assert!(error.contains("will not run"), "{error}");
        // The caller dropped the closure, not the UI thread.
        assert_eq!(Arc::strong_count(&held), 1);

        let mut log = Log::new();
        job(&mut log);
        assert!(log.is_empty());
    }

    #[test]
    fn a_job_that_began_in_time_finishes_late() {
        let (began, has_begun) = mpsc::channel();
        let (finish, may_finish) = mpsc::channel::<()>();
        let (job, request) = request(move |log: &mut Log| {
            began.send(()).unwrap();
            may_finish.recv().unwrap();
            log.push(1);
        });
        let ui = std::thread::spawn(move || {
            let mut log = Log::new();
            job(&mut log);
            log
        });
        has_begun.recv().unwrap();
        let error = request.wait(Duration::ZERO).unwrap_err();
        assert!(error.contains("may still finish"), "{error}");
        finish.send(()).unwrap();
        assert_eq!(ui.join().unwrap(), [1]);
    }

    #[test]
    fn jobs_run_in_order_without_the_abandoned_ones() {
        let (jobs, requests): (Vec<Job<Log>>, Vec<_>) =
            (0..6).map(|number| request(add(number))).unzip();
        let mut kept = Vec::new();
        for (number, request) in requests.into_iter().enumerate() {
            if number % 3 == 0 {
                kept.push(request);
            } else {
                request.wait(Duration::ZERO).unwrap_err();
            }
        }
        let mut log = Log::new();
        for job in jobs {
            job(&mut log);
        }
        assert_eq!(log, [0, 3]);
        let answers: Vec<_> = kept.into_iter().map(|request| request.wait(LONG)).collect();
        assert_eq!(answers, [Ok(0), Ok(3)]);
    }

    #[test]
    fn a_job_that_panics_ends_the_wait() {
        let (job, request) = request(|_: &mut Log| panic!("a job that fails"));
        let run = std::panic::AssertUnwindSafe(|| job(&mut Log::new()));
        std::panic::catch_unwind(run).unwrap_err();
        let error = request.wait(LONG).unwrap_err();
        assert!(error.contains("panicked"), "{error}");
    }

    #[test]
    fn a_bridge_that_stopped_ends_the_wait() {
        let (job, request) = request::<Log, _, _>(add(1));
        drop(job);
        let error = request.wait(LONG).unwrap_err();
        assert!(error.contains("did not run"), "{error}");
    }

    /// Both sides reach for the work at once. Whoever wins, the answer is true.
    #[test]
    fn the_answer_says_whether_the_job_ran() {
        for _ in 0..500 {
            let (job, request) = request(add(1));
            let start = Arc::new(std::sync::Barrier::new(2));
            let ui_start = start.clone();
            let ui = std::thread::spawn(move || {
                let mut log = Log::new();
                ui_start.wait();
                job(&mut log);
                log
            });
            start.wait();
            let answer = request.wait(Duration::ZERO);
            let ran = !ui.join().unwrap().is_empty();
            let said_not_run = matches!(&answer, Err(error) if error.contains("will not run"));
            assert_eq!(ran, !said_not_run, "{answer:?}");
        }
    }
}
