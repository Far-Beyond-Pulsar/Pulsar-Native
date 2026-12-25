//! The settings of a format: what its importer offers, what the user chose,
//! and the controls on the right of the import window.

use asset_import::{CompanionOffer, FieldKind, ImportField};
use serde_json::Value;
use ui::checkbox::Checkbox;
use ui::input::{InputEvent, InputState, NumberInput, NumberInputEvent, StepAction, TextInput};
use ui::menu::PopupMenuItem;
use ui::{IconName, Sizable as _};

use super::*;

/// The width of the column with the controls.
const CONTROL_WIDTH: f32 = 260.0;

/// The files of one format, and how they will be imported.
pub(super) struct Format {
    /// Lower-case, without a dot.
    pub ext: String,
    pub files: Vec<SourceFile>,
    fields: Vec<ImportField>,
    /// What the user set to something else than the default, by field key.
    changed: HashMap<String, Value>,
    /// Extra work plugins offer for these files, each with whether it is on.
    companions: Vec<(CompanionOffer, bool)>,
}

/// The text box of a setting.
pub(super) struct FieldInput {
    state: Entity<InputState>,
    /// What is typed is not allowed; the last value that was still counts.
    invalid: bool,
    _subscriptions: [Subscription; 2],
}

impl Format {
    /// `sources` of the format `ext`; `None` when nothing imports it. Reads
    /// the disk.
    pub fn read(project_root: &Path, ext: String, sources: &[PathBuf]) -> Option<Self> {
        let importer = asset_import::importer_for(&ext)?;
        let fields = importer
            .options_schema(&ext)
            .map(|schema| schema.fields)
            .unwrap_or_default();
        let companions = asset_import::offers_for(importer.id(), sources)
            .into_iter()
            .map(|offer| {
                let enabled = offer.offer.default_enabled;
                (offer, enabled)
            })
            .collect();
        Some(Self {
            files: sources
                .iter()
                .map(|source| SourceFile::read(project_root, source, importer))
                .collect(),
            ext,
            fields,
            changed: HashMap::new(),
            companions,
        })
    }

    /// Take over the files of `found`, and its companions, which know of all
    /// the files. What the user chose stays.
    pub fn merge(&mut self, found: Self) {
        for file in found.files {
            if !self.files.iter().any(|shown| shown.path == file.path) {
                self.files.push(file);
            }
        }
        let before = std::mem::replace(&mut self.companions, found.companions);
        for (offer, enabled) in &mut self.companions {
            let earlier = before
                .iter()
                .find(|(shown, _)| shown.companion_id == offer.companion_id);
            if let Some((_, chosen)) = earlier {
                *enabled = *chosen;
            }
        }
    }

    pub fn name(&self) -> String {
        self.ext.to_uppercase()
    }

    pub fn checked(&self) -> impl Iterator<Item = &SourceFile> {
        self.files.iter().filter(|file| file.checked)
    }

    fn value(&self, field: &ImportField) -> Value {
        let changed = self.changed.get(&field.key);
        changed.unwrap_or(&field.default).clone()
    }

    /// Set `field` to `value`, or say why that is not allowed.
    fn set(&mut self, field: &ImportField, value: &Value) -> Result<(), String> {
        let value = field.check(value)?;
        if value == field.default {
            self.changed.remove(&field.key);
        } else {
            self.changed.insert(field.key.clone(), value);
        }
        Ok(())
    }

    /// Every option with its value, as an import takes them.
    pub fn options(&self) -> Value {
        let values = self.fields.iter();
        values
            .map(|field| (field.key.clone(), self.value(field)))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    pub fn enabled_companions(&self) -> Vec<String> {
        self.companions
            .iter()
            .filter(|(_, enabled)| *enabled)
            .map(|(offer, _)| offer.companion_id.clone())
            .collect()
    }

    /// Whether anything differs from the defaults.
    fn is_changed(&self) -> bool {
        !self.changed.is_empty()
            || self
                .companions
                .iter()
                .any(|(offer, enabled)| *enabled != offer.offer.default_enabled)
    }
}

/// A value as its text box shows it.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        // Without the `.0` JSON gives a whole float.
        other => match other.as_f64() {
            Some(number) => number.to_string(),
            None => other.to_string(),
        },
    }
}

/// What is typed into the text box of `field`, checked.
fn typed_value(field: &ImportField, text: &str) -> Result<Value, String> {
    let value = match field.kind {
        FieldKind::Text => Value::from(text),
        _ => {
            let number: f64 = text
                .trim()
                .replace(',', ".")
                .parse()
                .map_err(|_| ())
                .map_err(|()| format!("{text:?} is not a number"))?;
            Value::from(number)
        }
    };
    field.check(&value)
}

