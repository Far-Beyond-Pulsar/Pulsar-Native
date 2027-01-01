//! The statistics and the panel beside the lanes: a build, its jobs and those
//! that took longest.

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_nebula::proto::{LaneKind, Outcome};
use ui::{h_flex, v_flex, ActiveTheme as _, IconName, StyledExt as _};
use ui_common::chrome;
use ui_common::tokens;

use super::queries::{BuildInfo, JobRef};
use super::style::Palette;
use super::time::{count, duration, percent};
use super::{layout, now_ns, Selected, SessionView};

/// The width of the panel beside the lanes, and of the overview's right side.
pub(crate) const SIDE: f32 = 340.0;
/// Slowest jobs listed beside the lanes.
const BESIDE: usize = 10;

pub(crate) fn heading(title: &str) -> Div {
    div()
        .pt_2()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.to_owned())
}

/// A name and its value, on one line.
pub(crate) fn fact(label: &str, value: String, cx: &App) -> Div {
    h_flex()
        .w_full()
        .gap_3()
        .justify_between()
        .text_xs()
        .child(
            div()
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(label.to_owned()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(tokens::MONO)
                .child(value),
        )
}

/// A share as a bar.
pub(crate) fn meter(share: f64, color: Hsla, cx: &App) -> Div {
    div()
        .w_full()
        .h_1p5()
        .rounded_full()
        .bg(cx.theme().secondary)
        .child(
            div()
                .h_full()
                .w(relative(share.clamp(0.0, 1.0) as f32))
                .rounded_full()
                .bg(color),
        )
}

/// A figure to read at a glance.
pub(crate) fn figure(label: &str, value: String, cx: &App) -> Div {
    v_flex()
        .min_w_32()
        .px_3()
        .py_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.to_owned()),
        )
        .child(div().text_lg().font_family(tokens::MONO).child(value))
}

impl SessionView {
    pub(super) fn cache_hits(build: &BuildInfo) -> String {
        match build.ran {
            0 => "—".to_owned(),
            ran => format!(
                "{} ({})",
                percent(f64::from(build.cached) / f64::from(ran)),
                count(u64::from(build.cached))
            ),
        }
    }

