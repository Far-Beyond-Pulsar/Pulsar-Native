//! The join screen: [`JoinScreen`] state and what its buttons do. Drawing is in
//! [`view`], [`list`] and [`detail`].

mod detail;
pub mod diff_viewer;
mod kit;
mod list;
mod mode_choice;
mod notices;
pub mod read_only_banner;
#[cfg(test)]
mod tests;
mod view;
pub mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::sync_plan::{Choice, Side, SyncPlan};
use gpui::prelude::*;
use gpui::*;
use ui_common::in_task::InTask as _;

use crate::utils::backend::{Applied, JoinBackend, SessionIdentity, SyncProgress};
use crate::utils::model::JoinModel;
use crate::utils::summary::Summary;
use diff_viewer::{DiffViewer, PreparedDiff};
use engine_fs::sync::SyncMode;

/// Files larger than this are compared by size and time, not line by line.
pub(crate) const MAX_TEXT: u64 = 1024 * 1024;

/// Editor task category of the join's work.
const CATEGORY: &str = "session";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The plan is being made.
    Comparing,
    /// The first connection: how this copy follows the host is not chosen yet.
    ChooseMode,
    /// Waiting for the person.
    Review,
    Applying(SyncProgress),
    /// Comparing or syncing failed; editing stays blocked.
    Failed(String),
    /// Synced: editing is allowed.
    Done,
    /// The person left the session.
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinEvent {
    Finished,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Conflicts,
    Everything,
}

/// What the right pane shows for the selected file.
pub(crate) enum Detail {
    Loading,
    Diff,
    /// No line diff; why.
    NoDiff(String),
}

enum Loaded {
    Diff(PreparedDiff),
    NoDiff(String),
}

enum Message {
    Progress(SyncProgress),
    Finished(Result<Applied, String>),
}

pub struct JoinScreen {
    backend: Arc<dyn JoinBackend>,
    pub(crate) identity: SessionIdentity,
    /// Before a mode is chosen: what joining would do, and the held plan.
    pub(crate) summary: Summary,
    held_plan: SyncPlan,
    pub(crate) phase: Phase,
    pub(crate) model: Option<JoinModel>,
    pub(crate) tab: Tab,
    pub(crate) selected: Option<usize>,
    pub(crate) detail: Detail,
    /// Shown above the list: files changed while syncing, or a sync was stopped.
    pub(crate) notice: Option<SharedString>,
    pub(crate) diff: Entity<DiffViewer>,
    pub(crate) scroll: UniformListScrollHandle,
    pub(crate) scrollbar: ui::scroll::ScrollbarState,
    plan_task: Option<Task<()>>,
    pub(crate) plan_task_running: bool,
    /// The mode highlighted at the first connection.
    pub(crate) picked: SyncMode,
    mode: SyncMode,
    mode_chosen: bool,
    diff_task: Option<Task<()>>,
    apply_task: Option<Task<()>>,
    cancel: Arc<AtomicBool>,
}

impl EventEmitter<JoinEvent> for JoinScreen {}

