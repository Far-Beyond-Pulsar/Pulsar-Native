//! The plugins' World Settings fields ([`crate::extend::WorldSettingField`]):
//! one card per section, each field edited by its kind and stored in the
//! level's `world_settings` under its key (`WorldSettingsData::values`). The
//! input plugin's player input mapping and the physics plugin's gravity are
//! such fields; the shell names neither.

use rust_i18n::t;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{prelude::*, *};
use serde_json::{json, Value};
use ui::{
    button::{Button, ButtonVariants as _},
    dropdown::{SearchableList, SearchableListEvent},
    h_flex,
    input::{InputEvent, InputState, NumberInput, TextInput},
    popover::Popover,
    tooltip::Tooltip,
    v_flex, ActiveTheme, Sizable,
};

use super::names_field::names_row;
use super::number_field::{automatic, number_input, shown};
use super::{BlueprintCatalogState, TypingRun, WorldSettingsPanelImpl};
use crate::extend::{SettingPreset, SettingValue, WorldSettingField, WorldSettingKind};
use crate::state::LevelEditorState;
use crate::world_settings_data::WorldSettingsData;
use crate::WorldSettingsPanel;

/// One field's widgets.
pub(super) enum FieldWidget {
    /// Buttons, which hold nothing.
    Buttons,
    Text(Entity<InputState>),
    Number(Entity<InputState>),
    Vector3([Entity<InputState>; 3]),
    AssetPath {
        picker: Entity<SearchableList<String>>,
        catalog: BlueprintCatalogState,
    },
}

/// A registered field and its widgets.
pub(super) struct FieldState {
    pub field: &'static WorldSettingField,
    pub widget: FieldWidget,
    /// What the empty input says ([`automatic`]), as it was set last: the input
    /// draws itself again each time.
    hint: RefCell<Option<String>>,
}

/// The card key of a section's fields.
pub(super) fn section_key(section: &str) -> String {
    format!("fields:{section}")
}

/// The sections that have fields, in order.
pub(super) fn sections(fields: &[FieldState]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for state in fields {
        if !out.contains(&state.field.section) {
            out.push(state.field.section);
        }
    }
    out
}

/// The title of the card `section`, as its first field gives it.
pub(super) fn section_title(fields: &[FieldState], section: &str) -> String {
    fields
        .iter()
        .find(|state| state.field.section == section)
        .map_or_else(|| section.to_owned(), |state| (state.field.section_title)())
}

