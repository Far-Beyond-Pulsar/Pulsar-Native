//! World Settings fields that hold names ([`WorldSettingKind::Names`]): typed,
//! or chosen from a menu of those there are.
//!
//! [`WorldSettingKind::Names`]: crate::extend::WorldSettingKind::Names

use std::collections::BTreeSet;
use std::sync::Arc;

use engine_backend::scene::level_streaming::layers::names_in;
use gpui::{prelude::*, *};
use pulsar_scenedb::World;
use serde_json::json;
use ui::input::{InputState, TextInput};
use ui::{h_flex, v_flex, Sizable as _};

use super::fields_section::text;
use super::mark_world_settings_dirty;
use crate::extend::WorldSettingField;
use crate::state::LevelEditorState;
use crate::ui::names_menu::{listed, names_button, turned};
use crate::WorldSettingsPanel;

/// The field with its `label`; its menu lists what `known` finds.
pub(super) fn names_row(
    state: &Arc<parking_lot::RwLock<LevelEditorState>>,
    field: &'static WorldSettingField,
    input: &Entity<InputState>,
    known: fn(&World) -> BTreeSet<String>,
    label: impl IntoElement,
    cx: &Context<WorldSettingsPanel>,
) -> AnyElement {
    let shown = state.clone();
    let names = move || {
        let state = shown.read();
        let known = known(&state.scene.world());
        listed(&known, names_in(text(&state.scene.world_settings, field)))
    };
    let level = state.clone();
    let panel = cx.entity().downgrade();
    let shows = input.downgrade();
    let choose = move |name: &str, window: &mut Window, cx: &mut App| {
        let mut state = level.write();
        let settings = &mut state.scene.world_settings;
        let names = turned(text(settings, field), name);
        settings.set_value(field.key, (!names.is_empty()).then(|| json!(names.clone())));
        mark_world_settings_dirty(&mut state);
        drop(state);
        // The panel leaves a field that has the focus alone, and typing on in
        // the old text would bring that back.
        let _ = shows.update(cx, |input, cx| input.set_value_silent(names, window, cx));
        let _ = panel.update(cx, |_, cx| cx.notify());
    };
    v_flex()
        .w_full()
        .gap_1()
        .child(label)
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .child(div().flex_1().child(TextInput::new(input).xsmall()))
                .child(names_button(format!("names-{}", field.id), names, choose)),
        )
        .into_any_element()
}