/// The value one step up or down from `value`, within the range of `field`.
fn stepped(field: &ImportField, value: &Value, up: bool) -> Value {
    let (min, max, step) = match &field.kind {
        FieldKind::Float { min, max, step } => (*min, *max, step.unwrap_or(1.0)),
        FieldKind::Int { min, max, step } => (
            min.map(|v| v as f64),
            max.map(|v| v as f64),
            step.unwrap_or(1) as f64,
        ),
        _ => return value.clone(),
    };
    let number = value.as_f64().unwrap_or(0.0) + if up { step } else { -step };
    let number = number
        .max(min.unwrap_or(f64::MIN))
        .min(max.unwrap_or(f64::MAX));
    // Sums of decimal steps end in noise.
    Value::from((number * 1e6).round() / 1e6)
}

/// The numbers `field` takes, for people.
fn allowed_text(field: &ImportField) -> String {
    let (min, max) = match &field.kind {
        FieldKind::Float { min, max, .. } => (*min, *max),
        FieldKind::Int { min, max, .. } => (min.map(|v| v as f64), max.map(|v| v as f64)),
        _ => (None, None),
    };
    match (min, max) {
        (Some(min), Some(max)) => {
            t!("FileManager.Import.NumberBetween", min = min, max = max).to_string()
        }
        _ => t!("FileManager.Import.NumberNeeded").to_string(),
    }
}

impl ImportConfigurator {
    /// Whether a number that is not allowed stands in the settings of a format
    /// that will be imported.
    pub(super) fn has_invalid_input(&self) -> bool {
        self.inputs
            .iter()
            .filter(|(_, input)| input.invalid)
            .any(|((ext, _), _)| {
                let mut formats = self.formats.iter();
                formats.any(|format| format.ext == *ext && format.checked().next().is_some())
            })
    }

