//! Working-tree changes: the virtualized file list and the commit box.

use super::common::{file_menu, placeholder, relative_time, status_color, virtual_panel};
use crate::git_operations::{ConflictSide, MERGE_IN_PROGRESS};
use crate::history::DiffTarget;
use crate::{ChangeRow, GitLayout, GitManager};
use gpui::{prelude::FluentBuilder as _, *};
use rust_i18n::t;
use ui::{
    ActiveTheme as _, Disableable as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::TextInput,
    menu::context_menu::ContextMenuExt as _,
    v_flex,
};
use ui_common::chrome;
use ui_common::tokens;

const ROW_HEIGHT: f32 = 28.0;
const INDENT: f32 = 12.0;

pub(crate) fn render_changes_panel(
    gm: &mut GitManager,
    cx: &mut Context<GitManager>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (border, muted_fg) = (theme.border, theme.muted_foreground);
    let flat = gm.layout == GitLayout::Desktop;

    let staged_count = gm.repo_state.staged_files.len();
    let changed_count = gm.changes_rows.len();

    let total = gm.repo_state.staged_files.len()
        + gm.repo_state.unstaged_files.len()
        + gm.repo_state.untracked_files.len();
    let conflicts = render_conflicts(gm, cx);
    let stashes = render_stashes(gm, cx);
    let body: AnyElement = if gm.changes_rows.is_empty() {
        if total > 0 {
            placeholder(IconName::Search, t!("Changes.NoMatches"), cx).into_any_element()
        } else if !gm.repo_state.conflicts.is_empty() {
            div().flex_1().into_any_element()
        } else {
            placeholder(IconName::Check, t!("Changes.Empty"), cx).into_any_element()
        }
    } else {
        // Only the rows in view are built; the row list itself is shared and
        // rebuilt only when the repository changes.
        let list = uniform_list(
            "git-changes-list",
            gm.changes_rows.len(),
            cx.processor(|gm, range: std::ops::Range<usize>, _window, cx| {
                let rows = gm.changes_rows.clone();
                range
                    .filter_map(|index| rows.get(index).cloned())
                    .map(|row| render_row(gm, row, cx))
                    .collect::<Vec<AnyElement>>()
            }),
        );
        virtual_panel(list, &gm.changes_list).into_any_element()
    };

    let select_all = flat.then(|| {
        let all_staged = changed_count > 0
            && gm.changes_rows.iter().all(|row| {
                matches!(
                    row,
                    ChangeRow::Flat {
                        staged: true,
                        unstaged: false,
                        ..
                    }
                )
            });
        chrome::header(cx)
            // Its checkbox stands over those of the files below.
            .px_2()
            .child(
                Checkbox::new("select-all-changes")
                    .checked(all_staged)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.stage_all(cx);
                        } else {
                            this.unstage_all(cx);
                        }
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted_fg)
                    .child(format!(
                        "{} changed file{}",
                        changed_count,
                        if changed_count == 1 { "" } else { "s" }
                    )),
            )
    });

    let filter_bar = (total > 0).then(|| {
        div()
            .flex_shrink_0()
            .p_2()
            .border_b_1()
            .border_color(border)
            .child(TextInput::new(&gm.changes_filter_input))
    });

    v_flex()
        .size_full()
        .children(conflicts)
        .children(filter_bar)
        .children(select_all)
        .child(body)
        .children(stashes)
        .child(render_commit_box(gm, staged_count, cx))
}

