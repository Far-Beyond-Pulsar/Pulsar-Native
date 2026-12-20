//! The first connection to a host: what joining would do here, and how this
//! copy is to follow it. Nothing has changed until the choice is confirmed.

use engine_fs::sync::SyncMode;
use gpui::prelude::*;
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Disableable as _, Icon, IconName, Sizable as _,
};

use super::{
    kit::{self, icon_tile, path_cell},
    view::tagged,
    JoinScreen,
};
use crate::utils::{format, model::Count};

const FILE_ROW: f32 = 40.0;

impl JoinScreen {
    pub(super) fn render_mode_choice(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = kit::tones(cx);
        let muted = theme.muted_foreground;
        let summary = &self.summary;
        let law = self.picked == SyncMode::AuthorityLaw;

        let tile =
            |icon: IconName, count: Count, label: &'static str, color: Hsla| {
                let color = if count.files == 0 { muted } else { color };
                h_flex()
                    .flex_1()
                    .min_w(px(150.0))
                    .gap_3()
                    .items_center()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(icon_tile(icon, color, 32.0))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(format::count(count.files)),
                            )
                            .child(
                                div().w_full().text_xs().text_color(muted).truncate().child(
                                    format!("{label} \u{b7} {}", format::bytes(count.bytes)),
                                ),
                            ),
                    )
            };
        let lost = if law { theme.danger } else { theme.warning };
        let tiles = h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .child(tile(IconName::Replace, summary.replaced, "replaced", lost))
            .child(tile(IconName::Trash, summary.removed, "removed", lost))
            .child(tile(
                IconName::CloudDownload,
                summary.added,
                "added",
                theme.info,
            ))
            .when(summary.sent.files > 0, |e| {
                e.child(tile(
                    IconName::CloudUpload,
                    summary.sent,
                    "sent",
                    theme.info,
                ))
            });

        let card = |mode: SyncMode,
                    id: &'static str,
                    icon: IconName,
                    title: &'static str,
                    headline: &'static str,
                    points: [(IconName, &'static str); 3]| {
            let selected = self.picked == mode;
            let accent = if selected { theme.info } else { theme.border };
            v_flex()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_1()
                .min_w(px(300.0))
                .gap_3()
                .p_4()
                .rounded_lg()
                .border_2()
                .border_color(accent)
                .bg(if selected {
                    theme.info.opacity(0.08)
                } else {
                    theme.sidebar
                })
                .cursor_pointer()
                .hover(|e| e.bg(theme.info.opacity(0.05)))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(icon_tile(
                            icon,
                            if selected { theme.info } else { muted },
                            36.0,
                        ))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(div().text_xs().text_color(muted).child(headline)),
                        )
                        .child(
                            Icon::new(if selected {
                                IconName::CircleCheck
                            } else {
                                IconName::Circle
                            })
                            .text_color(if selected {
                                theme.info
                            } else {
                                muted.opacity(0.5)
                            }),
                        ),
                )
                .child(v_flex().gap_2().children(points.map(|(icon, text)| {
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Icon::new(icon).xsmall().text_color(muted))
                        .child(div().flex_1().min_w_0().text_xs().child(text))
                })))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.picked = mode;
                    cx.notify();
                }))
        };
        let cards = h_flex()
            .w_full()
            .flex_wrap()
            .items_stretch()
            .gap_3()
            .child(card(
                SyncMode::AuthorityLaw,
                "mode-authority",
                IconName::Crown,
                "Authority is law",
                "The host's copy always wins",
                [
                    (IconName::Replace, "Your differing files are overwritten"),
                    (IconName::Trash, "Files the host lacks are removed"),
                    (
                        IconName::RefreshDouble,
                        "Every time you connect, without asking",
                    ),
                ],
            ))
            .child(card(
                SyncMode::Merge,
                "mode-merge",
                IconName::GitMerge,
                "Merge",
                "You decide what happens",
                [
                    (IconName::Check, "Simple differences are resolved for you"),
                    (IconName::WarningTriangle, "You are asked about conflicts"),
                    (IconName::Page, "Every change is listed before it happens"),
                ],
            ));

        let files = summary.destructive();
        let file_list = (law && files > 0).then(|| {
            v_flex()
                .w_full()
                .rounded_lg()
                .border_1()
                .border_color(theme.danger.opacity(0.4))
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .px_3()
                        .py_2()
                        .bg(theme.danger.opacity(0.1))
                        .child(
                            Icon::new(IconName::WarningTriangle)
                                .small()
                                .text_color(theme.danger),
                        )
                        .child(div().flex_1().min_w_0().text_xs().child(format!(
                            "{} of your files will be overwritten or removed. Copies are kept \
                             in .pulsar/trash.",
                            format::count(files)
                        ))),
                )
                .child(
                    uniform_list(
                        "mode-overwritten",
                        files,
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            let theme = kit::tones(cx);
                            range
                                .filter_map(|i| this.summary.overwritten.get(i))
                                .map(|(path, removed)| {
                                    let (label, color) = if *removed {
                                        ("Removed", theme.danger)
                                    } else {
                                        ("Replaced", theme.warning)
                                    };
                                    h_flex()
                                        .w_full()
                                        .h(px(FILE_ROW))
                                        .gap_3()
                                        .px_3()
                                        .items_center()
                                        .child(path_cell(path, theme.muted_foreground))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(color)
                                                .child(label),
                                        )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .w_full()
                    .h(px(FILE_ROW * files.min(3) as f32)),
                )
        });

        let confirm = Button::new("mode-continue")
            .label(match self.picked {
                SyncMode::AuthorityLaw if files > 0 => "Overwrite my files and join",
                SyncMode::AuthorityLaw => "Join",
                SyncMode::Merge => "Review differences",
            })
            .icon(match self.picked {
                SyncMode::AuthorityLaw => IconName::ArrowRight,
                SyncMode::Merge => IconName::GitCompare,
            })
            .disabled(self.plan_task_running);
        let confirm = if law && files > 0 {
            confirm.danger()
        } else {
            confirm.primary()
        }
        .on_click(cx.listener(|this, _, _, cx| this.confirm_mode(cx)));
        let actions = h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.0))
                    .text_xs()
                    .text_color(muted)
                    .child("Change this later in Project Settings, Multi user."),
            )
            .child(tagged(
                "join-leave",
                Button::new("join-leave")
                    .label("Leave session")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
            ))
            .child(tagged("mode-continue", confirm));

        let heading = v_flex()
            .w_full()
            .gap_1()
            .child(
                div()
                    .w_full()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .child("Choose how your copy follows this host"),
            )
            .child(div().w_full().text_sm().text_color(muted).child(
                self.notice.clone().unwrap_or_else(|| {
                    if summary.is_empty() {
                        "Your files already match the host's.".into()
                    } else {
                        "Nothing has changed yet. This is how your files compare.".into()
                    }
                }),
            ));

        let mut children = vec![
            heading.into_any_element(),
            tiles.into_any_element(),
            cards.into_any_element(),
        ];
        children.extend(file_list.map(IntoElement::into_any_element));
        kit::column("join-modes", children, Some(actions.into_any_element()))
    }
}
