//! The cluster's overview, statistics, plugins and alerts, as its web page
//! shows them.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_nebula::proto::wire::{AgentStatus, Verdict};
use ui::tooltip::Tooltip;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, StyledExt as _};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use super::model::{
    busy, lanes_of, mean, reason_of, Data, Fate, Group, Job, Place, Session, Trouble, PAUSE, RUST,
    SECOND,
};
use super::parts::{
    area, card, chip, d, hex, machine_state, meter, missing, mono, nothing, page, quiet, sections,
    series, share_row, state, state_of, swatch, table_head, table_row, tiles, tones, track,
    Columns, Tile, FETCHING, HERE, USE_LINE,
};
use super::time::{bytes, clock, dur, rate};
use super::{ClusterView, Tab};
use crate::view::now_ns;
use crate::view::style::{heat, mix, SERIES};

/// Builds of each kind that the overview lists.
const LISTED: usize = 20;
/// Cores in a row of a machine's squares.
const CORES: usize = 32;

impl Data {
    /// The colour of the build called `part`.
    pub(super) fn color(&self, part: &str) -> Hsla {
        series(self.colors.get(part).copied().unwrap_or(0))
    }

    fn of(&self, trouble: &Trouble) -> String {
        format!("{} {}", self.verdict(trouble), self.gist(trouble))
    }
}

/// How many of `jobs` each machine ran, most first.
pub(super) fn spread<'a>(
    data: &'a Data,
    jobs: impl Iterator<Item = &'a Job>,
) -> Vec<(&'a str, usize)> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for job in jobs {
        *count.entry(data.machine_of(job)).or_default() += 1;
    }
    let mut count: Vec<_> = count.into_iter().collect();
    count.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    count
}

fn machine_chips<'a>(data: &'a Data, jobs: impl Iterator<Item = &'a Job>, cx: &App) -> AnyElement {
    h_flex()
        .flex_wrap()
        .gap(d(2.0))
        .children(
            spread(data, jobs)
                .into_iter()
                .map(|(name, n)| chip(format!("{name} ×{n}"), cx)),
        )
        .into_any_element()
}

/// What a click on a build under Overview shows.
#[derive(Clone)]
enum Show {
    Output(pulsar_nebula::proto::BuildId),
    Time { start: u64, end: Option<u64> },
}

/// A build in the overview's list.
struct Listed {
    name: String,
    from: Option<u64>,
    state: (IconName, Hsla, &'static str),
    use_of: AnyElement,
    compiles: String,
    running: usize,
    machines: AnyElement,
    time: u64,
    show: Show,
}

const BUILD_COLUMNS: Columns<6> = [1.3, 1.65, 3.8, 0.79, 3.04, 0.6];

impl ClusterView {
    pub(super) fn overview(&self, data: &Data, cx: &mut Context<Self>) -> AnyElement {
        let Some(status) = &data.status else {
            return div().into_any_element();
        };
        let last = data.sessions.last();
        if status.cells.is_empty() && data.agents.is_empty() && last.is_none() {
            return chrome::empty_state(
                IconName::Server,
                "No agents",
                "Start an agent and give it the coordinators' addresses.",
                cx,
            )
            .into_any_element();
        }
        let content = sections()
            .child(self.overview_tiles(data, last, cx))
            .children(last.map(|last| Self::building_now(data, last, cx)))
            .child(self.builds(data, cx))
            .children((!status.cells.is_empty()).then(|| self.cells(data, cx)))
            .when(status.cells.is_empty() || !data.agents.is_empty(), |page| {
                page.child(Self::nodes(data, cx))
            })
            .child(Self::coordinators(data, cx));
        page("nebula-cluster-overview", content)
    }