fn render_row(gm: &mut GitManager, row: ChangeRow, cx: &mut Context<GitManager>) -> AnyElement {
    let theme = cx.theme();
    let (foreground, muted_fg, list_active, list_hover, accent, radius, warning) = (
        theme.foreground,
        theme.muted_foreground,
        theme.list_active,
        theme.list_hover,
        theme.list_active_border,
        theme.radius,
        theme.warning,
    );

    match row {
        ChangeRow::Section {
            staged,
            count,
            collapsed,
        } => {
            let key = if staged {
                "section:staged"
            } else {
                "section:changes"
            };
            h_flex()
                .id(SharedString::from(key))
                .w_full()
                .h(px(ROW_HEIGHT))
                .px_1()
                .gap_1()
                .items_center()
                .cursor_pointer()
                .hover(move |s| s.bg(list_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.toggle_collapsed(key, cx);
                    }),
                )
                .child(
                    Icon::new(if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .size(tokens::ICON_ROW)
                    .text_color(muted_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted_fg)
                        .child(format!(
                            "{} ({})",
                            if staged {
                                t!("Changes.Staged")
                            } else {
                                t!("Changes.Title")
                            },
                            count
                        )),
                )
                .child(
                    Button::new(SharedString::from(format!("section-action-{}", staged)))
                        .icon(
                            Icon::new(if staged {
                                IconName::Minus
                            } else {
                                IconName::Plus
                            })
                            .text_color(warning),
                        )
                        .ghost()
                        .compact()
                        .tooltip(if staged {
                            t!("Changes.UnstageAll")
                        } else {
                            t!("Changes.StageAll")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if staged {
                                this.unstage_all(cx);
                            } else {
                                this.stage_all(cx);
                            }
                        })),
                )
                .into_any_element()
        }
        ChangeRow::Folder {
            key,
            name,
            depth,
            count,
            collapsed,
        } => {
            let toggle = key.clone();
            h_flex()
                .id(SharedString::from(format!("folder-{}", key)))
                .w_full()
                .h(px(ROW_HEIGHT))
                .pl(px(4.0 + INDENT * depth as f32))
                .pr_2()
                .gap_1()
                .items_center()
                .cursor_pointer()
                .hover(move |s| s.bg(list_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.toggle_collapsed(&toggle, cx);
                    }),
                )
                .child(
                    Icon::new(if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .size(tokens::ICON_ROW)
                    .text_color(muted_fg),
                )
                .child(
                    Icon::new(if collapsed {
                        IconName::Folder
                    } else {
                        IconName::FolderOpen
                    })
                    .size(tokens::ICON_ROW)
                    .text_color(muted_fg),
                )
                .child(div().flex_1().text_xs().text_color(foreground).child(name))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_fg)
                        .child(count.to_string()),
                )
                .into_any_element()
        }
        ChangeRow::File {
            change,
            staged,
            depth,
        } => {
            let selected = match &gm.target {
                Some(DiffTarget::Staged { path, .. }) => staged && *path == change.path,
                Some(DiffTarget::Unstaged { path }) => !staged && *path == change.path,
                _ => false,
            };
            let status_fg = status_color(change.status, cx);
            let path = change.path.clone();
            let for_select = change.clone();
            let for_stage = change.path.clone();
            h_flex()
                .id(SharedString::from(format!(
                    "file-{}-{}",
                    staged, change.path
                )))
                .w_full()
                .h(px(ROW_HEIGHT))
                .pl(px(4.0 + INDENT * depth as f32 + 16.0))
                .pr_1()
                .gap_1p5()
                .items_center()
                .rounded(radius)
                .cursor_pointer()
                .bg(if selected {
                    list_active
                } else {
                    transparent_black()
                })
                .hover(move |s| s.bg(if selected { list_active } else { list_hover }))
                .when(selected, |this| this.border_l_2().border_color(accent))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.select_working_file(&for_select, staged, cx);
                    }),
                )
                .context_menu(file_menu(path))
                .child(
                    div()
                        .w(px(14.))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(status_fg)
                        .child(change.status.short_str()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(foreground)
                        .child(match &change.old_path {
                            Some(old) => format!(
                                "{} → {}",
                                old.rsplit('/').next().unwrap_or(old),
                                change.file_name()
                            ),
                            None => change.file_name().to_string(),
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "stage-{}-{}",
                        staged, change.path
                    )))
                    .icon(if staged {
                        IconName::Minus
                    } else {
                        IconName::Plus
                    })
                    .ghost()
                    .compact()
                    .tooltip(if staged {
                        t!("Changes.Unstage")
                    } else {
                        t!("Changes.Stage")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if staged {
                            this.unstage_file(for_stage.clone(), cx);
                        } else {
                            this.stage_file(for_stage.clone(), cx);
                        }
                    })),
                )
                .into_any_element()
        }
        ChangeRow::Flat {
            change,
            staged,
            unstaged,
        } => {
            let selected = match &gm.target {
                Some(DiffTarget::Staged { path, .. }) | Some(DiffTarget::Unstaged { path }) => {
                    *path == change.path
                }
                _ => false,
            };
            let status_fg = status_color(change.status, cx);
            let path = change.path.clone();
            let for_select = change.clone();
            let for_toggle = change.path.clone();
            let directory = change.directory().to_string();
            h_flex()
                .id(SharedString::from(format!("flat-{}", change.path)))
                .w_full()
                .h(px(ROW_HEIGHT))
                .px_2()
                .gap_2()
                .items_center()
                .rounded(radius)
                .cursor_pointer()
                .bg(if selected {
                    list_active
                } else {
                    transparent_black()
                })
                .hover(move |s| s.bg(if selected { list_active } else { list_hover }))
                .when(selected, |this| this.border_l_2().border_color(accent))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        // A file with unstaged edits is diffed against the
                        // index; a fully staged one against HEAD.
                        this.select_working_file(&for_select, staged && !unstaged, cx);
                    }),
                )
                .context_menu(file_menu(path))
                .child(
                    Checkbox::new(SharedString::from(format!("check-{}", change.path)))
                        .checked(staged)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if *checked {
                                this.stage_file(for_toggle.clone(), cx);
                            } else {
                                this.unstage_file(for_toggle.clone(), cx);
                            }
                        })),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .items_baseline()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(foreground)
                                .child(change.file_name().to_string()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(muted_fg)
                                .child(directory),
                        ),
                )
                .child(
                    div()
                        .w(px(14.))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(status_fg)
                        .child(change.status.short_str()),
                )
                .into_any_element()
        }
    }
}

