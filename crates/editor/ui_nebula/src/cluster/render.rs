//! The cluster's tabs. Long lists build only the rows on screen.

use std::collections::BTreeMap;
use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_nebula::proto::wire::{AgentStatus, Verdict};
use ui::button::{Button, ButtonVariants as _};
use ui::scroll::Scrollbar;
use ui::tooltip::Tooltip;
use ui::{
    h_flex, v_flex, ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _,
};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use super::model::{alerts, bars, lanes_of, left_out, synced, tree, Bar, Row};
use super::watch::{LaneJob, Snapshot, HISTORY_NS};
use super::{ClusterView, Tab, TABS};
use crate::view::panels::{fact, figure, heading, meter, SIDE};
use crate::view::style::{ink_on, mix, series_of, unit_of, Palette};
use crate::view::tables::{list, row};
use crate::view::time::{bytes, count, duration};
use crate::view::{now_ns, tab_button, SessionEvent};

/// A state, said by an icon, a colour and a word.
fn state(icon: IconName, color: Hsla, word: &str) -> Div {
    h_flex()
        .gap_1()
        .w_24()
        .flex_none()
        .text_color(color)
        .child(Icon::new(icon).size(tokens::ICON_ROW))
        .child(word.to_owned())
}

fn agent_state(agent: &AgentStatus, cx: &App) -> Div {
    let theme = cx.theme();
    if !agent.alive {
        state(IconName::CircleX, theme.danger, "Lost")
    } else if agent.paused {
        state(IconName::TriangleAlert, theme.warning, "Paused")
    } else {
        state(IconName::CircleCheck, theme.success, "Ready")
    }
}