impl JoinScreen {
    pub fn new(
        backend: Arc<dyn JoinBackend>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| DiffViewer::bare("HOST'S", "YOURS", cx));
        // Closing the screen before it is done gives the join up.
        cx.on_release(|this: &mut Self, _| {
            if !matches!(this.phase, Phase::Done | Phase::Left) {
                this.cancel.store(true, Ordering::Release);
                this.backend.leave();
            }
        })
        .detach();
        let mut this = Self {
            identity: backend.identity(),
            summary: Summary::default(),
            held_plan: SyncPlan::default(),
            backend,
            phase: Phase::Comparing,
            model: None,
            tab: Tab::Conflicts,
            selected: None,
            detail: Detail::Loading,
            notice: None,
            diff,
            scroll: UniformListScrollHandle::new(),
            scrollbar: Default::default(),
            plan_task: None,
            plan_task_running: false,
            picked: SyncMode::default(),
            mode: SyncMode::Merge,
            mode_chosen: true,
            diff_task: None,
            apply_task: None,
            cancel: Arc::default(),
        };
        this.start(cx);
        this
    }

    /// Ask for the mode on the first connection; otherwise go on.
    fn start(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Comparing;
        let backend = self.backend.clone();
        self.plan_task = Some(cx.in_task(
            TaskDescription::new("Read the sync mode", CATEGORY, TaskDuration::Short),
            move |_| backend.mode(),
            |this, mode, cx| {
                match mode {
                    // The join waits: compare, and show what it would do.
                    None => {
                        this.mode_chosen = false;
                        this.compare(cx);
                    }
                    Some(mode) => this.follow(mode, cx),
                }
                cx.notify();
            },
        ));
    }

    fn offer_modes(&mut self, plan: SyncPlan) {
        self.summary = Summary::of(&plan);
        self.held_plan = plan;
        self.phase = Phase::ChooseMode;
    }

    fn follow(&mut self, mode: SyncMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.mode_chosen = true;
        match mode {
            SyncMode::Merge => self.compare(cx),
            // Nothing to review: the engine takes the host's copy.
            SyncMode::AuthorityLaw => self.run(SyncPlan::default(), Vec::new(), cx),
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn model(&self) -> Option<&JoinModel> {
        self.model.as_ref()
    }

    /// Make (or remake) the plan.
    pub fn compare(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Comparing;
        self.model = None;
        self.selected = None;
        let backend = self.backend.clone();
        self.plan_task = Some(cx.in_task(
            TaskDescription::new(
                "Compare files with the session",
                CATEGORY,
                TaskDuration::Long,
            ),
            move |ctx| {
                ctx.set_phase("Comparing files");
                backend.plan()
            },
            |this, plan, cx| {
                match plan {
                    Ok(plan) if this.mode_chosen => this.review(plan, cx),
                    Ok(plan) => this.offer_modes(plan),
                    Err(error) => {
                        tracing::warn!(%error, "Could not compare files with the session");
                        this.phase = Phase::Failed(error);
                    }
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// Keep the highlighted mode and go on with it.
    pub fn confirm_mode(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::ChooseMode || self.plan_task_running {
            return;
        }
        self.plan_task_running = true;
        self.notice = None;
        let backend = self.backend.clone();
        let mode = self.picked;
        self.plan_task = Some(cx.try_in_task(
            TaskDescription::new("Set the sync mode", CATEGORY, TaskDuration::Short),
            move |_| backend.set_mode(mode),
            move |this, result, cx| {
                this.plan_task_running = false;
                match result.unwrap_or_else(|failed| Err(failed.to_string())) {
                    Ok(()) if mode == SyncMode::AuthorityLaw => {
                        // The plan shown is the one carried out.
                        this.mode = mode;
                        this.mode_chosen = true;
                        let plan = std::mem::take(&mut this.held_plan);
                        this.run(plan, Vec::new(), cx);
                    }
                    Ok(()) => this.follow(mode, cx),
                    Err(error) => this.phase = Phase::Failed(error),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn review(&mut self, plan: SyncPlan, cx: &mut Context<Self>) {
        let model = JoinModel::new(plan);
        self.tab = if model.conflicts().is_empty() {
            Tab::Everything
        } else {
            Tab::Conflicts
        };
        let first = model.everything().first().copied();
        self.model = Some(model);
        self.phase = Phase::Review;
        self.selected = None;
        if let Some(first) = first {
            self.select(first, cx);
        }
    }

    pub(crate) fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// The steps the open tab lists.
    pub(crate) fn listed(&self) -> &[usize] {
        match (&self.model, self.tab) {
            (Some(model), Tab::Conflicts) => model.conflicts(),
            (Some(model), Tab::Everything) => model.everything(),
            (None, _) => &[],
        }
    }

    /// Show a file's two sides.
    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(step) = self.model.as_ref().map(|m| m.step(index)) else {
            return;
        };
        self.selected = Some(index);
        let path = step.path.clone();
        let sizes = [step.theirs, step.mine].map(|side| side.map_or(0, |s| s.1));
        let present = [step.theirs.is_some(), step.mine.is_some()];
        if sizes.iter().any(|&size| size > MAX_TEXT) {
            self.diff_task = None;
            self.detail = Detail::NoDiff("Too large to compare line by line.".to_owned());
            cx.notify();
            return;
        }
        self.detail = Detail::Loading;
        let backend = self.backend.clone();
        // Replacing the task drops the previous one, so a slow read cannot
        // overwrite a newer selection.
        self.diff_task = Some(cx.in_task(
            TaskDescription::new("Compare one file", CATEGORY, TaskDuration::Short),
            move |_| {
                let loaded = load(backend.as_ref(), &path, present);
                (path, loaded)
            },
            |this, (path, loaded), cx| {
                this.detail = match loaded {
                    Loaded::Diff(diff) => {
                        this.diff
                            .update(cx, |viewer, cx| viewer.show(&path, &diff, cx));
                        Detail::Diff
                    }
                    Loaded::NoDiff(why) => Detail::NoDiff(why),
                };
                cx.notify();
            },
        ));
        cx.notify();
    }

    pub fn choose(&mut self, index: usize, choice: Option<Choice>, cx: &mut Context<Self>) {
        if let Some(model) = self.model.as_mut() {
            model.choose(index, choice);
            cx.notify();
        }
    }

    /// Settle every conflict `choice` can, or `None` to reopen them all.
    pub fn choose_all(&mut self, choice: Option<Choice>, cx: &mut Context<Self>) {
        if let Some(model) = self.model.as_mut() {
            match choice {
                Some(choice) => {
                    model.choose_all(choice);
                }
                None => model.clear_choices(),
            }
            cx.notify();
        }
    }

    /// Run the accepted plan. Does nothing while a conflict is open.
    pub fn accept(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Review {
            return;
        }
        let Some(plan) = self.model.as_ref().and_then(JoinModel::accepted) else {
            return;
        };
        let choices = self
            .model
            .as_ref()
            .map(JoinModel::choices)
            .unwrap_or_default();
        self.run(plan, choices, cx);
    }

    fn run(&mut self, plan: SyncPlan, choices: Vec<(String, Choice)>, cx: &mut Context<Self>) {
        self.notice = None;
        self.phase = Phase::Applying(SyncProgress {
            files_total: plan.steps.len() as u64,
            ..SyncProgress::default()
        });
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let backend = self.backend.clone();
        // One slot: a progress report replaces the one not yet shown.
        let (tx, rx) = smol::channel::bounded(1);
        editor_task_queue::global().submit(
            TaskDescription::new("Sync project files", CATEGORY, TaskDuration::Long),
            move |ctx| {
                ctx.set_phase("Syncing files");
                let report = |progress: SyncProgress| {
                    if ctx.is_cancelled() {
                        cancel.store(true, Ordering::Release);
                    }
                    ctx.report_progress(progress.fraction(), progress.current.clone());
                    let _ = tx.force_send(Message::Progress(progress));
                };
                let result = backend.apply(plan, choices, &report, &cancel);
                let failed = result.as_ref().err().cloned();
                let _ = tx.force_send(Message::Finished(result));
                failed.map_or(Ok(()), Err)
            },
        );
        self.apply_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                let finished = matches!(message, Message::Finished(_));
                let alive = this.update(cx, |this, cx| this.receive(message, cx));
                if finished || alive.is_err() {
                    return;
                }
            }
            // The task ended without a result: it panicked.
            let _ = this.update(cx, |this, cx| {
                this.phase = Phase::Failed("The sync stopped unexpectedly".to_owned());
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn replan(&mut self, plan: SyncPlan, cx: &mut Context<Self>) {
        let stopped = self.cancel.load(Ordering::Acquire);
        // Conflicts are asked about in either mode.
        let asks = self.mode == SyncMode::Merge || plan.conflicts().next().is_some();
        match (asks, stopped) {
            (true, _) => {
                self.notice = Some(if stopped {
                    "Sync stopped. Review the plan and accept again.".into()
                } else {
                    "Files changed while syncing. Review the plan again.".into()
                });
                self.review(plan, cx);
            }
            (false, true) => {
                self.notice = Some("Sync stopped. Continue to finish it.".into());
                self.picked = SyncMode::AuthorityLaw;
                self.offer_modes(plan);
            }
            // Nothing to ask: the host's copy wins again.
            (false, false) => self.run(plan, Vec::new(), cx),
        }
    }

    fn receive(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Progress(progress) => self.phase = Phase::Applying(progress),
            Message::Finished(Ok(Applied::Done)) => {
                self.phase = Phase::Done;
                cx.emit(JoinEvent::Finished);
            }
            Message::Finished(Ok(Applied::Replan(plan))) => self.replan(plan, cx),
            Message::Finished(Err(error)) => {
                tracing::warn!(%error, "Session sync failed");
                self.phase = Phase::Failed(error);
            }
        }
        cx.notify();
    }

    /// Stop a running sync, back to the review.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Release);
        cx.notify();
    }

    pub(crate) fn stopping(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Give the join up and leave the session.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Done | Phase::Left) {
            return;
        }
        self.cancel.store(true, Ordering::Release);
        self.backend.leave();
        self.phase = Phase::Left;
        cx.emit(JoinEvent::Left);
        cx.notify();
    }
}

/// Read both sides of `path` and diff them; `present` says which exist
/// (theirs, mine).
fn load(backend: &dyn JoinBackend, path: &str, present: [bool; 2]) -> Loaded {
    let mut texts = [String::new(), String::new()];
    for (i, side) in [Side::Theirs, Side::Mine].into_iter().enumerate() {
        if !present[i] {
            continue;
        }
        let bytes = match backend.read(path, side) {
            Ok(bytes) => bytes.unwrap_or_default(),
            Err(error) => return Loaded::NoDiff(format!("Could not read the file: {error}")),
        };
        // The file may have grown since the plan was made.
        if bytes.len() as u64 > MAX_TEXT {
            return Loaded::NoDiff("Too large to compare line by line.".to_owned());
        }
        match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => texts[i] = text,
            _ => return Loaded::NoDiff("Binary file: compare the sizes and times.".to_owned()),
        }
    }
    let [theirs, mine] = texts;
    Loaded::Diff(PreparedDiff::compute(&theirs, &mine))
}
