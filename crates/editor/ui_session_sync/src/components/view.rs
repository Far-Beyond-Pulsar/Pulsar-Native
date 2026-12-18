//! The screen's frame: who is joining what, then the state: the choice of
//! mode, the review of differences, or a card saying where the join stands.

use engine_fs::sync_plan::Choice;
use gpui::prelude::*;
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::Progress,
    spinner::Spinner,
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
};

use super::{
    kit::{icon_tile, identity_header, path_cell, pill, state_card, tones},
    JoinScreen, Phase, Tab,
};
use crate::utils::{format, model::JoinModel};

/// A button with a test selector.
pub(super) fn tagged(selector: &'static str, button: Button) -> Div {
    div()
        .debug_selector(move || selector.to_owned())
        .child(button)
}

impl Render for JoinScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.phase {
            Phase::Review => self.render_review(cx),
            Phase::ChooseMode => self.render_mode_choice(cx),
            _ => self.render_status(cx),
        };
        let access = self.render_access(cx);
        v_flex()
            .size_full()
            .min_h_0()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(identity_header(&self.identity, access, cx))
            .child(body)
    }
}

impl JoinScreen {
    /// Whether this copy may be edited, always in view.
    fn render_access(&self, cx: &mut Context<Self>) -> Div {
        let theme = &tones(cx);
        let (color, icon, text) = match self.phase {
            Phase::Done => (theme.success, IconName::CircleCheck, "You can edit"),
            Phase::Left => (theme.muted_foreground, IconName::Close, "Left the session"),
            _ => (theme.warning, IconName::Lock, "Editing locked until synced"),
        };
        pill(icon, text, color).debug_selector(|| "join-banner".to_owned())
    }

