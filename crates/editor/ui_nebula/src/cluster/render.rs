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

use super::model::{
    alerts, bars, called, here_rows, lanes_of, left_out, names, part_of, spread, synced, tree, Row,
};
use super::watch::{LaneJob, Snapshot, HISTORY_NS};
use super::{here, ClusterView, Tab, TABS};
use crate::view::panels::{fact, figure, heading, meter, SIDE};
use crate::view::style::{heat, ink_on, mix, short_unit_of, unit_of, Palette, SERIES};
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

/// The GPU lanes among a machine's, said after the count of all.
fn gpu_lanes(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => " · 1 GPU lane".to_owned(),
        n => format!(" · {n} GPU lanes"),
    }
}

/// The width before a lane's line of time.
const GUTTER: Pixels = px(72.0);

/// The number of a lane, on a square coloured by how busy the core of that
/// number is, or the graphics card.
fn lane_number(at: usize, place: &str, tag: &str, load: Option<u8>, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let gpu = tag.starts_with("GPU");
    let mut said = vec![place.to_owned()];
    said.push(match (load, gpu) {
        (Some(load), true) => format!("The graphics card is {load}% busy."),
        (Some(load), false) => {
            format!("Core {tag} of the machine is {load}% busy. Jobs are not tied to a core.")
        }
        (None, true) => "How busy the card is, is not known.".to_owned(),
        (None, false) => "The machine has no core of this number.".to_owned(),
    });
    let said = said.join("\n");
    let color = load.map_or(theme.secondary, |load| heat(f32::from(load) / 100.0));
    let ink = load.map_or(theme.foreground, |_| ink_on(color));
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
                .bg(color)
                .text_color(ink)
                .text_xs()
                .font_medium()
                .font_family(tokens::MONO)
                .child(tag.to_owned()),
        )
        .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
}