    fn overview_tiles(&self, data: &Data, last: Option<&Session>, cx: &App) -> Div {
        let now = now_ns();
        let (running, slots) = data.use_of_lanes();
        let live = data.agents.iter().filter(|a| a.alive).count();
        let since = now.saturating_sub(60 * SECOND);
        let recent = data
            .on_cluster()
            .filter(|job| job.end_ns.is_some_and(|end| end > since));
        let done = last.map_or(0, |last| last.cluster + last.cached);
        let done_note = match last {
            None => "none seen yet".to_owned(),
            Some(last) if last.cached > 0 => format!("{} of them from the cache", last.cached),
            Some(last) => format!("on the cluster since {}", clock(last.start_ns)),
        };
        let count = |fate| data.troubles.iter().filter(|t| t.fate == fate).count();
        let (failed, redone, again) =
            (count(Fate::Failed), count(Fate::Redone), count(Fate::Again));
        let mut more = Vec::new();
        if redone > 0 {
            more.push(format!(
                "{redone} more failed on the cluster, then compiled here"
            ));
        }
        if again > 0 {
            more.push(format!("{again} failed or given up, then run again"));
        }
        let knows_here = !data.compiles.is_empty() || data.kept_here().next().is_some();
        tiles(
            [
                Tile {
                    of: format!("/{slots}"),
                    live: running > 0,
                    ..Tile::new(
                        "Lanes busy",
                        running.to_string(),
                        format!("{live} of {} agents alive", data.agents.len()),
                    )
                },
                Tile::new("Compiles done", done.to_string(), done_note),
                Tile::new(
                    "Per minute",
                    recent.count().to_string(),
                    "finished in the last 60 s",
                ),
                if knows_here {
                    Tile::new(
                        "Kept on this machine",
                        last.map_or(0, |last| last.here).to_string(),
                        "in this build",
                    )
                } else {
                    Tile::new("Kept on this machine", "0", "none told of yet")
                },
                Tile {
                    bad: failed > 0,
                    warns: !more.is_empty(),
                    ..Tile::new(
                        "Failed",
                        failed.to_string(),
                        if more.is_empty() {
                            "compiles".to_owned()
                        } else {
                            more.join(" · ")
                        },
                    )
                },
                match last {
                    Some(last) if !last.running.is_empty() => Tile::new(
                        "Build time",
                        dur(now.saturating_sub(last.start_ns)),
                        "and counting",
                    ),
                    Some(last) => Tile::new(
                        "Build time",
                        dur(last.end_ns - last.start_ns),
                        format!("ended {}", clock(last.end_ns)),
                    ),
                    None => Tile::new("Build time", "–", "no build yet"),
                },
            ],
            cx,
        )
    }

