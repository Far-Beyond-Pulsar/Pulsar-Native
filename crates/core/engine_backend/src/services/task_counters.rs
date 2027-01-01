//! How long background jobs waited for a worker, as profiler counters.

use std::time::Duration;

use editor_task_queue::QueueWait;

use crate::scene::lock::record_counter;

/// A job that waited this long held something up: it gets a lane of its own.
const BOTTLENECK: Duration = Duration::from_millis(100);

/// Have every recording show the queue waits. A host calls it once.
pub fn record_queue_waits() {
    editor_task_queue::observe_queue_waits(publish);
}

fn publish(wait: &QueueWait<'_>) {
    if !profiling::is_profiling_enabled() {
        return;
    }
    record_counter("task queue: waiting", wait.still_waiting as f64, "tasks");
    for (name, value) in counters(wait) {
        record_counter(&name, value, "ms");
    }
}

/// The counters one taken job adds to: its category's wait, and when it was
/// long, a bottleneck of that category. Categories are a small fixed set.
fn counters(wait: &QueueWait<'_>) -> Vec<(String, f64)> {
    let ms = wait.waited.as_secs_f64() * 1000.0;
    let mut counters = vec![(format!("task queue wait: {}", wait.category), ms)];
    if wait.waited >= BOTTLENECK {
        counters.push((format!("task queue bottleneck: {}", wait.category), ms));
    }
    counters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_wait_is_marked_as_a_bottleneck() {
        let wait = |waited| QueueWait {
            category: "assets",
            waited,
            still_waiting: 2,
        };
        assert_eq!(
            counters(&wait(Duration::from_millis(5))),
            [("task queue wait: assets".to_owned(), 5.0)]
        );
        assert_eq!(
            counters(&wait(Duration::from_millis(250)))[1],
            ("task queue bottleneck: assets".to_owned(), 250.0)
        );
    }
}