fn cell_of(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

fn column(text: impl Into<SharedString>) -> Div {
    cell_of(text).flex_none().font_family(tokens::MONO)
}

fn chevron(open: bool) -> Icon {
    let icon = if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    Icon::new(icon).size(tokens::ICON_ROW)
}

/// The width before a lane's line of time.
const GUTTER: Pixels = px(72.0);

/// The number of a lane, on a square. The cluster does not yet say how busy a
/// core is, so the square has no load colour.
fn lane_number(at: usize, label: &str, tag: &str, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let said = SharedString::from(label.to_owned());
    div()
        .id(("nebula-lane-number", at))
        .w(GUTTER)
        .flex_none()
        .flex()
        .justify_center()
        .child(
            h_flex()
                .h_6()
                .w_10()
                .justify_center()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .text_xs()
                .font_family(tokens::MONO)
                .child(tag.to_owned()),
        )
        .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
}

/// A time before now, in the largest units that say it shortly.
fn ago(ns: u64) -> String {
    let seconds = (ns + 500_000_000) / 1_000_000_000;
    match (seconds / 60, seconds % 60) {
        (0, 0) => "now".to_owned(),
        (0, s) => format!("-{s} s"),
        (m, 0) => format!("-{m} min"),
        (m, s) => format!("-{m} min {s} s"),
    }
}

/// What a bar says when it is pointed at: its job, or the jobs that share it.
fn told(bar: &Bar, jobs: &[&LaneJob], now: u64) -> String {
    const LISTED: usize = 12;
    let took = |job: &LaneJob| duration(job.end_ns.unwrap_or(now).saturating_sub(job.since_ns));
    let failed = |job: &LaneJob| if job.failed { " · failed" } else { "" };
    let jobs = &jobs[bar.jobs.clone()];
    if let [job] = jobs {
        // A build of one job is often named after it.
        let build = (job.build != job.title).then(|| format!(" · {}", job.build));
        let step = job.step.map(|s| format!(" · {}", s.name()));
        let running = if job.end_ns.is_none() {
            " · running"
        } else {
            ""
        };
        return format!(
            "{}{} · {}{}{}{running}",
            job.title,
            build.unwrap_or_default(),
            took(job),
            step.unwrap_or_default(),
            failed(job),
        );
    }
    let mut lines = vec![format!("{} jobs. Click to zoom in.", jobs.len())];
    lines.extend(
        jobs.iter()
            .take(LISTED)
            .map(|job| format!("{} · {}{}", job.title, took(job), failed(job))),
    );
    if jobs.len() > LISTED {
        lines.push(format!("and {} more", jobs.len() - LISTED));
    }
    lines.join("\n")
}

/// The spans the lanes can show.
const SPANS: [(&str, u64); 5] = [
    ("30 s", 30 * 1_000_000_000),
    ("2 min", 2 * 60 * 1_000_000_000),
    ("5 min", 5 * 60 * 1_000_000_000),
    ("10 min", 10 * 60 * 1_000_000_000),
    ("30 min", HISTORY_NS),
];
/// The narrowest a click on a shared bar zooms to.
const NEAREST_NS: u64 = 5 * 1_000_000_000;
/// The parts the time axis is cut into.
const TICKS: u64 = 4;

/// A scrolling page of sections.
fn page(id: &'static str, content: Div) -> AnyElement {
    div()
        .id(id)
        .size_full()
        .child(
            v_flex()
                .size_full()
                .child(content)
                .scrollable(ui::scroll::ScrollbarAxis::Vertical),
        )
        .into_any_element()
}

impl ClusterView {
    fn toolbar(&self, alerts: usize, cx: &mut Context<Self>) -> Div {
        let tabs = TABS.map(|(tab, title)| {
            let count = (tab == Tab::Alerts && alerts > 0).then_some(alerts);
            tab_button(title, self.tab == tab, count)
                .on_click(cx.listener(move |v, _, _, cx| v.show_tab(tab, cx)))
        });
        chrome::toolbar(cx)
            .overflow_hidden()
            .child(
                Button::new("nebula-cluster-back")
                    .small()
                    .ghost()
                    .icon(IconName::ArrowLeft)
                    .tooltip("Show recorded sessions")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Start))),
            )
            .child(chrome::divider(cx))
            .children(tabs)
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let bar = chrome::status_bar(cx)
            .gap_4()
            .text_xs()
            .text_color(muted)
            .overflow_hidden()
            .whitespace_nowrap();
        let Some(snapshot) = &self.snapshot else {
            return bar.child("Cluster");
        };
        let status = &snapshot.status;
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
    }

    /// One row of the tree, as the overview or the lanes show it.
    fn tree_row(&self, at: usize, row_of: &Row, lanes: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let (danger, success) = (theme.danger, theme.success);
        let palette = Palette::new(theme);
        // The list gives every row one height; the lanes need room to be told apart.
        let base = row(("nebula-tree", at), cx).map(|r| if lanes { r.h_8() } else { r.h_7() });
        let load = |running: u32, slots: u32, cx: &App| {
            let share = f64::from(running) / f64::from(slots.max(1));
            h_flex()
                .flex_1()
                .gap_3()
                .child(meter(share, palette.usage(share as f32), cx).flex_1())
                .child(column(format!("{running} of {slots}")).w_20())
        };
        match row_of {
            Row::Cell { cell, open } => {
                let name = cell.name.clone();
                let health = if cell.alive {
                    state(IconName::CircleCheck, success, "Up")
                } else {
                    state(IconName::CircleX, danger, "Down")
                };
                let base = base
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |v, _, _, cx| v.toggle_cell(&name, cx)))
                    .child(chevron(*open))
                    .child(
                        cell_of(cell.name.clone())
                            .flex_none()
                            .w_48()
                            .font_semibold(),
                    );
                if lanes {
                    base.child(load(cell.running, cell.lanes, cx))
                        .into_any_element()
                } else {
                    base.child(column(cell.leader.clone()).w_48())
                        .child(column(format!("Agents: {}", cell.agents)).w_24())
                        .child(column(format!("Lanes: {}", cell.lanes)).w_24())
                        .child(
                            cell_of(format!(
                                "Running {} · waiting {} · builds {}",
                                cell.running, cell.waiting, cell.builds
                            ))
                            .flex_1(),
                        )
                        .child(health)
                        .into_any_element()
                }
            }
            Row::Machine { cell, agent, open } => {
                let indent = !cell.is_empty();
                let base = base.when(indent, |r| r.pl_12());
                if lanes {
                    let (cell, name) = (cell.clone(), agent.name.clone());
                    base.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.toggle_machine(cell.clone(), name.clone(), cx)
                        }))
                        .child(chevron(*open))
                        .child(cell_of(agent.name.clone()).flex_none().w_48())
                        .child(load(agent.running, lanes_of(agent), cx))
                        .child(agent_state(agent, cx))
                        .into_any_element()
                } else {
                    let gpus: Vec<_> = agent
                        .gpus
                        .iter()
                        .map(|g| format!("{} {}", g.name, bytes(g.video_memory_bytes)))
                        .collect();
                    base.child(cell_of(agent.name.clone()).flex_none().w_40())
                        .child(column(format!("{}-{}", agent.os, agent.arch)).w_32())
                        .child(column(format!("{} CPU", agent.cpu_lanes)).w_16())
                        .child(
                            cell_of(if gpus.is_empty() {
                                "no GPU".to_owned()
                            } else {
                                gpus.join(", ")
                            })
                            .flex_1(),
                        )
                        .child(
                            column(format!(
                                "{} free of {}",
                                bytes(agent.free_memory_bytes),
                                bytes(agent.memory_bytes)
                            ))
                            .w_48(),
                        )
                        .child(column(format!("{} running", agent.running)).w_24())
                        .child(agent_state(agent, cx))
                        .into_any_element()
                }
            }
            Row::Lane {
                label,
                tag,
                stripe,
                job,
                past,
            } => {
                let stripe = stripe.then(|| mix(cx.theme().background, cx.theme().info, 0.07));
                base.when_some(stripe, |r, tint| r.bg(tint))
                    .child(lane_number(at, label, tag, cx))
                    .child(self.track(at, past.iter().chain(job.as_ref()), cx))
                    .into_any_element()
            }
            Row::Axis => {
                let (from, to) = self.window();
                let now = now_ns();
                let ticks = (0..=TICKS).map(|i| {
                    let t = from + (to - from) / TICKS * i;
                    ago(now.saturating_sub(t))
                });
                base.text_color(muted)
                    .text_xs()
                    .child(div().w(GUTTER).flex_none())
                    .child(h_flex().flex_1().justify_between().children(ticks))
                    .into_any_element()
            }
            Row::Note(text) => base
                .pl_16()
                .child(cell_of(text.clone()).text_color(muted))
                .into_any_element(),
        }
    }

    /// The cells, machines and lanes, as a list that builds what is on screen.
    fn tree(&self, snapshot: &Snapshot, lanes: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = tree(snapshot, &self.wants, lanes);
        if rows.is_empty() {
            return chrome::empty_state(
                IconName::Server,
                "No agents",
                "Start an agent and give it the coordinators' addresses.",
                cx,
            )
            .into_any_element();
        }
        let items = uniform_list(
            "nebula-tree",
            rows.len(),
            cx.processor(move |view, range: Range<usize>, _, cx| {
                range
                    .filter_map(|at| Some(view.tree_row(at, rows.get(at)?, lanes, cx)))
                    .collect()
            }),
        )
        .track_scroll(&self.tree_scroll);
        list(
            items,
            Scrollbar::vertical(&self.tree_scrollbar, &self.tree_scroll),
        )
    }

    /// The first and last time the lanes show.
    fn window(&self) -> (u64, u64) {
        let to = self.window_end.unwrap_or_else(now_ns);
        (to.saturating_sub(self.shown_ns), to)
    }

    /// One lane's jobs on its line of time.
    fn track<'a>(
        &self,
        row: usize,
        jobs: impl Iterator<Item = &'a LaneJob>,
        cx: &mut Context<Self>,
    ) -> Div {
        let now = now_ns();
        let (from, to) = self.window();
        let shown = to - from;
        let jobs: Vec<&LaneJob> = jobs
            .filter(|j| j.end_ns.unwrap_or(now) >= from && j.since_ns <= to)
            .collect();
        let theme = cx.theme();
        let (background, running) = (theme.background, theme.foreground);
        let bad = Palette::new(theme).bad;
        let width = self.track_px.clone();
        let at = |t: u64| (t.clamp(from, to) - from) as f32 / shown.max(1) as f32;
        let mut track = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            // The track says how wide it is, which decides what shares a bar.
            .child(
                canvas(
                    move |bounds, _, _| width.set(f32::from(bounds.size.width)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        for (n, bar) in bars(&jobs, shown, self.track_px.get(), now)
            .into_iter()
            .enumerate()
        {
            let named = jobs[bar.named];
            let fill = if bar.failed {
                bad
            } else {
                series_of(&named.title)
            };
            let more = bar.jobs.len() - 1;
            let name = match more {
                0 => unit_of(&named.title).to_owned(),
                _ => format!("{} +{more}", unit_of(&named.title)),
            };
            let live = named.end_ns.is_none();
            let said = told(&bar, &jobs, now);
            let (start, end) = (bar.start_ns, bar.end_ns);
            track = track.child(
                div()
                    .id(("nebula-lane-job", (row << 16) | n))
                    .absolute()
                    .top_1()
                    .bottom_1()
                    .left(relative(at(start)))
                    .w(relative(at(end) - at(start)))
                    // A job too short to see still shows that it was there.
                    .min_w_0p5()
                    .rounded_sm()
                    .overflow_hidden()
                    .bg(fill)
                    .text_xs()
                    .text_color(ink_on(fill))
                    // Bars that follow one another stay apart; a running one
                    // is outlined.
                    .map(|el| {
                        if live {
                            el.border_1().border_color(running)
                        } else {
                            el.border_r_1().border_color(background)
                        }
                    })
                    .child(div().px_1().truncate().child(name))
                    .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
                    .when(more > 0, |el| {
                        el.cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| v.zoom(start, end, cx)))
                    }),
            );
        }
        track
    }

    /// Show the time from `start` to `end`, with a little around it.
    fn zoom(&mut self, start: u64, end: u64, cx: &mut Context<Self>) {
        let around = (end - start) / 10;
        self.shown_ns = (end - start + 2 * around).max(NEAREST_NS);
        self.window_end = Some(start.saturating_sub(around) + self.shown_ns);
        cx.notify();
    }

    /// The lanes, under the choice of how far back they look.
    fn lanes(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let spans = SPANS.map(|(title, ns)| {
            Button::new(title)
                .small()
                .ghost()
                .selected(self.window_end.is_none() && self.shown_ns == ns)
                .label(title)
                .on_click(cx.listener(move |v, _, _, cx| v.show_span(ns, cx)))
        });
        let said = match self.window_end {
            Some(end) => format!(
                "Zoomed in, ending {}. Choose a window to follow the builds again.",
                ago(now_ns().saturating_sub(end))
            ),
            None => "Short jobs share a bar: click one to zoom in.".to_owned(),
        };
        let header = chrome::header(cx)
            .child(div().text_sm().child("Window"))
            .children(spans)
            .child(div().flex_1())
            .child(div().text_xs().text_color(muted).truncate().child(said));
        v_flex()
            .size_full()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.tree(snapshot, true, cx)),
            )
            .into_any_element()
    }

    fn overview(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);
        let (danger, success, info) = (theme.danger, theme.success, theme.info);
        let mut side = v_flex()
            .w_full()
            .gap_1p5()
            .p_3()
            .child(heading("Coordinators"));
        for c in &snapshot.status.coordinators {
            let leads = snapshot.status.leader.as_deref() == Some(c.addr.as_str());
            let health = if !c.alive {
                state(IconName::CircleX, danger, "Dead")
            } else if leads {
                state(IconName::CircleCheck, success, "Leads")
            } else {
                state(IconName::CircleCheck, success, "Follows")
            };
            side = side.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(column(format!("{} {}", c.id, c.addr)).flex_1())
                    .child(health),
            );
        }
        side = side.child(heading("Builds"));
        let builds = snapshot.builds();
        if builds.is_empty() {
            side = side.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("No build has been sent to this cluster."),
            );
        }
        for (at, build) in builds.into_iter().take(50).enumerate() {
            let health = if build.failed > 0 {
                state(IconName::CircleX, danger, "Failed")
            } else if build.done >= build.jobs {
                state(IconName::CircleCheck, success, "Done")
            } else {
                state(IconName::Activity, info, "Running")
            };
            let (id, label) = (build.build, build.label.clone());
            side = side.child(
                v_flex()
                    .id(("nebula-cluster-build", at))
                    .gap_1()
                    .py_1()
                    .text_xs()
                    .border_b_1()
                    .border_color(border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |v, _, _, cx| v.read_log(id, label.clone(), cx)))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(cell_of(build.label.clone()).flex_1())
                            .child(health),
                    )
                    .child(div().text_color(muted).child(format!(
                        "{} of {} jobs · {} failed · plugin set {}",
                        build.done, build.jobs, build.failed, build.set
                    ))),
            );
        }
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(chrome::header(cx).child(div().text_sm().child(
                if snapshot.status.cells.is_empty() {
                    "Agents"
                } else {
                    "Cells"
                },
            )))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.tree(snapshot, false, cx)),
            );
        h_flex()
            .size_full()
            .items_stretch()
            .child(main)
            .child(
                div()
                    .w(px(SIDE))
                    .flex_shrink_0()
                    .h_full()
                    .border_l_1()
                    .border_color(border)
                    .child(page("nebula-cluster-side", side)),
            )
            .into_any_element()
    }

    fn statistics(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> AnyElement {
        let status = &snapshot.status;
        let palette = Palette::new(cx.theme());
        let muted = cx.theme().muted_foreground;
        let agents: Vec<&AgentStatus> = snapshot
            .statuses()
            .flat_map(|(_, s)| s.agents.iter())
            .collect();
        let live = || agents.iter().copied().filter(|a| a.alive);
        let failed: u32 = snapshot.builds().iter().map(|b| b.failed).sum();
        let open = snapshot.builds().iter().filter(|b| b.done < b.jobs).count();
        // With cells, the root's figures cover them all, open or not.
        let (agent_count, lanes, running) = if status.cells.is_empty() {
            (
                live().count() as u64,
                live().map(|a| u64::from(lanes_of(a))).sum::<u64>(),
                live().map(|a| u64::from(a.running)).sum::<u64>(),
            )
        } else {
            let up = || status.cells.iter().filter(|c| c.alive);
            (
                up().map(|c| u64::from(c.agents)).sum(),
                up().map(|c| u64::from(c.lanes)).sum(),
                up().map(|c| u64::from(c.running)).sum(),
            )
        };
        let figures = h_flex()
            .flex_wrap()
            .gap_2()
            .child(figure("Agents", count(agent_count), cx))
            .child(figure("Lanes", count(lanes), cx))
            .child(figure("Jobs running", count(running), cx))
            .child(figure("Jobs waiting", count(status.waiting_jobs), cx))
            .child(figure("Builds running", count(open as u64), cx))
            .child(figure("Failed jobs", count(u64::from(failed)), cx));
        let mut platforms: BTreeMap<String, (u32, u32, u64, u64)> = BTreeMap::new();
        for agent in live() {
            let sum = platforms
                .entry(format!("{}-{}", agent.os, agent.arch))
                .or_default();
            sum.0 += agent.running;
            sum.1 += lanes_of(agent);
            sum.2 += agent.memory_bytes.saturating_sub(agent.free_memory_bytes);
            sum.3 += agent.memory_bytes;
        }
        let mut use_of = v_flex().w_full().gap_2().child(heading("Use by platform"));
        for (platform, (running, lanes, used, memory)) in platforms {
            let busy = f64::from(running) / f64::from(lanes.max(1));
            let held = used as f64 / memory.max(1) as f64;
            use_of = use_of
                .child(fact(
                    &format!("{platform} lanes"),
                    format!("{running} of {lanes}"),
                    cx,
                ))
                .child(meter(busy, palette.usage(busy as f32), cx))
                .child(fact(
                    &format!("{platform} memory"),
                    format!("{} of {}", bytes(used), bytes(memory)),
                    cx,
                ))
                .child(meter(held, palette.usage(held as f32), cx));
        }
        let mut content = v_flex()
            .w_full()
            .max_w(px(760.0))
            .gap_3()
            .p_4()
            .child(figures)
            .child(use_of);
        if !status.cells.is_empty() {
            content = content.child(div().text_xs().text_color(muted).child(
                if status.cell.is_some() {
                    "Use by platform counts this cell and the open ones."
                } else {
                    "Use by platform counts the open cells."
                },
            ));
        }
        page("nebula-cluster-statistics", content)
    }

    fn plugins(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let (danger, success, warning) = (theme.danger, theme.success, theme.warning);
        let set = &snapshot.set;
        let signatures = if set.settings.require_signed_plugins {
            "required"
        } else {
            "not required"
        };
        let mut content = v_flex()
            .w_full()
            .gap_1p5()
            .p_3()
            .child(fact("Plugin set", set.number.to_string(), cx).max_w_64())
            .child(fact("Signatures", signatures.to_owned(), cx).max_w_64())
            .child(heading("Build check"))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Whether the cluster would run the builders of this editor."),
            );
        content = match &snapshot.check {
            None => content.child(div().text_xs().child("This editor has no builders.")),
            Some(Err(why)) => content.child(chrome::message(Severity::Error, why.clone(), cx)),
            Some(Ok(answer)) => {
                let (health, mut reasons) = match &answer.verdict {
                    Verdict::WillRun => (
                        state(IconName::CircleCheck, success, "Will run"),
                        Vec::new(),
                    ),
                    Verdict::Slowly(reasons) => (
                        state(IconName::TriangleAlert, warning, "Slowly"),
                        reasons.clone(),
                    ),
                    Verdict::WillNot(reasons) => (
                        state(IconName::CircleX, danger, "Will not run"),
                        reasons.clone(),
                    ),
                };
                // The reasons name what is missing; without any, the mismatches do.
                if reasons.is_empty() {
                    reasons = answer.mismatches.iter().map(ToString::to_string).collect();
                }
                content
                    .child(health.text_sm().w_auto())
                    .children(reasons.into_iter().map(|r| div().text_xs().child(r)))
            }
        };
        content = content.child(heading("Plugins"));
        if set.plugins.is_empty() {
            content = content.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("The set is empty. Add one with nebula plugins add."),
            );
        }
        for plugin in &set.plugins {
            let (have, agents) = synced(snapshot, &plugin.id);
            let builders: Vec<_> = plugin
                .builders
                .iter()
                .map(|b| b.builder.id.as_str())
                .collect();
            content = content.child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .py_1()
                    .text_xs()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        cell_of(plugin.id.clone())
                            .flex_none()
                            .w_48()
                            .font_semibold(),
                    )
                    .child(column(plugin.version.clone()).w_32())
                    .child(cell_of(builders.join(", ")).flex_1())
                    .child(column(plugin.host_version.clone()).w_48())
                    .child(if have == agents {
                        state(
                            IconName::CircleCheck,
                            success,
                            &format!("{have} of {agents}"),
                        )
                    } else {
                        state(
                            IconName::TriangleAlert,
                            warning,
                            &format!("{have} of {agents}"),
                        )
                    }),
            );
        }
        let refused: Vec<_> = snapshot
            .statuses()
            .flat_map(|(_, s)| s.agents.iter())
            .flat_map(|a| a.refused.iter().map(move |r| (a.name.clone(), r.clone())))
            .collect();
        if !refused.is_empty() {
            content = content.child(heading("Left out"));
            for (agent, refused) in refused {
                let (severity, text) = left_out(&agent, &refused);
                content =
                    content.child(chrome::finding(severity, cx).child(div().text_xs().child(text)));
            }
        }
        page("nebula-cluster-plugins", content)
    }

    fn alerts_page(&self, said: Vec<(Severity, String)>, cx: &mut Context<Self>) -> AnyElement {
        if said.is_empty() {
            return chrome::empty_state(
                IconName::CircleCheck,
                "No alerts",
                "Lost coordinators and agents, refused plugins and failed jobs are listed here.",
                cx,
            )
            .into_any_element();
        }
        let content =
            v_flex()
                .w_full()
                .children(said.into_iter().take(200).map(|(severity, text)| {
                    chrome::finding(severity, cx).child(div().text_sm().child(text))
                }));
        page("nebula-cluster-alerts", content)
    }

    fn log(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> AnyElement {
        if self.wants.log.is_none() {
            return chrome::empty_state(
                IconName::Info,
                "No build chosen",
                "Choose a build under Overview to read its output.",
                cx,
            )
            .into_any_element();
        }
        let lines = snapshot.log.len();
        let body = if lines == 0 {
            chrome::empty_state(
                IconName::Info,
                "No output",
                "Lines that the build's jobs write are listed here.",
                cx,
            )
            .into_any_element()
        } else {
            let items = uniform_list(
                "nebula-cluster-log",
                lines,
                cx.processor(|view, range: Range<usize>, _, cx| {
                    let Some(snapshot) = view.snapshot.clone() else {
                        return Vec::new();
                    };
                    let muted = cx.theme().muted_foreground;
                    range
                        .filter_map(|at| {
                            let (title, line) = snapshot.log.get(at)?;
                            Some(
                                row(("nebula-cluster-line", at), cx)
                                    .child(
                                        cell_of(title.clone()).flex_none().w_48().text_color(muted),
                                    )
                                    .child(
                                        cell_of(line.clone()).flex_1().font_family(tokens::MONO),
                                    ),
                            )
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.log_scroll);
            list(
                items,
                Scrollbar::vertical(&self.log_scrollbar, &self.log_scroll),
            )
        };
        v_flex()
            .size_full()
            .child(chrome::header(cx).child(div().text_sm().child(self.log_of.clone())))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

impl Render for ClusterView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let snapshot = self.snapshot.clone();
        let said = alerts(snapshot.as_deref(), self.lost.as_deref());
        let toolbar = self.toolbar(said.len(), cx);
        let body = match (self.tab, &snapshot) {
            (Tab::Alerts, _) => self.alerts_page(said, cx),
            (_, None) => {
                let (title, next) = match &self.lost {
                    Some(why) => ("No contact with the cluster", why.clone()),
                    None => ("Connecting…", String::new()),
                };
                chrome::empty_state(IconName::Server, title, next, cx).into_any_element()
            }
            (Tab::Overview, Some(s)) => self.overview(s, cx),
            (Tab::Lanes, Some(s)) => self.lanes(s, cx),
            (Tab::Statistics, Some(s)) => self.statistics(s, cx),
            (Tab::Plugins, Some(s)) => self.plugins(s, cx),
            (Tab::Log, Some(s)) => self.log(s, cx),
        };
        let stale = self.lost.is_some() && snapshot.is_some() && self.tab != Tab::Alerts;
        let status = self.status_bar(cx);
        v_flex()
            .id("nebula-cluster")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .child(toolbar)
            .when(stale, |view| {
                view.child(chrome::message(
                    Severity::Error,
                    "No contact with the cluster: this is what it last said.",
                    cx,
                ))
            })
            .child(div().flex_1().min_h_0().child(body))
            .child(status)
    }
}