    fn building_now(data: &Data, last: &Session, cx: &App) -> Div {
        let (tone, now) = (tones(cx), now_ns());
        let note = match last.running.len() {
            0 => String::new(),
            n => format!("{n} on the cluster"),
        };
        let units = last.running.iter().map(|at| {
            let job = &data.jobs[*at];
            let color = data.color(job.part());
            h_flex()
                .w(d(190.0))
                .flex_grow()
                .mb(d(6.0))
                .gap(d(8.0))
                .rounded(d(4.0))
                .border_1()
                .border_color(tone.border)
                .overflow_hidden()
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(mix(tone.background, color, 0.16), 0.0),
                    linear_color_stop(tone.background, 0.7),
                ))
                .child(div().flex_none().w(d(3.0)).h(d(22.0)).bg(color))
                .child(mono(job.unit().to_owned()).flex_1().min_w_0().truncate())
                .child(
                    mono(dur(job.took(now)))
                        .flex_none()
                        .pr(d(8.0))
                        .text_color(tone.muted),
                )
        });
        card("Compiling now", note, cx).child(if last.running.is_empty() {
            quiet("Nothing is compiling on the cluster right now.", cx)
        } else {
            h_flex()
                .flex_wrap()
                .gap_x(d(6.0))
                .px(d(12.0))
                .pt(d(10.0))
                .pb(d(4.0))
                .text_xs()
                .children(units)
                // Hold the columns of a last row that is not full.
                .children((0..8).map(|_| div().w(d(190.0)).flex_grow()))
        })
    }

    /// The builds the cluster lists, those this editor ran, and the compiles
    /// that are of no known build.
    fn listed(&self, data: &Data, cx: &App) -> Vec<Listed> {
        let (tone, now) = (tones(cx), now_ns());
        let running = (Severity::Info, "Running");
        let of = |(severity, word): (Severity, &'static str)| {
            let icon = match severity {
                Severity::Info => IconName::Activity,
                other => other.icon(),
            };
            (icon, tone.of(severity), word)
        };
        let mut out = Vec::new();
        let mut jobs_of: HashMap<_, Vec<&Job>> = HashMap::new();
        let mut own: HashMap<&str, Vec<&Job>> = HashMap::new();
        for job in &data.jobs {
            if let Some(named) = &job.named {
                own.entry(&named.build).or_default().push(job);
            } else if let Some(build) = job.build {
                jobs_of.entry(build).or_default().push(job);
            }
        }
        let time_of = |jobs: &[&Job]| {
            let start = jobs.iter().map(|j| j.start_ns).min().unwrap_or(now);
            let end = jobs.iter().map(|j| j.end(now)).max().unwrap_or(now);
            (start, end)
        };
        // Builds of this editor go by what it calls them.
        let mut own: Vec<_> = own.into_iter().collect();
        own.sort_by_key(|(_, jobs)| std::cmp::Reverse(time_of(jobs).0));
        for (name, jobs) in own.into_iter().take(LISTED) {
            let (start, end) = time_of(&jobs);
            let live = jobs.iter().filter(|j| j.end_ns.is_none()).count();
            let failed = jobs.iter().any(|j| j.fate == Some(Fate::Failed));
            out.push(Listed {
                name: name.to_owned(),
                from: Some(start),
                state: of(if live > 0 {
                    running
                } else if failed {
                    (Severity::Error, "Failed")
                } else {
                    (Severity::Success, "Done")
                }),
                use_of: spark(&jobs, start, end, now, tone.background),
                compiles: jobs.len().to_string(),
                running: live,
                machines: machine_chips(data, jobs.iter().copied(), cx),
                time: end - start,
                show: Show::Time {
                    start,
                    end: (live == 0).then_some(end),
                },
            });
        }
        let named = data.builds.iter().rev().filter(|b| {
            let ours = data
                .jobs
                .iter()
                .any(|j| j.build == Some(b.summary.build) && j.named.is_some());
            !b.summary.label.starts_with("rustc ") && !ours
        });
        for build in named.take(LISTED) {
            let b = &build.summary;
            let jobs = jobs_of.get(&b.build).map_or(&[][..], Vec::as_slice);
            let (start, end) = if jobs.is_empty() {
                (build.seen_ns, build.seen_ns)
            } else {
                time_of(jobs)
            };
            let good = !jobs.is_empty() && jobs.iter().all(|j| j.fate != Some(Fate::Failed));
            let color = data.color(&b.label);
            let all = b.jobs.max(1) as f32;
            let part = |n: u32, color: Hsla| div().h_full().w(relative(n as f32 / all)).bg(color);
            out.push(Listed {
                name: b.label.clone(),
                from: None,
                state: of(if b.failed > 0 && !good {
                    (Severity::Error, "Failed")
                } else if b.done < b.jobs {
                    running
                } else {
                    (Severity::Success, "Done")
                }),
                use_of: h_flex()
                    .w_full()
                    .h(d(8.0))
                    .rounded(d(3.0))
                    .overflow_hidden()
                    .bg(tone.hover)
                    .child(part(b.done.saturating_sub(b.failed), color))
                    .child(part(b.failed, tone.bad))
                    .into_any_element(),
                compiles: format!("{}/{}", b.done, b.jobs),
                running: 0,
                machines: machine_chips(data, jobs.iter().copied(), cx),
                time: end - start,
                show: Show::Output(b.build),
            });
        }
        for (at, session) in data.sessions.iter().enumerate().rev().take(8) {
            let jobs: Vec<&Job> = session.jobs.iter().map(|at| &data.jobs[*at]).collect();
            let rust: Vec<&Job> = jobs.iter().copied().filter(|j| j.part() == RUST).collect();
            if rust.is_empty() {
                continue;
            }
            let latest = at + 1 == data.sessions.len();
            let end = if session.running.is_empty() {
                session.end_ns
            } else {
                now
            };
            out.push(Listed {
                name: RUST.to_owned(),
                from: Some(session.start_ns),
                state: of(if !session.running.is_empty() {
                    running
                } else if latest && now.saturating_sub(session.end_ns) < PAUSE {
                    (Severity::Info, "Between compiles")
                } else if jobs.iter().any(|j| j.fate == Some(Fate::Failed)) {
                    (Severity::Error, "Failed")
                } else {
                    (Severity::Success, "Done")
                }),
                use_of: spark(&jobs, session.start_ns, end, now, tone.background),
                compiles: rust.len().to_string(),
                running: rust
                    .iter()
                    .filter(|j| j.on_cluster() && j.end_ns.is_none())
                    .count(),
                machines: machine_chips(data, rust.iter().copied(), cx),
                time: end - session.start_ns,
                show: Show::Time {
                    start: session.start_ns,
                    end: session.running.is_empty().then_some(session.end_ns),
                },
            });
        }
        out
    }

    fn builds(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let listed = self.listed(data, cx);
        let body = card("Builds", "click a row to see it in the lanes", cx);
        if listed.is_empty() {
            return body.child(nothing(
                "No build yet",
                "Builds sent to this cluster are listed here.",
                cx,
            ));
        }
        let heads = [
            "Build",
            "State",
            "Lanes busy over its time",
            "Compiles",
            "Machines",
            "Time",
        ];
        body.child(table_head(BUILD_COLUMNS, heads, cx)).children(
            listed.into_iter().enumerate().map(|(at, build)| {
                let (icon, color, word) = build.state;
                let show = build.show;
                let name = v_flex()
                    .child(
                        h_flex()
                            .gap(d(4.0))
                            .child(swatch(data.color(&build.name)))
                            .child(div().min_w_0().truncate().child(build.name)),
                    )
                    .children(build.from.map(|from| {
                        div()
                            .text_xs()
                            .text_color(tone.muted)
                            .child(format!("from {}", clock(from)))
                    }));
                let compiles = h_flex()
                    .gap_1()
                    .font_family(tokens::MONO)
                    .child(build.compiles)
                    .when(build.running > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(tone.info)
                                .child(format!("{} running", build.running)),
                        )
                    });
                table_row(
                    ("nebula-cluster-build", at),
                    BUILD_COLUMNS,
                    [
                        name.into_any_element(),
                        state_of(icon, color, word).into_any_element(),
                        build.use_of,
                        compiles.into_any_element(),
                        build.machines,
                        mono(dur(build.time)).into_any_element(),
                    ],
                    cx,
                )
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| match show {
                    Show::Output(build) => view.open_output(build, cx),
                    Show::Time { start, end } => view.show_time(start, end, cx),
                }))
            }),
        )
    }

    /// The cells of a large cluster. A click opens one: its agents and lanes
    /// are then shown too.
    fn cells(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let cells = data.status.as_ref().map_or(&[][..], |s| &s.cells);
        card("Cells", "click one to show its agents and lanes", cx).children(
            cells.iter().enumerate().map(|(at, cell)| {
                let open = self.wants.cells.contains(&cell.name);
                let name = cell.name.clone();
                h_flex()
                    .id(("nebula-cluster-cell", at))
                    .w_full()
                    .gap(d(10.0))
                    .px(d(12.0))
                    .min_h(d(30.0))
                    .text_sm()
                    .cursor_pointer()
                    .hover(move |s| s.bg(tone.hover))
                    .when(at > 0, |el| el.border_t_1().border_color(tone.border))
                    .child(super::lanes::fold(open))
                    .child(div().font_semibold().child(cell.name.clone()))
                    .child(
                        mono(format!("{} of {} lanes", cell.running, cell.lanes))
                            .text_color(tone.muted),
                    )
                    .child(div().flex_1())
                    .child(if cell.alive {
                        state(Severity::Success, "Up", cx)
                    } else {
                        state(Severity::Error, "Down", cx)
                    })
                    .on_click(cx.listener(move |view, _, _, cx| view.toggle_cell(&name, cx)))
            }),
        )
    }

    fn nodes(data: &Data, cx: &App) -> Div {
        card("Node health", "", cx).child(
            h_flex()
                .flex_wrap()
                .items_start()
                .gap(d(12.0))
                .p(d(12.0))
                .children(data.groups.iter().map(|group| node(data, group, cx))),
        )
    }

    fn coordinators(data: &Data, cx: &App) -> Div {
        let tone = tones(cx);
        let Some(status) = &data.status else {
            return div();
        };
        let rows = status.coordinators.iter().enumerate().map(|(at, c)| {
            let leads = status.leader.as_deref() == Some(c.addr.as_str());
            h_flex()
                .w_full()
                .gap(d(10.0))
                .px(d(12.0))
                .py(d(4.0))
                .min_h(d(38.0))
                .text_sm()
                .when(at > 0, |el| el.border_t_1().border_color(tone.border))
                .child(Icon::new(IconName::Server).size(tokens::ICON_BUTTON))
                .child(mono(c.addr.clone()))
                .child(div().flex_1())
                .child(if !c.alive {
                    state(Severity::Error, "Dead", cx)
                } else if leads {
                    state(Severity::Success, "Leads", cx)
                } else {
                    state(Severity::Success, "Follows", cx)
                })
        });
        card("Coordinators", format!("term {}", status.term), cx).children(rows)
    }

    pub(super) fn statistics(&self, data: &Data, cx: &mut Context<Self>) -> AnyElement {
        let Some(last) = data.sessions.last() else {
            return chrome::empty_state(
                IconName::GraphUp,
                "Nothing to count yet",
                "The figures of a build appear here while it runs.",
                cx,
            )
            .into_any_element();
        };
        let (tone, now) = (tones(cx), now_ns());
        let (_, slots) = data.use_of_lanes();
        let end = if last.running.is_empty() {
            last.end_ns
        } else {
            now
        };
        let took = (end - last.start_ns).max(SECOND);
        let all: Vec<&Job> = last.jobs.iter().map(|at| &data.jobs[*at]).collect();
        let there: Vec<&Job> = all.iter().copied().filter(|j| j.on_cluster()).collect();
        let fetched = |job: &Job| job.run_ns.map_or(0, |run| run.saturating_sub(job.start_ns));
        let fetching: u64 = there.iter().map(|j| fetched(j)).sum();
        let on_lanes: u64 = there.iter().map(|j| j.took(now)).sum();
        let building = on_lanes.saturating_sub(fetching);
        let capacity = (u64::from(slots) * took).max(on_lanes).max(1);
        let share = |ns: u64| ns as f32 / capacity as f32;
        let percent = |share: f32| format!("{:.0}%", share * 100.0);
        let waiting = data.status.as_ref().map_or(0, |s| s.waiting_jobs);
        let figures = tiles(
            [
                Tile::new(
                    "Lane use",
                    percent(share(on_lanes)),
                    format!("of {slots} lanes over {}", dur(took)),
                ),
                Tile::new("Work done", dur(building), "of compiling, lane by lane"),
                Tile::new(
                    "Fetching inputs",
                    dur(fetching),
                    if on_lanes > 0 {
                        let part = fetching as f32 / on_lanes as f32;
                        format!("{} of the time on lanes", percent(part))
                    } else {
                        String::new()
                    },
                ),
                Tile {
                    live: waiting > 0,
                    ..Tile::new("Jobs waiting", waiting.to_string(), "for a free lane now")
                },
            ],
            cx,
        );

        let top = slots.max(1);
        let values = busy(there.iter().copied(), last.start_ns, end, 240, now);
        let values = values.into_iter().map(|v| v / top as f32).collect();
        let scale = v_flex()
            .flex_none()
            .w(d(28.0))
            .h(d(180.0))
            .justify_between()
            .items_end()
            .child(mono(top.to_string()))
            .child(mono(top.div_ceil(2).to_string()))
            .child(mono("0"));
        let rule = |at: f32| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(at))
                .h(px(1.0))
                .bg(tone.border)
        };
        let under = h_flex()
            .justify_between()
            .pl(d(36.0))
            .pt(d(4.0))
            .child(mono(clock(last.start_ns)))
            .child(mono(clock(end)));
        // A little room above the line of all lanes, as the line is drawn there.
        let plot = div()
            .relative()
            .flex_1()
            .h(d(168.0))
            .child(rule(0.0))
            .child(rule(0.5))
            .child(rule(1.0))
            .child(
                area(
                    values,
                    hex(USE_LINE),
                    mix(tone.background, hex(SERIES[0]), 0.2),
                )
                .size_full(),
            );
        let chart = card(
            "Lanes busy over time",
            format!("the build from {}", clock(last.start_ns)),
            cx,
        )
        .child(
            v_flex()
                .p(d(12.0))
                .text_xs()
                .text_color(tone.muted)
                .child(h_flex().items_end().gap(d(8.0)).child(scale).child(plot))
                .child(under),
        );

        let idle = capacity.saturating_sub(building + fetching);
        let parts = [
            ("Compiling", share(building), hex(SERIES[0])),
            ("Fetching inputs", share(fetching), hex(FETCHING)),
            (
                "Idle",
                share(idle),
                crate::view::style::mix(tone.background, tone.foreground, 0.16),
            ),
        ];
        let went = card("Where lane time went", "", cx)
            .child(
                h_flex()
                    .h(d(18.0))
                    .gap(d(2.0))
                    .mx(d(12.0))
                    .my(d(10.0))
                    .children(parts.iter().map(|(_, share, color)| {
                        div()
                            .h_full()
                            .w(relative(*share))
                            .rounded(d(3.0))
                            .bg(*color)
                    })),
            )
            .child(
                h_flex()
                    .gap(d(16.0))
                    .px(d(12.0))
                    .pb(d(10.0))
                    .text_xs()
                    .text_color(tone.muted)
                    .children(parts.iter().map(|(name, share, color)| {
                        h_flex()
                            .gap(d(5.0))
                            .child(div().size(d(10.0)).rounded(d(3.0)).bg(*color))
                            .child(*name)
                            .child(
                                mono(percent(*share))
                                    .font_medium()
                                    .text_color(tone.foreground),
                            )
                    })),
            );

        let by_machine = data.groups.iter().map(|group| {
            let members = || group.agents.iter().map(|at| &data.agents[*at]);
            let mine = there
                .iter()
                .filter(|j| members().any(|a| a.name == j.machine));
            let held: u64 = mine.map(|j| j.took(now)).sum();
            let slots: u32 = members().map(lanes_of).sum();
            let part = held as f32 / (u64::from(slots) * took).max(1) as f32;
            share_row(
                group.short.clone(),
                150.0,
                part,
                hex(SERIES[0]),
                percent(part),
                cx,
            )
        });
        let by_machine = card("Lane use by machine", "", cx)
            .child(v_flex().py(d(4.0)).children(by_machine))
            .when(data.groups.is_empty(), |el| {
                el.child(quiet("No agent.", cx))
            });

        let kept: Vec<&Job> = all
            .iter()
            .copied()
            .filter(|j| j.place == Place::Here)
            .collect();
        let mut whys: HashMap<&str, (usize, &str)> = HashMap::new();
        for job in &kept {
            let (code, why) = job
                .kept
                .as_ref()
                .map_or(("", ""), |k| (k.code.as_str(), k.why.as_str()));
            whys.entry(code).or_insert((0, why)).0 += 1;
        }
        let mut whys: Vec<_> = whys.into_iter().collect();
        whys.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        let most = whys.first().map_or(1, |(_, (n, _))| *n).max(1);
        let reasons = whys.iter().enumerate().map(|(at, (code, (n, why)))| {
            let why = (*why).to_owned();
            share_row(
                reason_of(code).to_owned(),
                240.0,
                *n as f32 / most as f32,
                hex(HERE),
                n.to_string(),
                cx,
            )
            .id(("nebula-kept-why", at))
            .when(!why.is_empty(), |el| {
                el.tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx))
            })
        });
        let note = if kept.is_empty() {
            String::new()
        } else {
            format!("{} of {}", kept.len(), all.len())
        };
        let stayed = card("Why compiles stayed on this machine", note, cx)
            .child(v_flex().py(d(4.0)).children(reasons))
            .when(whys.is_empty(), |el| {
                el.child(quiet(
                    "Every compile of this build went to the cluster.",
                    cx,
                ))
            });

        let content = sections()
            .child(figures)
            .child(chart)
            .child(went)
            .child(
                h_flex()
                    .flex_none()
                    .items_stretch()
                    .gap(d(12.0))
                    .child(by_machine.flex_1())
                    .child(stayed.flex_1()),
            )
            .child(slowest(all, now, cx));
        page("nebula-cluster-statistics", content)
    }

    pub(super) fn plugins(&self, data: &Data, cx: &mut Context<Self>) -> AnyElement {
        const COLUMNS: Columns<5> = [1.4, 0.8, 2.0, 1.0, 1.0];
        const SYNC: Columns<4> = [1.0, 0.72, 1.52, 1.16];
        let (tone, set) = (tones(cx), &data.set);
        let signatures = if set.settings.require_signed_plugins {
            "Required"
        } else {
            "Not required"
        };
        let figures = tiles(
            [
                Tile::new(
                    "Plugin set",
                    set.number.to_string(),
                    "committed by the coordinators",
                ),
                Tile::new("Plugins", set.plugins.len().to_string(), "in the set"),
                Tile::new("Signatures", signatures, "for a plugin file"),
            ],
            cx,
        );
        let chips = |names: Vec<String>| {
            h_flex()
                .flex_wrap()
                .gap(d(2.0))
                .children(names.into_iter().map(|name| chip(name, cx)))
        };
        let plugins = card("Plugins", "", cx);
        let plugins = if set.plugins.is_empty() {
            plugins.child(nothing(
                "The set is empty",
                "Add one with nebula plugins add.",
                cx,
            ))
        } else {
            let heads = ["Plugin", "Version", "Builders", "Host", "Agents with it"];
            plugins.child(table_head(COLUMNS, heads, cx)).children(
                set.plugins.iter().enumerate().map(|(at, plugin)| {
                    let (have, agents) = data.synced(&plugin.id);
                    let builders = plugin.builders.iter().map(|b| b.builder.id.to_string());
                    let severity = if have == agents {
                        Severity::Success
                    } else {
                        Severity::Warning
                    };
                    table_row(
                        ("nebula-plugin", at),
                        COLUMNS,
                        [
                            div().child(plugin.id.clone()).into_any_element(),
                            mono(plugin.version.clone()).into_any_element(),
                            chips(builders.collect()).into_any_element(),
                            mono(plugin.host_version.clone()).into_any_element(),
                            state(severity, format!("{have} of {agents}"), cx).into_any_element(),
                        ],
                        cx,
                    )
                }),
            )
        };
        let sync = card("Agent sync", "", cx);
        let sync = if data.agents.is_empty() {
            sync.child(nothing("No agents", "", cx))
        } else {
            sync.child(table_head(SYNC, ["Agent", "Set", "State", "Refused"], cx))
                .children(data.agents.iter().enumerate().map(|(at, agent)| {
                    let health = match &agent.sync_error {
                        Some(why) => div().text_color(tone.bad).child(why.clone()),
                        None if agent.ready_set >= set.number => {
                            state(Severity::Success, "Synced", cx)
                        }
                        None => state(Severity::Warning, "Syncing", cx),
                    };
                    let refused = if agent.refused.is_empty() {
                        div().text_color(tone.muted).child("none")
                    } else {
                        h_flex().flex_wrap().gap(d(2.0)).children(
                            agent.refused.iter().enumerate().map(|(n, refused)| {
                                let why = refused.reason.clone();
                                chip(format!("{} {}", refused.id, refused.version), cx)
                                    .id(("nebula-refused", (at << 16) | n))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(why.clone()).build(window, cx)
                                    })
                            }),
                        )
                    };
                    table_row(
                        ("nebula-sync", at),
                        SYNC,
                        [
                            div().child(agent.name.clone()).into_any_element(),
                            mono(agent.ready_set.to_string()).into_any_element(),
                            health.into_any_element(),
                            refused.into_any_element(),
                        ],
                        cx,
                    )
                }))
        };
        let check = match &data.check {
            None => missing("This editor has no builders to ask about.", cx),
            Some(Err(why)) => div().text_color(tone.bad).child(why.clone()),
            Some(Ok(answer)) => {
                let (severity, word, mut reasons) = match &answer.verdict {
                    Verdict::WillRun => (Severity::Success, "Will run", Vec::new()),
                    Verdict::Slowly(why) => (Severity::Warning, "Slowly", why.clone()),
                    Verdict::WillNot(why) => (Severity::Error, "Will not run", why.clone()),
                };
                // The reasons name what is missing; without any, the mismatches do.
                if reasons.is_empty() {
                    reasons = answer.mismatches.iter().map(ToString::to_string).collect();
                }
                v_flex()
                    .gap_1()
                    .child(state(severity, word, cx))
                    .children(reasons.into_iter().map(|why| div().text_xs().child(why)))
            }
        };
        let content = sections()
            .child(figures)
            .child(plugins)
            .child(sync)
            .child(card("Build check", "", cx).child(check.p(d(12.0)).text_sm()));
        page("nebula-cluster-plugins", content)
    }

    pub(super) fn alerts_page(
        &self,
        said: Vec<(Severity, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if said.is_empty() {
            return chrome::empty_state(
                IconName::Info,
                "No alerts",
                "Lost coordinators and agents, refused plugins and failed jobs are listed here.",
                cx,
            )
            .into_any_element();
        }
        let ground = tones(cx).background;
        let content = sections().children(said.into_iter().take(200).map(|(severity, text)| {
            let color = tones(cx).of(severity);
            h_flex()
                .w_full()
                .px(d(8.0))
                .py(d(6.0))
                .gap(d(8.0))
                .rounded(cx.theme().radius)
                .bg(mix(ground, color, 0.08))
                .border_1()
                .border_color(mix(ground, color, 0.35))
                .text_sm()
                .child(
                    Icon::new(severity.icon())
                        .flex_none()
                        .size(tokens::ICON_BUTTON)
                        .text_color(color),
                )
                .child(div().flex_1().min_w_0().child(text))
        }));
        page("nebula-cluster-alerts", content)
    }

    /// Show the lanes over the time of a build. A running one is followed; one
    /// that ended is held still.
    fn show_time(&mut self, start: u64, end: Option<u64>, cx: &mut Context<Self>) {
        let took = end.unwrap_or_else(now_ns).saturating_sub(start);
        let span = (took + took / 12).max(15 * SECOND);
        self.choose(span, end.map(|end| end + took / 25));
        self.show_tab(Tab::Lanes, cx);
    }

    /// What is said of a compile that went wrong, for the log.
    pub(super) fn said_of(data: &Data, trouble: &Trouble) -> String {
        format!("{}: {}", trouble.unit, data.of(trouble))
    }
}

