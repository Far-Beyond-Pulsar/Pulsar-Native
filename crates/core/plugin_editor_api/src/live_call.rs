//! What a tool asks of an open editor, with a limit on how long it waits.
//!
//! A tool runs on a worker thread and an editor answers on the UI thread, which
//! may be busy, or hidden, for as long as it likes. [`call`] makes the two ends
//! of one request: the editor [takes](Request::take) it before it does anything,
//! and the tool [waits](Answer::wait_until) for the reply.
//!
//! The two ends agree on who was first. A tool that gives up withdraws a request
//! no editor has taken, so the editor drops it instead of applying it after its
//! caller was told that nothing happened. A request the editor had taken may
//! still be carried out, and [`NoReply`] says so.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::Instant;

const WAITING: u8 = 0;
const TAKEN: u8 = 1;
const WITHDRAWN: u8 = 2;

/// Move a request on from [`WAITING`]. `false` when the other end was first.
fn claim(state: &AtomicU8, to: u8) -> bool {
    state
        .compare_exchange(WAITING, to, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Both ends of one request: the editor's and the tool's.
pub fn call<R>() -> (Request<R>, Answer<R>) {
    let state = Arc::new(AtomicU8::new(WAITING));
    let (reply, answer) = sync_channel(1);
    let request = Request {
        state: state.clone(),
        reply: Reply(reply),
    };
    (request, Answer { state, answer })
}

/// The editor's end of a request it has not started on.
pub struct Request<R> {
    state: Arc<AtomicU8>,
    reply: Reply<R>,
}

impl<R> Request<R> {
    /// Start on the request. `None` when its caller has given up: the editor
    /// must then do nothing for it.
    pub fn take(self) -> Option<Reply<R>> {
        claim(&self.state, TAKEN).then_some(self.reply)
    }
}

/// The editor's end of a request it is carrying out.
pub struct Reply<R>(SyncSender<R>);

impl<R> Reply<R> {
    /// Answer the caller. Never waits; a caller that has given up hears nothing.
    pub fn send(self, reply: R) {
        let _ = self.0.try_send(reply);
    }
}

/// The tool's end of a request.
pub struct Answer<R> {
    state: Arc<AtomicU8>,
    answer: Receiver<R>,
}

impl<R> Answer<R> {
    /// Wait for the editor's reply until `deadline`. Blocks: never on the UI thread.
    pub fn wait_until(self, deadline: Instant) -> Result<R, NoReply> {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.answer.recv_timeout(left) {
            Ok(reply) => Ok(reply),
            Err(RecvTimeoutError::Timeout) if claim(&self.state, WITHDRAWN) => {
                Err(NoReply::Withdrawn)
            }
            // The reply may have come between the two.
            Err(RecvTimeoutError::Timeout) => {
                self.answer.try_recv().map_err(|_| NoReply::StillRunning)
            }
            Err(RecvTimeoutError::Disconnected) if claim(&self.state, WITHDRAWN) => {
                Err(NoReply::Closed)
            }
            Err(RecvTimeoutError::Disconnected) => Err(NoReply::Stopped),
        }
    }
}

/// Why a request got no reply, and with it whether anything can have changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoReply {
    /// The time ran out before the editor took it. It will not be carried out.
    Withdrawn,
    /// The time ran out while the editor was carrying it out. It may still finish.
    StillRunning,
    /// The editor closed before it took it. It will not be carried out.
    Closed,
    /// The editor closed, or failed, while it was carrying it out.
    Stopped,
}

impl NoReply {
    /// What to tell the caller; `editor` names who was asked ("The Blueprint
    /// editor").
    pub fn explain(self, editor: &str) -> String {
        match self {
            Self::Withdrawn => format!(
                "{editor} did not answer in time, so the call was withdrawn and nothing was \
                 changed. The editor may be busy, or not be drawing; retry the call."
            ),
            Self::StillRunning => format!(
                "{editor} started on the call and did not finish in time. It may still finish, so \
                 the change may or may not take effect: read the current state before you retry."
            ),
            Self::Closed => {
                format!("{editor} closed before it started on the call. Nothing was changed.")
            }
            Self::Stopped => format!(
                "{editor} closed or failed while it was carrying out the call. The change may or \
                 may not have taken effect: read the current state before you retry."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn soon() -> Instant {
        Instant::now() + Duration::from_millis(20)
    }

    #[test]
    fn a_reply_reaches_the_caller() {
        let (request, answer) = call();
        let editor = std::thread::spawn(move || request.take().expect("not withdrawn").send(7));
        let deadline = Instant::now() + Duration::from_secs(20);
        assert_eq!(answer.wait_until(deadline), Ok(7));
        editor.join().unwrap();
    }

    #[test]
    fn a_request_nobody_took_in_time_is_never_carried_out() {
        let (request, answer) = call::<()>();
        assert_eq!(answer.wait_until(soon()), Err(NoReply::Withdrawn));
        assert!(request.take().is_none());
        assert!(NoReply::Withdrawn
            .explain("It")
            .contains("nothing was changed"));
    }

    #[test]
    fn a_request_taken_in_time_may_have_been_carried_out() {
        let (request, answer) = call::<()>();
        let reply = request.take().expect("not withdrawn");
        assert_eq!(answer.wait_until(soon()), Err(NoReply::StillRunning));
        reply.send(());

        let (request, answer) = call::<()>();
        drop(request.take());
        assert_eq!(answer.wait_until(soon()), Err(NoReply::Stopped));

        for why in [NoReply::StillRunning, NoReply::Stopped] {
            let said = why.explain("It").to_lowercase();
            assert!(said.contains("may or may not"), "{said}");
            assert!(!said.contains("nothing was changed"), "{said}");
        }
    }

    #[test]
    fn an_editor_that_closed_took_nothing() {
        let (request, answer) = call::<()>();
        drop(request);
        assert_eq!(answer.wait_until(soon()), Err(NoReply::Closed));
    }
}
