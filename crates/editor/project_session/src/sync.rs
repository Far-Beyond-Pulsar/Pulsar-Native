//! The sync thread: the project's [`Replica`], away from the net loop because
//! opening, hashing and rescanning a large project takes seconds.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use engine_fs::sync::{Options, Replica};
use engine_fs::sync_status::SyncStatusStore;
use parking_lot::Mutex;

use crate::net::Cmd;

pub(crate) enum SyncCmd {
    Connect {
        peer: u32,
        authority: bool,
        view_only: bool,
    },
    /// Host: whether `peer`'s changes are refused from now on.
    ViewOnly {
        peer: u32,
        view_only: bool,
    },
    Receive {
        peer: u32,
        bytes: Vec<u8>,
    },
    Disconnect {
        peer: u32,
    },
    /// Something in the status store asks for a poll (a save, a choice).
    Wake,
    Stop,
}

/// Small enough that a whole window of answers fits a connection's outbox.
fn options() -> Options {
    Options {
        window: 32,
        batch_bytes: 8 << 20,
        ..Options::default()
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The previous session's sync thread: the next one waits for it to have saved
/// and released the store before it opens the project.
static CLOSING: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub(crate) fn retire(handle: editor_task_queue::ServiceHandle<()>) {
    let mut closing = CLOSING.lock();
    let before = closing.take();
    let spec =
        editor_task_queue::ThreadSpec::new("Session sync close", editor_task_queue::ThreadRole::Io)
            .owner("project session");
    *closing = editor_task_queue::spawn_thread(spec, move || {
        if let Some(before) = before {
            let _ = before.join();
        }
        let _ = handle.join();
    })
    .ok();
}

pub(crate) fn wait_for_previous() {
    let previous = CLOSING.lock().take();
    if let Some(previous) = previous {
        let _ = previous.join();
    }
}

pub(crate) struct SyncArgs {
    pub root: PathBuf,
    pub authority: bool,
    pub store: Arc<SyncStatusStore>,
    pub commands: Receiver<SyncCmd>,
    pub wake: Sender<SyncCmd>,
    pub net: Sender<Cmd>,
}

pub(crate) fn spawn(args: SyncArgs) -> std::io::Result<editor_task_queue::ServiceHandle<()>> {
    let description = editor_task_queue::ServiceDescription::new(
        "Project file sync",
        "collab",
        "Session sync",
        editor_task_queue::ThreadRole::Service,
    )
    .owner("project session")
    // Opening a large project is one long pass.
    .no_heartbeat();
    editor_task_queue::spawn_service(description, move |ctx| run(args, ctx))
}

fn run(args: SyncArgs, ctx: &editor_task_queue::TaskContext) {
    let SyncArgs {
        root,
        authority,
        store,
        commands,
        wake,
        net,
    } = args;
    wait_for_previous();
    ctx.set_phase("reading the project");
    let waker = Mutex::new(wake);
    store.set_waker(move || {
        let _ = waker.lock().send(SyncCmd::Wake);
    });
    let mut replica = match Replica::open(&root, authority, store.clone(), options(), now_ms()) {
        Ok(replica) => replica,
        Err(error) => {
            tracing::error!("session: could not open the project for sync: {error:#}");
            let _ = net.send(Cmd::SyncFailed(format!(
                "could not open the project for sync: {error:#}"
            )));
            return;
        }
    };
    ctx.set_phase("in session");
    let _ = net.send(Cmd::SyncOpened);
    'session: loop {
        let mut next = match commands.recv_timeout(Duration::from_millis(50)) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let mut handled = 0;
        while let Some(command) = next {
            match command {
                SyncCmd::Connect {
                    peer,
                    authority,
                    view_only,
                } => {
                    replica.connect(peer, authority, now_ms());
                    replica.set_view_only(peer, view_only);
                }
                SyncCmd::ViewOnly { peer, view_only } => replica.set_view_only(peer, view_only),
                SyncCmd::Receive { peer, bytes } => {
                    if let Err(error) = replica.receive(peer, &bytes, now_ms()) {
                        tracing::warn!("session sync: participant {peer}: {error:#}");
                        replica.disconnect(peer);
                        let _ = net.send(Cmd::SyncReject(peer, format!("{error:#}")));
                    }
                }
                SyncCmd::Disconnect { peer } => replica.disconnect(peer),
                SyncCmd::Wake => {}
                SyncCmd::Stop => break 'session,
            }
            handled += 1;
            // Answers leave between bursts rather than after the whole queue.
            next = if handled < 256 {
                commands.try_recv().ok()
            } else {
                None
            };
        }
        for (peer, bytes) in replica.poll(now_ms()) {
            if net.send(Cmd::SyncOut(peer, bytes)).is_err() {
                break 'session;
            }
        }
    }
    store.set_waker(|| {});
    replica.close();
}