/// A small line of how many lanes a build kept busy.
fn spark(jobs: &[&Job], start: u64, end: u64, now: u64, ground: Hsla) -> AnyElement {
    let ran = jobs.iter().copied().filter(|j| j.place != Place::Cache);
    let values = busy(ran, start, end.max(start + SECOND), 120, now);
    let top = values.iter().copied().fold(1.0, f32::max);
    // The line keeps clear of the top, and lies a little over the foot.
    let values = values.into_iter().map(|v| 0.04 + v / top * 0.84).collect();
    area(values, hex(USE_LINE), mix(ground, hex(SERIES[0]), 0.2))
        .w_full()
        .h(d(26.0))
        .into_any_element()
}

/// How one machine is.
fn node(data: &Data, group: &Group, cx: &App) -> Div {
    let tone = tones(cx);
    let members: Vec<&AgentStatus> = group.agents.iter().map(|at| &data.agents[*at]).collect();
    let Some(agent) = members.first().copied() else {
        return div();
    };
    let load = &agent.load;
    let slots: u32 = members.iter().map(|a| lanes_of(a)).sum();
    let running: u32 = members.iter().map(|a| a.running).sum();
    let alive = members.iter().all(|a| a.alive);
    let muted = |text: String| div().text_color(tone.muted).child(text);
    let cores = || {
        let rows = load.core_percent.chunks(CORES);
        rows.map(|row| {
            h_flex().w_full().gap(d(2.0)).children(row.iter().map(|p| {
                div()
                    .flex_1()
                    .h(d(12.0))
                    .rounded(d(2.0))
                    .bg(heat(f32::from(*p) / 100.0))
            }))
        })
    };
    let used = agent.memory_bytes.saturating_sub(agent.free_memory_bytes);
    let held = used as f32 / agent.memory_bytes.max(1) as f32;
    let free = load.disk_free_bytes as f32 / load.disk_total_bytes.max(1) as f32;
    let gpus = load.gpus.iter().enumerate().map(|(i, gpu)| {
        let name = if load.gpus.len() > 1 {
            format!("GPU{i}")
        } else {
            "GPU".to_owned()
        };
        let said = match gpu.busy_percent {
            Some(busy) => mono(format!("{busy}%")),
            None => missing("not known", cx),
        };
        let share = f32::from(gpu.busy_percent.unwrap_or(0)) / 100.0;
        meter(name, share, false, said, cx)
    });
    let io = |name: &'static str, said: String| {
        h_flex()
            .gap(d(6.0))
            .font_family(tokens::MONO)
            .child(muted(name.to_owned()))
            .child(said)
    };
    v_flex()
        .w(d(379.0))
        .max_w_full()
        .gap(d(7.0))
        .px(d(12.0))
        .pt(d(8.0))
        .pb(d(10.0))
        .border_1()
        .border_color(tone.border)
        .rounded(cx.theme().radius)
        .bg(tone.surface)
        .text_xs()
        .when(!alive, |el| el.opacity(0.55))
        .child(
            h_flex()
                .gap(d(6.0))
                .child(Icon::new(IconName::Computer).size(tokens::ICON_BUTTON))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_semibold()
                        .child(group.name.clone()),
                )
                .child(machine_state(&members, cx)),
        )
        .child(
            h_flex()
                .gap_1()
                .text_color(tone.muted)
                .child(format!("{} · {} · {slots} lanes ·", agent.os, agent.arch))
                .child(
                    div()
                        .font_medium()
                        .text_color(tone.foreground)
                        .child(running.to_string()),
                )
                .child("building"),
        )
        .map(|el| match mean(&load.core_percent) {
            None => el.child(missing("Core load is not reported.", cx)),
            Some(cpu) => el
                .child(meter(
                    "CPU",
                    cpu / 100.0,
                    false,
                    mono(format!("{cpu:.0}%")),
                    cx,
                ))
                .child(v_flex().w_full().pl(d(42.0)).gap(d(2.0)).children(cores())),
        })
        .children(gpus)
        .child(meter(
            "RAM",
            held,
            held > 0.9,
            mono(format!("{} / {}", bytes(used), bytes(agent.memory_bytes))),
            cx,
        ))
        .when(load.disk_total_bytes > 0, |el| {
            el.child(meter(
                "Disk",
                1.0 - free,
                free < 0.1,
                mono(format!("{} free", bytes(load.disk_free_bytes))),
                cx,
            ))
        })
        .child(
            h_flex()
                .flex_wrap()
                .justify_between()
                .gap_x(d(12.0))
                .gap_y(d(4.0))
                .pt(d(6.0))
                .border_t_1()
                .border_color(tone.border)
                .child(io(
                    "net",
                    format!(
                        "↓ {} ↑ {}",
                        rate(load.net_receive_rate),
                        rate(load.net_send_rate)
                    ),
                ))
                .child(io(
                    "disk",
                    format!(
                        "r {} w {}",
                        rate(load.disk_read_rate),
                        rate(load.disk_write_rate)
                    ),
                )),
        )
}

