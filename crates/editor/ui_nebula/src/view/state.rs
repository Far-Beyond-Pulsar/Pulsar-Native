//! What the view shows and keeps current: reading the recording, following a
//! live one, and the background queries.

use super::*;

impl SessionView {
    /// Show `recording`. With the `recorder` that is writing it, the view
    /// follows the file and shows the jobs running now.
    pub(crate) fn new(
        recording: Arc<Recording>,
        recorder: Option<Arc<Recorder>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let live = recorder.filter(|r| r.path().as_deref() == Some(recording.path()));
        let poll = live.is_some().then(|| {
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(LIVE_REFRESH).await;
                let Ok(live) = this.update(cx, |this: &mut Self, cx| this.tick(cx)) else {
                    break;
                };
                if !live {
                    break;
                }
            })
        });
        let mut this = Self {
            time: TimeWindow::new(recording.totals.t_min, recording.totals.t_max),
            model: Arc::default(),
            layout: Rc::default(),
            folded: HashSet::new(),
            tab: Tab::Overview,
            build: None,
            following: true,
            whole: false,
            scroll_y: 0.0,
            selected: None,
            hover: None,
            drag: None,
            painted: Rc::default(),
            graph: Rc::default(),
            settle: None,
            strip_bounds: Rc::default(),
            wanted: Vec::new(),
            loader: None,
            load: Job::default(),
            details: Job::default(),
            reading: None,
            live,
            running: Rc::default(),
            #[cfg(feature = "cluster")]
            cluster_lanes: None,
            _poll: poll,
            builds_scroll: UniformListScrollHandle::new(),
            builds_scrollbar: ScrollbarState::default(),
            alerts_scroll: UniformListScrollHandle::new(),
            alerts_scrollbar: ScrollbarState::default(),
            log_scroll: UniformListScrollHandle::new(),
            log_scrollbar: ScrollbarState::default(),
            focus: cx.focus_handle(),
            recording,
        };
        this.arrange();
        this.read(cx);
        this
    }

    pub(crate) fn recording(&self) -> &Arc<Recording> {
        &self.recording
    }

    /// Read what the recording holds and the model does not, off the UI
    /// thread.
    pub(super) fn read(&mut self, cx: &mut Context<Self>) {
        let progress = Arc::new(Progress::default());
        let work = {
            let recording = Arc::clone(&self.recording);
            let mut model = Model::clone(&self.model);
            let progress = Arc::clone(&progress);
            move |_: &editor_task_queue::TaskContext| {
                model
                    .absorb(&recording, &progress)
                    .map(|whole| whole.then_some(model))
                    .map_err(|e| e.to_string())
            }
        };
        let task = cx.in_task(
            TaskDescription::new("Read builds", "nebula", TaskDuration::Short),
            work,
            |this: &mut Self, result: Result<Option<Model>, String>, cx| {
                this.reading = None;
                match result {
                    Ok(Some(model)) => this.took_in(model, cx),
                    Ok(None) => {}
                    Err(e) => tracing::error!("nebula: cannot read the recording: {e}"),
                }
            },
        );
        self.reading = Some((progress, task));
    }

    pub(super) fn took_in(&mut self, model: Model, cx: &mut Context<Self>) {
        self.model = Arc::new(model);
        self.arrange();
        self.refresh_queries(cx);
        cx.notify();
    }

    /// Lay the lanes out again and keep a following window on its range.
    pub(super) fn arrange(&mut self) {
        self.layout = Rc::new(layout::build(&self.recording, &self.running, &self.folded));
        if self.following {
            self.fit();
        }
        self.scroll_y = self.scroll_y.min(self.max_scroll());
    }

    /// Look at the recorder again; `false` once it writes this file no more.
    pub(super) fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(recorder) = self.live.clone() else {
            return false;
        };
        recorder.flush();
        let still = recorder.path().as_deref() == Some(self.recording.path());
        // A file the recorder has left is read once more, for its end.
        let running = if still {
            recorder.running()
        } else {
            Vec::new()
        };
        // While a job runs its bar grows.
        let moved = !running.is_empty() || !self.running.is_empty();
        if *self.running != running {
            self.running = Rc::new(running);
            self.arrange();
        } else if moved && self.following {
            self.fit();
        }
        let refreshing = self.reading.is_none();
        if refreshing {
            let recording = Arc::clone(&self.recording);
            let refreshed = cx
                .background_executor()
                .spawn(async move { recording.refresh().map_err(|e| e.to_string()) });
            let progress = Arc::new(Progress::default());
            let task = cx.spawn(async move |this, cx| {
                let result = refreshed.await;
                let _ = this.update(cx, |this: &mut Self, cx| {
                    this.reading = None;
                    match result {
                        Ok(Some(recording)) => {
                            this.recording = Arc::new(recording);
                            this.read(cx);
                        }
                        Ok(None) => {}
                        Err(e) => tracing::warn!("nebula: cannot refresh the recording: {e}"),
                    }
                });
            });
            self.reading = Some((progress, task));
        }
        if moved {
            cx.notify();
        }
        // Something else was being read: look again on the next tick.
        if !still && !refreshing {
            return true;
        }
        if !still {
            self.live = None;
        }
        still
    }

    /// The first and last moment of the recording and of what runs now.
    pub(super) fn extent(&self) -> (u64, u64) {
        let totals = &self.recording.totals;
        let mut range = (totals.events > 0).then_some((totals.t_min, totals.t_max));
        if let Some(first) = self.running.iter().map(|j| j.start_ns).min() {
            let (a, b) = range.unwrap_or((first, first));
            range = Some((a.min(first), b.max(now_ns())));
        }
        range.unwrap_or((0, 1))
    }

    /// The time of the shown build, or of the whole recording.
    pub(super) fn range(&self) -> (u64, u64) {
        match self.build.and_then(|id| self.model.build(id)) {
            Some(build) => {
                let running = self.running.iter().any(|j| j.build == build.id);
                let end = if running { now_ns() } else { build.last_ns };
                (build.first_ns, end)
            }
            None => self.extent(),
        }
    }

    pub(super) fn fit(&mut self) {
        let (a, b) = self.range();
        self.time = if self.build.is_none() && !self.whole {
            TimeWindow::new(b.saturating_sub(RECENT_NS), b)
        } else {
            TimeWindow::around(a, b)
        };
    }

    /// Show all of the shown build, or of the recording, and follow it.
    pub(super) fn show_all(&mut self, cx: &mut Context<Self>) {
        self.following = true;
        self.whole = true;
        self.fit();
        cx.notify();
    }

    /// The build the side panel and the statistics describe: the shown one,
    /// else the latest.
    pub(super) fn described(&self) -> Option<&queries::BuildInfo> {
        match self.build {
            Some(id) => self.model.build(id),
            None => self.model.builds.iter().max_by_key(|b| b.first_ns),
        }
    }

    pub(super) fn show_build(&mut self, build: Option<BuildId>, cx: &mut Context<Self>) {
        self.build = build;
        self.following = true;
        self.whole = false;
        self.fit();
        self.refresh_queries(cx);
        #[cfg(feature = "cluster")]
        if let Some(lanes) = &self.cluster_lanes {
            lanes.update(cx, |lanes, cx| lanes.show_build(build, cx));
        }
        cx.notify();
    }

    /// The lanes are those of this machine and the cluster together, which have
    /// controls of their own.
    /// How many errors the cluster has, when its lanes are beside this
    /// editor's.
    #[cfg(feature = "cluster")]
    pub(crate) fn cluster_errors(&self, cx: &App) -> Option<usize> {
        Some(self.cluster_lanes.as_ref()?.read(cx).errors())
    }

    pub(super) fn has_cluster_lanes(&self) -> bool {
        #[cfg(feature = "cluster")]
        let has = self.cluster_lanes.is_some();
        #[cfg(not(feature = "cluster"))]
        let has = false;
        has
    }

    /// The lanes of this machine and the cluster together, when this editor is
    /// recording the session and has a cluster.
    #[cfg(feature = "cluster")]
    pub(super) fn cluster_lanes(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.live.is_none() || !pulsar_nebula::cluster_available() {
            self.cluster_lanes = None;
            return None;
        }
        let build = self.build;
        let lanes = self.cluster_lanes.get_or_insert_with(|| {
            let lanes = cx.new(crate::cluster::ClusterView::lanes_only);
            lanes.update(cx, |lanes, cx| lanes.show_build(build, cx));
            lanes
        });
        Some(lanes.clone().into_any_element())
    }

    pub(super) fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.hover = None;
        cx.notify();
    }

    /// Select a job, and bring it into view on the lanes.
    pub(super) fn reveal(&mut self, job: JobRef, cx: &mut Context<Self>) {
        self.selected = Some(Selected::Recorded(job));
        self.tab = Tab::Lanes;
        let pad = (job.duration_ns * 2).max(5_000_000);
        self.time = TimeWindow::new(job.start_ns.saturating_sub(pad), job.end_ns() + pad);
        self.following = false;
        // The machine may be folded away.
        if self.folded.remove(&job.process) {
            self.arrange();
        }
        if let Some(y) = self.layout.row_of_track(job.track).map(|r| r.y) {
            let shown = self.painted.borrow().bounds.size.height.as_f32() - timeline::RULER;
            self.scroll_y = (y - shown / 2.0).clamp(0.0, self.max_scroll());
        }
        self.refresh_queries(cx);
        cx.notify();
    }

    /// Start the queries the shown range and selection need and do not have.
    pub(super) fn refresh_queries(&mut self, cx: &mut Context<Self>) {
        let (t0, t1) = self.range();
        let recording = Arc::clone(&self.recording);
        self.load.ensure(
            (t0, t1, recording.totals.events),
            "Measure lane load",
            cx,
            move |p| queries::load(&recording, t0, t1, LOAD_BUCKETS, p),
            |v: &mut Self| &mut v.load,
        );
        match self.selected {
            Some(Selected::Recorded(job)) => {
                let recording = Arc::clone(&self.recording);
                self.details.ensure(
                    (job.track, job.scope_id),
                    "Read job",
                    cx,
                    move |_| queries::details(&recording, job).map(Some),
                    |v: &mut Self| &mut v.details,
                );
            }
            _ => self.details.reset(),
        }
    }

    // ---- loading ------------------------------------------------------------

    /// Take what the last paint was missing and load it in the background,
    /// one batch at a time; the newest paint's wishes replace the queue.
    pub(super) fn request(&mut self, missing: Vec<Request>, cx: &mut Context<Self>) {
        self.wanted = missing;
        self.load_next(cx);
    }

    pub(super) fn load_next(&mut self, cx: &mut Context<Self>) {
        if self.loader.is_some() || self.wanted.is_empty() {
            return;
        }
        let batch: Vec<Request> = self
            .wanted
            .drain(..self.wanted.len().min(LOAD_BATCH))
            .collect();
        let recording = Arc::clone(&self.recording);
        self.loader = Some(cx.in_task(
            TaskDescription::new("Load build spans", "nebula", TaskDuration::Short),
            move |_| {
                let mut failed = None;
                for request in &batch {
                    if let Err(e) = recording.load(request) {
                        failed = Some(e.to_string());
                    }
                }
                failed
            },
            |this: &mut Self, failed, cx| {
                this.loader = None;
                if let Some(e) = failed {
                    // A block that cannot be read would be asked for again
                    // on every paint: say so and stop asking.
                    tracing::error!("nebula: cannot read the recording: {e}");
                    this.wanted.clear();
                    return;
                }
                this.load_next(cx);
                cx.notify();
            },
        ));
    }
}