/// Height the conflict list and the stash list scroll at.
const LIST_MAX_HEIGHT: f32 = 168.0;

/// The files a merge could not settle, and the way out of the merge.
fn render_conflicts(gm: &GitManager, cx: &mut Context<GitManager>) -> Option<AnyElement> {
    let merging = gm.repo_state.operation == Some(MERGE_IN_PROGRESS);
    let conflicts = gm.repo_state.conflicts.clone();
    if conflicts.is_empty() && !merging {
        return None;
    }
    let theme = cx.theme();
    let (border, muted_fg, foreground, warning) = (
        theme.border,
        theme.muted_foreground,
        theme.foreground,
        theme.warning,
    );

    let header = chrome::header(cx)
        .px_2()
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(tokens::ICON_ROW)
                .text_color(warning),
        )
        .child(
            div()
                .flex_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted_fg)
                .child(format!("Conflicts ({})", conflicts.len())),
        )
        .when(merging, |this| {
            this.child(
                Button::new("abort-merge")
                    .label(t!("Changes.AbortMerge"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.request_abort_merge(window, cx);
                    })),
            )
        });

    let rows = conflicts.into_iter().map(|conflict| {
        let ours = conflict.clone();
        let theirs = conflict.clone();
        let resolved = conflict.clone();
        let path = conflict.path.clone();
        h_flex()
            .id(SharedString::from(format!("conflict-{}", path)))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_1()
            .items_center()
            .context_menu(file_menu(path.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(foreground)
                    .child(if conflict.binary {
                        format!("{} (binary)", path)
                    } else {
                        path.clone()
                    }),
            )
            .child(
                Button::new(SharedString::from(format!("ours-{}", path)))
                    .label(t!("Changes.Ours"))
                    .tooltip(t!("Changes.OursTip"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_take_side(&ours, ConflictSide::Ours, window, cx);
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("theirs-{}", path)))
                    .label(t!("Changes.Theirs"))
                    .tooltip(t!("Changes.TheirsTip"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_take_side(&theirs, ConflictSide::Theirs, window, cx);
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("resolved-{}", path)))
                    .icon(IconName::Check)
                    .tooltip(t!("Changes.MarkResolved"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_mark_resolved(&resolved, window, cx);
                    })),
            )
            .into_any_element()
    });

    Some(
        v_flex()
            .flex_shrink_0()
            .border_b_1()
            .border_color(border)
            .child(header)
            .child(
                v_flex()
                    .id("git-conflict-list")
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element(),
    )
}

