//! The connected cluster, as its web page (`nebula-web`) shows it, with what
//! this editor knows of its own builds: an overview, the lanes of each machine,
//! figures, plugins, what is wrong, and a log. [`watch`] asks in the
//! background; nothing here blocks.

mod here;
mod lanes;
mod log;
mod model;
mod pages;
mod parts;
mod time;
mod watch;

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_nebula::proto::BuildId;
use ui::button::{Button, ButtonVariants as _};
use ui::input::InputState;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use crate::view::style::SERIES;
use crate::view::{now_ns, SessionEvent};
use lanes::Look;
use log::{Level, Opened};
use model::Data;
use parts::{d, hex, state, tones, USE_LINE};
use watch::{Wants, Watch};

/// How long the watch waits between two askings. A coordinator keeps few
/// finished builds, so a busy cluster must be asked often.
const REFRESH: Duration = Duration::from_millis(500);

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
    /// What is known of the cluster, once it was asked.
    data: Option<Rc<Data>>,
    /// When that was.
    as_of: u64,
    wants: Wants,
    look: Look,
    /// Only the lanes are shown, inside a session.
    embedded: bool,
    level: Level,
    opened: Opened,
    filter: Option<(Entity<InputState>, Subscription)>,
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
            let mut watch = Watch::new();
            loop {
                let Ok(wants) = this.update(cx, |this: &mut Self, _| this.wants.clone()) else {
                    return;
                };
                let (kept, data) = cx
                    .background_executor()
                    .spawn(async move {
                        let data = watch.poll(&wants);
                        (watch, data)
                    })
                    .await;
                watch = kept;
                let told = this.update(cx, |this: &mut Self, cx| this.heard(data, cx));
                if told.is_err() {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
        Self {
            tab: Tab::Overview,
            data: None,
            as_of: 0,
            wants: Wants::default(),
            look: Look::new(),
            embedded: false,
            level: Level::All,
            opened: Opened::Nothing,
            filter: None,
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
        self.look.picked = build.and_then(|id| here::here().name(id));
        cx.notify();
    }

    fn heard(&mut self, data: Data, cx: &mut Context<Self>) {
        if let Some(old) = &self.data {
            self.look.light_up(old, &data);
        }
        if data.lost.is_none() {
            self.as_of = now_ns();
        }
        let picked = self.look.picked.as_deref();
        if picked.is_some_and(|picked| !data.colors.contains_key(picked)) {
            self.look.picked = None;
        }
        self.data = Some(Rc::new(data));
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        // The lanes alone have no log beside them.
        if !self.embedded {
            self.tab = tab;
        }
        cx.notify();
    }

    fn toggle_cell(&mut self, cell: &str, cx: &mut Context<Self>) {
        if !self.wants.cells.remove(cell) {
            self.wants.cells.insert(cell.to_owned());
        }
        cx.notify();
    }

    /// The name, how it is and how many lanes are busy.
    fn toolbar(&self, said: &[(Severity, String)], cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let data = self.data.as_deref();
        let known = data.filter(|data| data.status.is_some());
        let count = |wanted: Severity| said.iter().filter(|(s, _)| *s == wanted).count();
        let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
        let lost = data.is_some_and(|data| data.lost.is_some());
        let many = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let health = if lost {
            state(Severity::Error, "No contact with the cluster", cx)
        } else if known.is_none() {
            state(Severity::Info, "Connecting", cx)
        } else if errors > 0 {
            state(Severity::Error, many(errors, "error"), cx)
        } else if warnings > 0 {
            state(Severity::Warning, many(warnings, "warning"), cx)
        } else {
            state(Severity::Success, "Healthy", cx)
        };
        let (running, slots) = known.map_or((0, 0), Data::use_of_lanes);
        let on = running > 0 && !lost;
        let gauge = div()
            .flex_none()
            .w(d(120.0))
            .h(d(6.0))
            .rounded(d(3.0))
            .overflow_hidden()
            .bg(tone.hover)
            .child(
                div()
                    .h_full()
                    .w(relative(running as f32 / slots.max(1) as f32))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(hex(SERIES[0]), 0.0),
                        linear_color_stop(hex(USE_LINE), 1.0),
                    )),
            );
        let beat = div().flex_none().size(d(8.0)).rounded_full().bg(if on {
            tone.good
        } else {
            hex(0x525252)
        });
        chrome::toolbar(cx)
            .px(d(12.0))
            .gap(d(12.0))
            .child(
                Button::new("nebula-cluster-back")
                    .small()
                    .ghost()
                    .icon(IconName::ArrowLeft)
                    .tooltip("Show recorded sessions")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Start))),
            )
            .child(div().text_base().font_semibold().child("Build cluster"))
            .child(chrome::divider(cx))
            .child(
                health
                    .text_sm()
                    .px(d(10.0))
                    .h(d(24.0))
                    .rounded_full()
                    .border_1()
                    .border_color(tone.border)
                    .bg(tone.surface),
            )
            .child(div().flex_1())
            .when(known.is_some(), |bar| {
                bar.child(
                    h_flex()
                        .gap(d(6.0))
                        .child(
                            div()
                                .text_lg()
                                .font_medium()
                                .font_family(tokens::MONO)
                                .child(running.to_string()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(tone.muted)
                                .child(format!("of {slots} lanes busy")),
                        ),
                )
                .child(gauge)
            })
            .child(
                // A ring around it while something is built.
                div()
                    .flex_none()
                    .p(d(3.0))
                    .rounded_full()
                    .when(on, |el| el.bg(tone.good.opacity(0.25)))
                    .child(beat),
            )
    }

    fn tabs(&self, alerts: usize, cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let (danger, on_danger) = (cx.theme().danger, cx.theme().danger_foreground);
        let data = self.data.as_deref();
        let running = data.map_or(0, |data| data.use_of_lanes().0) as usize;
        let tabs = TABS.map(|(tab, title, icon)| {
            let selected = self.tab == tab;
            let says = match tab {
                Tab::Alerts => alerts,
                Tab::Lanes => running,
                _ => 0,
            };
            h_flex()
                .id(title)
                .flex_none()
                .h(d(32.0))
                .px(d(14.0))
                .gap(d(6.0))
                .border_r_1()
                .border_color(tone.border)
                .cursor_pointer()
                .text_sm()
                .text_color(tone.muted)
                .when(!selected, |el| el.hover(move |s| s.bg(tone.hover)))
                .when(selected, |el| {
                    el.bg(tone.background)
                        .text_color(tone.foreground)
                        .font_medium()
                })
                .child(Icon::new(icon).size(tokens::ICON_BUTTON))
                .child(title)
                .when(says > 0, |el| {
                    el.child(
                        div()
                            .px(d(5.0))
                            .rounded(d(8.0))
                            .text_xs()
                            .font_family(tokens::MONO)
                            .bg(tone.hover)
                            .when(tab == Tab::Alerts, |el| el.bg(danger).text_color(on_danger))
                            .child(says.to_string()),
                    )
                })
                .on_click(cx.listener(move |view, _, _, cx| view.show_tab(tab, cx)))
        });
        h_flex()
            .w_full()
            .flex_none()
            .overflow_hidden()
            .bg(tone.surface)
            .border_b_1()
            .border_color(tone.border)
            .children(tabs)
    }

    fn status_bar(&self, cx: &App) -> Div {
        let bar = chrome::status_bar(cx)
            .px(d(12.0))
            .gap(d(14.0))
            .text_xs()
            .text_color(tones(cx).muted)
            .overflow_hidden()
            .whitespace_nowrap();
        let data = self.data.as_deref();
        let Some(status) = data.and_then(|data| data.status.as_ref()) else {
            return bar.child("Cluster");
        };
        let lost = data.is_some_and(|data| data.lost.is_some());
        let (ended, cached) = data.map_or((0, 0), |data| data.answered);
        bar.child(match &status.cell {
            Some(cell) => format!("Cell {cell}"),
            None if !status.cells.is_empty() => "Root of the cells".to_owned(),
            None => "Cluster".to_owned(),
        })
        .child(format!(
            "Leader {}",
            status.leader.as_deref().unwrap_or("none")
        ))
        .child(format!("Term {}", status.term))
        .child(format!("Plugin set {}", status.set))
        .when(ended > 0, |bar| {
            let share = cached * 100 / ended.max(1);
            bar.child(format!("Cache {share}% hits in this editor's builds"))
        })
        .child(div().flex_1())
        .child(if lost {
            "not updating".to_owned()
        } else {
            format!("as of {}", time::clock(self.as_of))
        })
    }
}

