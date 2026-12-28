//! The profiler window: the start screen, the running recording, opening a
//! recording, and the session screen ([`crate::view`]).
//!
//! Opening, converting, finishing and exporting run as editor tasks; the UI
//! thread only shows their progress.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder;
use gpui::*;
use profiling::remote::TargetInfo;
use profiling_store::{Progress, Recording};
use rust_i18n::t;
use ui::{button::Button, checkbox::Checkbox, h_flex, v_flex, ActiveTheme, IconName, TitleBar};
use ui_common::in_task::InTask as _;

use crate::recorder;
use crate::view::{SessionEvent, SessionView};

mod start_screen;

use start_screen::{KindFilter, SessionFile};

/// How often the start screen re-lists profilable processes, and the record
/// screen refreshes its numbers.
const TARGET_REFRESH: Duration = Duration::from_secs(1);
const RECORDING_REFRESH: Duration = Duration::from_millis(250);

/// A recording being opened.
struct Opening {
    path: PathBuf,
    progress: Arc<Progress>,
    _task: Task<()>,
}

pub struct FlamegraphWindow {
    /// The loaded session, when there is one.
    session: Option<(Entity<SessionView>, Subscription)>,
    opening: Option<Opening>,
    /// A recording this window started or sees running.
    is_profiling: bool,
    /// A recording that was opened, whose view the next render makes (a view
    /// needs the window).
    pending_session: Option<Arc<Recording>>,
    /// Writing the recording's last chunks and index.
    saving: Option<Task<()>>,
    /// The running recording records another process.
    remote_recording: bool,
    /// "Uncap frame rate while recording": lifts the engine's frame-rate target and
    /// vsync for the duration of the next recording.
    uncap_frame_rate: bool,
    /// "Capture video memory": per-frame video totals and every allocation.
    capture_memory: bool,
    /// Other profilable processes on this machine (games, other editors),
    /// refreshed every second (`profiling::remote`).
    targets: Vec<TargetInfo>,
    /// The process to record: `None` is this editor, in-process.
    selected_target: Option<u32>,
    /// What the current (or last) recording records.
    recording_label: String,
    /// Why the last start, open or export failed.
    start_error: Option<String>,
    /// Outcome of the last export.
    export_status: Option<String>,
    /// Start screen: filters the target list by name, project or pid.
    search: Entity<ui::input::InputState>,
    /// Start screen: which kinds of target are listed.
    kind_filter: KindFilter,
    /// Stop the next recording on its own after this many seconds.
    auto_stop_secs: Option<u64>,
    /// Saved sessions of the current project, newest first.
    recent_sessions: Vec<SessionFile>,
    /// What the last scan showed ([`start_screen::shown`]).
    scan_shown: Vec<String>,
    /// When the target list was last refreshed.
    last_refresh: std::time::Instant,
    /// Bumped per recording, so a pending auto-stop only stops its own.
    recording_session: u64,
    _refresh_targets: Task<()>,
}

impl Drop for FlamegraphWindow {
    fn drop(&mut self) {
        // Closing the window mid-recording must not leave the engine uncapped.
        profiling::set_uncap_frame_rate(false);
        gpui::render_stats::set_uncapped_presentation(false);
    }
}

