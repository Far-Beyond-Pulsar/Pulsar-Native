//! A tick that hangs is reported while it hangs (the game's log has it), and
//! the report goes once the loop moves on.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use editor_task_queue::{StallKind, TaskSnapshot, TaskStatus};
use pulsar_game::prelude::{TickLoop, TickMode};

/// The thread this test's loop runs on: other tests of this program run loops too.
const THREAD: &str = "tick-stall-test";

fn tick_tasks() -> Vec<TaskSnapshot> {
    let mut tasks = editor_task_queue::global().snapshots();
    tasks.retain(|task| {
        task.title == "Game tick"
            && task.status == TaskStatus::Running
            && task.worker.as_deref() == Some(THREAD)
    });
    tasks
}

fn wait_for(what: &str, mut found: impl FnMut() -> bool) {
    let start = Instant::now();
    while !found() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_hung_tick_is_reported_until_the_loop_moves_on() {
    let dt = Duration::from_millis(5);
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 1);
    let (release, gate) = mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let hang = Arc::new(AtomicBool::new(false));
    let hangs = Arc::clone(&hang);
    game.schedule.add_system("hangs once", move |_, _| {
        if hangs.swap(false, Ordering::AcqRel) {
            let _ = gate.lock().expect("no panic while held").recv();
        }
    });
    let running = game.running_flag.clone();
    let looping = std::thread::Builder::new()
        .name(THREAD.into())
        .spawn(move || game.run_blocking())
        .expect("a thread");
    wait_for("the loop is a task", || tick_tasks().len() == 1);

    hang.store(true, Ordering::Release);
    wait_for("the hung tick is reported", || {
        tick_tasks()[0]
            .stall
            .as_ref()
            .is_some_and(|stall| stall.kind == StallKind::NoHeartbeat)
    });
    release.send(()).expect("the system still waits");
    wait_for("the report goes", || tick_tasks()[0].stall.is_none());

    running.store(false, Ordering::SeqCst);
    looping.join().expect("the loop ends");
    assert!(tick_tasks().is_empty(), "the task ends with the loop");
}