impl Render for ClusterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let data = self.data.clone();
        if let (true, Some(data)) = (self.embedded, &data) {
            return v_flex()
                .size_full()
                .child(div().flex_1().min_h_0().child(self.lanes(data, window, cx)))
                .child(self.status_bar(cx))
                .into_any_element();
        }
        let said = data.as_deref().map(Data::alerts).unwrap_or_default();
        let toolbar = self.toolbar(&said, cx);
        let tabs = self.tabs(said.len(), cx);
        let reached = data.as_deref().is_some_and(|data| data.status.is_some());
        let lost = data.as_deref().and_then(|data| data.lost.clone());
        let body = match (self.tab, &data) {
            (Tab::Alerts, _) => self.alerts_page(said, cx),
            // This machine's lanes go on without the cluster.
            (Tab::Lanes, Some(data)) if reached || !data.jobs.is_empty() => {
                self.lanes(data, window, cx)
            }
            (_, Some(data)) if reached => match self.tab {
                Tab::Overview => self.overview(data, cx),
                Tab::Lanes => self.lanes(data, window, cx),
                Tab::Statistics => self.statistics(data, cx),
                Tab::Plugins => self.plugins(data, cx),
                Tab::Alerts | Tab::Log => self.log(data, window, cx),
            },
            _ => {
                let (title, next) = match lost.clone() {
                    Some(why) => ("No contact with the cluster", why),
                    None => ("Connecting…", String::new()),
                };
                chrome::empty_state(IconName::Server, title, next, cx).into_any_element()
            }
        };
        let stale = lost.is_some() && reached && self.tab != Tab::Alerts;
        let status = self.status_bar(cx);
        v_flex()
            .id("nebula-cluster")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .child(toolbar)
            .child(tabs)
            .when(stale, |view| {
                view.child(chrome::message(
                    Severity::Error,
                    "No contact with the cluster: this is what it last said.",
                    cx,
                ))
            })
            .child(div().flex_1().min_h_0().child(body))
            .child(status)
            .into_any_element()
    }
}
