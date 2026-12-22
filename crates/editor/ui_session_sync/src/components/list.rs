//! The file list: only the rows in view are built, whatever the plan's size.

use engine_fs::sync_plan::{Action, Side};
use gpui::prelude::*;
use gpui::*;
use ui::{h_flex, scroll::Scrollbar, v_flex, Icon, IconName, Sizable as _};

use super::{
    kit::{path_cell, tones},
    JoinScreen, Tab,
};
use crate::utils::model::action_label;

const ROW: f32 = 48.0;

fn action_icon(action: Action) -> IconName {
    match action {
        Action::Download => IconName::CloudDownload,
        Action::Upload => IconName::CloudUpload,
        Action::DeleteLocal | Action::DeleteRemote => IconName::Trash,
        Action::Merge => IconName::GitMerge,
        Action::KeepLocal => IconName::Computer,
        Action::Conflict(_) => IconName::WarningTriangle,
    }
}

impl JoinScreen {
    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let count = self.listed().len();
        let theme = tones(cx);
        let frame = v_flex()
            .relative()
            .w(relative(0.38))
            .min_w(px(260.0))
            .max_w(px(420.0))
            .flex_none()
            .h_full()
            .min_h_0()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar);
        if count == 0 {
            let text = match self.tab {
                Tab::Conflicts => "No conflicts",
                Tab::Everything => "Nothing to do",
            };
            return frame
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleCheck)
                        .large()
                        .text_color(theme.success),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(text),
                );
        }
        frame
            .child(
                uniform_list(
                    "join-files",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|row| this.render_row(row, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .track_scroll(&self.scroll),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(Scrollbar::uniform_scroll(&self.scrollbar, &self.scroll)),
            )
    }

    fn render_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(model), Some(&index)) = (&self.model, self.listed().get(row)) else {
            return div().h(px(ROW)).into_any_element();
        };
        let step = model.step(index);
        let action = model.action(index);
        let theme = tones(cx);
        let conflict = matches!(step.action, Action::Conflict(_));
        let color = match action {
            Action::Conflict(_) => theme.warning,
            _ if conflict => theme.success,
            Action::DeleteLocal | Action::DeleteRemote => theme.danger,
            _ => theme.info,
        };
        let detail = match step.newer() {
            Some(Side::Mine) if matches!(action, Action::Conflict(_)) => "Yours newer",
            Some(Side::Theirs) if matches!(action, Action::Conflict(_)) => "Host's newer",
            _ => action_label(action),
        };
        let name = step.path.rsplit('/').next().unwrap_or(&step.path);
        let selector = format!("join-row-{name}");
        let selected = self.selected == Some(index);
        h_flex()
            .id(row)
            .debug_selector(move || selector.clone())
            .w_full()
            .h(px(ROW))
            .gap_2p5()
            .px_3()
            .items_center()
            .cursor_pointer()
            .border_l_2()
            .border_color(if selected {
                theme.info
            } else {
                transparent_black()
            })
            .when(selected, |e| e.bg(theme.secondary))
            .hover(|e| e.bg(theme.secondary))
            .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
            .child(Icon::new(action_icon(action)).small().text_color(color))
            .child(path_cell(&step.path, theme.muted_foreground))
            .child(div().flex_none().text_xs().text_color(color).child(detail))
            .into_any_element()
    }
}
