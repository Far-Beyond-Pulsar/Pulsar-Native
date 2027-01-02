//! The inputs of World Settings fields that hold a number, three numbers, or a
//! number the engine may pick ([`WorldSettingKind::NumberOrAuto`]).

use std::sync::Arc;

use gpui::{prelude::*, *};
use rust_i18n::t;
use serde_json::{json, Value};
use ui::input::{InputEvent, InputState};

use super::TypingRun;
use crate::extend::{WorldSettingField, WorldSettingKind};
use crate::state::LevelEditorState;
use crate::world_settings_data::WorldSettingsData;
use crate::WorldSettingsPanel;

/// A three-number field's value: stored, else its default.
fn vector3(settings: &WorldSettingsData, field: &WorldSettingField, default: [f64; 3]) -> [f64; 3] {
    match settings.value(field.key).and_then(Value::as_array) {
        Some(items) if items.len() == 3 => {
            let mut out = default;
            for (slot, item) in out.iter_mut().zip(items) {
                if let Some(value) = item.as_f64() {
                    *slot = value;
                }
            }
            out
        }
        _ => default,
    }
}

/// The text of a field's input (`axis` for a three-number one): the stored
/// number, else its default. Empty while the engine picks the number, and for
/// a field without numbers.
pub(super) fn shown(
    settings: &WorldSettingsData,
    field: &WorldSettingField,
    axis: Option<usize>,
) -> String {
    let stored = settings.value(field.key);
    let number = match (field.kind, axis) {
        (WorldSettingKind::NumberOrAuto { auto, .. }, _)
            if stored.and_then(Value::as_str) == Some(auto) =>
        {
            return String::new();
        }
        (
            WorldSettingKind::Number { default, .. }
            | WorldSettingKind::NumberOrAuto { default, .. },
            _,
        ) => stored.and_then(Value::as_f64).unwrap_or(default),
        (WorldSettingKind::Vector3 { default, .. }, Some(axis)) => {
            vector3(settings, field, default)[axis]
        }
        _ => return String::new(),
    };
    format!("{number:.3}")
}

/// What to store for the `typed` text; `None` when it is not a number or not an
/// allowed one.
fn stored_for(
    settings: &WorldSettingsData,
    field: &WorldSettingField,
    axis: Option<usize>,
    typed: &str,
) -> Option<Value> {
    let typed = typed.trim();
    let number = typed.parse::<f64>().ok().filter(|value| value.is_finite());
    match (field.kind, axis) {
        (WorldSettingKind::NumberOrAuto { auto, .. }, _) if typed.is_empty() => Some(json!(auto)),
        (WorldSettingKind::Number { min, .. } | WorldSettingKind::NumberOrAuto { min, .. }, _) => {
            number
                .filter(|value| min.is_none_or(|min| *value >= min))
                .map(|value| json!(value))
        }
        (WorldSettingKind::Vector3 { default, .. }, Some(axis)) => {
            let mut all = vector3(settings, field, default);
            all[axis] = number?;
            Some(json!(all))
        }
        _ => None,
    }
}

/// What the empty input of a field says that the engine may pick; `None` for
/// another field.
pub(super) fn automatic(settings: &WorldSettingsData, field: &WorldSettingField) -> Option<String> {
    let WorldSettingKind::NumberOrAuto { picked, .. } = field.kind else {
        return None;
    };
    Some(match picked(&Value::Object(settings.values.clone())) {
        Some(number) => {
            // A decimal at most: 22.5, and 128 instead of 128.0.
            let number = (number * 10.0).round() / 10.0;
            t!("LevelEditor.WorldSettings.AutomaticNow", number = number).into_owned()
        }
        None => t!("LevelEditor.WorldSettings.Automatic").into_owned(),
    })
}

