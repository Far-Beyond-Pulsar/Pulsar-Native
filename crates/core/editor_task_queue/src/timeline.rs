//! What waited, for how long, and on what: the record of the tasks, laid out in
//! time, for finding why work was slow to start.

use std::time::Duration;

use crate::clock::SystemTime;
use crate::types::{TaskId, TaskSnapshot, TaskStatus};

/// One task in the order it was submitted. Times are from the first
/// submission in the record.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineRow {
    pub id: TaskId,
    /// The task that submitted it.
    pub parent: Option<TaskId>,
    pub title: String,
    pub status: TaskStatus,
    pub submitted: Duration,
    /// From submission to starting; up to now while it is still waiting.
    pub waited: Duration,
    /// From starting to finishing; up to now while it runs, zero if it never
    /// started.
    pub ran: Duration,
    /// The tasks that ran at some time while this one waited. What a wait is
    /// behind is among them.
    pub ran_meanwhile: Vec<TaskId>,
}

fn since(later: SystemTime, earlier: SystemTime) -> Duration {
    later.duration_since(earlier).unwrap_or_default()
}

/// Lay out `tasks`, a queue's [`snapshots`](crate::TaskQueue::snapshots), as of
/// `now`. A task the queue has already dropped from its record is not here.
pub fn timeline(tasks: &[TaskSnapshot], now: SystemTime) -> Vec<TimelineRow> {
    let Some(first) = tasks.iter().map(|task| task.submitted_at).min() else {
        return Vec::new();
    };
    // When a task stopped waiting: it started, or ended without starting.
    let waited_until = |task: &TaskSnapshot| task.started_at.or(task.finished_at).unwrap_or(now);
    let mut rows: Vec<TimelineRow> = tasks
        .iter()
        .map(|task| {
            let (from, until) = (task.submitted_at, waited_until(task));
            let mut ran_meanwhile: Vec<TaskId> = tasks
                .iter()
                .filter(|other| other.id != task.id)
                .filter(|other| {
                    other.started_at.is_some_and(|started| {
                        started < until && other.finished_at.unwrap_or(now) > from
                    })
                })
                .map(|other| other.id)
                .collect();
            ran_meanwhile.sort_by_key(|id| id.get());
            TimelineRow {
                id: task.id,
                parent: task.parent,
                title: task.title.clone(),
                status: task.status,
                submitted: since(from, first),
                waited: since(until, from),
                ran: task.started_at.map_or(Duration::ZERO, |started| {
                    since(task.finished_at.unwrap_or(now), started)
                }),
                ran_meanwhile,
            }
        })
        .collect();
    rows.sort_by_key(|row| (row.submitted, row.id.get()));
    rows
}
