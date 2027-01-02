//! One recording on screen: an overview of its builds, the build lanes,
//! statistics, alerts and the log, with the jobs running now on top of what
//! the file holds.
//!
//! The view never reads the recording on the UI thread beyond what is in
//! memory: spans the lanes lack are drawn from a coarser level while a
//! background task loads them, the builds are read into a
//! [`queries::Model`] in the background, and every other question is a
//! cancellable task ([`jobs`]).

mod input;
mod jobs;
pub mod layout;
mod overview;
pub(crate) mod panels;
pub mod queries;
mod render;
mod state;
mod strip;
pub(crate) mod style;
pub(crate) mod tables;
pub(crate) mod time;
mod timeline;
mod timeline_surface;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder;
use gpui::*;
use profiling_store::{Progress, Recording, Request};
use pulsar_nebula::proto::{BuildId, JobId};
use pulsar_nebula::record::{self, Recorder, RunningJob};
use ui::button::{Button, ButtonVariants as _};
use ui::menu::PopupMenuItem;
use ui::PixelsExt as _;
use ui::{
    h_flex, scroll::ScrollbarState, v_flex, ActiveTheme, Disableable as _, IconName,
    Selectable as _, Sizable as _,
};
use ui_common::chrome;
use ui_common::in_task::InTask as _;

use jobs::Job;
use layout::Layout;
use queries::{Details, JobRef, Load, Model};
use style::{local_x, Palette};
use time::{count, duration, Window as TimeWindow};

/// What the lanes show until the view is moved or a build is chosen: this
/// long up to the latest thing that happened.
const RECENT_NS: u64 = 30 * 60 * 1_000_000_000;
/// Chunks one loader task reads before the view paints again.
const LOAD_BATCH: usize = 96;
/// The parts the load strip divides its range into.
const LOAD_BUCKETS: usize = 1_200;
/// How often a recording being written is read again.
const LIVE_REFRESH: Duration = Duration::from_millis(500);

/// What the session asks the window for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionEvent {
    /// Back to the start screen.
    Start,
    Open,
    /// Show the cluster that the settings name.
    #[cfg(feature = "cluster")]
    Cluster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Overview,
    Lanes,
    Statistics,
    Alerts,
    Log,
}

const TABS: [(Tab, &str, IconName); 5] = [
    (Tab::Overview, "Overview", IconName::LayoutDashboard),
    (Tab::Lanes, "Build lanes", IconName::AlignLeft),
    (Tab::Statistics, "Statistics", IconName::GraphUp),
    (Tab::Alerts, "Alerts", IconName::TriangleAlert),
    (Tab::Log, "Log", IconName::Journal),
];

/// The job the side panel describes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Selected {
    Recorded(JobRef),
    Running(BuildId, JobId),
}

enum Drag {
    Pan {
        x: f32,
        y: f32,
        window: TimeWindow,
        scroll: f32,
        moved: bool,
    },
    Strip,
}

#[derive(Clone, Debug, PartialEq)]
struct Hover {
    /// In window coordinates.
    at: Point<Pixels>,
    title: String,
    lines: Vec<String>,
    target: timeline::Target,
}

pub(crate) struct SessionView {
    recording: Arc<Recording>,
    model: Arc<Model>,
    layout: Rc<Layout>,
    /// Folded machines, by process.
    folded: HashSet<u32>,
    tab: Tab,
    /// The build shown; `None` shows the whole recording.
    build: Option<BuildId>,
    time: TimeWindow,
    /// The window follows what it was fitted to until it is moved.
    following: bool,
    /// The whole recording was asked for, not just its latest.
    whole: bool,
    scroll_y: f32,
    selected: Option<Selected>,
    hover: Option<Hover>,
    drag: Option<Drag>,
    painted: Rc<RefCell<timeline::Painted>>,
    /// The surface the lanes are drawn into.
    graph: Rc<RefCell<timeline_surface::GraphState>>,
    /// Redraws the rest of the window once a pan or zoom pauses.
    settle: Option<Task<()>>,
    strip_bounds: Rc<Cell<Bounds<Pixels>>>,
    // Chunk loading.
    wanted: Vec<Request>,
    loader: Option<Task<()>>,
    // Queries.
    load: Job<(u64, u64, u64), Load>,
    details: Job<(u32, u64), Details>,
    /// The builds being read, and how far that is.
    reading: Option<(Arc<Progress>, Task<()>)>,
    /// The editor's recorder, while it writes this recording.
    live: Option<Arc<Recorder>>,
    running: Rc<Vec<RunningJob>>,
    /// The lanes of this machine and the cluster together, while this editor
    /// records the session and has a cluster.
    #[cfg(feature = "cluster")]
    cluster_lanes: Option<Entity<crate::cluster::ClusterView>>,
    _poll: Option<Task<()>>,
    builds_scroll: UniformListScrollHandle,
    builds_scrollbar: ScrollbarState,
    alerts_scroll: UniformListScrollHandle,
    alerts_scrollbar: ScrollbarState,
    log_scroll: UniformListScrollHandle,
    log_scrollbar: ScrollbarState,
    focus: FocusHandle,
}

impl EventEmitter<SessionEvent> for SessionView {}

impl Focusable for SessionView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A tab of the toolbar, with how many things it has to say.
pub(crate) fn tab_button(
    (title, icon): (&'static str, IconName),
    selected: bool,
    says: Option<usize>,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    let (fill, ink) = (theme.danger, theme.danger_foreground);
    Button::new(title)
        .small()
        .ghost()
        .icon(icon)
        .selected(selected)
        .label(title)
        .when_some(says, |tab, n| {
            tab.child(
                div()
                    .px_1()
                    .rounded_full()
                    .bg(fill)
                    .text_color(ink)
                    .text_xs()
                    .child(count(n as u64)),
            )
        })
}

pub(crate) fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}
