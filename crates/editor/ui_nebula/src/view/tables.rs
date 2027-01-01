//! The alerts and the log: lists with only the rows on screen built.

use std::ops::Range;

use gpui::*;
use ui::{h_flex, scroll::Scrollbar, ActiveTheme as _, Icon, IconName};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use super::time::duration;
use super::{layout, SessionView};

/// A list filling its panel, with a scrollbar over it.
pub(crate) fn list(list: UniformList, scrollbar: Scrollbar) -> AnyElement {
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(list.size_full())
        .child(div().absolute().inset_0().child(scrollbar))
        .into_any_element()
}

/// One row of either list.
pub(crate) fn row(id: (&'static str, usize), cx: &App) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h_6()
        .gap_3()
        .px_3()
        .text_xs()
        .whitespace_nowrap()
        .overflow_hidden()
        .border_b_1()
        .border_color(cx.theme().border)
}

fn cell(text: String) -> Div {
    div().min_w_0().truncate().child(text)
}

impl SessionView {
    /// Failed and skipped jobs, latest first.
    fn alert_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let origin = self.recording.totals.t_min;
        let all = &self.model.failures;
        range
            .filter_map(|at| {
                let failure = all.get(all.len().checked_sub(at + 1)?)?;
                let job = failure.job;
                let (severity, what) = if failure.skipped {
                    (
                        Severity::Warning,
                        "Skipped: a job it needs failed".to_owned(),
                    )
                } else {
                    (Severity::Error, failure.message.clone())
                };
                let row = row(("nebula-alert", at), cx)
                    .child(
                        Icon::new(severity.icon())
                            .flex_none()
                            .size(tokens::ICON_ROW)
                            .text_color(severity.color(cx)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w_20()
                            .text_color(muted)
                            .font_family(tokens::MONO)
                            .child(format!(
                                "+{}",
                                duration(job.start_ns.saturating_sub(origin))
                            )),
                    )
                    .child(
                        cell(self.recording.string(job.name).to_owned())
                            .flex_none()
                            .w_64(),
                    )
                    .child(cell(what).flex_1());
                // A skipped job has no place on the lanes.
                Some(if failure.skipped {
                    row.into_any_element()
                } else {
                    row.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |v, _, _, cx| v.reveal(job, cx)))
                        .into_any_element()
                })
            })
            .collect()
    }

    pub(super) fn alerts(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.model.failures.is_empty() {
            return chrome::empty_state(
                IconName::CircleCheck,
                "No alerts",
                "Failed and skipped jobs are listed here.",
                cx,
            )
            .into_any_element();
        }
        let rows = uniform_list(
            "nebula-alerts",
            self.model.failures.len(),
            cx.processor(|view, range: Range<usize>, _, cx| view.alert_rows(range, cx)),
        )
        .track_scroll(&self.alerts_scroll);
        list(
            rows,
            Scrollbar::vertical(&self.alerts_scrollbar, &self.alerts_scroll),
        )
    }

    fn log_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let origin = self.recording.totals.t_min;
        let mut missing = Vec::new();
        let rows = range
            .map(|at| {
                let row = row(("nebula-log", at), cx);
                match self.model.log.line(&self.recording, at) {
                    Some(Ok(line)) => row
                        .child(
                            div()
                                .flex_none()
                                .w_20()
                                .text_color(muted)
                                .font_family(tokens::MONO)
                                .child(format!("+{}", duration(line.t_ns.saturating_sub(origin)))),
                        )
                        .child(
                            cell(layout::machine_name(&self.recording, line.process))
                                .flex_none()
                                .w_32()
                                .text_color(muted),
                        )
                        .child(cell(line.job).flex_none().w_64())
                        .child(cell(line.text).flex_1().font_family(tokens::MONO)),
                    Some(Err(request)) => {
                        if !missing.contains(&request) {
                            missing.push(request);
                        }
                        row.child(div().text_color(muted).child("Loading…"))
                    }
                    None => row,
                }
                .into_any_element()
            })
            .collect();
        if !missing.is_empty() {
            self.request(missing, cx);
        }
        rows
    }

    pub(super) fn log(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.model.log.len == 0 {
            return chrome::empty_state(
                IconName::Info,
                "No output",
                "Lines that jobs write are listed here.",
                cx,
            )
            .into_any_element();
        }
        let rows = uniform_list(
            "nebula-log",
            self.model.log.len,
            cx.processor(|view, range: Range<usize>, _, cx| view.log_rows(range, cx)),
        )
        .track_scroll(&self.log_scroll);
        list(
            rows,
            Scrollbar::vertical(&self.log_scrollbar, &self.log_scroll),
        )
    }
}
