//! Window chrome: top bar, status banners and the no-repository screens.

use super::common::pill;
use crate::{GitLayout, GitManager, RepoPhase};
use gpui::{prelude::FluentBuilder as _, *};
use rust_i18n::t;
use ui::{
    ActiveTheme as _, Disableable as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::TextInput,
    v_flex,
};
use ui_common::chrome;
use ui_common::tokens;

fn source_build_root() -> Option<std::path::PathBuf> {
    engine_state::EngineContext::global().and_then(|ctx| {
        let dev = ctx.store.get_or_init::<engine_state::DevContext>();
        let dev = dev.read();
        dev.is_source_build
            .then(|| dev.source_path.clone())
            .flatten()
    })
}

pub(crate) fn render_top_bar(
    gm: &mut GitManager,
    cx: &mut Context<GitManager>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (border, muted_fg, foreground, primary, warning, radius, muted_bg) = (
        theme.border,
        theme.muted_foreground,
        theme.foreground,
        theme.primary,
        theme.warning,
        theme.radius,
        theme.muted,
    );
    let ready = matches!(gm.phase, RepoPhase::Ready);
    let repo_name = gm
        .project_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| gm.project_path.display().to_string());

    let mut bar = chrome::toolbar(cx).child(
        h_flex()
            .gap_1p5()
            .items_center()
            .child(
                Icon::new(IconName::Folder)
                    .size(tokens::ICON_BUTTON)
                    .text_color(muted_fg),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(foreground)
                    .child(repo_name),
            ),
    );

    if ready {
        let branch = gm.repo_state.current_branch.clone();
        let detached = gm.repo_state.detached;
        let (ahead, behind) = (gm.repo_state.ahead, gm.repo_state.behind);
        let has_commits = gm.repo_state.has_commits;
        let busy = gm.remote_busy;

        bar = bar
            .child(
                h_flex()
                    .id("branch-button")
                    .px_2()
                    .h(px(26.))
                    .gap_1p5()
                    .items_center()
                    .rounded(radius)
                    .border_1()
                    .border_color(border)
                    .bg(muted_bg.opacity(0.35))
                    .hover(move |s| s.bg(muted_bg.opacity(0.7)))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            this.toggle_branch_menu(window, cx);
                        }),
                    )
                    .child(
                        Icon::new(IconName::GitBranch)
                            .size(tokens::ICON_ROW)
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .max_w(px(220.))
                            .overflow_hidden()
                            .child(if detached {
                                format!("detached @ {}", branch)
                            } else {
                                branch
                            }),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(tokens::ICON_ROW)
                            .text_color(muted_fg),
                    ),
            )
            .when_some(gm.repo_state.operation, |bar, operation| {
                bar.child(pill(operation, warning, false))
            })
            .child(div().flex_1());

        if let Some(op) = busy {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(op.progress_label()),
            );
        }

        let behind_label = (behind > 0).then(|| behind.to_string());
        let ahead_label = (ahead > 0).then(|| ahead.to_string());
        bar = bar
            .child(
                Button::new("refresh")
                    .icon(IconName::Refresh)
                    .ghost()
                    .compact()
                    .tooltip(t!("Toolbar.Refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_state(cx))),
            )
            .child(
                Button::new("fetch")
                    .label(t!("Toolbar.Fetch"))
                    .ghost()
                    .compact()
                    .disabled(busy.is_some())
                    .tooltip(t!("Toolbar.FetchTip"))
                    .on_click(cx.listener(|this, _, _, cx| this.fetch(cx))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("pull")
                            .icon(IconName::ArrowDown)
                            .label(t!("Toolbar.Pull"))
                            .ghost()
                            .compact()
                            .disabled(busy.is_some() || !has_commits)
                            .tooltip(if behind > 0 {
                                format!("Pull {} commit(s)", behind)
                            } else {
                                t!("Toolbar.Pull").to_string()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.pull(cx))),
                    )
                    .children(behind_label.map(|n| pill(n, primary, false))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("push")
                            .icon(IconName::ArrowUp)
                            .label(t!("Toolbar.Push"))
                            .ghost()
                            .compact()
                            .disabled(busy.is_some() || !has_commits)
                            .tooltip(if ahead > 0 {
                                format!("Push {} commit(s)", ahead)
                            } else {
                                t!("Toolbar.Push").to_string()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.push(cx))),
                    )
                    .children(ahead_label.map(|n| pill(n, primary, false))),
            )
            .child(chrome::divider(cx))
            .child(layout_toggle(gm.layout, cx));
    } else {
        bar = bar.child(div().flex_1());
    }

    let engine_root = source_build_root().filter(|path| path != &gm.project_path);
    bar = bar.when_some(engine_root, |bar, engine_root| {
        bar.child(
            Button::new("engine-repository")
                .icon(IconName::Github)
                .ghost()
                .compact()
                .disabled(gm.commit_busy || gm.remote_busy.is_some())
                .tooltip(t!("Toolbar.EngineRepo"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_repository(engine_root.clone(), cx)
                })),
        )
    });
    bar
}

