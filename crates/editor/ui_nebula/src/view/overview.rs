//! The overview: the builds, what is running and the machines that ran jobs.

use std::collections::BTreeMap;
use std::ops::Range;

use gpui::*;
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::record;
use ui::{h_flex, scroll::Scrollbar, v_flex, ActiveTheme as _, Icon, IconName, StyledExt as _};
use ui_common::chrome;
use ui_common::tokens;

use super::panels::{fact, heading, meter, SIDE};
use super::queries::BuildInfo;
use super::style::Palette;
use super::time::{count, duration, percent};
use super::{layout, now_ns, SessionView, Tab};

impl SessionView {
    /// What became of a build, and the icon and colour that say it.
    fn state(&self, build: &BuildInfo, cx: &App) -> (IconName, Hsla, &'static str) {
        let theme = cx.theme();
        let running = self.running.iter().any(|j| j.build == build.id);
        if running {
            (IconName::Activity, theme.info, "Running")
        } else if build.failed > 0 {
            (IconName::CircleX, theme.danger, "Failed")
        } else if build.finished() {
            (IconName::CircleCheck, theme.success, "Done")
        } else if self.live.is_some() {
            (IconName::Activity, theme.muted_foreground, "Waiting")
        } else {
            (IconName::TriangleAlert, theme.warning, "Incomplete")
        }
    }

    /// The builds, newest first.
    fn build_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.model.builds.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.model.builds[i].first_ns));
        order
    }

    fn build_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let order = self.build_order();
        let first = order.last().map_or(0, |&i| self.model.builds[i].first_ns);
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);
        let p = Palette::new(theme);
        range
            .filter_map(|at| {
                let build = &self.model.builds[*order.get(at)?];
                let (icon, color, word) = self.state(build, cx);
                let id = build.id;
                let progress = match build.jobs {
                    0 => 0.0,
                    jobs => f64::from(build.ended()) / f64::from(jobs),
                };
                let detail = format!(
                    "{} of {} jobs · {} cached · {} failed · {} skipped · {} · started +{}",
                    count(u64::from(build.ended())),
                    count(u64::from(build.jobs)),
                    count(u64::from(build.cached)),
                    count(u64::from(build.failed)),
                    count(u64::from(build.skipped)),
                    duration(build.wall_ns()),
                    duration(build.first_ns.saturating_sub(first)),
                );
                Some(
                    v_flex()
                        .id(("nebula-build-row", at))
                        .w_full()
                        .h_16()
                        .justify_center()
                        .gap_1()
                        .px_3()
                        .border_b_1()
                        .border_color(border)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.show_build(Some(id), cx);
                            v.show_tab(Tab::Lanes, cx);
                        }))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Icon::new(icon).size(tokens::ICON_ROW).text_color(color))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .child(self.build_title(build)),
                                )
                                .child(div().text_xs().text_color(color).child(word)),
                        )
                        .child(meter(
                            progress,
                            if build.failed > 0 { p.bad } else { p.good },
                            cx,
                        ))
                        .child(div().text_xs().text_color(muted).truncate().child(detail))
                        .into_any_element(),
                )
            })
            .collect()
    }

    /// The running jobs, then each machine as the recording knows it.
    fn cluster(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let now = now_ns();
        let mut running: Vec<_> = self.running.iter().collect();
        running.sort_by_key(|j| j.start_ns);
        let mut column = v_flex()
            .w_full()
            .gap_1p5()
            .p_3()
            .child(heading("Running jobs"));
        if running.is_empty() {
            column = column.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Nothing is running."),
            );
        }
        for job in running {
            let step = job.step.map_or("", |(step, _)| step.name());
            column = column.child(fact(
                &job.title,
                format!(
                    "{} {} {step} {}",
                    job.lane.label(),
                    job.index + 1,
                    duration(now.saturating_sub(job.start_ns))
                ),
                cx,
            ));
        }

        column = column.child(heading("Machines")).child(
            div()
                .text_xs()
                .text_color(muted)
                .child("What was recorded of each. Load is over the shown range."),
        );
        let mut machines: BTreeMap<u32, _> = self
            .model
            .machines
            .iter()
            .map(|(&p, m)| (p, Some(m)))
            .collect();
        for job in self.running.iter() {
            machines
                .entry(record::process_id(job.machine))
                .or_insert(None);
        }
        let p = Palette::new(cx.theme());
        for (process, stat) in machines {
            let lanes_of =
                |kind: LaneKind| stat.map_or(0, |m| m.lanes.iter().filter(|l| l.0 == kind).count());
            let load = self
                .load
                .value()
                .and_then(|l| l.machines.get(&process).copied())
                .unwrap_or(0.0);
            let mut card = v_flex()
                .w_full()
                .gap_1()
                .px_3()
                .py_2()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(layout::machine_name(&self.recording, process)),
                        )
                        .child(percent(f64::from(load))),
                )
                .child(meter(f64::from(load), p.usage(load), cx));
            if let Some(m) = stat {
                card = card
                    .child(fact(
                        "Lanes used",
                        format!(
                            "{} CPU · {} GPU",
                            lanes_of(LaneKind::Cpu),
                            lanes_of(LaneKind::Gpu)
                        ),
                        cx,
                    ))
                    .child(fact(
                        "Jobs",
                        format!(
                            "{} · {} failed",
                            count(u64::from(m.jobs)),
                            count(u64::from(m.failed))
                        ),
                        cx,
                    ))
                    .child(fact("Lane time", duration(m.busy_ns), cx));
            }
            column = column.child(card);
        }
        column
    }

    pub(super) fn overview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let list = uniform_list(
            "nebula-builds",
            self.model.builds.len(),
            cx.processor(|view, range: Range<usize>, _, cx| view.build_rows(range, cx)),
        )
        .track_scroll(&self.builds_scroll)
        .size_full();
        let builds = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(chrome::header(cx).child(div().text_sm().child("Builds")))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list)
                    .child(div().absolute().inset_0().child(Scrollbar::vertical(
                        &self.builds_scrollbar,
                        &self.builds_scroll,
                    ))),
            );
        let cluster = self.cluster(cx);
        h_flex()
            .size_full()
            .items_stretch()
            .child(builds)
            .child(
                div()
                    .id("nebula-cluster")
                    .w(px(SIDE))
                    .flex_shrink_0()
                    .h_full()
                    .border_l_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .size_full()
                            .child(cluster)
                            .scrollable(ui::scroll::ScrollbarAxis::Vertical),
                    ),
            )
            .into_any_element()
    }
}
