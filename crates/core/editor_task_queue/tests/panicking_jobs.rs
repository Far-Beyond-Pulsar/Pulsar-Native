//! A job of a rayon pool that panics does not end the process.
//!
//! Each test runs itself again in a process of its own: without a panic
//! handler, rayon aborts it.

use std::sync::mpsc;
use std::time::Duration;

use editor_task_queue::{pools, TaskDescription, TaskDuration, SURVIVED_PANIC};

const CHILD: &str = "PULSAR_PANICKING_JOBS_TEST";
const WAIT: Duration = Duration::from_secs(20);

/// Run `work` in a copy of this test's process, which has to end well and to
/// log `report`.
fn in_own_process(report: &str, work: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        tracing_subscriber::fmt().with_ansi(false).init();
        work();
        return;
    }
    let test = std::thread::current().name().map(str::to_owned);
    let output = std::process::Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", "--nocapture"])
        .arg(test.expect("the test's name"))
        .env(CHILD, "1")
        .output()
        .expect("the test runs itself");
    assert!(output.status.success(), "{output:?}");
    let log = String::from_utf8_lossy(&output.stdout);
    let reports = log.lines().filter(|line| line.contains(SURVIVED_PANIC));
    let reports: Vec<_> = reports.collect();
    assert_eq!(reports.len(), 1, "{log}");
    assert!(reports[0].contains(report), "{log}");
}

#[test]
fn the_pool_of_frames_goes_on_after_a_job_that_panicked() {
    let report = "A job of the compute pool panicked and was given up: the left wheel came off";
    in_own_process(report, || {
        pools::install_rayon_global(Some(1)).expect("the first use of rayon");
        let (send, lost) = mpsc::channel::<()>();
        rayon::spawn(move || {
            let _send = send;
            panic!("the left wheel came off");
        });
        // Whoever waits for it is told.
        assert_eq!(
            lost.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let (send, done) = mpsc::channel();
        rayon::spawn(move || send.send(()).unwrap());
        done.recv_timeout(WAIT).expect("the next job runs");
    });
}

#[test]
fn the_background_pool_goes_on_after_a_job_that_panicked() {
    let report = "panicking_jobs.rs";
    in_own_process(report, || {
        let (send, lost) = mpsc::channel::<()>();
        pools::spawn_background(move || {
            let _send = send;
            panic!("the right wheel came off");
        });
        assert_eq!(
            lost.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let (send, done) = mpsc::channel();
        pools::spawn_background(move || send.send(()).unwrap());
        done.recv_timeout(WAIT).expect("the next job runs");
    });
}

#[test]
fn a_detached_job_names_the_task_that_started_it() {
    let report = "(task ";
    in_own_process(report, || {
        pools::install_rayon_global(Some(1)).expect("the first use of rayon");
        let (send, lost) = mpsc::channel::<()>();
        editor_task_queue::global().submit(
            TaskDescription::new("Loading", "Test", TaskDuration::Short),
            move |_| {
                pools::spawn_compute(move || {
                    let _send = send;
                    panic!("the spare came off");
                });
                Ok(())
            },
        );
        assert_eq!(
            lost.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        // The report is made after the job's state is dropped.
        let (send, done) = mpsc::channel();
        rayon::spawn(move || send.send(()).unwrap());
        done.recv_timeout(WAIT).expect("the next job runs");
    });
}