/// The input for one number of a field (`axis` for a three-number one), and
/// what stores it: as it is typed, when it is allowed. On blur the input shows
/// the stored number again.
pub(super) fn number_input(
    state: &Arc<parking_lot::RwLock<LevelEditorState>>,
    field: &'static WorldSettingField,
    axis: Option<usize>,
    window: &mut Window,
    cx: &mut Context<WorldSettingsPanel>,
) -> (Entity<InputState>, Subscription) {
    let settings = state.read().scene.world_settings.clone();
    let text = shown(&settings, field, axis);
    let hint = automatic(&settings, field).unwrap_or_else(|| text.clone());
    let input = cx.new(|cx| {
        let mut input = InputState::new(window, cx).placeholder(hint);
        input.set_value(text, window, cx);
        input
    });
    let state = state.clone();
    let of_event = input.clone();
    let mut run = TypingRun::default();
    let stores = cx.subscribe_in(
        &input,
        window,
        move |_panel, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                run.of(input, event, window, cx);
            }
            InputEvent::Blur => {
                run.of(input, event, window, cx);
                // It only shows what is stored. The text may be from a level
                // that was replaced while the input had the focus.
                let text = shown(&state.read().scene.world_settings, field, axis);
                of_event.update(cx, |input, cx| input.set_value(text, window, cx));
            }
            InputEvent::Change => {
                let run = run.of(input, event, window, cx);
                let typed = of_event.read(cx).text().to_string();
                state.write().scene.edit_world_settings(run, |settings| {
                    // Showing what is stored is a change of the text too.
                    if shown(settings, field, axis) == typed {
                        return;
                    }
                    if let Some(value) = stored_for(settings, field, axis, &typed) {
                        settings.set_value(field.key, Some(value));
                    }
                });
            }
            _ => {}
        },
    );
    (input, stores)
}

#[cfg(test)]
mod tests {
    // Explicit imports: `super::*` would pull in gpui's own `test` macro.
    use super::{automatic, shown, stored_for};
    use crate::world_settings_data::{values_of_new_level, WorldSettingsData};
    use engine_backend::scene::level_streaming::StreamingSettings;
    use serde_json::json;

    #[test]
    fn a_size_is_shown_unless_the_engine_picks_it() {
        let fields = crate::extend::world_setting_fields();
        let field = fields
            .iter()
            .find(|field| field.id == "streaming.cell_size");
        let field = field.expect("level streaming registers it");
        let mut settings = WorldSettingsData::default();
        // An old level without the key has the fixed size, and says so.
        assert_eq!(shown(&settings, field, None), "64.000");
        settings.values = values_of_new_level();
        assert_eq!(shown(&settings, field, None), "");
        settings.set_value(field.key, Some(json!(32.0)));
        assert_eq!(shown(&settings, field, None), "32.000");
    }

    #[test]
    fn an_empty_size_says_what_the_engine_picked() {
        let fields = crate::extend::world_setting_fields();
        let field = |id| *fields.iter().find(|field| field.id == id).unwrap();
        let cells = field("streaming.cell_size");
        let range = field("streaming.load_range");
        let mut level = WorldSettingsData::default();
        level.values = values_of_new_level();
        level.set_value(StreamingSettings::ENABLED_KEY, Some(json!(true)));
        assert_eq!(automatic(&level, cells).unwrap(), "Automatic");
        level.keep_picked_sizes(StreamingSettings {
            cell_size: 128.0,
            load_range: 512.0,
        });
        assert_eq!(automatic(&level, cells).unwrap(), "Automatic: 128");
        assert_eq!(automatic(&level, range).unwrap(), "Automatic: 512");
        assert_eq!(automatic(&level, field("streaming.enabled")), None);

        // One number of its own decides the other, and nothing is kept.
        level.set_value(range.key, Some(json!(90.0)));
        assert_eq!(automatic(&level, cells).unwrap(), "Automatic: 22.5");
        let before = level.clone();
        level.keep_picked_sizes(StreamingSettings::DEFAULT);
        assert_eq!(level, before);
    }

    #[test]
    fn an_empty_size_is_for_the_engine_to_pick() {
        let fields = crate::extend::world_setting_fields();
        let mut fields = fields.into_iter();
        let field = fields.find(|field| field.id == "streaming.cell_size");
        let field = field.expect("level streaming registers it");
        let settings = WorldSettingsData::default();
        let store = |typed| stored_for(&settings, field, None, typed);
        assert_eq!(store(" "), Some(json!("auto")));
        assert_eq!(store("32"), Some(json!(32.0)));
        assert_eq!(store("0.5"), None, "under the smallest");
        assert_eq!(store("wide"), None);
    }
}
