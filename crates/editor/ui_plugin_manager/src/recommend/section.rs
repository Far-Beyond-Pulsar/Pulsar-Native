//! The Extensions window's **Recommended** section: what the project
//! recommends and what this user answered, with the answers undone here.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Task, Window,
};
use pulsar_plugins::{ProjectPlugins, Resolution};
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use ui_common::in_task::InTask as _;
use ui_common::tokens;

use super::{Answered, Answers};
use crate::screen::PluginManagerWindow;

/// One plugin of the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    /// The project's `[recommended]` lists it.
    pub recommended: bool,
    /// Whether it is on once the project is opened, as `Pulsar.toml` says now;
    /// `None` when it is not installed.
    pub on: Option<bool>,
    pub unchecked: bool,
    pub never: bool,
}

/// What the project recommends, then what else was answered about.
pub fn rows(
    recommended: &[String],
    answered: &Answered,
    installed: &BTreeSet<String>,
    resolution: &Resolution,
) -> Vec<Row> {
    let mut ids: Vec<&String> = recommended.iter().collect();
    for id in answered.unchecked.iter().chain(&answered.never) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.into_iter()
        .map(|id| Row {
            id: id.clone(),
            recommended: recommended.contains(id),
            on: installed.contains(id).then(|| resolution.is_enabled(id)),
            unchecked: answered.unchecked.contains(id),
            never: answered.never.contains(id),
        })
        .collect()
}

/// What the window holds for the section.
#[derive(Default)]
pub(crate) struct Section {
    open: bool,
    rows: Vec<Row>,
    /// The project and revision the rows are from.
    loaded: Option<(PathBuf, u64)>,
    loading: Option<Task<()>>,
}

fn read(project: &Path) -> Vec<Row> {
    let file = project.join(pulsar_plugins::PROJECT_FILE);
    let text = engine_fs::virtual_fs::read_to_string(&file).unwrap_or_default();
    let listed =
        engine_state::project_plugins(project).unwrap_or_else(ProjectPlugins::of_unreadable);
    let installed = pulsar_plugins::installed()
        .iter()
        .map(|plugin| plugin.id.clone())
        .collect();
    rows(
        &pulsar_plugins::recommended_plugins(&text),
        &Answers::user().of(project),
        &installed,
        &pulsar_plugins::resolve_for_project(project, listed),
    )
}

