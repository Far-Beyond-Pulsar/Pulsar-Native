//! The part of the class card that lists the overrides which no longer fit the
//! class ([`pulsar_class::conflicts`]), and what can be done about each.

use std::sync::Arc;

use gpui::{prelude::*, *};
use pulsar_class::{Misfit, OverridePlace};
use rust_i18n::t;
use serde_json::Value;
use ui::button::{Button, ButtonVariants as _};
use ui::menu::popup_menu::{PopupMenuExt as _, PopupMenuItem};
use ui::{h_flex, v_flex, ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _};

use super::property_renderer::compact_json;
use super::ObjectTypeFieldsSection;
use crate::commands::{execute_command, SceneCommand};
use crate::scene_edit::classes::ConflictView;

/// What is wrong with the override, and what the class has instead.
pub(crate) fn describe(conflict: &ConflictView) -> String {
    let part = match &conflict.place {
        OverridePlace::Variable(name) => name.as_str(),
        OverridePlace::Slot { path, .. } => path.as_deref().unwrap_or_default(),
    };
    let class = conflict.class_name.as_deref().unwrap_or_default();
    match conflict.misfit {
        Misfit::VariableGone => t!("LevelEditor.ClassConflict.VariableGone", name = part),
        Misfit::VariableType => t!("LevelEditor.ClassConflict.VariableType", name = part),
        Misfit::ComponentGone => t!("LevelEditor.ClassConflict.ComponentGone"),
        Misfit::PropertyGone => {
            t!(
                "LevelEditor.ClassConflict.PropertyGone",
                name = part,
                class = class
            )
        }
        Misfit::PropertyType if part.is_empty() => {
            t!("LevelEditor.ClassConflict.ComponentData", class = class)
        }
        Misfit::PropertyType => {
            t!(
                "LevelEditor.ClassConflict.PropertyType",
                name = part,
                class = class
            )
        }
    }
    .into_owned()
}

/// The values the override holds, one line each.
pub(crate) fn held(value: &Value) -> Vec<String> {
    if !value.is_object() {
        return vec![compact_json(value)];
    }
    pulsar_class::overrides::leaf_paths(value)
        .into_iter()
        .map(|(path, value)| format!("{path}: {}", compact_json(&value)))
        .collect()
}

/// The command that takes the override off the instance.
pub(crate) fn discard(id: &str, place: &OverridePlace) -> SceneCommand {
    match place.clone() {
        OverridePlace::Variable(name) => SceneCommand::SetClassVariable {
            id: id.to_string(),
            name,
            value: None,
        },
        OverridePlace::Slot { slot_id, path } => SceneCommand::RevertClassSlot {
            id: id.to_string(),
            slot_id,
            path,
        },
    }
}

impl ObjectTypeFieldsSection {
    /// The conflicts of the shown instance; nothing when it has none.
    pub(super) fn render_conflicts(
        &self,
        conflicts: &[ConflictView],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if conflicts.is_empty() {
            return None;
        }
        let title = h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(cx.theme().warning),
            )
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child(t!("LevelEditor.ClassConflict.Title").to_string()),
            );
        let help = div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(t!("LevelEditor.ClassConflict.Help").to_string());
        let rows: Vec<AnyElement> = conflicts
            .iter()
            .enumerate()
            .map(|(index, conflict)| self.render_conflict(index, conflict, cx))
            .collect();
        Some(
            v_flex()
                .w_full()
                .gap_1()
                .child(title)
                .child(help)
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_conflict(
        &self,
        index: usize,
        conflict: &ConflictView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let values = held(&conflict.value).into_iter().map(|line| {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(line)
        });
        let remove = {
            let state_arc = Arc::clone(&self.state_arc);
            let id = self.object_id.clone();
            let place = conflict.place.clone();
            Button::new(("class-conflict-remove", index))
                .icon(IconName::Trash)
                .xsmall()
                .ghost()
                .tooltip(t!("LevelEditor.ClassConflict.Remove").to_string())
                .on_click(move |_, _, _| {
                    execute_command(&mut state_arc.write(), discard(&id, &place));
                })
        };
        let give = (!conflict.targets.is_empty()).then(|| {
            let state_arc = Arc::clone(&self.state_arc);
            let id = self.object_id.clone();
            let place = conflict.place.clone();
            let targets = conflict.targets.clone();
            Button::new(("class-conflict-move", index))
                .label(t!("LevelEditor.ClassConflict.Move").to_string())
                .icon(IconName::ChevronDown)
                .xsmall()
                .ghost()
                .tooltip(t!("LevelEditor.ClassConflict.MoveTooltip").to_string())
                .popup_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                    let menu = menu.max_h(px(320.0)).scrollable();
                    targets.iter().fold(menu, |menu, (target, shown)| {
                        let state_arc = Arc::clone(&state_arc);
                        let (id, place) = (id.clone(), place.clone());
                        let target = target.clone();
                        let item = PopupMenuItem::new(shown.clone());
                        menu.item(item.on_click(move |_, _, _| {
                            let command = SceneCommand::MoveClassOverride {
                                id: id.clone(),
                                place: place.clone(),
                                target: target.clone(),
                            };
                            execute_command(&mut state_arc.write(), command);
                        }))
                    })
                })
        });
        h_flex()
            .w_full()
            .items_start()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .child(describe(conflict)),
                    )
                    .children(values),
            )
            .children(give)
            .child(remove)
            .into_any_element()
    }
}