    /// Comparing, syncing, failed, done or left.
    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = tones(cx);
        let muted = theme.muted_foreground;
        let host = self.identity.host.clone();
        let leave = tagged(
            "join-leave",
            Button::new("join-leave")
                .label("Leave session")
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
        )
        .into_any_element();
        let (icon, title, description, body, actions) = match &self.phase {
            Phase::Comparing => (
                Spinner::new().color(theme.info).large().into_any_element(),
                "Comparing your files".to_owned(),
                format!("Reading every file that may differ from {host}'s. Nothing is changed."),
                Vec::new(),
                vec![leave],
            ),
            Phase::Applying(progress) => {
                let percent = progress.fraction() * 100.0;
                let body = v_flex()
                    .w_full()
                    .gap_2()
                    .child(Progress::new().value(percent))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .text_color(muted)
                            .child(format!(
                                "{} of {} files \u{b7} {} of {}",
                                format::count(progress.files_done as usize),
                                format::count(progress.files_total as usize),
                                format::bytes(progress.bytes_done),
                                format::bytes(progress.bytes_total),
                            ))
                            .child(format!("{}%", percent as u32)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(48.0))
                            .px_3()
                            .gap_3()
                            .items_center()
                            .rounded_md()
                            .bg(theme.background)
                            .border_1()
                            .border_color(theme.border)
                            .child(Icon::new(IconName::Page).small().text_color(muted))
                            .child(if progress.current.is_empty() {
                                div().text_xs().text_color(muted).child("Preparing\u{2026}")
                            } else {
                                path_cell(&progress.current, muted)
                            }),
                    );
                let stop = tagged(
                    "join-stop",
                    Button::new("join-stop")
                        .label(if self.stopping() {
                            "Stopping\u{2026}"
                        } else {
                            "Stop"
                        })
                        .disabled(self.stopping())
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
                .into_any_element();
                (
                    icon_tile(IconName::CloudSync, theme.info, 52.0).into_any_element(),
                    format!("Syncing with {host}"),
                    "Stopping keeps the files already in place.".to_owned(),
                    vec![body.into_any_element()],
                    vec![leave, stop],
                )
            }
            Phase::Failed(error) => {
                let body = div()
                    .w_full()
                    .p_3()
                    .rounded_md()
                    .bg(theme.danger.opacity(0.1))
                    .border_1()
                    .border_color(theme.danger.opacity(0.35))
                    .text_xs()
                    .child(error.clone());
                let retry = tagged(
                    "join-retry",
                    Button::new("join-retry")
                        .label("Try again")
                        .icon(IconName::RefreshDouble)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.compare(cx))),
                )
                .into_any_element();
                (
                    icon_tile(IconName::XmarkCircle, theme.danger, 52.0).into_any_element(),
                    "The sync didn't finish".to_owned(),
                    "No file is left half written. Trying again compares afresh.".to_owned(),
                    vec![body.into_any_element()],
                    vec![leave, retry],
                )
            }
            Phase::Done => (
                icon_tile(IconName::CircleCheck, theme.success, 52.0).into_any_element(),
                "You're in sync".to_owned(),
                format!("Your files match {host}'s. What you save now reaches everyone."),
                Vec::new(),
                vec![tagged(
                    "join-close",
                    Button::new("join-close")
                        .label("Start editing")
                        .primary()
                        .on_click(|_, window, _| window.remove_window()),
                )
                .into_any_element()],
            ),
            Phase::Left => (
                icon_tile(IconName::Close, muted, 52.0).into_any_element(),
                "You left the session".to_owned(),
                "Nothing further was changed.".to_owned(),
                Vec::new(),
                Vec::new(),
            ),
            Phase::Review | Phase::ChooseMode => return Empty.into_any_element(),
        };
        state_card(icon, title, description, body, actions, cx)
    }

    fn render_review(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(model) = &self.model else {
            return Empty.into_any_element();
        };
        if model.len() == 0 {
            let success = tones(cx).success;
            let leave = tagged(
                "join-leave",
                Button::new("join-leave")
                    .label("Leave session")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
            )
            .into_any_element();
            let accept = tagged(
                "join-accept",
                Button::new("join-accept")
                    .label("Join")
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
            )
            .into_any_element();
            return state_card(
                icon_tile(IconName::CircleCheck, success, 52.0).into_any_element(),
                "Your files already match",
                format!("Nothing differs from {}'s copy.", self.identity.host),
                Vec::new(),
                vec![leave, accept],
                cx,
            );
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.render_toolbar(model, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(self.render_list(cx))
                    .child(self.render_detail(cx)),
            )
            .child(self.render_footer(model, cx))
            .into_any_element()
    }

    fn render_toolbar(&self, model: &JoinModel, cx: &mut Context<Self>) -> Div {
        let theme = tones(cx);
        let conflicts = model.conflicts().len();
        let now = format::now_ms();
        let recency = model.recency();
        // A time only for a side that has something newer.
        let latest = |count: u32, at: Option<u64>| match at {
            Some(at) if count > 0 => format!(" (latest {})", format::ago(at, now)),
            _ => String::new(),
        };
        let (color, icon, mut fact) = if conflicts == 0 {
            (
                theme.success,
                IconName::CircleCheck,
                "No conflicts: everything can be resolved for you.".to_owned(),
            )
        } else {
            (
                theme.warning,
                IconName::WarningTriangle,
                format!(
                    "{} {} your choice. Newer on your side: {}{}. Newer on the host: {}{}.",
                    format::count(conflicts),
                    if conflicts == 1 {
                        "file needs"
                    } else {
                        "files need"
                    },
                    format::count(recency.mine_newer as usize),
                    latest(recency.mine_newer as u32, recency.mine_latest),
                    format::count(recency.theirs_newer as usize),
                    latest(recency.theirs_newer as u32, recency.theirs_latest),
                ),
            )
        };
        if recency.undated > 0 {
            fact.push_str(&format!(
                " {} {} no order in time, such as a deletion: pick a side.",
                format::count(recency.undated as usize),
                if recency.undated == 1 { "has" } else { "have" }
            ));
        }
        let tab = |id: &'static str, label: String, tab: Tab| {
            let button = Button::new(id)
                .label(label)
                .small()
                .selected(self.tab == tab)
                .on_click(cx.listener(move |this, _, _, cx| this.show_tab(tab, cx)));
            tagged(
                id,
                if self.tab == tab {
                    button
                } else {
                    button.ghost()
                },
            )
        };
        let all = |id: &'static str, label: &'static str, choice: Option<Choice>| {
            tagged(
                id,
                Button::new(id)
                    .label(label)
                    .small()
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_all(choice, cx))),
            )
        };
        v_flex()
            .w_full()
            .flex_none()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(div().flex_1().min_w_0().text_xs().child(fact)),
            )
            .children(self.notice.clone().map(|notice| {
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::Info).small().text_color(theme.info))
                    .child(div().text_xs().child(notice))
            }))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(tab(
                                "join-tab-conflicts",
                                format!("Conflicts ({})", format::count(conflicts)),
                                Tab::Conflicts,
                            ))
                            .child(tab(
                                "join-tab-everything",
                                format!("All changes ({})", format::count(model.len())),
                                Tab::Everything,
                            )),
                    )
                    .when(conflicts > 0, |e| {
                        e.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Resolve all:"),
                                )
                                .child(all("join-all-newer", "Newer", Some(Choice::Newer)))
                                .child(all("join-all-mine", "Mine", Some(Choice::Mine)))
                                .child(all("join-all-theirs", "Host's", Some(Choice::Theirs)))
                                .child(all("join-all-clear", "Clear", None)),
                        )
                    }),
            )
    }

    fn render_footer(&self, model: &JoinModel, cx: &mut Context<Self>) -> Div {
        let theme = tones(cx);
        let t = model.totals();
        let mut chips = Vec::new();
        let mut chip = |count: usize, icon: IconName, label: String, color: Hsla| {
            if count > 0 {
                chips.push(pill(
                    icon,
                    format!("{} {label}", format::count(count)),
                    color,
                ));
            }
        };
        chip(
            t.download.files,
            IconName::CloudDownload,
            format!("down \u{b7} {}", format::bytes(t.download.bytes)),
            theme.info,
        );
        chip(
            t.upload.files,
            IconName::CloudUpload,
            format!("up \u{b7} {}", format::bytes(t.upload.bytes)),
            theme.info,
        );
        chip(
            t.merge.files,
            IconName::GitMerge,
            "merged".into(),
            theme.success,
        );
        chip(
            t.delete_local.files,
            IconName::Trash,
            "deleted here".into(),
            theme.danger,
        );
        chip(
            t.delete_remote.files,
            IconName::Trash,
            "deleted on host".into(),
            theme.danger,
        );
        chip(
            t.keep_local.files,
            IconName::Computer,
            "kept here".into(),
            theme.muted_foreground,
        );
        let open = t.unresolved.files;
        let (note_color, note) = if open > 0 {
            (
                theme.warning,
                format!(
                    "Choose for {} more {} to continue.",
                    format::count(open),
                    if open == 1 { "file" } else { "files" }
                ),
            )
        } else {
            (
                theme.muted_foreground,
                match t.replaced_here.files {
                    0 => "No file of yours is replaced or deleted.".to_owned(),
                    n => format!(
                        "{} of your files replaced or deleted. Copies are kept in .pulsar/trash.",
                        format::count(n)
                    ),
                },
            )
        };
        h_flex()
            .debug_selector(|| "join-footer".to_owned())
            .w_full()
            .flex_none()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(280.0))
                    .gap_1p5()
                    .child(h_flex().w_full().flex_wrap().gap_1p5().children(chips))
                    .child(div().w_full().text_xs().text_color(note_color).child(note)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(tagged(
                        "join-leave",
                        Button::new("join-leave")
                            .label("Leave session")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
                    ))
                    .child(tagged(
                        "join-accept",
                        Button::new("join-accept")
                            .label("Accept and sync")
                            .icon(IconName::Check)
                            .primary()
                            .disabled(!model.can_accept())
                            .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                    )),
            )
    }
}
