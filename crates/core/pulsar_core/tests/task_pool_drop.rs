//! A dropped task pool leaves nothing running: its workers are joined and the
//! tasks that had not finished are cancelled.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn dropping_the_pool_cancels_what_is_still_waiting() {
    let dropped = Arc::new(AtomicBool::new(false));
    let held = SetOnDrop(Arc::clone(&dropped));
    let pool = pulsar_core::TaskPool::new(2);
    let (started, has_started) = std::sync::mpsc::channel();
    pool.fire(async move {
        let _held = held;
        started.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    has_started
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the task runs");

    drop(pool);
    // At once, with no wait: the workers are gone and so is the task.
    assert!(dropped.load(Ordering::SeqCst));
}