/// Changes put aside, to bring back or delete.
fn render_stashes(gm: &GitManager, cx: &mut Context<GitManager>) -> Option<AnyElement> {
    let stashes = gm.repo_state.stashes.clone();
    if stashes.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let (border, muted_fg, foreground) = (theme.border, theme.muted_foreground, theme.foreground);

    let header = chrome::header(cx).px_2().child(
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(muted_fg)
            .child(format!("Stashes ({})", stashes.len())),
    );

    let rows = stashes.into_iter().map(|stash| {
        let id = stash.id.clone();
        let dropped = stash.clone();
        let when = chrono::DateTime::from_timestamp(stash.timestamp, 0)
            .map(relative_time)
            .unwrap_or_default();
        h_flex()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_1p5()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(foreground)
                    .child(stash.message.clone()),
            )
            .child(div().text_xs().text_color(muted_fg).child(when))
            .child(
                Button::new(SharedString::from(format!("restore-{}", stash.id)))
                    .label(t!("Changes.Restore"))
                    .tooltip(t!("Changes.RestoreTip"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.restore_stash(id.clone(), cx);
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("drop-{}", stash.id)))
                    .icon(IconName::Trash)
                    .tooltip(t!("Changes.DeleteStash"))
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_drop_stash(&dropped, window, cx);
                    })),
            )
            .into_any_element()
    });

    Some(
        v_flex()
            .flex_shrink_0()
            .border_t_1()
            .border_color(border)
            .child(header)
            .child(
                v_flex()
                    .id("git-stash-list")
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element(),
    )
}

/// Summary + description inputs and the commit button.
fn render_commit_box(
    gm: &mut GitManager,
    staged_count: usize,
    cx: &mut Context<GitManager>,
) -> impl IntoElement + use<> {
    let border = cx.theme().border;
    let muted_fg = cx.theme().muted_foreground;
    let branch = gm.repo_state.current_branch.clone();
    let busy = gm.commit_busy;
    let merging = gm.repo_state.operation.is_some();
    let conflicted = !gm.repo_state.conflicts.is_empty();
    let can_commit = (staged_count > 0 || merging) && !conflicted && !busy;
    let can_stash = !merging
        && !conflicted
        && (staged_count > 0
            || !gm.repo_state.unstaged_files.is_empty()
            || !gm.repo_state.untracked_files.is_empty());

    let label = if busy {
        t!("Changes.Committing").to_string()
    } else if merging {
        format!("Complete merge on {}", branch)
    } else if staged_count > 0 {
        format!(
            "Commit {} file{} to {}",
            staged_count,
            if staged_count == 1 { "" } else { "s" },
            branch
        )
    } else {
        format!("Commit to {}", branch)
    };

    v_flex()
        .flex_shrink_0()
        .p_2()
        .gap_1p5()
        .border_t_1()
        .border_color(border)
        .child(TextInput::new(&gm.commit_message_input))
        .child(TextInput::new(&gm.commit_description_input))
        .child(
            Button::new("commit-button")
                .label(label)
                .primary()
                .w_full()
                .disabled(!can_commit)
                .on_click(cx.listener(|this, _, _, cx| this.commit_changes(cx))),
        )
        .when(can_stash, |this| {
            this.child(
                Button::new("stash-button")
                    .icon(IconName::Archive)
                    .label(t!("Changes.StashAll"))
                    .tooltip(t!("Changes.StashAllTip"))
                    .ghost()
                    .compact()
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| this.stash(cx))),
            )
        })
        .when(staged_count == 0 && !merging, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(t!("Changes.StageHint").to_string()),
            )
        })
}
