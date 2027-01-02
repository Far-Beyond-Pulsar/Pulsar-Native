//! The connected cluster: its coordinators, cells and agents, the lanes of
//! the open machines, its plugin set, what is wrong and the output of one
//! build. [`watch`] asks in the background; nothing here blocks.

mod here;
mod model;
mod render;
mod watch;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui::*;
use pulsar_nebula::proto::BuildId;
use ui::scroll::ScrollbarState;
use ui::IconName;
use ui_common::chrome::Severity;

use crate::view::style::SERIES;
use crate::view::{now_ns, SessionEvent};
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

const TABS: [(Tab, &str, IconName); 6] = [
    (Tab::Overview, "Overview", IconName::LayoutDashboard),
    (Tab::Lanes, "Build lanes", IconName::AlignLeft),
    (Tab::Statistics, "Statistics", IconName::GraphUp),
    (Tab::Plugins, "Plugins", IconName::Puzzle),
    (Tab::Alerts, "Alerts", IconName::TriangleAlert),
    (Tab::Log, "Log", IconName::Journal),
];

/// Follow this editor's builds from now on, for the lanes.
pub(crate) fn follow_builds() {
    here::here();
}

pub(crate) struct ClusterView {
    tab: Tab,
    /// What the cluster last said.
    snapshot: Option<Rc<Snapshot>>,
    /// The cluster has answered, so the snapshot is not of this machine alone.
    reached: bool,
    /// Why the last asking failed.
    lost: Option<String>,
    wants: Wants,
    /// The machines that were opened without being asked to, once each.
    offered: HashSet<(String, String)>,
    /// How far back the lanes look.
    shown_ns: u64,
    /// The last time the lanes show, when they are zoomed in; else now.
    window_end: Option<u64>,
    /// The colour of each build on the lanes and of each of its stages, as a
    /// place in the series.
    colors: BTreeMap<(String, String), usize>,
    /// When the newest job of each build on the lanes began.
    newest: BTreeMap<String, u64>,
    /// The build the lanes point out, when one is picked.
    picked: Option<String>,
    /// The lanes of this machine are closed.
    here_closed: bool,
    /// Only the lanes are shown, inside a session.
    embedded: bool,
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
            let mut system = sysinfo::System::new();
            loop {
                let Ok(wants) = this.update(cx, |this: &mut Self, _| this.wants.clone()) else {
                    return;
                };
                let (kept, kept_system, said) = cx
                    .background_executor()
                    .spawn(async move {
                        system.refresh_cpu_usage();
                        // The settings may have changed since the last asking.
                        let Some(config) = pulsar_nebula::cluster_config() else {
                            return (None, system, Err("no cluster is configured".to_owned()));
                        };
                        let mut watch = watch
                            .filter(|w| w.asks(&config))
                            .unwrap_or_else(|| Watch::new(config));
                        let said = watch.poll(&wants);
                        (Some(watch), system, said)
                    })
                    .await;
                (watch, system) = (kept, kept_system);
                let cores = system.cpus().iter();
                let cores = cores.map(|c| c.cpu_usage().round() as u8).collect();
                if this
                    .update(cx, |this: &mut Self, cx| this.heard(said, cores, cx))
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
            reached: false,
            lost: None,
            wants: Wants::default(),
            offered: HashSet::new(),
            shown_ns: watch::HISTORY_NS,
            window_end: None,
            colors: BTreeMap::new(),
            newest: BTreeMap::new(),
            picked: None,
            here_closed: false,
            embedded: false,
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

    /// The lanes alone, for a session of this editor to show as its own.
    pub(crate) fn lanes_only(cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(cx);
        view.tab = Tab::Lanes;
        view.embedded = true;
        view
    }

    /// Point out a build of this editor on the lanes; `None` shows all alike.
    pub(crate) fn show_build(&mut self, build: Option<BuildId>, cx: &mut Context<Self>) {
        self.picked = build.and_then(|id| here::here().name(id));
        cx.notify();
    }

    fn heard(&mut self, said: Result<Snapshot, String>, cores: Vec<u8>, cx: &mut Context<Self>) {
        let mut snapshot = match said {
            Ok(snapshot) => {
                self.lost = None;
                self.reached = true;
                self.open_machines(&snapshot);
                snapshot
            }
            Err(why) => {
                self.lost = Some(why);
                // This machine's lanes go on without the cluster.
                self.snapshot.as_deref().cloned().unwrap_or_default()
            }
        };
        let now = now_ns();
        let builds = here::here().named();
        here::rename(&builds, &mut snapshot.jobs);
        here::rename(&builds, &mut snapshot.past);
        snapshot.here_ended = here::here().ended();
        let units = here::here().units(now.saturating_sub(watch::HISTORY_NS));
        snapshot.here = here::merge(units, &mut snapshot.jobs, &mut snapshot.past, now);
        if let Some(cargo) = here::here().compiling() {
            here::take_in_running(&cargo, &mut snapshot.jobs, &mut snapshot.past, now);
        }
        snapshot.here_cores = cores;
        self.color_builds(&snapshot);
        self.snapshot = Some(Rc::new(snapshot));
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

    /// Give each stage of each build on the lanes a colour that it keeps while
    /// it is there, the one that fewest others have.
    fn color_builds(&mut self, snapshot: &Snapshot) {
        let jobs = snapshot.past.values().chain(snapshot.jobs.values());
        let jobs = jobs.chain(std::iter::once(&snapshot.here)).flatten();
        let shown: BTreeSet<(&str, &str)> = jobs
            .map(|job| (model::part_of(job), job.stage.as_str()))
            .collect();
        self.newest.clear();
        for job in snapshot
            .past
            .values()
            .chain(snapshot.jobs.values())
            .flatten()
        {
            self.saw(job);
        }
        for job in &snapshot.here {
            self.saw(job);
        }
        self.colors
            .retain(|(build, stage), _| shown.contains(&(build.as_str(), stage.as_str())));
        if let Some(picked) = self.picked.as_deref() {
            if !shown.iter().any(|(build, _)| *build == picked) {
                self.picked = None;
            }
        }
        for (build, stage) in shown {
            let key = (build.to_owned(), stage.to_owned());
            if !self.colors.contains_key(&key) {
                let used = |at: &usize| self.colors.values().filter(|c| *c == at).count();
                let color = (0..SERIES.len()).min_by_key(used).unwrap_or(0);
                self.colors.insert(key, color);
            }
        }
    }

    fn saw(&mut self, job: &watch::LaneJob) {
        let build = model::part_of(job);
        match self.newest.get_mut(build) {
            Some(newest) => *newest = job.since_ns.max(*newest),
            None => {
                self.newest.insert(build.to_owned(), job.since_ns);
            }
        }
    }

    /// How many errors the cluster has, for the title.
    pub(crate) fn errors(&self) -> usize {
        let known = self.snapshot.as_deref().filter(|_| self.reached);
        model::alerts(known, self.lost.as_deref())
            .iter()
            .filter(|(severity, _)| matches!(severity, Severity::Error))
            .count()
    }

    /// Point out one build on the lanes, or none when it was pointed out.
    fn pick(&mut self, build: &str, cx: &mut Context<Self>) {
        self.picked = (self.picked.as_deref() != Some(build)).then(|| build.to_owned());
        cx.notify();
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

    /// Open or close the lanes of the agents that are shown as one machine.
    fn toggle_machine(&mut self, agents: &[(String, String)], open: bool, cx: &mut Context<Self>) {
        for key in agents {
            if open {
                self.wants.machines.insert(key.clone());
            } else {
                self.wants.machines.remove(key);
            }
        }
        cx.notify();
    }

    fn read_log(&mut self, build: BuildId, label: String, cx: &mut Context<Self>) {
        self.wants.log = Some(build);
        self.log_of = label;
        self.show_tab(Tab::Log, cx);
    }
}