    pub(super) fn render_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let index = self.selected;
        let mut rows = Vec::new();
        let (mut name, mut changed) = (String::new(), false);
        if let Some(format) = self.formats.get(index) {
            (name, changed) = (format.name(), format.is_changed());
            let fields = format.fields.clone();
            if fields.is_empty() && format.companions.is_empty() {
                let text = t!("FileManager.Import.NoSettings").to_string();
                rows.push(help_text(text, cx).into_any_element());
            }
            let mut group: Option<&str> = None;
            for field in &fields {
                if group != Some(&field.group) {
                    group = Some(&field.group);
                    let heading = group_heading(field.group.clone(), cx).pt_4();
                    rows.push(heading.into_any_element());
                }
                rows.push(self.render_field(field, window, cx));
            }
            rows.extend(self.render_companions(cx));
        }
        let header = h_flex()
            .flex_none()
            .items_center()
            .px_4()
            .pt_4()
            .child(
                div()
                    .flex_1()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("FileManager.Import.SettingsFor", format = name).to_string()),
            )
            .child(
                Button::new("import-reset")
                    .label(t!("FileManager.Import.Reset").to_string())
                    .tooltip(t!("FileManager.Import.ResetHelp").to_string())
                    .outline()
                    .small()
                    .disabled(!changed)
                    .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
            );
        v_flex().flex_1().min_w_0().h_full().child(header).child(
            v_flex()
                // Scrolling keeps its offset by id, here one per format.
                .id(("import-settings", index))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_4()
                .pb_4()
                .gap_2()
                .children(rows),
        )
    }

    /// Put the shown format back to its defaults.
    fn reset(&mut self, cx: &mut Context<Self>) {
        if let Some(format) = self.formats.get_mut(self.selected) {
            format.changed.clear();
            // They come back with the default as they are drawn.
            self.inputs.retain(|(ext, _), _| *ext != format.ext);
            for (offer, enabled) in &mut format.companions {
                *enabled = offer.offer.default_enabled;
            }
        }
        cx.notify();
    }

    /// The format `ext`. A text box reports its last edit when it loses focus,
    /// which can be because another format was selected.
    fn format_mut(&mut self, ext: &str) -> Option<&mut Format> {
        self.formats.iter_mut().find(|format| format.ext == ext)
    }

    /// Set `field` of the format `ext` from its control.
    fn choose(&mut self, ext: &str, field: &ImportField, value: &Value, cx: &mut Context<Self>) {
        if let Some(format) = self.format_mut(ext) {
            if let Err(error) = format.set(field, value) {
                tracing::warn!("import option not set: {error}");
            }
        }
        cx.notify();
    }

    fn render_field(
        &mut self,
        field: &ImportField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(format) = self.formats.get(self.selected) else {
            return Empty.into_any_element();
        };
        let ext = format.ext.clone();
        let value = format.value(field);
        let changed = format.changed.contains_key(&field.key);
        let mut invalid = false;
        let id = ElementId::Name(format!("import-{}-{}", format.ext, field.key).into());
        let control = match &field.kind {
            FieldKind::Bool => {
                let (ext, field) = (ext.clone(), field.clone());
                Checkbox::new(id)
                    .checked(value.as_bool().unwrap_or(false))
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.choose(&ext, &field, &Value::from(*checked), cx)
                    }))
                    .into_any_element()
            }
            FieldKind::Choice(choices) => {
                let shown = choices.iter().find(|choice| value == *choice.value);
                let label = shown.map(|choice| choice.label.clone()).unwrap_or_default();
                let (choices, view) = (choices.clone(), cx.entity());
                let (ext, field) = (ext.clone(), field.clone());
                Button::new(id)
                    .label(label)
                    .dropdown_caret(true)
                    .outline()
                    .w_full()
                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                        choices.iter().fold(menu, |menu, choice| {
                            let (ext, field, view) = (ext.clone(), field.clone(), view.clone());
                            let picked = Value::from(choice.value.clone());
                            menu.item(
                                PopupMenuItem::new(choice.label.clone())
                                    .checked(value == picked)
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.choose(&ext, &field, &picked, cx)
                                        });
                                    }),
                            )
                        })
                    })
                    .into_any_element()
            }
            kind => {
                let is_text = matches!(kind, FieldKind::Text);
                let Some(input) = self.field_input(field, window, cx) else {
                    return Empty.into_any_element();
                };
                invalid = input.invalid;
                if is_text {
                    TextInput::new(&input.state).into_any_element()
                } else {
                    NumberInput::new(&input.state).into_any_element()
                }
            }
        };
        let revert = changed.then(|| {
            let field = field.clone();
            Button::new(ElementId::Name(format!("import-undo-{}", field.key).into()))
                .icon(IconName::Undo)
                .ghost()
                .xsmall()
                .tooltip(t!("FileManager.Import.UndoSetting").to_string())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose(&ext, &field, &field.default, cx);
                    this.show_value(&ext, &field, window, cx);
                }))
        });
        let problem =
            invalid.then(|| help_text(allowed_text(field), cx).text_color(cx.theme().danger));
        setting_row(
            changed,
            field.label.clone(),
            field.doc.clone(),
            v_flex().w_full().gap_1().child(control).children(problem),
            revert,
            cx,
        )
    }

    /// The text box of `field` in the shown format, made when it first shows.
    fn field_input(
        &mut self,
        field: &ImportField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&FieldInput> {
        let format = self.formats.get(self.selected)?;
        let id = (format.ext.clone(), field.key.clone());
        if !self.inputs.contains_key(&id) {
            let text = value_text(&format.value(field));
            let state = cx.new(|cx| InputState::new(window, cx).default_value(text));
            let (typed, steps) = (field.clone(), field.clone());
            let (typed_ext, steps_ext) = (format.ext.clone(), format.ext.clone());
            let subscriptions = [
                cx.subscribe_in(&state, window, move |this, state, event, window, cx| {
                    match event {
                        InputEvent::Change => {
                            let text = state.read(cx).value().to_string();
                            this.typed(&typed_ext, &typed, &text, cx);
                        }
                        // What is not allowed gives way to the last value
                        // that was.
                        InputEvent::Blur | InputEvent::PressEnter { .. } => {
                            this.show_value(&typed_ext, &typed, window, cx)
                        }
                        _ => {}
                    }
                }),
                cx.subscribe_in(
                    &state,
                    window,
                    move |this, _, event: &NumberInputEvent, window, cx| {
                        let NumberInputEvent::Step { action, .. } = event;
                        let up = *action == StepAction::Increment;
                        if let Some(format) = this.format_mut(&steps_ext) {
                            let next = stepped(&steps, &format.value(&steps), up);
                            this.choose(&steps_ext, &steps, &next, cx);
                            this.show_value(&steps_ext, &steps, window, cx);
                        }
                    },
                ),
            ];
            self.inputs.insert(
                id.clone(),
                FieldInput {
                    state,
                    invalid: false,
                    _subscriptions: subscriptions,
                },
            );
        }
        self.inputs.get(&id)
    }

    /// `text` was typed for `field` of the format `ext`.
    fn typed(&mut self, ext: &str, field: &ImportField, text: &str, cx: &mut Context<Self>) {
        let value = typed_value(field, text);
        if let Some(input) = self.inputs.get_mut(&(ext.to_owned(), field.key.clone())) {
            input.invalid = value.is_err();
        }
        if let Ok(value) = value {
            self.choose(ext, field, &value, cx);
        }
        cx.notify();
    }

    /// Write the value of `field` into its text box, if it has one.
    fn show_value(
        &mut self,
        ext: &str,
        field: &ImportField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(format) = self.format_mut(ext) else {
            return;
        };
        let text = value_text(&format.value(field));
        if let Some(input) = self.inputs.get_mut(&(ext.to_owned(), field.key.clone())) {
            input.invalid = false;
            input
                .state
                .update(cx, |state, cx| state.set_value_silent(text, window, cx));
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn focus_input(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = (self.formats[self.selected].ext.clone(), key.to_owned());
        let input = &self.inputs[&id];
        input.state.focus_handle(cx).focus(window, cx);
    }

    #[cfg(test)]
    pub(super) fn set_option(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let format = &self.formats[self.selected];
        let field = format.fields.iter().find(|f| f.key == key).unwrap().clone();
        let ext = format.ext.clone();
        self.choose(&ext, &field, &value, cx);
    }

    fn render_companions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(format) = self.formats.get(self.selected) else {
            return Vec::new();
        };
        if format.companions.is_empty() {
            return Vec::new();
        }
        let heading = group_heading(t!("FileManager.Import.Extras").to_string(), cx).pt_4();
        let mut rows = vec![heading.into_any_element()];
        for (index, (offer, enabled)) in format.companions.iter().enumerate() {
            let id = ElementId::Name(format!("import-extra-{}", offer.companion_id).into());
            let control = Checkbox::new(id).checked(*enabled).on_click(cx.listener(
                move |this, checked: &bool, _, cx| {
                    let format = this.formats.get_mut(this.selected);
                    if let Some(extra) = format.and_then(|f| f.companions.get_mut(index)) {
                        extra.1 = *checked;
                    }
                    cx.notify();
                },
            ));
            rows.push(setting_row(
                *enabled != offer.offer.default_enabled,
                offer.offer.label.clone(),
                offer.offer.description.clone(),
                control,
                None,
                cx,
            ));
        }
        rows
    }
}

/// A setting: its name and help on the left, its control on the right. A bar
/// marks one that was changed, whose `revert` button undoes that.
fn setting_row(
    changed: bool,
    label: String,
    help: String,
    control: impl IntoElement,
    revert: Option<Button>,
    cx: &App,
) -> AnyElement {
    let marker = if changed {
        cx.theme().primary
    } else {
        cx.theme().transparent
    };
    h_flex()
        .w_full()
        .items_start()
        .gap_4()
        .py_1()
        .pl_3()
        .border_l_2()
        .border_color(marker)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_sm().child(label))
                .when(!help.is_empty(), |text| text.child(help_text(help, cx))),
        )
        .child(div().flex_none().w(px(CONTROL_WIDTH)).child(control))
        // Kept free, so that nothing moves when a setting is changed.
        .child(div().flex_none().w(px(22.)).children(revert))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // `super::*` also brings in `gpui::test`.
    use core::prelude::v1::test;

    use serde_json::json;

    use super::*;

    fn scale() -> ImportField {
        ImportField {
            key: "scale".into(),
            label: "Scale".into(),
            doc: String::new(),
            group: "Size".into(),
            kind: FieldKind::Float {
                min: Some(0.0001),
                max: Some(10000.0),
                step: Some(0.01),
            },
            default: json!(1.0),
        }
    }

    #[test]
    fn typed_numbers_are_checked() {
        assert_eq!(typed_value(&scale(), " 0.01 "), Ok(json!(0.01)));
        assert_eq!(typed_value(&scale(), "0,01"), Ok(json!(0.01)));
        assert!(typed_value(&scale(), "0").is_err());
        assert!(typed_value(&scale(), "").is_err());
        assert!(typed_value(&scale(), "big").is_err());
    }

    #[test]
    fn steps_stay_in_range_and_free_of_noise() {
        assert_eq!(stepped(&scale(), &json!(1.1), true), json!(1.11));
        assert_eq!(stepped(&scale(), &json!(0.01), false), json!(0.0001));
        assert_eq!(value_text(&json!(1.0)), "1");
    }
}
