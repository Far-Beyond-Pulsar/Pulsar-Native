//! The connected cluster: its coordinators, cells and agents, the lanes of
//! the open machines, its plugin set, what is wrong and the output of one
//! build. [`watch`] asks in the background; nothing here blocks.

mod model;
mod render;
mod watch;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::*;
use pulsar_nebula::proto::BuildId;
use ui::scroll::ScrollbarState;

use crate::view::SessionEvent;
use watch::{Snapshot, Wants, Watch};

/// How long the watch waits between two askings.
const REFRESH: Duration = Duration::from_millis(700);
/// The most machines whose lanes are opened without being asked to.
const OPENED: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Lanes,
    Statistics,
    Plugins,
    Alerts,
    Log,
}

const TABS: [(Tab, &str); 6] = [
    (Tab::Overview, "Overview"),
    (Tab::Lanes, "Build lanes"),
    (Tab::Statistics, "Statistics"),
    (Tab::Plugins, "Plugins"),
    (Tab::Alerts, "Alerts"),
    (Tab::Log, "Log"),
];

pub(crate) struct ClusterView {
    tab: Tab,
    /// What the cluster last said.
    snapshot: Option<Rc<Snapshot>>,
    /// Why the last asking failed.
    lost: Option<String>,
    wants: Wants,
    /// The machines that were opened without being asked to, once each.
    offered: HashSet<(String, String)>,
    /// How far back the lanes look.
    shown_ns: u64,
    /// The last time the lanes show, when they are zoomed in; else now.
    window_end: Option<u64>,
    /// How wide a lane's line of time was when last laid out.
    track_px: Rc<Cell<f32>>,
    /// The label of the build whose output is shown.
    log_of: String,
    tree_scroll: UniformListScrollHandle,
    tree_scrollbar: ScrollbarState,
    log_scroll: UniformListScrollHandle,
    log_scrollbar: ScrollbarState,
    focus: FocusHandle,
    _refresh: Task<()>,
}

impl EventEmitter<SessionEvent> for ClusterView {}

impl Focusable for ClusterView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ClusterView {
    /// Show the cluster that the settings name, asking it until the view is
    /// dropped.
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let refresh = cx.spawn(async move |this, cx| {
            let mut watch: Option<Watch> = None;
            loop {
                let Ok(wants) = this.update(cx, |this: &mut Self, _| this.wants.clone()) else {
                    return;
                };
                let (kept, said) = cx
                    .background_executor()
                    .spawn(async move {
                        // The settings may have changed since the last asking.
                        let Some(config) = pulsar_nebula::cluster_config() else {
                            return (None, Err("no cluster is configured".to_owned()));
                        };
                        let mut watch = watch
                            .filter(|w| w.asks(&config))
                            .unwrap_or_else(|| Watch::new(config));
                        let said = watch.poll(&wants);
                        (Some(watch), said)
                    })
                    .await;
                watch = kept;
                if this
                    .update(cx, |this: &mut Self, cx| this.heard(said, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
        Self {
            tab: Tab::Overview,
            snapshot: None,
            lost: None,
            wants: Wants::default(),
            offered: HashSet::new(),
            shown_ns: watch::HISTORY_NS,
            window_end: None,
            track_px: Rc::new(Cell::new(1200.0)),
            log_of: String::new(),
            tree_scroll: UniformListScrollHandle::new(),
            tree_scrollbar: ScrollbarState::default(),
            log_scroll: UniformListScrollHandle::new(),
            log_scrollbar: ScrollbarState::default(),
            focus: cx.focus_handle(),
            _refresh: refresh,
        }
    }

    fn heard(&mut self, said: Result<Snapshot, String>, cx: &mut Context<Self>) {
        match said {
            Ok(snapshot) => {
                self.open_machines(&snapshot);
                self.snapshot = Some(Rc::new(snapshot));
                self.lost = None;
            }
            Err(why) => self.lost = Some(why),
        }
        cx.notify();
    }

    /// Open the lanes of a machine when it is first seen, so the lanes show
    /// what the cluster did without a click. Only the first few: a large
    /// cluster is asked about what its user opens.
    fn open_machines(&mut self, snapshot: &Snapshot) {
        for (cell, status) in snapshot.statuses() {
            // A root lists no agents of its own; a cell's are by its name.
            let cell = if status.cells.is_empty() && snapshot.status.cells.is_empty() {
                ""
            } else {
                cell
            };
            for agent in &status.agents {
                let key = (cell.to_owned(), agent.name.clone());
                if self.offered.len() < OPENED && self.offered.insert(key.clone()) {
                    self.wants.machines.insert(key);
                }
            }
        }
    }

    fn show_span(&mut self, shown_ns: u64, cx: &mut Context<Self>) {
        self.shown_ns = shown_ns;
        self.window_end = None;
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn toggle_cell(&mut self, cell: &str, cx: &mut Context<Self>) {
        if !self.wants.cells.remove(cell) {
            self.wants.cells.insert(cell.to_owned());
        } else {
            self.wants.machines.retain(|(of, _)| of != cell);
        }
        cx.notify();
    }

    fn toggle_machine(&mut self, cell: String, name: String, cx: &mut Context<Self>) {
        let key = (cell, name);
        if !self.wants.machines.remove(&key) {
            self.wants.machines.insert(key);
        }
        cx.notify();
    }

    fn read_log(&mut self, build: BuildId, label: String, cx: &mut Context<Self>) {
        self.wants.log = Some(build);
        self.log_of = label;
        self.show_tab(Tab::Log, cx);
    }
}
