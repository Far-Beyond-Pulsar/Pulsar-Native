//! What wakes a collector: announcements from where its signals are kept, the
//! project's files, and a time it asks for itself.

use std::any::Any;
use std::time::Duration;

use gpui::Context;
use smol::channel::{Receiver, Sender};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::TryRecvError;

use crate::app::class_problems::{project_file_change, project_files_changed, FileEvents};

/// One collector's wake-ups. Any number of them between two readings is one.
pub(super) struct Signals {
    wake: Sender<()>,
    woken: Receiver<()>,
    subscriptions: Vec<Box<dyn Any>>,
    files: Option<ProjectFiles>,
}

struct ProjectFiles {
    /// This process's writes and a session peer's.
    events: FileEvents,
    /// What the watcher saw another program change.
    disk: broadcast::Receiver<()>,
}

impl Signals {
    pub(super) fn new() -> Self {
        let (wake, woken) = smol::channel::bounded(1);
        Self {
            wake,
            woken,
            subscriptions: Vec::new(),
            files: None,
        }
    }

    /// What an announcer calls, from whichever thread it is on.
    pub(super) fn waker(&self) -> impl Fn() + Clone + Send + Sync + 'static {
        let wake = self.wake.clone();
        move || {
            let _ = wake.try_send(());
        }
    }

    /// Keep `subscription`, made with [`Self::waker`].
    pub(super) fn on<S: 'static>(mut self, subscription: S) -> Self {
        self.subscriptions.push(Box::new(subscription));
        self
    }

    pub(super) fn on_project(self) -> Self {
        let wake = self.waker();
        self.on(engine_state::subscribe_project_changes(wake))
    }

    pub(super) fn on_plugin_set(self) -> Self {
        let wake = self.waker();
        self.on(pulsar_plugins::subscribe_changes(wake))
    }

    pub(super) fn on_settings(self) -> Self {
        let wake = self.waker();
        self.on(engine_state::global_config().on_any_change(move |_| wake()))
    }

    /// A change to a file of the open project, whoever made it.
    pub(super) fn on_project_files(mut self) -> Self {
        self.files = Some(ProjectFiles {
            events: engine_fs::events::subscribe(),
            disk: engine_fs::events::subscribe_disk_changes(),
        });
        self
    }

    /// Wait for the next change since the last [`Self::drain`].
    pub(super) async fn changed(&mut self) {
        let woken = &self.woken;
        // `self` holds a sender, so the channel stays open.
        let announced = async {
            let _ = woken.recv().await;
        };
        let Some(files) = &mut self.files else {
            return announced.await;
        };
        let ProjectFiles { events, disk } = files;
        let written = async {
            match engine_state::get_project_path() {
                Some(project) => project_file_change(events, project.as_ref()).await,
                // A project change wakes, and the next wait has its path.
                None => std::future::pending().await,
            }
        };
        let seen = async {
            // Lagged is a change too.
            let _ = disk.recv().await;
        };
        smol::future::or(announced, smol::future::or(written, seen)).await;
    }

    /// Whether an announcement waits to be taken.
    #[cfg(test)]
    pub(super) fn queued(&self) -> bool {
        !self.woken.is_empty()
    }

    /// Take what is queued: the reading that follows covers it.
    pub(super) fn drain(&mut self) {
        let _ = self.woken.try_recv();
        if let Some(files) = &mut self.files {
            if let Some(project) = engine_state::get_project_path() {
                project_files_changed(&mut files.events, project.as_ref());
            }
            while !matches!(
                files.disk.try_recv(),
                Err(TryRecvError::Empty | TryRecvError::Closed)
            ) {}
        }
    }
}

/// Run `collect` on a worker now, and again after each wake of the signals
/// that `signals` makes, or after the time `collect` returns. A wake is
/// followed by `burst`, so that the changes of one burst are read once.
///
/// `signals` is called before every reading, since what there is to listen to
/// can change; the new ones listen before the old are dropped.
pub(super) fn follow<T: 'static, S: Send + 'static>(
    cx: &mut Context<T>,
    mut signals: impl FnMut(Option<Signals>) -> Signals + 'static,
    burst: Duration,
    mut state: S,
    collect: fn(&mut S) -> Option<Duration>,
) {
    let mut held = signals(None);
    cx.spawn(async move |_, cx| loop {
        let (after, next) = cx
            .background_executor()
            .spawn(async move {
                let next = collect(&mut state);
                (state, next)
            })
            .await;
        state = after;
        let due = next.map(|after| cx.background_executor().timer(after));
        smol::future::or(held.changed(), async {
            match due {
                Some(timer) => timer.await,
                None => std::future::pending().await,
            }
        })
        .await;
        cx.background_executor().timer(burst).await;
        held.drain();
        held = signals(Some(held));
    })
    .detach();
}