fn slowest(mut jobs: Vec<&Job>, now: u64, cx: &App) -> Div {
    const COLUMNS: Columns<5> = [1.65, 0.88, 0.88, 0.79, 2.16];
    let tone = tones(cx);
    // A compile from the cache took no lane.
    jobs.retain(|job| job.place != Place::Cache);
    jobs.sort_by_key(|job| std::cmp::Reverse(job.took(now)));
    jobs.truncate(12);
    let most = jobs.first().map_or(1, |job| job.took(now)).max(1);
    card("Slowest compiles", "the ones worth splitting up", cx)
        .child(table_head(
            COLUMNS,
            ["Crate", "Machine", "Fetching", "Time", ""],
            cx,
        ))
        .children(jobs.into_iter().enumerate().map(|(at, job)| {
            let of_build = if job.place == Place::Here {
                hex(HERE)
            } else {
                hex(SERIES[0])
            };
            let name = h_flex()
                .gap_1()
                .child(mono(job.unit().to_owned()).min_w_0().truncate())
                .when(job.end_ns.is_none(), |el| {
                    el.child(div().text_xs().text_color(tone.info).child("running"))
                });
            let fetched = job
                .run_ns
                .map_or("–".to_owned(), |run| dur(run.saturating_sub(job.start_ns)));
            let share = job.took(now) as f32 / most as f32;
            table_row(
                ("nebula-slowest", at),
                COLUMNS,
                [
                    name.into_any_element(),
                    div().child(job.machine.clone()).into_any_element(),
                    mono(fetched).text_color(tone.muted).into_any_element(),
                    mono(dur(job.took(now))).into_any_element(),
                    h_flex()
                        .child(track(share, 6.0, tone.job(job, of_build), cx))
                        .into_any_element(),
                ],
                cx,
            )
        }))
}