fn toggle(settings: &WorldSettingsData, field: &WorldSettingField, default: bool) -> bool {
    settings
        .value(field.key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

/// What the level has for `field`: stored, else its default.
fn value_of(settings: &WorldSettingsData, field: &WorldSettingField) -> Option<SettingValue> {
    Some(match field.default_value()? {
        SettingValue::Bool(default) => SettingValue::Bool(toggle(settings, field, default)),
        SettingValue::Number(default) => {
            let stored = settings.value(field.key).and_then(Value::as_f64);
            SettingValue::Number(stored.unwrap_or(default))
        }
    })
}

/// Store `value`, or nothing when that is what a level has anyway.
fn store(settings: &mut WorldSettingsData, field: &WorldSettingField, value: SettingValue) {
    let stored = match value {
        value if field.default_value() == Some(value) => None,
        SettingValue::Bool(value) => Some(json!(value)),
        SettingValue::Number(value) => Some(json!(value)),
    };
    settings.set_value(field.key, stored);
}

/// The enabled fields `preset` sets, each with its value.
fn fields_of<'a>(
    preset: &'a SettingPreset,
    fields: &'a [&'static WorldSettingField],
) -> impl Iterator<Item = (&'static WorldSettingField, SettingValue)> + 'a {
    preset.sets.iter().filter_map(|(key, value)| {
        let field = fields.iter().find(|field| field.key == *key)?;
        Some((*field, *value))
    })
}

/// Label for a project file path: its file name without the extension.
pub(super) fn asset_label(path: &String) -> String {
    if path == "None" {
        return "None".to_string();
    }
    Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(path)
        .to_string()
}

/// The project's files of these extensions, project-relative with `/`.
pub(super) fn list_assets(project_root: &Path, extensions: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = extensions
        .iter()
        .flat_map(|extension| engine_fs::virtual_fs::find_by_extension(project_root, extension))
        .map(|path| {
            // `find_by_extension` joins its results onto the root.
            let relative = path.strip_prefix(project_root).unwrap_or(&path);
            relative.to_string_lossy().replace('\\', "/")
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What an asset field says under its picker.
pub(super) fn asset_message(
    state: &BlueprintCatalogState,
    selected: &str,
    extensions: &[&str],
    help: &str,
) -> String {
    let kinds = extensions
        .iter()
        .map(|ext| format!(".{ext}"))
        .collect::<Vec<_>>()
        .join(", ");
    match state {
        BlueprintCatalogState::Loading => format!("Loading the project's {kinds} files…"),
        BlueprintCatalogState::Ready(paths) if paths.is_empty() => {
            format!("No {kinds} file in the project. Create one to make it selectable.")
        }
        BlueprintCatalogState::Ready(paths)
            if selected != "None" && !paths.iter().any(|path| path == selected) =>
        {
            format!("The selected file was not found in the project: {selected}")
        }
        BlueprintCatalogState::Ready(_) => help.to_string(),
        BlueprintCatalogState::Failed(error) => error.clone(),
    }
}

/// A text field's value: stored, else nothing.
pub(super) fn text<'a>(settings: &'a WorldSettingsData, field: &WorldSettingField) -> &'a str {
    let value = settings.value(field.key);
    value.and_then(Value::as_str).unwrap_or_default()
}

impl WorldSettingsPanelImpl {
    /// Every enabled field's widgets, and the subscriptions that store what
    /// they edit.
    pub(super) fn build_fields(
        state: &std::sync::Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<WorldSettingsPanel>,
        subscriptions: &mut Vec<Subscription>,
    ) -> Vec<FieldState> {
        let settings = state.read().scene.world_settings.clone();
        crate::extend::world_setting_fields()
            .into_iter()
            .map(|field| {
                let widget = match field.kind {
                    WorldSettingKind::Toggle { .. }
                    | WorldSettingKind::Switch { .. }
                    | WorldSettingKind::Choice { .. }
                    | WorldSettingKind::Presets { .. } => FieldWidget::Buttons,
                    WorldSettingKind::Text { placeholder }
                    | WorldSettingKind::Names { placeholder, .. } => {
                        let input = cx.new(|cx| {
                            let mut input = InputState::new(window, cx).placeholder(placeholder());
                            input.set_value(text(&settings, field).to_owned(), window, cx);
                            input
                        });
                        let level = state.clone();
                        let mut run = TypingRun::default();
                        let changed = move |_: &mut WorldSettingsPanel,
                                            input: &Entity<InputState>,
                                            event: &InputEvent,
                                            window: &mut Window,
                                            cx: &mut Context<WorldSettingsPanel>| {
                            let run = run.of(input, event, window, cx);
                            // It only shows what is stored, which an undo may
                            // have changed while it had the focus.
                            if matches!(event, InputEvent::Blur) {
                                let stored =
                                    text(&level.read().scene.world_settings, field).to_owned();
                                input.update(cx, |input, cx| input.set_value(stored, window, cx));
                            }
                            if !matches!(event, InputEvent::Change) {
                                return;
                            }
                            let typed = input.read(cx).text().to_string();
                            level.write().scene.edit_world_settings(run, |settings| {
                                // Showing the stored text is a change too.
                                if text(settings, field) != typed {
                                    let typed = (!typed.is_empty()).then(|| json!(typed));
                                    settings.set_value(field.key, typed);
                                }
                            });
                        };
                        subscriptions.push(cx.subscribe_in(&input, window, changed));
                        FieldWidget::Text(input)
                    }
                    WorldSettingKind::Number { .. } | WorldSettingKind::NumberOrAuto { .. } => {
                        let (input, stores) = number_input(state, field, None, window, cx);
                        subscriptions.push(stores);
                        FieldWidget::Number(input)
                    }
                    WorldSettingKind::Vector3 { .. } => {
                        let inputs = [0, 1, 2].map(|axis| {
                            let (input, stores) =
                                number_input(state, field, Some(axis), window, cx);
                            subscriptions.push(stores);
                            input
                        });
                        FieldWidget::Vector3(inputs)
                    }
                    WorldSettingKind::AssetPath { .. } => {
                        let picker = cx.new(|cx| {
                            SearchableList::<String>::new(
                                window,
                                cx,
                                vec!["None".to_string()],
                                asset_label,
                            )
                            .with_empty_text(format!("No {} files found", (field.label)()))
                            .with_max_width(px(360.0))
                            .with_max_height(px(320.0))
                        });
                        let state = state.clone();
                        subscriptions.push(cx.subscribe(
                            &picker,
                            move |_panel, _picker, event: &SearchableListEvent<String>, cx| {
                                if let SearchableListEvent::Select(path) = event {
                                    let stored =
                                        (path != "None").then(|| Value::String(path.clone()));
                                    state.write().scene.edit_world_settings(None, |settings| {
                                        settings.set_value(field.key, stored)
                                    });
                                    cx.notify();
                                }
                            },
                        ));
                        FieldWidget::AssetPath {
                            picker,
                            catalog: BlueprintCatalogState::Loading,
                        }
                    }
                };
                FieldState {
                    field,
                    widget,
                    hint: RefCell::default(),
                }
            })
            .collect()
    }

    /// List the project's files for every asset field, off the UI thread.
    pub(super) fn load_field_assets(&mut self, cx: &mut Context<WorldSettingsPanel>) {
        let wanted: BTreeMap<&'static str, &'static [&'static str]> = self
            .fields
            .iter()
            .filter_map(|state| match state.field.kind {
                WorldSettingKind::AssetPath { extensions, .. } => {
                    Some((state.field.id, extensions))
                }
                _ => None,
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
            for state in &mut self.fields {
                if let FieldWidget::AssetPath { catalog, .. } = &mut state.widget {
                    *catalog = BlueprintCatalogState::Failed(
                        "Open a project to browse its files.".to_string(),
                    );
                }
            }
            return;
        };
        cx.spawn(async move |this, cx| {
            let lists = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .map(|(id, extensions)| (id, list_assets(&root, extensions)))
                        .collect::<BTreeMap<_, _>>()
                })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |panel, cx| {
                    for state in &mut panel.world_settings.fields {
                        let Some(paths) = lists.get(state.field.id) else {
                            continue;
                        };
                        if let FieldWidget::AssetPath { picker, catalog } = &mut state.widget {
                            picker.update(cx, |picker, cx| {
                                let mut items = vec!["None".to_string()];
                                items.extend(paths.iter().cloned());
                                picker.set_items(items, cx);
                            });
                            *catalog = BlueprintCatalogState::Ready(paths.clone());
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// List again whenever a file of an asset field's kind changes.
    pub(super) fn watch_field_assets(&self, cx: &mut Context<WorldSettingsPanel>) {
        let extensions: Vec<&'static str> = self
            .fields
            .iter()
            .filter_map(|state| match state.field.kind {
                WorldSettingKind::AssetPath { extensions, .. } => Some(extensions),
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        if extensions.is_empty() {
            return;
        }
        let mut events = engine_fs::subscribe();
        cx.spawn(async move |this, cx| loop {
            let Ok(event) = events.recv().await else {
                continue;
            };
            let matches = event
                .path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    extensions
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(ext))
                });
            if !matches {
                continue;
            }
            cx.update(|cx| {
                let _ = this.update(cx, |panel, cx| {
                    panel.world_settings.load_field_assets(cx);
                });
            });
        })
        .detach();
    }

    /// Bring the numeric inputs in step with the level (an undo, a load),
    /// except the one being typed in.
    pub(super) fn sync_fields(
        &self,
        settings: &WorldSettingsData,
        window: &mut Window,
        cx: &mut Context<WorldSettingsPanel>,
    ) {
        for state in &self.fields {
            match (&state.widget, state.field.kind) {
                (FieldWidget::Text(input), _) => {
                    let value = text(settings, state.field).to_owned();
                    super::sync_numeric_input(input, value, window, cx);
                }
                (FieldWidget::Number(input), _) => {
                    let text = shown(settings, state.field, None);
                    super::sync_numeric_input(input, text, window, cx);
                    let hint = automatic(settings, state.field);
                    if *state.hint.borrow() != hint {
                        let said = hint.clone().unwrap_or_default();
                        input.update(cx, |input, cx| input.set_placeholder(said, window, cx));
                        state.hint.replace(hint);
                    }
                }
                (FieldWidget::Vector3(inputs), _) => {
                    for (axis, input) in inputs.iter().enumerate() {
                        let text = shown(settings, state.field, Some(axis));
                        super::sync_numeric_input(input, text, window, cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// One section's fields.
    pub(super) fn render_fields_section(
        &self,
        section: &str,
        cx: &mut Context<WorldSettingsPanel>,
    ) -> AnyElement {
        let settings = self.state.read().scene.world_settings.clone();
        let rows: Vec<AnyElement> = self
            .fields
            .iter()
            .filter(|state| state.field.section == section)
            .map(|state| self.render_field(state, &settings, cx))
            .collect();
        v_flex().gap_3().children(rows).into_any_element()
    }

    fn render_field(
        &self,
        state: &FieldState,
        settings: &WorldSettingsData,
        cx: &mut Context<WorldSettingsPanel>,
    ) -> AnyElement {
        let field = state.field;
        let label = div()
            .flex_1()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child((field.label)());
        let label = match field.kind {
            WorldSettingKind::NumberOrAuto { help, .. } => label
                .id(field.id)
                .tooltip(move |window, cx| Tooltip::new(help()).build(window, cx))
                .into_any_element(),
            _ => label.into_any_element(),
        };
        match (&state.widget, field.kind) {
            (FieldWidget::Buttons, WorldSettingKind::Choice { options, .. }) => {
                let now = value_of(settings, field);
                let buttons = options.iter().map(|(name, value)| {
                    let value = SettingValue::Number(*value);
                    (name(), now == Some(value), vec![(field, value)])
                });
                self.choice_row(field, label, buttons.collect(), cx)
            }
            (FieldWidget::Buttons, WorldSettingKind::Presets { options }) => {
                let fields: Vec<_> = self.fields.iter().map(|state| state.field).collect();
                let buttons = options.iter().map(|preset| {
                    let sets: Vec<_> = fields_of(preset, &fields).collect();
                    let is_set = sets
                        .iter()
                        .all(|(field, value)| value_of(settings, field) == Some(*value));
                    ((preset.label)(), is_set, sets)
                });
                self.choice_row(field, label, buttons.collect(), cx)
            }
            (FieldWidget::Buttons, WorldSettingKind::Toggle { default }) => {
                let value = toggle(settings, field, default);
                let level = self.state.clone();
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(label)
                    .child(
                        Button::new(format!("field-{}", field.id))
                            .label(if value {
                                t!("LevelEditor.WorldSettings.On")
                            } else {
                                t!("LevelEditor.WorldSettings.Off")
                            })
                            .small()
                            .when(value, |button| button.primary())
                            .on_click(cx.listener(move |_panel, _event, _window, cx| {
                                level.write().scene.edit_world_settings(None, |settings| {
                                    settings.set_value(field.key, Some(Value::Bool(!value)))
                                });
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            (FieldWidget::Buttons, WorldSettingKind::Switch { turn }) => {
                let value = toggle(settings, field, false);
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(label)
                    .child(
                        Button::new(format!("field-{}", field.id))
                            .label(if value {
                                t!("LevelEditor.WorldSettings.On")
                            } else {
                                t!("LevelEditor.WorldSettings.Off")
                            })
                            .small()
                            .when(value, |button| button.primary())
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(turn(!value), cx);
                            }),
                    )
                    .into_any_element()
            }
            (FieldWidget::Text(input), WorldSettingKind::Names { known, .. }) => {
                names_row(&self.state, field, input, known, label, cx)
            }
            (FieldWidget::Text(input), WorldSettingKind::Text { .. }) => v_flex()
                .w_full()
                .gap_1()
                .child(label)
                .child(TextInput::new(input).xsmall())
                .into_any_element(),
            (
                FieldWidget::Number(input),
                WorldSettingKind::Number { unit, .. } | WorldSettingKind::NumberOrAuto { unit, .. },
            ) => h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(label)
                .child(NumberInput::new(input).xsmall())
                .child(unit_text(unit, cx))
                .into_any_element(),
            (FieldWidget::Vector3(inputs), WorldSettingKind::Vector3 { unit, .. }) => h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(label)
                .children(
                    ["X", "Y", "Z"]
                        .into_iter()
                        .zip(inputs)
                        .map(|(axis, input)| {
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(axis),
                                )
                                .child(NumberInput::new(input).xsmall())
                        }),
                )
                .child(unit_text(unit, cx))
                .into_any_element(),
            (
                FieldWidget::AssetPath { picker, catalog },
                WorldSettingKind::AssetPath { extensions, help },
            ) => {
                let selected = settings
                    .value(field.key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| "None".to_string());
                let picker = picker.clone();
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(label)
                            .child(
                                Popover::<SearchableList<String>>::new(format!(
                                    "field-{}",
                                    field.id
                                ))
                                .anchor(Corner::BottomRight)
                                .trigger(
                                    Button::new(format!("field-{}-trigger", field.id))
                                        .label(asset_label(&selected))
                                        .small()
                                        .ghost()
                                        .dropdown_caret(true),
                                )
                                .content(move |_window, _cx| picker.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(asset_message(catalog, &selected, extensions, &help())),
                    )
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// `label` over a row of buttons: what each says, whether it is lit, and
    /// the fields it sets.
    fn choice_row(
        &self,
        field: &'static WorldSettingField,
        label: impl IntoElement,
        buttons: Vec<(
            String,
            bool,
            Vec<(&'static WorldSettingField, SettingValue)>,
        )>,
        cx: &mut Context<WorldSettingsPanel>,
    ) -> AnyElement {
        let buttons = buttons
            .into_iter()
            .enumerate()
            .map(|(index, (name, is_lit, sets))| {
                let level = self.state.clone();
                Button::new(format!("field-{}-{index}", field.id))
                    .label(name)
                    .small()
                    .when(is_lit, |button| button.primary())
                    .on_click(cx.listener(move |_panel, _event, _window, cx| {
                        level.write().scene.edit_world_settings(None, |settings| {
                            for (field, value) in &sets {
                                store(settings, field, *value);
                            }
                        });
                        cx.notify();
                    }))
            });
        v_flex()
            .w_full()
            .gap_1()
            .child(label)
            .child(h_flex().flex_wrap().gap_1().children(buttons))
            .into_any_element()
    }
}

fn unit_text(unit: &'static str, cx: &Context<WorldSettingsPanel>) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(unit)
}

#[cfg(test)]
mod tests {
    // Explicit imports: `super::*` would pull in gpui's own `test` macro.
    use super::{
        asset_label, asset_message, fields_of, list_assets, store, value_of, BlueprintCatalogState,
    };
    use crate::extend::{SettingPreset, SettingValue, WorldSettingField, WorldSettingKind};
    use crate::world_settings_data::WorldSettingsData;

    #[test]
    fn a_preset_is_lit_while_the_level_is_as_it_sets_it() {
        const fn field(key: &'static str, kind: WorldSettingKind) -> WorldSettingField {
            WorldSettingField {
                origin: "",
                id: key,
                section: "",
                section_title: String::new,
                label: String::new,
                order: 0,
                key,
                kind,
            }
        }
        static FLOWS: WorldSettingField =
            field("flows", WorldSettingKind::Toggle { default: true });
        static CELL: WorldSettingField = field(
            "cell",
            WorldSettingKind::Choice {
                default: 0.5,
                options: &[],
            },
        );
        let preset = |sets| SettingPreset {
            label: String::new,
            sets,
        };
        let usual = preset(&[
            ("flows", SettingValue::Bool(true)),
            ("cell", SettingValue::Number(0.5)),
        ]);
        // A field of a plugin that is off is left alone.
        let still = preset(&[
            ("flows", SettingValue::Bool(false)),
            ("gone", SettingValue::Bool(false)),
        ]);
        let mut level = WorldSettingsData::default();
        let is_lit = |level: &WorldSettingsData, preset: &SettingPreset| {
            fields_of(preset, &[&FLOWS, &CELL])
                .all(|(field, value)| value_of(level, field) == Some(value))
        };
        assert!(is_lit(&level, &usual) && !is_lit(&level, &still));
        for (field, value) in fields_of(&still, &[&FLOWS, &CELL]) {
            store(&mut level, field, value);
        }
        assert!(!is_lit(&level, &usual) && is_lit(&level, &still));
        for (field, value) in fields_of(&usual, &[&FLOWS, &CELL]) {
            store(&mut level, field, value);
        }
        assert!(is_lit(&level, &usual));
        assert!(level.value("flows").is_none() && level.value("cell").is_none());
    }

    #[test]
    fn only_files_of_the_fields_extensions_are_listed_with_project_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "input/Game.inputmap",
            "Menu.INPUTMAP",
            "input/Jump.inputaction",
            "notes.txt",
        ] {
            let path = dir.path().join(file);
            engine_fs::virtual_fs::write_file(&path, b"{}").unwrap();
        }
        let listed = list_assets(dir.path(), &["inputmap"]);
        assert!(
            listed.contains(&"input/Game.inputmap".to_string()),
            "{listed:?}"
        );
        assert!(
            listed
                .iter()
                .all(|path| path.to_lowercase().ends_with(".inputmap")),
            "{listed:?}"
        );
        assert!(listed.iter().all(|path| !path.contains('\\')));
    }

    #[test]
    fn labels_and_messages_say_what_is_chosen() {
        assert_eq!(asset_label(&"input/Game.inputmap".to_string()), "Game");
        assert_eq!(asset_label(&"None".to_string()), "None");
        let empty = BlueprintCatalogState::Ready(Vec::new());
        assert!(asset_message(&empty, "None", &["inputmap"], "h").contains("No .inputmap file"));
        let ready = BlueprintCatalogState::Ready(vec!["a.inputmap".into()]);
        assert!(asset_message(&ready, "gone.inputmap", &["inputmap"], "h").contains("not found"));
        assert_eq!(
            asset_message(&ready, "a.inputmap", &["inputmap"], "help"),
            "help"
        );
    }
}
