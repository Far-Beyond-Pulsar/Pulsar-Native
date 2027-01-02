//! The Nebula window: the saved sessions, and one of them on screen
//! ([`crate::view`]). It opens on the session this editor is recording, when
//! it has built something.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder;
use gpui::*;
use profiling_store::Recording;
use rust_i18n::t;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, TitleBar};
use ui_common::chrome::{self, Severity};
use ui_common::in_task::InTask as _;
use ui_common::tokens;

#[cfg(feature = "cluster")]
use crate::cluster::ClusterView;
use crate::library::{self, Saved};
use crate::live;
use crate::view::{SessionEvent, SessionView};

mod start_screen;

/// How often the start screen lists the saved sessions again.
const LIST_REFRESH: Duration = Duration::from_secs(1);

pub struct NebulaWindow {
    /// The shown session, when there is one.
    session: Option<(Entity<SessionView>, Subscription)>,
    /// The cluster, while it is shown instead of a session.
    #[cfg(feature = "cluster")]
    cluster: Option<(Entity<ClusterView>, Subscription)>,
    /// A session to give the keyboard to at the next render.
    focus_session: bool,
    opening: Option<(PathBuf, Task<()>)>,
    /// The project's saved sessions, newest first.
    saved: Vec<Saved>,
    /// The live session was opened or passed over: do not jump to it again.
    offered_live: bool,
    /// Why the last open failed.
    error: Option<String>,
    _refresh: Task<()>,
}

fn list() -> Vec<Saved> {
    library::recordings(engine_state::get_project_path().as_deref())
}

impl NebulaWindow {
    pub fn new(cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let refresh = cx.spawn(async move |this, cx| loop {
                let saved = cx.background_executor().spawn(async { list() }).await;
                let listed = this.update(cx, |this: &mut Self, cx| this.listed(saved, cx));
                if listed.is_err() {
                    break;
                }
                cx.background_executor().timer(LIST_REFRESH).await;
            });
            Self {
                session: None,
                #[cfg(feature = "cluster")]
                cluster: None,
                focus_session: false,
                opening: None,
                saved: Vec::new(),
                offered_live: false,
                error: None,
                _refresh: refresh,
            }
        })
    }

    fn listed(&mut self, saved: Vec<Saved>, cx: &mut Context<Self>) {
        if !self.offered_live && self.session.is_none() && self.opening.is_none() {
            if let Some(path) = live::recorder().and_then(|r| r.path()) {
                self.open_recording(path, cx);
            }
        }
        if self.saved != saved {
            self.saved = saved;
        }
        // The rows also say how long ago each was written.
        if self.session.is_none() {
            cx.notify();
        }
    }

    fn open_picker(&mut self, cx: &mut Context<Self>) {
        use ui_common::file_picker::{pick, Options, Scope, Selection};
        let mut options = Options::new(
            Scope::Unsandboxed,
            Selection::files([profiling_store::EXTENSION]),
        );
        options.start_directory =
            engine_state::get_project_path().map(|project| library::builds_dir(Some(&project)));
        let picked = pick("Open build session", options, cx);
        cx.spawn(async move |this, cx| {
            if let Some(path) = picked.await.and_then(|paths| paths.into_iter().next()) {
                let _ = this.update(cx, |this, cx| this.open_recording(path, cx));
            }
        })
        .detach();
    }

    #[cfg(feature = "cluster")]
    /// Show the cluster that the settings or the environment name.
    pub fn show_cluster(&mut self, cx: &mut Context<Self>) {
        self.offered_live = true;
        let view = cx.new(ClusterView::new);
        let events = cx.subscribe(&view, |this: &mut Self, _, event: &SessionEvent, cx| {
            if *event == SessionEvent::Start {
                this.cluster = None;
                this.session = None;
                cx.notify();
            }
        });
        self.cluster = Some((view, events));
        cx.notify();
    }

    /// Open a session in the background.
    pub fn open_recording(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.offered_live = true;
        let work = {
            let path = path.clone();
            move |_: &editor_task_queue::TaskContext| library::open(&path)
        };
        let task = cx.in_task(
            TaskDescription::new("Open build session", "nebula", TaskDuration::Long),
            work,
            |this: &mut Self, result: Result<Arc<Recording>, String>, cx| {
                this.opening = None;
                match result {
                    Ok(recording) => this.show(recording, cx),
                    Err(e) => {
                        tracing::error!("nebula: {e}");
                        this.error = Some(e);
                    }
                }
                cx.notify();
            },
        );
        self.opening = Some((path, task));
        cx.notify();
    }

    fn show(&mut self, recording: Arc<Recording>, cx: &mut Context<Self>) {
        self.error = None;
        #[cfg(feature = "cluster")]
        {
            self.cluster = None;
        }
        let recorder = live::recorder().cloned();
        let view = cx.new(|cx| SessionView::new(recording, recorder, cx));
        let events = cx.subscribe(&view, |this: &mut Self, _, event: &SessionEvent, cx| {
            match event {
                SessionEvent::Start => this.session = None,
                SessionEvent::Open => this.open_picker(cx),
                #[cfg(feature = "cluster")]
                SessionEvent::Cluster => this.show_cluster(cx),
            }
            cx.notify();
        });
        self.session = Some((view, events));
        self.focus_session = true;
    }

    fn file_name(path: &Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

impl Render for NebulaWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_session) {
            if let Some((view, _)) = &self.session {
                window.focus(&view.focus_handle(cx), cx);
            }
        }
        let body: AnyElement = match &self.session {
            Some((view, _)) => view.clone().into_any_element(),
            None => self.start_screen(cx),
        };
        #[cfg(feature = "cluster")]
        let body = match &self.cluster {
            Some((view, _)) => view.clone().into_any_element(),
            None => body,
        };
        let theme = cx.theme();
        // The cluster's errors, when what is open shows the cluster.
        #[cfg(feature = "cluster")]
        let of_cluster = match (&self.cluster, &self.session) {
            (Some((view, _)), _) => Some(view.read(cx).errors()),
            (None, Some((view, _))) => view.read(cx).cluster_errors(cx),
            (None, None) => None,
        };
        #[cfg(not(feature = "cluster"))]
        let of_cluster: Option<usize> = None;
        let errors = of_cluster.unwrap_or(0);
        let subtitle = self
            .session
            .as_ref()
            .filter(|_| of_cluster.is_none())
            .map(|(v, _)| Self::file_name(v.read(cx).recording().path()))
            .or_else(|| {
                let (path, _) = self.opening.as_ref()?;
                Some(format!("Opening {}…", Self::file_name(path)))
            });
        v_flex()
            .id("nebula-window")
            .size_full()
            .bg(theme.background)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_2()
                        .items_baseline()
                        .flex_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(if of_cluster.is_some() {
                                    "Build cluster".to_owned()
                                } else {
                                    t!("Nebula.Title").to_string()
                                }),
                        )
                        .when(errors > 0, |bar| {
                            let said = if errors == 1 { "error" } else { "errors" };
                            bar.child(
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child(Icon::new(IconName::CircleX).size(tokens::ICON_ROW))
                                    .child(format!("{errors} {said}")),
                            )
                        })
                        .when_some(subtitle, |bar, subtitle| {
                            bar.child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(subtitle),
                            )
                        }),
                ),
            )
            .when_some(self.error.clone(), |page, error| {
                page.child(chrome::message(Severity::Error, error, cx))
            })
            .child(div().flex_1().min_h_0().overflow_hidden().child(body))
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for NebulaWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "NebulaWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1500.0, 950.0)
    }

    fn build(_: (), _: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
        NebulaWindow::new(cx)
    }
}