/// What the colours of the lanes' numbers say.
fn heat_key() -> Div {
    let steps = [0.0, 0.25, 0.5, 0.75, 1.0];
    h_flex()
        .flex_none()
        .gap_1()
        .text_xs()
        .child("Idle")
        .children(steps.map(|load| div().size_2().rounded_sm().bg(heat(load))))
        .child("Full")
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
fn told(jobs: &[&LaneJob], place: &str, now: u64) -> String {
    const LISTED: usize = 12;
    let took = |job: &LaneJob| duration(job.end_ns.unwrap_or(now).saturating_sub(job.since_ns));
    let failed = |job: &LaneJob| if job.failed { " · failed" } else { "" };
    if let [job] = jobs {
        let mut lines = vec![job.title.clone()];
        // A build of one job is often named after it.
        if job.build != job.title {
            lines.push(format!("Build: {}", job.build));
        }
        lines.push(place.to_owned());
        let fetched = job.run_ns.map(|run| run.saturating_sub(job.since_ns));
        let fetched = fetched
            .filter(|ns| *ns > 100_000_000)
            .map(|ns| format!(", {} of it fetching inputs", duration(ns)));
        let step = job.step.map(|s| format!(" · {}", s.name()));
        lines.push(format!(
            "{}{}{}{}{}",
            took(job),
            if job.end_ns.is_none() { " so far" } else { "" },
            fetched.unwrap_or_default(),
            step.unwrap_or_default(),
            failed(job),
        ));
        if let Some(why) = &job.kept {
            lines.push(format!("Kept on this machine: {why}"));
        }
        return lines.join("\n");
    }
    let mut lines = vec![format!("{} jobs on {place}", jobs.len())];
    let mut longest = jobs.to_vec();
    longest.sort_by_key(|job| std::cmp::Reverse(job.end_ns.unwrap_or(now) - job.since_ns));
    lines.extend(
        longest
            .iter()
            .take(LISTED)
            .map(|job| format!("{} · {}{}", unit_of(&job.title), took(job), failed(job))),
    );
    if jobs.len() > LISTED {
        lines.push(format!("and {} more", jobs.len() - LISTED));
    }
    lines.push("Click to zoom in.".to_owned());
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
/// The narrowest bar that says a name.
const NAME_PX: f32 = 32.0;
/// About how wide a character of a bar's name is.
const CHAR_PX: f32 = 7.2;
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
        let tabs = TABS.map(|(tab, title, icon)| {
            let count = (tab == Tab::Alerts && alerts > 0).then_some(alerts);
            tab_button((title, icon), self.tab == tab, count, cx)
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
        let here = pulsar_nebula::local().lanes();
        let agents: Vec<_> = snapshot.statuses().flat_map(|(_, s)| &s.agents).collect();
        let alive = agents.iter().filter(|a| a.alive);
        let busy = snapshot.here.iter().filter(|j| j.end_ns.is_none()).count();
        let slots = here.cpu + here.gpu + alive.clone().map(|a| lanes_of(a)).sum::<u32>();
        let running = busy as u64 + alive.clone().map(|a| u64::from(a.running)).sum::<u64>();
        let waiting: u64 = snapshot.statuses().map(|(_, s)| s.waiting_jobs).sum();
        let (ended, cached) = snapshot.here_ended;
        bar.child(format!(
            "{} of {} agents online",
            count(alive.count() as u64),
            count(agents.len() as u64)
        ))
        .child(format!(
            "{} of {} lanes building",
            count(running),
            count(u64::from(slots))
        ))
        .child(format!("Queued: {}", count(waiting)))
        .when(ended > 0, |bar| {
            bar.child(format!(
                "Cache {}% hits in this editor's builds",
                cached * 100 / ended
            ))
        })
        .child(div().flex_1())
        .children(status.cell.as_ref().map(|cell| format!("Cell {cell}")))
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
            Row::Agent(agent) => {
                let gpus: Vec<_> = agent
                    .gpus
                    .iter()
                    .map(|g| format!("{} {}", g.name, bytes(g.video_memory_bytes)))
                    .collect();
                let in_cell = self.snapshot.as_ref();
                let in_cell = in_cell.is_some_and(|s| !s.status.cells.is_empty());
                base.when(in_cell, |r| r.pl_12())
                    .child(cell_of(agent.name.clone()).flex_none().w_40())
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
            Row::Here {
                running,
                lanes: count,
                open,
            } => base
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.here_closed = !v.here_closed;
                    cx.notify();
                }))
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().secondary)
                .child(chevron(*open))
                .child(cell_of("This machine").flex_1().font_semibold())
                .child(
                    column(format!(
                        "{running}/{} lanes busy{}",
                        count.cpu + count.gpu,
                        gpu_lanes(count.gpu as usize)
                    ))
                    .text_xs()
                    .text_color(muted),
                )
                .child(state(IconName::CircleCheck, success, "Ready").text_xs())
                .into_any_element(),
            Row::Machine { cell, agents, open } => {
                let keys: Vec<_> = agents
                    .iter()
                    .map(|a| (cell.clone(), a.name.clone()))
                    .collect();
                let running: u32 = agents.iter().map(|a| a.running).sum();
                let slots: u32 = agents.iter().map(lanes_of).sum();
                let gpus = gpu_lanes(agents.iter().map(|a| a.gpus.len()).sum());
                // The state of the machine is that of its worst agent.
                let worst = agents.iter().min_by_key(|a| (a.alive, !a.paused));
                let open = *open;
                base.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |v, _, _, cx| v.toggle_machine(&keys, !open, cx)))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().secondary)
                    .child(chevron(open))
                    .child(cell_of(called(agents)).flex_1().font_semibold())
                    .child(
                        column(format!("{running}/{slots} lanes busy{gpus}"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .children(worst.map(|a| agent_state(a, cx).text_xs()))
                    .into_any_element()
            }
            Row::Lane {
                place,
                tag,
                load,
                stripe,
                job,
                past,
            } => {
                let stripe = stripe.then(|| mix(cx.theme().background, cx.theme().info, 0.16));
                base.border_b_0()
                    .border_x_1()
                    .pl_0()
                    .when_some(stripe, |r, tint| r.bg(tint))
                    .child(lane_number(at, place, tag, *load, cx))
                    .child(self.track(at, place, past.iter().chain(job.as_ref()), cx))
                    .into_any_element()
            }
            Row::Gap => div().h_8().into_any_element(),
            Row::Axis => {
                let (from, to) = self.window();
                let now = now_ns();
                let ticks = (0..=TICKS).map(|i| {
                    let t = from + (to - from) / TICKS * i;
                    ago(now.saturating_sub(t))
                });
                base.border_x_1()
                    .pl_0()
                    .text_color(muted)
                    .text_xs()
                    .font_family(tokens::MONO)
                    .child(div().w(GUTTER).flex_none())
                    .child(h_flex().flex_1().justify_between().children(ticks))
                    .into_any_element()
            }
            Row::Note(text) => base
                .when(lanes, |r| r.border_b_0().border_x_1())
                .pl_16()
                .child(cell_of(text.clone()).text_color(muted))
                .into_any_element(),
        }
    }

    /// The cells, machines and lanes, as a list that builds what is on screen.
    fn tree(&self, snapshot: &Snapshot, lanes: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = Vec::new();
        if lanes {
            let count = pulsar_nebula::local().lanes();
            here_rows(snapshot, count, !self.here_closed, &mut rows);
        }
        if !lanes || self.reached {
            rows.extend(tree(snapshot, &self.wants, lanes));
        }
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

    /// The colour of a job on the lanes.
    fn fill(&self, job: &LaneJob, palette: &Palette) -> Hsla {
        if job.failed {
            return palette.bad;
        }
        let key = (part_of(job).to_owned(), job.stage.clone());
        let at = self.colors.get(&key).copied().unwrap_or(0);
        rgb(SERIES[at % SERIES.len()]).into()
    }

    /// One lane's jobs on its line of time. `place` says which lane it is.
    fn track<'a>(
        &self,
        row: usize,
        place: &str,
        jobs: impl Iterator<Item = &'a LaneJob>,
        cx: &mut Context<Self>,
    ) -> Div {
        let now = now_ns();
        let (from, to) = self.window();
        let shown = (to - from).max(1);
        let jobs: Vec<&LaneJob> = jobs
            .filter(|j| j.end_ns.unwrap_or(now) >= from && j.since_ns <= to)
            .collect();
        let theme = cx.theme();
        let palette = Palette::new(theme);
        let (background, running) = (theme.background, theme.foreground);
        let fetching = mix(theme.background, theme.foreground, 0.5);
        let px_wide = self.track_px.get();
        let at = |t: u64| (t.clamp(from, to) - from) as f32 / shown as f32;
        let measured = self.track_px.clone();
        let mut track = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            // The track says how wide it is, which decides what shares a bar.
            .child(
                canvas(
                    move |bounds, _, _| measured.set(f32::from(bounds.size.width)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        for (n, bar) in bars(&jobs, shown, px_wide, now).into_iter().enumerate() {
            let named = jobs[bar.named];
            let inside = &jobs[bar.jobs.clone()];
            let shared = inside.len() > 1;
            let live = named.end_ns.is_none();
            let (start, end) = (bar.start_ns, bar.end_ns);
            let (left, wide) = (at(start), at(end) - at(start));
            let room = wide * px_wide;
            let solid = self.fill(named, &palette);
            // Short jobs that share a bar are drawn one by one along its foot,
            // under their names on a paler ground.
            let fill = if shared {
                mix(background, solid, 0.45)
            } else {
                solid
            };
            let marks: Vec<(f32, f32, Hsla)> = if shared {
                let part = |t: u64| (at(t) - left) / wide.max(f32::EPSILON);
                inside
                    .iter()
                    .map(|job| {
                        let end = job.end_ns.unwrap_or(now);
                        (part(job.since_ns), part(end), self.fill(job, &palette))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let fetched = (!shared)
                .then(|| at(named.run_ns.unwrap_or(start)) - left)
                .filter(|part| part * px_wide >= 1.0);
            let name = (room >= NAME_PX).then(|| {
                if shared {
                    let took = |j: &LaneJob| j.end_ns.unwrap_or(now).saturating_sub(j.since_ns);
                    let of = inside.iter().map(|j| (short_unit_of(&j.title), took(j)));
                    names(of.collect(), ((room - 8.0) / CHAR_PX) as usize)
                } else {
                    short_unit_of(&named.title).to_owned()
                }
            });
            let faded = self
                .picked
                .as_deref()
                .is_some_and(|picked| inside.iter().all(|job| part_of(job) != picked));
            let said = told(inside, place, now);
            track = track.child(
                div()
                    .id(("nebula-lane-job", (row << 16) | n))
                    .absolute()
                    .top_0p5()
                    .bottom_0p5()
                    .left(relative(left))
                    // A pixel between it and the next, which can begin at once.
                    .w(relative((wide - 1.0 / px_wide.max(1.0)).max(0.0)))
                    // A job too short to see still shows that it was there.
                    .min_w_0p5()
                    .overflow_hidden()
                    .bg(fill)
                    .text_xs()
                    .font_family(tokens::MONO)
                    .text_color(ink_on(fill))
                    .when(faded, |el| el.opacity(0.15))
                    // Bars that follow one another stay apart; a running one
                    // is outlined.
                    .map(|el| {
                        if live {
                            el.border_1().border_color(running)
                        } else if room >= 4.0 {
                            el.border_r_1().border_color(background)
                        } else {
                            el
                        }
                    })
                    .when_some(fetched, |el, part| {
                        el.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(relative(part / wide.max(f32::EPSILON)))
                                .bg(fetching),
                        )
                    })
                    .when(shared, |el| {
                        el.child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    let (x, w) = (bounds.origin.x, bounds.size.width);
                                    for (a, b, color) in &marks {
                                        let size =
                                            size((w * (b - a)).max(px(1.0)), bounds.size.height);
                                        let origin = point(x + w * *a, bounds.origin.y);
                                        window.paint_quad(gpui::fill(
                                            Bounds::new(origin, size),
                                            *color,
                                        ));
                                    }
                                },
                            )
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .w_full()
                            .h_1(),
                        )
                    })
                    .when_some(name, |el, name| {
                        el.child(
                            h_flex()
                                .relative()
                                .size_full()
                                .px_1()
                                .child(div().min_w_0().truncate().child(name)),
                        )
                    })
                    .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
                    .when(shared, |el| {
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
            None => String::new(),
        };
        let header = chrome::header(cx)
            .child(div().text_sm().child("Window"))
            .children(spans)
            .child(chrome::divider(cx))
            .child(heat_key().text_color(muted))
            .child(div().flex_1())
            .child(div().text_xs().text_color(muted).truncate().child(said));
        // Once it was reached, the cluster view says it above every tab.
        let lost = self.lost.as_ref();
        let lost = lost.filter(|_| self.embedded || !self.reached);
        let lost = lost.map(|why| {
            let said = format!("No contact with the cluster: {why}");
            chrome::message(Severity::Error, said, cx)
        });
        v_flex()
            .size_full()
            .children(lost)
            .child(header)
            .child(self.legend(cx))
            .children(self.picked_build(snapshot, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pt_3()
                    .child(self.tree(snapshot, true, cx)),
            )
            .into_any_element()
    }

    /// How far the picked build is, where its jobs ran and what kept some here.
    fn picked_build(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> Option<Div> {
        let picked = self.picked.as_deref()?;
        let (on, kept) = spread(snapshot, picked);
        let many = |n: usize| count(n as u64);
        let listed = |of: Vec<(String, usize)>| {
            let said: Vec<_> = of
                .iter()
                .map(|(name, n)| format!("{name} {}", many(*n)))
                .collect();
            said.join(" · ")
        };
        let far = here::here()
            .progress(picked)
            .map(|p| format!("{} of {} jobs ended", many(p.ended), many(p.jobs)));
        Some(
            chrome::header(cx)
                .text_xs()
                .gap_4()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(div().font_semibold().child(picked.to_owned()))
                .children(far)
                .child(listed(on))
                .when(!kept.is_empty(), |bar| {
                    bar.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Kept on this machine: {}", listed(kept))),
                    )
                }),
        )
    }

    /// What the colours and shapes of the lanes mean. A click on a build points
    /// it out.
    fn legend(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let bad = Palette::new(cx.theme()).bad;
        // The stages of a build follow one another in the map.
        let mut parts: Vec<(&str, Vec<(&str, usize)>)> = Vec::new();
        for ((build, stage), color) in &self.colors {
            match parts.last_mut().filter(|(last, _)| last == build) {
                Some((_, stages)) => stages.push((stage, *color)),
                None => parts.push((build, vec![(stage, *color)])),
            }
        }
        // The newest build first; the others can be scrolled to.
        parts.sort_by_key(|(build, _)| std::cmp::Reverse(self.newest.get(*build)));
        let builds: Vec<_> = parts
            .into_iter()
            .enumerate()
            .map(|(n, (build, stages))| {
                let picked = self.picked.as_deref() == Some(build);
                let name = build.to_owned();
                h_flex()
                    .id(("nebula-lane-build", n))
                    .flex_none()
                    .gap_2()
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(picked, |el| el.bg(cx.theme().accent))
                    .hover(|s| s.bg(cx.theme().list_hover))
                    .child(
                        div()
                            .font_medium()
                            .text_color(cx.theme().foreground)
                            .child(build.to_owned()),
                    )
                    .children(stages.into_iter().map(|(stage, color)| {
                        h_flex()
                            .gap_1()
                            .child(div().size_2().rounded_sm().bg(rgb(SERIES[color])))
                            .child(stage.to_owned())
                    }))
                    .tooltip(move |window, cx| {
                        let said = if picked {
                            "Show every build alike"
                        } else {
                            "Point this build out"
                        };
                        Tooltip::new(said).build(window, cx)
                    })
                    .on_click(cx.listener(move |v, _, _, cx| v.pick(&name, cx)))
            })
            .collect();
        chrome::header(cx)
            .text_xs()
            .text_color(muted)
            .gap_3()
            .whitespace_nowrap()
            .child(
                h_flex()
                    .id("nebula-lane-builds")
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .overflow_x_scroll()
                    .children(builds),
            )
            .children(
                [
                    "Outlined: running",
                    "Grey: fetching inputs",
                    "Pale: short jobs together",
                ]
                .map(|said| div().flex_none().child(said)),
            )
            .child(div().flex_none().text_color(bad).child("Red: failed"))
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
        if let (true, Some(snapshot)) = (self.embedded, &snapshot) {
            return v_flex()
                .size_full()
                .child(div().flex_1().min_h_0().child(self.lanes(snapshot, cx)))
                .child(self.status_bar(cx))
                .into_any_element();
        }
        let known = snapshot.as_deref().filter(|_| self.reached);
        let said = alerts(known, self.lost.as_deref());
        let toolbar = self.toolbar(said.len(), cx);
        let body = match (self.tab, &snapshot) {
            (Tab::Alerts, _) => self.alerts_page(said, cx),
            (tab, _) if tab != Tab::Lanes && !self.reached => {
                let (title, next) = match &self.lost {
                    Some(why) => ("No contact with the cluster", why.clone()),
                    None => ("Connecting…", String::new()),
                };
                chrome::empty_state(IconName::Server, title, next, cx).into_any_element()
            }
            (_, None) => {
                chrome::empty_state(IconName::Server, "Connecting…", "", cx).into_any_element()
            }
            (Tab::Overview, Some(s)) => self.overview(s, cx),
            (Tab::Lanes, Some(s)) => self.lanes(s, cx),
            (Tab::Statistics, Some(s)) => self.statistics(s, cx),
            (Tab::Plugins, Some(s)) => self.plugins(s, cx),
            (Tab::Log, Some(s)) => self.log(s, cx),
        };
        let stale = self.lost.is_some() && self.reached && self.tab != Tab::Alerts;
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
            .into_any_element()
    }
}