fn layout_toggle(layout: GitLayout, cx: &mut Context<GitManager>) -> impl IntoElement + use<> {
    let button =
        |id: &'static str, icon: IconName, tip: std::borrow::Cow<'static, str>, active: bool| {
            let button = Button::new(id).icon(icon).compact().tooltip(tip);
            if active {
                button.primary()
            } else {
                button.ghost()
            }
        };
    h_flex()
        .gap_px()
        .child(
            button(
                "layout-tree",
                IconName::Tree,
                t!("Toolbar.TreeLayout"),
                layout == GitLayout::Tree,
            )
            .on_click(cx.listener(|this, _, _, cx| this.set_layout(GitLayout::Tree, cx))),
        )
        .child(
            button(
                "layout-desktop",
                IconName::List,
                t!("Toolbar.DesktopLayout"),
                layout == GitLayout::Desktop,
            )
            .on_click(cx.listener(|this, _, _, cx| this.set_layout(GitLayout::Desktop, cx))),
        )
}

/// The error banner and the credential prompt, under the top bar.
pub(crate) fn render_banners(
    gm: &mut GitManager,
    cx: &mut Context<GitManager>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (danger, warning, radius) = (theme.danger, theme.warning, theme.radius);

    if let Some(pending) = gm.pending_auth.as_ref() {
        let op = pending.op;
        return v_flex()
            .w_full()
            .mx_2()
            .my_1()
            .px_2()
            .py_2()
            .gap_1p5()
            .rounded(radius)
            .bg(warning.opacity(0.08))
            .border_1()
            .border_color(warning.opacity(0.3))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(tokens::ICON_ROW)
                            .text_color(warning),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(warning)
                            .child(format!("Authentication required for {}", op.label())),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(TextInput::new(&gm.auth_username_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(TextInput::new(&gm.auth_password_input)),
                    )
                    .child(
                        Button::new("auth-retry")
                            .label(op.label())
                            .primary()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| this.retry_with_auth(cx))),
                    )
                    .child(
                        Button::new("auth-cancel")
                            .label(t!("Toolbar.Cancel"))
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_auth(cx))),
                    ),
            )
            .into_any_element();
    }

    if let Some(error) = gm.op_error.clone() {
        return h_flex()
            .w_full()
            .mx_2()
            .my_1()
            .px_2()
            .py_1p5()
            .gap_1p5()
            .items_center()
            .rounded(radius)
            .bg(danger.opacity(0.1))
            .border_1()
            .border_color(danger.opacity(0.25))
            .child(
                Icon::new(IconName::CircleX)
                    .size(tokens::ICON_ROW)
                    .text_color(danger),
            )
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(danger)
                    .overflow_hidden()
                    .child(error),
            )
            .child(
                Button::new("dismiss-err")
                    .icon(IconName::Close)
                    .tooltip(t!("Toolbar.Dismiss"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_error(cx))),
            )
            .into_any_element();
    }

    if let Some(notice) = gm.notice.clone() {
        let info = cx.theme().info;
        return chrome::banner(info)
            .items_center()
            .child(
                Icon::new(IconName::Info)
                    .size(tokens::ICON_ROW)
                    .text_color(info),
            )
            .child(div().flex_1().text_xs().child(notice))
            .child(
                Button::new("dismiss-notice")
                    .icon(IconName::Close)
                    .tooltip(t!("Toolbar.Dismiss"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_notice(cx))),
            )
            .into_any_element();
    }
    div().into_any_element()
}

pub(crate) fn render_loading(cx: &mut Context<GitManager>) -> impl IntoElement + use<> {
    chrome::empty_state(IconName::Loader, t!("Repository.Reading"), "", cx)
}

/// The folder is not a git repository: offer to turn it into one.
pub(crate) fn render_not_a_repository(
    gm: &mut GitManager,
    cx: &mut Context<GitManager>,
) -> impl IntoElement + use<> {
    let path = gm.project_path.display().to_string();
    chrome::empty_state(
        IconName::GitBranch,
        t!("Repository.Missing"),
        t!("Repository.MissingHint"),
        cx,
    )
    .child(
        div()
            .text_xs()
            .font_family(tokens::MONO)
            .text_color(cx.theme().muted_foreground)
            .child(path),
    )
    .child(
        h_flex()
            .gap_2()
            .child(
                Button::new("init-repo")
                    .label(t!("Repository.Initialize"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.initialize_repository(cx))),
            )
            .child(
                Button::new("recheck-repo")
                    .label(t!("Repository.CheckAgain"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_state(cx))),
            ),
    )
}

pub(crate) fn render_failed(
    _gm: &mut GitManager,
    message: String,
    cx: &mut Context<GitManager>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (danger, muted) = (theme.danger, theme.muted_foreground);
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .child(
            Icon::new(IconName::CircleX)
                .size(tokens::ICON_LARGE)
                .text_color(danger),
        )
        .child(
            div()
                .max_w(px(560.))
                .text_sm()
                .text_color(muted)
                .text_center()
                .child(message),
        )
        .child(
            Button::new("retry-load")
                .label(t!("Repository.Retry"))
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.refresh_state(cx))),
        )
}