    /// A job in a list; a click shows it on the lanes.
    fn job_row(
        &self,
        key: &'static str,
        at: usize,
        job: JobRef,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover = cx.theme().list_hover;
        h_flex()
            .id((key, at))
            .w_full()
            .gap_3()
            .py_0p5()
            .text_xs()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |v, _, _, cx| v.reveal(job, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.recording.string(job.name).to_owned()),
            )
            .child(
                div()
                    .font_family(tokens::MONO)
                    .child(duration(job.duration_ns)),
            )
            .into_any_element()
    }

    pub(super) fn statistics(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(build) = self.described().cloned() else {
            return chrome::empty_state(IconName::Server, "No builds yet", "", cx)
                .into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let p = Palette::new(cx.theme());
        let figures = h_flex()
            .flex_wrap()
            .gap_2()
            .child(figure("Jobs run", count(u64::from(build.ran)), cx))
            .child(figure("Wall time", duration(build.wall_ns()), cx))
            .child(figure(
                "Lane time",
                duration(build.busy_ns[0] + build.busy_ns[1]),
                cx,
            ))
            .child(figure("Longest chain", duration(build.critical_ns), cx))
            .child(figure(
                "Scheduling efficiency",
                percent(build.efficiency()),
                cx,
            ))
            .child(figure("Cache hits", Self::cache_hits(&build), cx));
        let mut lanes = v_flex().w_full().gap_2().child(heading("Lane utilisation"));
        for (kind, available) in [
            (LaneKind::Cpu, build.cpu_lanes),
            (LaneKind::Gpu, build.gpu_lanes),
        ] {
            let share = build.utilisation(kind);
            lanes = lanes
                .child(fact(
                    &format!("{} lanes: {available}", kind.label()),
                    percent(share),
                    cx,
                ))
                .child(meter(share, p.usage(share as f32), cx));
        }
        let mut kinds: Vec<_> = build.kinds.iter().collect();
        kinds.sort_by_key(|k| std::cmp::Reverse(k.1.busy_ns));
        let mut by_kind = v_flex()
            .w_full()
            .gap_1()
            .child(heading("Time by kind of job"));
        for (kind, stat) in kinds {
            by_kind = by_kind.child(fact(
                kind,
                format!(
                    "Jobs: {} · {}",
                    count(u64::from(stat.jobs)),
                    duration(stat.busy_ns)
                ),
                cx,
            ));
        }
        let mut slowest = v_flex().w_full().gap_0p5().child(heading("Slowest jobs"));
        for (at, &job) in build.slowest.iter().enumerate() {
            slowest = slowest.child(self.job_row("nebula-slowest", at, job, cx));
        }
        let page = v_flex()
            .w_full()
            .max_w(px(760.0))
            .gap_3()
            .p_4()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.build_title(&build)),
            )
            .child(figures)
            .child(div().text_xs().text_color(muted).child(
                "Efficiency is the shortest the build could have taken (its longest chain of jobs, \
                 or its work shared by every lane) as a share of the time it took. Lanes are shared \
                 with builds that ran at the same time, which lowers both numbers.",
            ))
            .child(lanes)
            .child(by_kind)
            .child(slowest);
        div()
            .id("nebula-statistics")
            .size_full()
            .child(
                v_flex()
                    .size_full()
                    .child(page)
                    .scrollable(ui::scroll::ScrollbarAxis::Vertical),
            )
            .into_any_element()
    }

    /// The selected job, if any, over the described build.
    pub(super) fn side_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let mut column = v_flex().w_full().gap_1p5().p_3();
        match self.selected {
            Some(Selected::Recorded(job)) => {
                column = column.child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.recording.string(job.name).to_owned()),
                );
                if let Some((kind, index)) = job.lane {
                    column =
                        column.child(fact("Lane", format!("{} {}", kind.label(), index + 1), cx));
                }
                column = column
                    .child(fact(
                        "Machine",
                        layout::machine_name(&self.recording, job.process),
                        cx,
                    ))
                    .child(fact("Duration", duration(job.duration_ns), cx));
                // The details shown may still be the last selection's.
                if let Some(details) = self.details.value().filter(|_| !self.details.running()) {
                    if let Some(record) = &details.record {
                        let outcome = match &record.outcome {
                            Outcome::Succeeded => "Succeeded",
                            Outcome::Cached => "Cache hit",
                            Outcome::Failed(_) => "Failed",
                            Outcome::Skipped => "Skipped",
                        };
                        column = column
                            .child(fact("Kind", record.kind.clone(), cx))
                            .child(fact("Outcome", outcome.to_owned(), cx))
                            .child(fact("Jobs it needed", record.needs.len().to_string(), cx));
                        if let Outcome::Failed(why) = &record.outcome {
                            column =
                                column.child(div().text_xs().text_color(danger).child(why.clone()));
                        }
                    }
                    if !details.steps.is_empty() {
                        column = column.child(heading("Steps"));
                        for (step, ns) in &details.steps {
                            column = column.child(fact(step, duration(*ns), cx));
                        }
                    }
                    if !details.log.is_empty() {
                        column = column.child(heading("Output"));
                        for (_, line) in &details.log {
                            column = column.child(
                                div()
                                    .text_xs()
                                    .font_family(tokens::MONO)
                                    .child(line.clone()),
                            );
                        }
                        if details.log_cut {
                            column = column.child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child("More in the Log tab."),
                            );
                        }
                    }
                }
                if let Some(e) = &self.details.error {
                    column = column.child(div().text_xs().text_color(danger).child(e.clone()));
                }
            }
            Some(Selected::Running(build, job)) => {
                let running = self
                    .running
                    .iter()
                    .find(|j| (j.build, j.job) == (build, job));
                column = match running {
                    Some(running) => column
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(running.title.clone()),
                        )
                        .child(fact(
                            "Lane",
                            format!("{} {}", running.lane.label(), running.index + 1),
                            cx,
                        ))
                        .child(fact(
                            "Running for",
                            duration(now_ns().saturating_sub(running.start_ns)),
                            cx,
                        ))
                        .when_some(running.step, |column, (step, _)| {
                            column.child(fact("Step", step.name().to_owned(), cx))
                        }),
                    None => column.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("This job has ended. Click it again once it is written."),
                    ),
                };
            }
            None => {
                column = column.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Click a job to see it in full."),
                );
            }
        }
        if let Some(build) = self.described().cloned() {
            column = column
                .child(heading("Build"))
                .child(div().text_xs().truncate().child(self.build_title(&build)))
                .child(fact("Wall time", duration(build.wall_ns()), cx))
                .child(fact(
                    "Jobs ended",
                    format!("{} of {}", build.ended(), build.jobs),
                    cx,
                ))
                .child(fact("Cache hits", Self::cache_hits(&build), cx))
                .child(heading("Slowest jobs"));
            for (at, &job) in build.slowest.iter().take(BESIDE).enumerate() {
                column = column.child(self.job_row("nebula-beside", at, job, cx));
            }
        }
        div()
            .id("nebula-side")
            .w(px(SIDE))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .size_full()
                    .child(column)
                    .scrollable(ui::scroll::ScrollbarAxis::Vertical),
            )
            .into_any_element()
    }
}
