//! What the edits held for a shared selection would change, above the fields.

use std::any::Any;
use std::sync::Arc;

use gpui::{prelude::*, *};
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme, Disableable as _, Selectable as _, Sizable as _,
};

use crate::commands::{execute_command, PropertyOnMany, SceneCommand};
use crate::state::LevelEditorState;

type SharedState = Arc<parking_lot::RwLock<LevelEditorState>>;

/// The objects a held edit lists by name; the rest are counted.
const LISTED: usize = 6;
/// The longest a value is written.
const VALUE_CHARS: usize = 32;

fn written(value: &dyn Any) -> String {
    let text = pulsar_reflection::RUNTIME_TYPE_REGISTRY
        .serialize_json_for_any(value)
        .map_or_else(|_| "?".to_string(), |json| json.to_string());
    match text.char_indices().nth(VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// One line for each object of each held edit: what it holds, and what it
/// would hold.
pub(crate) fn lines(state: &LevelEditorState) -> Vec<String> {
    let selection = state.scene.selected_objects();
    let world = state.scene.world();
    let mut lines = Vec::new();
    for edit in state.batch_preview.held(&selection) {
        let new = written(edit.value.lock().as_ref());
        lines.push(edit.display_name.clone());
        for (id, index) in edit.targets.iter().take(LISTED) {
            let name = crate::scene_edit::objects::get_object(&world, id)
                .map_or_else(|| id.clone(), |object| object.name);
            let old = crate::scene_edit::components::read_live_component_property(
                &world,
                id,
                &edit.class_name,
                *index,
                &edit.prop_name,
            )
            .map_or_else(|| "?".to_string(), |value| written(value.as_ref()));
            lines.push(format!("  {name}: {old} → {new}"));
        }
        if edit.targets.len() > LISTED {
            let count = edit.targets.len() - LISTED;
            lines.push(format!(
                "  {}",
                t!("LevelEditor.Properties.PreviewMore", count = count)
            ));
        }
    }
    lines
}

/// Write every held edit, as one undo step. They stay held while the level
/// refuses edits.
pub(crate) fn apply(state: &mut LevelEditorState) {
    let selection = state.scene.selected_objects();
    if state.scene.refuses_edits() || state.batch_preview.held(&selection).is_empty() {
        return;
    }
    let edits = state
        .batch_preview
        .take()
        .into_iter()
        .filter_map(|edit| {
            Some(PropertyOnMany {
                targets: edit.targets,
                class_name: edit.class_name,
                prop_name: edit.prop_name,
                value: Arc::into_inner(edit.value)?.into_inner(),
            })
        })
        .collect();
    execute_command(state, SceneCommand::SetComponentPropertiesOnMany { edits });
}

/// The switch that holds edits, and what is held.
pub(crate) fn render(state: &LevelEditorState, state_arc: SharedState, cx: &App) -> AnyElement {
    let on = state.batch_preview.on;
    let lines = lines(state);
    let waiting = !lines.is_empty();
    let toggle = state_arc.clone();
    let apply_state = state_arc.clone();
    let discard = state_arc;
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .py_1()
        .gap_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    Button::new("batch-preview-toggle")
                        .ghost()
                        .xsmall()
                        .selected(on)
                        .label(t!("LevelEditor.Properties.PreviewChanges").to_string())
                        .tooltip(t!("LevelEditor.Properties.PreviewChangesTip").to_string())
                        .on_click(move |_, window, _| {
                            let mut state = toggle.write();
                            state.batch_preview.on = !on;
                            state.batch_preview.take();
                            window.refresh();
                        }),
                )
                .child(div().flex_1())
                .when(on, |row| {
                    row.child(
                        Button::new("batch-preview-discard")
                            .ghost()
                            .xsmall()
                            .disabled(!waiting)
                            .label(t!("LevelEditor.Properties.PreviewDiscard").to_string())
                            .on_click(move |_, window, _| {
                                discard.write().batch_preview.take();
                                window.refresh();
                            }),
                    )
                    .child(
                        Button::new("batch-preview-apply")
                            .primary()
                            .xsmall()
                            .disabled(!waiting)
                            .label(t!("LevelEditor.Properties.PreviewApply").to_string())
                            .on_click(move |_, window, _| {
                                apply(&mut apply_state.write());
                                window.refresh();
                            }),
                    )
                }),
        )
        .when(waiting, |panel| {
            panel.child(
                v_flex()
                    .id("batch-preview-lines")
                    .max_h_32()
                    .overflow_y_scroll()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .children(lines.into_iter().map(|line| div().child(line))),
            )
        })
        .into_any_element()
}