impl FlamegraphWindow {
    pub fn new(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let refresh = cx.spawn(async move |this, cx| loop {
                let busy = this
                    .update(cx, |window: &mut FlamegraphWindow, _| window.is_profiling)
                    .unwrap_or(false);
                let wait = if busy {
                    RECORDING_REFRESH
                } else {
                    TARGET_REFRESH
                };
                cx.background_executor().timer(wait).await;
                let listing = cx
                    .background_executor()
                    .spawn(async { start_screen::scan() })
                    .await;
                if this
                    .update(cx, |window: &mut FlamegraphWindow, cx| {
                        window.apply_scan(listing, cx)
                    })
                    .is_err()
                {
                    break;
                }
            });
            let search = cx.new(|cx| {
                ui::input::InputState::new(window, cx)
                    .placeholder(t!("Flamegraph.SearchTargets").to_string())
            });
            cx.observe(&search, |_, _, cx| cx.notify()).detach();

            let mut this = Self {
                session: None,
                pending_session: None,
                opening: None,
                is_profiling: recorder::running().is_some(),
                saving: None,
                remote_recording: false,
                uncap_frame_rate: false,
                capture_memory: false,
                targets: Vec::new(),
                selected_target: None,
                recording_label: String::new(),
                start_error: None,
                export_status: None,
                search,
                kind_filter: KindFilter::All,
                auto_stop_secs: None,
                recent_sessions: Vec::new(),
                scan_shown: Vec::new(),
                last_refresh: std::time::Instant::now(),
                recording_session: 0,
                _refresh_targets: refresh,
            };
            this.refresh_now(cx);
            this
        })
    }

    /// Push the "uncap frame rate" choice to the engine: on only while a recording
    /// is running with the box ticked. Sets both halves of the cap: the Helio
    /// render thread's frame pacer, and vsync on the window swapchain.
    fn apply_frame_rate_cap(&self) {
        // A remote target lifts its own cap (the option travels with the
        // recording request); this editor stays as it is.
        let local = !self.remote_recording;
        let uncapped = self.is_profiling && self.uncap_frame_rate && local;
        profiling::set_uncap_frame_rate(uncapped);
        gpui::render_stats::set_uncapped_presentation(uncapped);
    }

    fn apply_scan(
        &mut self,
        (targets, sessions): (Vec<TargetInfo>, Vec<SessionFile>),
        cx: &mut Context<Self>,
    ) {
        let running = recorder::running();
        let was_profiling = self.is_profiling;
        if self.is_profiling && running.is_none() && self.saving.is_none() {
            // A recording the MCP tools stopped is over here too.
            self.is_profiling = false;
            profiling::set_uncap_frame_rate(false);
            gpui::render_stats::set_uncapped_presentation(false);
        } else if !self.is_profiling {
            // One the MCP tools started shows here.
            if let Some(r) = &running {
                self.is_profiling = true;
                self.recording_label = r.label.clone();
                self.remote_recording = r.remote;
            }
        }
        let shown = start_screen::shown(&targets, &sessions);
        // While recording the screen shows live counts.
        let changed = shown != self.scan_shown || was_profiling || self.is_profiling;
        self.scan_shown = shown;
        self.recent_sessions = sessions;
        self.last_refresh = std::time::Instant::now();
        self.set_targets(targets);
        if changed {
            cx.notify();
        }
    }

    /// Re-list targets and sessions now (the refresh button).
    fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.in_task(
            TaskDescription::new("List profiling targets", "profiler", TaskDuration::Short),
            |_| start_screen::scan(),
            |this: &mut Self, listing, cx| this.apply_scan(listing, cx),
        )
        .detach();
    }

    fn set_targets(&mut self, targets: Vec<TargetInfo>) {
        self.targets = targets;
        // A selected process that exited falls back to this editor.
        if let Some(pid) = self.selected_target {
            if !self.targets.iter().any(|t| t.pid == pid) && !self.is_profiling {
                self.selected_target = None;
            }
        }
    }

    fn selected_target(&self) -> Option<&TargetInfo> {
        let pid = self.selected_target?;
        self.targets.iter().find(|t| t.pid == pid)
    }

    fn selected_label(&self) -> String {
        match self.selected_target() {
            Some(target) => target_label(&target.name, target.pid),
            None => t!("Flamegraph.ThisEditor").to_string(),
        }
    }

    fn start_profiling(&mut self, cx: &mut Context<Self>) {
        if self.is_profiling {
            return;
        }
        self.start_error = None;
        self.export_status = None;
        // This editor records in-process; any other target through its
        // shared-memory ring. The recorder is shared with the MCP tools.
        let options = recorder::BeginOptions {
            uncap_frame_rate: self.uncap_frame_rate,
            capture_memory: self.capture_memory,
        };
        let started = match recorder::begin(
            self.selected_target().cloned(),
            options,
            recorder::Origin::Window,
        ) {
            Ok(started) => started,
            Err(error) => {
                self.start_error = Some(t!("Flamegraph.StartFailed", error => error).to_string());
                cx.notify();
                return;
            }
        };
        self.recording_label = self.selected_label();
        self.remote_recording = started.remote;
        self.is_profiling = true;
        self.session = None;
        self.apply_frame_rate_cap();
        self.recording_session += 1;
        if let Some(secs) = self.auto_stop_secs {
            let session = self.recording_session;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(secs))
                    .await;
                let _ = this.update(cx, |window: &mut FlamegraphWindow, cx| {
                    if window.is_profiling && window.recording_session == session {
                        window.stop_profiling(cx);
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn stop_profiling(&mut self, cx: &mut Context<Self>) {
        if !self.is_profiling || self.saving.is_some() {
            return;
        }
        self.saving = Some(cx.in_task(
            TaskDescription::new("Finish profile recording", "profiler", TaskDuration::Short),
            |_| recorder::finish(),
            |this: &mut Self, result, cx| {
                this.saving = None;
                this.is_profiling = false;
                match result {
                    Ok(done) => {
                        tracing::info!(
                            "profiler: recorded {} for {:.0} s: {} events",
                            done.label,
                            done.seconds,
                            done.events
                        );
                        if done.lost > 0 {
                            this.start_error = Some(format!(
                                "{} records were lost while recording: the timeline marks where",
                                crate::view::count(done.lost)
                            ));
                        }
                        if let Some(e) = done.save_error {
                            this.start_error = Some(format!("The recording is incomplete: {e}"));
                        }
                        if let Some(path) = done.path {
                            this.open_recording(path, cx);
                        }
                    }
                    Err(e) => tracing::debug!("profiler: {e}"),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn open_picker(&mut self, cx: &mut Context<Self>) {
        use ui_common::file_picker::{pick, Options, Scope, Selection};
        let mut options = Options::new(
            Scope::Unsandboxed,
            Selection::files([profiling_store::EXTENSION, crate::library::LEGACY_EXTENSION]),
        );
        options.start_directory =
            engine_state::get_project_path().map(|path| crate::library::recordings_dir(&path));
        let picked = pick("Open profiling recording", options, cx);
        cx.spawn(async move |this, cx| {
            if let Some(path) = picked.await.and_then(|paths| paths.into_iter().next()) {
                let _ = this.update(cx, |this, cx| this.open_recording(path, cx));
            }
        })
        .detach();
    }

    /// Open a recording in the background, converting an SQLite one first.
    pub fn open_recording(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(opening) = &self.opening {
            opening
                .progress
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let progress = Arc::new(Progress::default());
        let title = if crate::library::is_legacy(&path) {
            "Convert profiling recording"
        } else {
            "Open profiling recording"
        };
        let work = {
            let path = path.clone();
            let progress = Arc::clone(&progress);
            move |_: &editor_task_queue::TaskContext| crate::library::open(&path, &progress)
        };
        let task = cx.in_task(
            TaskDescription::new(title, "profiler", TaskDuration::Long),
            work,
            |this: &mut Self, result: Result<Option<Arc<Recording>>, String>, cx| {
                this.opening = None;
                match result {
                    Ok(Some(recording)) => {
                        this.start_error = None;
                        this.show(recording, cx);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::error!("profiler: {e}");
                        this.start_error = Some(e);
                    }
                }
                cx.notify();
            },
        );
        self.opening = Some(Opening {
            path,
            progress,
            _task: task,
        });
        cx.notify();
    }

    fn show(&mut self, recording: Arc<Recording>, cx: &mut Context<Self>) {
        self.session = None;
        self.pending_session = Some(recording);
        cx.notify();
    }

    fn session_event(&mut self, event: SessionEvent, cx: &mut Context<Self>) {
        match event {
            SessionEvent::NewRecording => {
                self.session = None;
                self.export_status = None;
                self.refresh_now(cx);
            }
            SessionEvent::Open => self.open_picker(cx),
            SessionEvent::ExportCsv => self.export(ExportKind::StatsCsv, cx),
            SessionEvent::ExportChromeTrace => self.export(ExportKind::ChromeTrace, cx),
        }
        cx.notify();
    }

    fn export(&mut self, kind: ExportKind, cx: &mut Context<Self>) {
        let Some((view, _)) = &self.session else {
            return;
        };
        let recording = Arc::clone(view.read(cx).recording());
        let dialog = match kind {
            ExportKind::StatsCsv => rfd::AsyncFileDialog::new()
                .set_title("Export function statistics")
                .add_filter("CSV", &["csv"])
                .set_file_name("profile-statistics.csv"),
            ExportKind::ChromeTrace => rfd::AsyncFileDialog::new()
                .set_title("Export Chrome trace")
                .add_filter("Chrome trace", &["json"])
                .set_file_name("profile-trace.json"),
        };
        cx.spawn(async move |this, cx| {
            let Some(file) = dialog.save_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.export_status = Some("Exporting…".into());
                cx.in_task(
                    TaskDescription::new("Export profile", "profiler", TaskDuration::Long),
                    move |_| {
                        let result = match kind {
                            ExportKind::StatsCsv => {
                                crate::export::write_stats_csv(&recording, &path)
                            }
                            ExportKind::ChromeTrace => {
                                crate::export::write_chrome_trace(&recording, &path)
                            }
                        };
                        match result {
                            Ok(()) => format!("Exported to {}", path.display()),
                            Err(e) => {
                                tracing::error!("profiler export to {}: {e}", path.display());
                                format!("Export failed: {e}")
                            }
                        }
                    },
                    |this: &mut Self, status, cx| {
                        this.export_status = Some(status);
                        cx.notify();
                    },
                )
                .detach();
                cx.notify();
            });
        })
        .detach();
    }

    fn render_recording(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let running = recorder::running();
        let stats = running
            .as_ref()
            .map(|r| r.stats.clone())
            .unwrap_or_default();
        let saving = self.saving.is_some() || running.as_ref().is_some_and(|r| r.saving);
        let row = |label: String, value: String| {
            h_flex()
                .justify_between()
                .gap_6()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(value),
                )
        };
        let written = stats.written;
        let panel = v_flex()
            .w(px(380.0))
            .gap_3()
            .px_8()
            .py_6()
            .rounded(theme.radius)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_xl()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().size(px(10.0)).rounded_full().bg(theme.danger))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.danger)
                            .child(if saving {
                                "Writing the recording…".to_string()
                            } else {
                                t!("Flamegraph.CollectingData").to_string()
                            }),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(self.recording_label.clone()),
            )
            .child(row(
                "Time".into(),
                format!("{:.0} s", running.as_ref().map_or(0.0, |r| r.seconds)),
            ))
            .child(row(
                t!("Flamegraph.SpansCollected").to_string(),
                crate::view::count(written.events),
            ))
            .child(row("Frames".into(), crate::view::count(written.frames)))
            .child(row(
                t!("Flamegraph.Threads").to_string(),
                written.lanes.to_string(),
            ))
            .child(row(
                "On disk".into(),
                crate::view::time::bytes(written.bytes),
            ))
            .when(written.allocations > 0, |panel| {
                panel.child(row(
                    "Video allocation records".into(),
                    crate::view::count(written.allocations),
                ))
            })
            .when(written.lost > 0, |panel| {
                panel.child(div().text_sm().text_color(theme.danger).child(format!(
                    "⚠ {} records lost: the recorder is not keeping up",
                    crate::view::count(written.lost)
                )))
            })
            .when(stats.target_lost, |panel| {
                panel.child(
                    div()
                        .text_sm()
                        .text_color(theme.warning)
                        .child("The recorded process stopped responding."),
                )
            })
            .when_some(stats.error.clone(), |panel, error| {
                panel.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .when(!saving, |panel| {
                panel.child(
                    Button::new("stop-recording-btn")
                        .w_full()
                        .label(t!("Flamegraph.StopRecording").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.stop_profiling(cx))),
                )
            });
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
            .into_any_element()
    }

    fn render_opening(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let opening = self.opening.as_ref()?;
        let theme = cx.theme();
        let fraction = opening.progress.fraction();
        let name = opening
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let converting = crate::library::is_legacy(&opening.path);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.background.opacity(0.85))
                .occlude()
                .child(
                    v_flex()
                        .w(px(420.0))
                        .gap_3()
                        .p_6()
                        .rounded(theme.radius)
                        .bg(theme.popover)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.foreground)
                                .child(if converting {
                                    format!("Converting {name} to the indexed format (once)…")
                                } else {
                                    format!("Opening {name}…")
                                }),
                        )
                        .when(converting, |panel| {
                            panel.child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded(px(3.0))
                                    .bg(theme.secondary)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(fraction.clamp(0.0, 1.0)))
                                            .rounded(px(3.0))
                                            .bg(theme.progress_bar),
                                    ),
                            )
                        })
                        .child(
                            Button::new("cancel-open")
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(opening) = this.opening.take() {
                                        opening
                                            .progress
                                            .cancel
                                            .store(true, std::sync::atomic::Ordering::Relaxed);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy)]
enum ExportKind {
    StatsCsv,
    ChromeTrace,
}

impl Render for FlamegraphWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(recording) = self.pending_session.take() {
            let view = cx.new(|cx| SessionView::new(recording, window, cx));
            let events = cx.subscribe(&view, |this: &mut Self, _, event: &SessionEvent, cx| {
                this.session_event(*event, cx)
            });
            window.focus(&view.focus_handle(cx), cx);
            self.session = Some((view, events));
        }
        let body: AnyElement = if self.is_profiling {
            self.render_recording(cx)
        } else if let Some((view, _)) = &self.session {
            view.clone().into_any_element()
        } else {
            self.render_start_screen(cx)
        };
        let opening = self.render_opening(cx);
        let theme = cx.theme();
        let subtitle = self.session.as_ref().and_then(|(v, _)| {
            let view = v.read(cx);
            let recording = view.recording();
            let totals = &recording.totals;
            let name = recording.path().file_name()?.to_string_lossy();
            Some(format!(
                "{name} · {} events · {:.1} s",
                crate::view::tables::count(totals.events),
                (totals.t_max - totals.t_min) as f64 / 1.0e9
            ))
        });
        let notice = self
            .export_status
            .clone()
            .or_else(|| self.session.as_ref().and(self.start_error.clone()));
        v_flex()
            .id("profiler-window")
            .size_full()
            .bg(theme.background)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_2p5()
                        .items_baseline()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.foreground)
                                .child("Profiler"),
                        )
                        .when_some(subtitle, |bar, subtitle| {
                            bar.child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.muted_foreground)
                                    .child(subtitle),
                            )
                        })
                        .child(div().flex_1())
                        .when_some(notice, |bar, notice| {
                            bar.child(
                                div()
                                    .mr_3()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted_foreground)
                                    .child(notice),
                            )
                        }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .relative()
                    .child(body)
                    .when_some(opening, |area, opening| area.child(opening)),
            )
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for FlamegraphWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "FlamegraphWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1500.0, 950.0)
    }

    fn build(_: (), window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
        FlamegraphWindow::new(window, cx)
    }
}

/// Longest process name shown in a target's label: the label is the Record
/// button's text, which does not shorten itself.
const MAX_TARGET_NAME: usize = 24;

fn target_label(name: &str, pid: u32) -> String {
    if name.chars().count() <= MAX_TARGET_NAME {
        return format!("{name} (pid {pid})");
    }
    let kept: String = name.chars().take(MAX_TARGET_NAME - 1).collect();
    format!("{}… (pid {pid})", kept.trim_end())
}

#[cfg(test)]
mod target_label_tests {
    use super::target_label;

    #[test]
    fn a_long_process_name_is_shortened_and_keeps_its_pid() {
        assert_eq!(target_label("game", 7), "game (pid 7)");
        let label = target_label(&"a_very_long_game_name_".repeat(3), 12345);
        assert!(label.ends_with("… (pid 12345)"), "{label}");
        assert!(label.chars().count() < 40);
    }
}