impl PluginManagerWindow {
    /// Read the rows again when the project or an answer changed. Called each
    /// draw; cheap otherwise.
    pub(crate) fn sync_recommended(&mut self, cx: &mut Context<Self>) {
        let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
            self.recommended = Section::default();
            return;
        };
        let now = Some((project.clone(), crate::packages::revision()));
        if self.recommended.loaded == now {
            return;
        }
        self.recommended.loaded = now;
        self.recommended.loading = Some(cx.in_task(
            TaskDescription::new(
                t!("Recommend.Task").to_string(),
                "packages",
                TaskDuration::Short,
            ),
            move |_| read(&project),
            |this, rows, cx| {
                this.recommended.rows = rows;
                cx.notify();
            },
        ));
    }

    /// Show the next package the person chose in a suggestion, once the window
    /// is free: its review is the same as for any other.
    pub(crate) fn add_recommended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.packages.ready_to_add() {
            return;
        }
        if let Some(listing) = super::next_to_add() {
            cx.defer_in(window, move |this, window, cx| {
                this.open_listing(&listing, window, cx)
            });
        }
    }

    /// `None` while there is nothing to show.
    pub(crate) fn render_recommended(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let section = &self.recommended;
        if section.rows.is_empty() {
            return None;
        }
        let header = h_flex()
            .id("recommended-header")
            .gap_2()
            .items_center()
            .cursor_pointer()
            .child(
                Icon::new(if section.open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(tokens::ICON_ROW),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child(t!("Recommend.Section.Title", count = section.rows.len()).to_string()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.recommended.open = !this.recommended.open;
                cx.notify();
            }));
        let rows: Vec<AnyElement> = section
            .rows
            .iter()
            .enumerate()
            .filter(|_| section.open)
            .map(|(n, row)| self.render_recommended_row(n, row, cx))
            .collect();
        Some(
            v_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(header)
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_recommended_row(&self, n: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let name = pulsar_plugins::installed()
            .iter()
            .find(|plugin| plugin.id == row.id)
            .map_or_else(
                || row.id.clone(),
                |plugin| pulsar_plugins::translated(&plugin.name),
            );
        let mut about = Vec::new();
        if row.recommended {
            about.push(t!("Recommend.Section.ByProject").to_string());
        }
        match row.on {
            Some(true) => about.push(t!("Recommend.Section.On").to_string()),
            Some(false) => about.push(t!("Recommend.Section.Off").to_string()),
            None => about.push(t!("Recommend.Section.NotInstalled").to_string()),
        }
        if row.unchecked {
            about.push(t!("Recommend.Section.Unchecked").to_string());
        }
        if row.never {
            about.push(t!("Recommend.Section.Never").to_string());
        }
        let (turn, again) = (row.id.clone(), row.id.clone());
        h_flex()
            .gap_2()
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().child(name))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(about.join(" · ")),
                    ),
            )
            .when(row.on == Some(false), |this| {
                this.child(
                    Button::new(("recommended-turn-on", n))
                        .xsmall()
                        .label(t!("Recommend.Section.TurnOn").to_string())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let id = turn.clone();
                            change_in_task(cx, move |project| {
                                super::apply(project, &Answers::user(), &[id], &[])
                            });
                        })),
                )
            })
            .when(row.unchecked || row.never, |this| {
                this.child(
                    Button::new(("recommended-offer-again", n))
                        .xsmall()
                        .ghost()
                        .label(t!("Recommend.Section.OfferAgain").to_string())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let id = again.clone();
                            change_in_task(cx, move |project| {
                                Answers::user().change(project, |answered| {
                                    answered.unchecked.remove(&id);
                                    answered.never.remove(&id);
                                })
                            });
                        })),
                )
            })
            .into_any_element()
    }
}

/// Run `change` on the open project in a task, then read everything again. A
/// failure is listed with the task.
fn change_in_task(
    cx: &mut Context<PluginManagerWindow>,
    change: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
) {
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    cx.in_task(
        TaskDescription::new(
            t!("Recommend.Task").to_string(),
            "packages",
            TaskDuration::Short,
        ),
        move |_| {
            let changed = change(&project);
            crate::packages::changed();
            changed
        },
        |_, _, cx| cx.notify(),
    )
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_section_lists_the_project_s_and_what_was_answered() {
        let installed = [
            "id = \"p.a\"\nname = \"A\"\nroot = \"a\"\nenabled_by_default = false",
            "id = \"p.b\"\nname = \"B\"\nroot = \"b\"",
        ]
        .map(|source| pulsar_plugins::PluginDescriptor::parse(source).unwrap());
        let answered = Answered {
            never: BTreeSet::from(["p.b".to_owned()]),
            unchecked: BTreeSet::from(["p.a".to_owned()]),
        };
        let found = rows(
            &["p.a".to_owned(), "p.gone".to_owned()],
            &answered,
            &installed.iter().map(|plugin| plugin.id.clone()).collect(),
            &pulsar_plugins::resolve(&installed, &ProjectPlugins::default()),
        );
        let told: Vec<_> = found
            .iter()
            .map(|r| (r.id.as_str(), r.recommended, r.on, r.unchecked, r.never))
            .collect();
        assert_eq!(
            told,
            [
                ("p.a", true, Some(false), true, false),
                ("p.gone", true, None, false, false),
                ("p.b", false, Some(true), false, true),
            ]
        );
    }
}
