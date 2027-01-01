//! The control of one setting, by its field type: a switch, a dropdown, a
//! text input, a number input, a slider, a color picker.
//!
//! Text, number, slider and color controls keep an editor entity; the screen
//! holds it per setting (`SettingsScreen::fields`, keyed by namespace, owner
//! and key), so a search or a scroll never hands one setting's text box to
//! another.

use std::time::Duration;

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, App, AppContext as _, Context, Corner,
    Entity, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseUpEvent,
    ParentElement as _, SharedString, Styled, Subscription, Task, Window,
};
use ui::{
    button::Button,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    dropdown::{Dropdown, DropdownEvent, DropdownItem, DropdownState, SearchableVec},
    h_flex,
    input::{InputEvent, InputState, NumberInput, NumberInputEvent, StepAction, TextInput},
    menu::PopupMenuItem,
    popover::Popover,
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    ActiveTheme as _, IndexPath, Sizable as _, ThemeMode,
};

use engine_state::{Color, ConfigValue, FieldType, SettingInfo};

use super::SettingsScreen;
use crate::utils::model::SettingId;
use crate::utils::store;

/// The editor entity of a text, number, slider or color control.
#[derive(Clone)]
pub struct FontChoice {
    label: SharedString,
    family: String,
}

impl DropdownItem for FontChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }
}

type FontChoices = SearchableVec<FontChoice>;

pub enum FieldState {
    Font {
        state: Entity<DropdownState<FontChoices>>,
        _subscription: Subscription,
    },
    Text(Entity<InputState>, Vec<Subscription>),
    Number(Entity<InputState>, Vec<Subscription>),
    Slider(Entity<SliderState>, Vec<Subscription>),
    Color(Entity<ColorPickerState>, Vec<Subscription>),
}

/// Most steps a range may hold to be dragged: past it a step is under a
/// pixel of the track, so the number is typed instead.
const MAX_SLIDER_STEPS: f64 = 200.0;

fn is_draggable(min: f64, max: f64, step: f64) -> bool {
    step > 0.0 && max > min && (max - min) / step <= MAX_SLIDER_STEPS
}

/// The value a slider at `raw` stands for: on its step, in range, without
/// the digits an `f32` position adds (0.35, not 0.3499999940).
fn slider_value(raw: f32, min: f64, max: f64, step: f64) -> f64 {
    let stepped = ((f64::from(raw) / step).round() * step).clamp(min, max);
    let decimals = step
        .to_string()
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len() as i32);
    let scale = 10f64.powi(decimals);
    (stepped * scale).round() / scale
}

/// What releasing the mouse over (or after dragging) a slider writes.
#[derive(Clone)]
struct SliderRelease {
    id: SettingId,
    slider: Entity<SliderState>,
    /// A value of the setting's type.
    like: ConfigValue,
    /// Least, most, step.
    range: (f64, f64, f64),
    restart: bool,
}

impl SliderRelease {
    /// Writes the thumb's value. Every release in the window reaches this,
    /// so only a slider that moved writes: a stored value off the step is
    /// not rounded by a click elsewhere.
    fn commit(&self, screen: &mut SettingsScreen, cx: &mut Context<SettingsScreen>) {
        if !screen.moved_sliders.remove(&self.id) {
            return;
        }
        let (min, max, step) = self.range;
        let value = slider_value(self.slider.read(cx).value().end(), min, max, step);
        let Ok(value) = store::number_value(value, &self.like) else {
            return;
        };
        if store::read(&self.id).unwrap_or_else(|| self.like.clone()) != value {
            commit(screen, &self.id, value, self.restart, cx);
        }
    }
}

/// How long the typing has to pause before a number is written.
const TYPING_PAUSE: Duration = Duration::from_millis(500);

/// The width of a number field: wide enough for the seven digits of the
/// largest limits (1048576), narrower than the other controls.
const NUMBER_FIELD_WIDTH: f32 = 120.0;

/// A number field and the setting it writes.
#[derive(Clone)]
struct NumberField {
    id: SettingId,
    input: Entity<InputState>,
    /// A value of the setting's own kind.
    like: ConfigValue,
    range: (f64, f64),
    restart: bool,
}

/// What stands in a number field and is not written yet.
pub(crate) struct TypedNumber {
    field: NumberField,
    _pause: Task<()>,
}

impl NumberField {
    /// The text changed. A number is typed digit by digit, and most of what
    /// stands there on the way is not meant: it is written after a pause.
    fn typed(&self, screen: &mut SettingsScreen, cx: &mut Context<SettingsScreen>) {
        if self.shows_the_setting(cx) {
            screen.typed_numbers.remove(&self.id);
            return;
        }
        let field = self.clone();
        let pause = ui_common::after_pause(TYPING_PAUSE, cx, move |screen, cx| {
            // One out of range may be the start of one in range: that waits
            // for Enter or until the field is left.
            if let Some(value) = field.number(cx).filter(|value| field.holds(*value)) {
                field.write(value, screen, cx);
            }
        });
        let typed = TypedNumber {
            field: self.clone(),
            _pause: pause,
        };
        screen.typed_numbers.insert(self.id.clone(), typed);
    }

    /// The typing is over: write the nearest number the setting takes, and show
    /// what it holds.
    fn finish(
        &self,
        screen: &mut SettingsScreen,
        window: &mut Window,
        cx: &mut Context<SettingsScreen>,
    ) {
        if self.shows_the_setting(cx) {
            return;
        }
        let (min, max) = self.range;
        if let Some(value) = self.number(cx) {
            self.write(value.clamp(min, max), screen, cx);
        }
        if let Some(held) = store::read(&self.id) {
            self.input.update(cx, |input, cx| {
                input.set_value(value_text(&held), window, cx);
            });
        }
    }

    fn write(&self, value: f64, screen: &mut SettingsScreen, cx: &mut Context<SettingsScreen>) {
        match store::number_value(value, &self.like) {
            Ok(value) if store::read(&self.id).as_ref() != Some(&value) => {
                commit(screen, &self.id, value, self.restart, cx);
            }
            _ => {}
        }
    }

    /// The number that stands there: none for "-", "1e" or nothing.
    fn number(&self, cx: &App) -> Option<f64> {
        let number = self.input.read(cx).value().trim().parse::<f64>().ok()?;
        number.is_finite().then_some(number)
    }

    fn holds(&self, value: f64) -> bool {
        (self.range.0..=self.range.1).contains(&value)
    }

    fn shows_the_setting(&self, cx: &App) -> bool {
        store::read(&self.id)
            .is_some_and(|held| value_text(&held) == self.input.read(cx).value().trim())
    }
}

/// How long a text rests, and a dragged color waits, before it is written. A
/// write of an appearance setting builds the themes again and redraws every
/// window.
const WRITE_PAUSE: Duration = Duration::from_millis(300);

/// A chosen text or color that is not written yet.
pub(crate) struct Waiting {
    value: ConfigValue,
    restart: bool,
    _pause: Task<()>,
}

/// Write `value` after a pause. A new value replaces the waiting one, and with
/// `rest` the pause starts again, so that a text is written when the typing
/// stops. Without it a drag is written once in each pause.
pub(super) fn write_later(
    screen: &mut SettingsScreen,
    id: &SettingId,
    value: ConfigValue,
    restart: bool,
    rest: bool,
    cx: &mut Context<SettingsScreen>,
) {
    if !rest {
        if let Some(waiting) = screen.waiting.get_mut(id) {
            waiting.value = value;
            return;
        }
    }
    let setting = id.clone();
    let pause = ui_common::after_pause(WRITE_PAUSE, cx, move |screen, cx| {
        screen.write_waiting(&setting, cx)
    });
    let waiting = Waiting {
        value,
        restart,
        _pause: pause,
    };
    screen.waiting.insert(id.clone(), waiting);
}

/// A float as short as it was written: one that came from an `f32` shows as
/// that, not as its long `f64` expansion.
fn float_text(value: f64) -> String {
    let single = value as f32;
    if f64::from(single) == value {
        single.to_string()
    } else {
        value.to_string()
    }
}

/// The text a value shows in a text or dropdown control.
fn value_text(value: &ConfigValue) -> String {
    match value {
        ConfigValue::String(s) => s.clone(),
        ConfigValue::Int(i) => i.to_string(),
        ConfigValue::Float(f) => float_text(*f),
        ConfigValue::Bool(b) => b.to_string(),
        ConfigValue::Color(c) => format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a),
        ConfigValue::Array(items) => items.iter().map(value_text).collect::<Vec<_>>().join(", "),
    }
}

/// `text` as a value of the same type as `like` (a dropdown over integer
/// values stores integers; a list is comma separated).
fn parse_like(text: &str, like: &ConfigValue) -> Option<ConfigValue> {
    Some(match like {
        ConfigValue::String(_) => ConfigValue::String(text.to_string()),
        ConfigValue::Int(_) => ConfigValue::Int(text.trim().parse().ok()?),
        ConfigValue::Float(_) => ConfigValue::Float(text.trim().parse().ok()?),
        ConfigValue::Bool(_) => ConfigValue::Bool(text.trim().parse().ok()?),
        ConfigValue::Array(_) => ConfigValue::Array(
            text.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(|item| ConfigValue::String(item.to_string()))
                .collect(),
        ),
        ConfigValue::Color(_) => return None,
    })
}

fn to_hsla(color: &Color) -> Hsla {
    gpui::Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
    .into()
}

fn to_color(hsla: Hsla) -> Color {
    let rgba = hsla.to_rgb();
    let byte = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color {
        r: byte(rgba.r),
        g: byte(rgba.g),
        b: byte(rgba.b),
        a: byte(rgba.a),
    }
}

/// Write `value` and mark the window changed; log a refused value.
pub(super) fn commit(
    this: &mut SettingsScreen,
    id: &SettingId,
    value: ConfigValue,
    restart: bool,
    cx: &mut Context<SettingsScreen>,
) -> bool {
    // Asked before the write, which can turn the choice the setting follows to Custom.
    let moves_others = store::moves_others(id);
    let before = store::Before::of(id);
    match store::write(id, value) {
        Ok(()) => {
            this.remember(before);
            if moves_others {
                // Their controls are made again, showing the values they have now.
                this.fields.retain(|held, _| held == id);
            }
            crate::handlers::mark_changed(this, restart);
            crate::handlers::applied(id, cx);
            cx.notify();
            true
        }
        Err(error) => {
            tracing::warn!("setting {}: {error}", id.key_string());
            false
        }
    }
}

impl SettingsScreen {
    /// Whether something was typed or picked that is not written yet.
    pub(crate) fn is_typing(&self) -> bool {
        !self.typed_numbers.is_empty() || !self.waiting.is_empty()
    }

    /// Forget what was typed or picked and is not written yet.
    pub(crate) fn forget_typing(&mut self) {
        self.typed_numbers.clear();
        self.waiting.clear();
    }

    /// Write the text or color of `id` that waits, if one does.
    fn write_waiting(&mut self, id: &SettingId, cx: &mut Context<Self>) {
        let Some(waiting) = self.waiting.remove(id) else {
            return;
        };
        if store::read(id).as_ref() != Some(&waiting.value) {
            commit(self, id, waiting.value, waiting.restart, cx);
        }
    }

    /// Write what was typed or picked a moment ago, before a save or a close.
    pub(crate) fn finish_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting: Vec<_> = self.waiting.keys().cloned().collect();
        for id in waiting {
            self.write_waiting(&id, cx);
        }
        for typed in std::mem::take(&mut self.typed_numbers).into_values() {
            typed.field.finish(self, window, cx);
        }
    }

    pub(crate) fn render_field(
        &mut self,
        info: &SettingInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if info.namespace == crate::utils::multiuser::NAMESPACE {
            return self.render_multiuser_field(&info.key, cx);
        }
        if info.namespace == crate::utils::game::NAMESPACE {
            return self.render_game_field(&info.key, window, cx);
        }
        let id = SettingId::of(info);
        let restart = info.requires_restart();
        let current = store::read(&id).unwrap_or_else(|| info.default_value.clone());
        let element_id = SharedString::from(format!("field-{}", id.key_string()));

        use pulsar_settings::editor::{appearance, code_editor};
        let font_default = match (id.namespace.as_str(), id.owner.as_str(), id.key.as_str()) {
            (appearance::NS, appearance::OWNER, appearance::FONT_FAMILY) => Some("System UI Font"),
            (code_editor::NS, code_editor::OWNER, code_editor::FONT_FAMILY) => {
                Some("Editor Default (JetBrains Mono)")
            }
            _ => None,
        };
        if let Some(default_label) = font_default {
            let state = self.font_state(
                &id,
                current.as_str().unwrap_or_default(),
                default_label,
                window,
                cx,
            );
            return Dropdown::new(&state)
                .small()
                .w(px(240.0))
                .into_any_element();
        }
        if id.namespace == appearance::NS && id.owner == appearance::OWNER {
            let mode = match id.key.as_str() {
                appearance::LIGHT_THEME => Some(ThemeMode::Light),
                appearance::DARK_THEME => Some(ThemeMode::Dark),
                _ => None,
            };
            if let Some(mode) = mode {
                let selected = ui_common::appearance::theme_config(cx, mode).name.clone();
                let label = selected.clone();
                let screen = cx.entity().downgrade();
                return Popover::<ui_common::ThemePicker>::new(element_id)
                    .anchor(Corner::TopRight)
                    .trigger(
                        Button::new("choose-theme")
                            .label(label)
                            .dropdown_caret(true)
                            .small(),
                    )
                    .content(move |window, cx| {
                        let screen = screen.clone();
                        let id = id.clone();
                        let selected = selected.clone();
                        cx.new(|cx| {
                            ui_common::ThemePicker::new(
                                mode,
                                selected,
                                move |name, cx| {
                                    let _ = screen.update(cx, |screen, cx| {
                                        commit(
                                            screen,
                                            &id,
                                            ConfigValue::String(name.to_owned()),
                                            restart,
                                            cx,
                                        );
                                    });
                                },
                                window,
                                cx,
                            )
                        })
                    })
                    .into_any_element();
            }
        }

        // A setting that is editable only while a sibling has a value (Texture
        // Quality's group keys, while the preset is Custom) shows its value
        // as text the rest of the time.
        let sibling = |key: &str| {
            store::read(&SettingId {
                namespace: id.namespace.clone(),
                owner: id.owner.clone(),
                key: key.to_string(),
            })
            .map(|value| value_text(&value))
        };
        if !pulsar_settings::project::enabled_by_siblings(&info.tags, sibling) {
            return div()
                .min_w(px(160.0))
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(value_text(&current)))
                .into_any_element();
        }

        match info.field_type.clone() {
            Some(FieldType::Checkbox) => {
                let checked = current.as_bool().unwrap_or(false);
                Switch::new(element_id)
                    .checked(checked)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        commit(this, &id, ConfigValue::Bool(*checked), restart, cx);
                    }))
                    .into_any_element()
            }
            Some(FieldType::Dropdown { options }) => {
                let selected = value_text(&current);
                let label = options
                    .iter()
                    .find(|option| option.value == selected)
                    .map(|option| option.label.clone())
                    .unwrap_or_else(|| selected.clone());
                let like = info.default_value.clone();
                let view = cx.entity();
                Button::new(element_id)
                    .label(label)
                    .dropdown_caret(true)
                    .outline()
                    .small()
                    .min_w(px(160.0))
                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                        options.iter().fold(menu, |menu, option| {
                            let (id, like, view) = (id.clone(), like.clone(), view.clone());
                            let value = option.value.clone();
                            menu.item(
                                PopupMenuItem::new(option.label.clone())
                                    .checked(option.value == selected)
                                    .on_click(move |_, _, cx| {
                                        let Some(value) = parse_like(&value, &like) else {
                                            return;
                                        };
                                        view.update(cx, |this, cx| {
                                            commit(this, &id, value, restart, cx);
                                        });
                                    }),
                            )
                        })
                    })
                    .into_any_element()
            }
            Some(FieldType::NumberInput { min, max, step }) => {
                let (min, max, step) = (
                    min.unwrap_or(f64::MIN),
                    max.unwrap_or(f64::MAX),
                    step.unwrap_or(1.0),
                );
                let input = self.number_state(&id, &current, min, max, step, restart, window, cx);
                NumberInput::new(&input)
                    .small()
                    .center_text()
                    .w(px(NUMBER_FIELD_WIDTH))
                    .into_any_element()
            }
            Some(FieldType::Slider { min, max, step }) if is_draggable(min, max, step) => {
                let slider = self.slider_state(&id, &current, min, max, step, cx);
                // The thumb's value while it is dragged, else the setting's.
                let shown = slider_value(slider.read(cx).value().end(), min, max, step);
                // Written when the button is released, not as the thumb
                // moves: a renderer setting rebuilds the render graph.
                let release = SliderRelease {
                    id: id.clone(),
                    slider: slider.clone(),
                    like: current.clone(),
                    range: (min, max, step),
                    restart,
                };
                let inside = {
                    let release = release.clone();
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| release.commit(this, cx))
                };
                let outside =
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| release.commit(this, cx));
                h_flex()
                    .gap_3()
                    .items_center()
                    .w(px(260.0))
                    .child(
                        div()
                            .flex_1()
                            .on_mouse_up(MouseButton::Left, inside)
                            .on_mouse_up_out(MouseButton::Left, outside)
                            .child(Slider::new(&slider)),
                    )
                    .child(div().w(px(56.0)).child(shown.to_string()))
                    .into_any_element()
            }
            Some(FieldType::Slider { min, max, step }) => {
                let input = self.number_state(&id, &current, min, max, step, restart, window, cx);
                NumberInput::new(&input)
                    .small()
                    .center_text()
                    .w(px(NUMBER_FIELD_WIDTH))
                    .into_any_element()
            }
            Some(FieldType::TextInput {
                placeholder,
                multiline,
            }) => {
                let input =
                    self.text_state(&id, &current, placeholder, multiline, restart, window, cx);
                let prompt_editor = id.namespace == pulsar_settings::editor::NS
                    && id.owner == pulsar_settings::editor::ai::OWNER
                    && id.key == pulsar_settings::editor::ai::SYSTEM_PROMPT;
                TextInput::new(&input)
                    .small()
                    .when(is_secret(&id), |field| field.mask_toggle())
                    .when(prompt_editor, |field| field.flex_1().min_w_0())
                    .when(!prompt_editor, |field| {
                        field.w(px(if multiline { 360.0 } else { 260.0 }))
                    })
                    .into_any_element()
            }
            Some(FieldType::PathSelector { .. }) => {
                use pulsar_settings::editor::{editor_background as keys, NS};
                if id.namespace == NS && id.key == keys::BACKGROUND_IMAGE {
                    if let Some(target) = ui_common::code_background::Target::from_owner(&id.owner)
                    {
                        return super::background::background_image_button(
                            element_id, id, &current, target, cx,
                        );
                    }
                }
                let input = self.text_state(&id, &current, None, false, restart, window, cx);
                TextInput::new(&input)
                    .small()
                    .w(px(260.0))
                    .into_any_element()
            }
            Some(FieldType::ColorPicker) => {
                let state = self.color_state(&id, &current, restart, window, cx);
                ColorPicker::new(&state).small().into_any_element()
            }
            None => gpui::div().into_any_element(),
        }
    }

    fn font_state(
        &mut self,
        id: &SettingId,
        current: &str,
        default_label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DropdownState<FontChoices>> {
        if let Some(FieldState::Font { state, .. }) = self.fields.get(id) {
            return state.clone();
        }
        let mut fonts = vec![FontChoice {
            label: default_label.into(),
            family: String::new(),
        }];
        fonts.extend(
            cx.text_system()
                .all_font_names()
                .into_iter()
                .filter(|family| family != ".SystemUIFont")
                .map(|family| FontChoice {
                    label: family.clone().into(),
                    family,
                }),
        );
        let selected = fonts
            .iter()
            .position(|choice| choice.family == current)
            .unwrap_or(0);
        let state = cx.new(|cx| {
            DropdownState::new(
                SearchableVec::new(fonts),
                Some(IndexPath::new(selected)),
                window,
                cx,
            )
        });
        let setting = id.clone();
        let subscription = cx.subscribe(
            &state,
            move |this, _, event: &DropdownEvent<FontChoices>, cx| {
                if let DropdownEvent::Confirm(Some(family)) = event {
                    commit(
                        this,
                        &setting,
                        ConfigValue::String(family.clone()),
                        false,
                        cx,
                    );
                }
            },
        );
        self.fields.insert(
            id.clone(),
            FieldState::Font {
                state: state.clone(),
                _subscription: subscription,
            },
        );
        state
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) fn number_state(
        &mut self,
        id: &SettingId,
        current: &ConfigValue,
        min: f64,
        max: f64,
        step: f64,
        restart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(FieldState::Number(input, _)) = self.fields.get(id) {
            return input.clone();
        }
        let text = value_text(current);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let whole = matches!(current, ConfigValue::Int(_));
        let step_sub = cx.subscribe_in(
            &input,
            window,
            move |_, input, event: &NumberInputEvent, window, cx| {
                let NumberInputEvent::Step { action, fine } = event;
                input.update(cx, |input, cx| {
                    let Ok(value) = input.value().parse::<f64>() else {
                        return;
                    };
                    let step = if *fine && !whole { step * 0.1 } else { step };
                    let next = match action {
                        StepAction::Increment => value + step,
                        StepAction::Decrement => value - step,
                    };
                    input.set_value(next.clamp(min, max).to_string(), window, cx);
                });
            },
        );
        let field = NumberField {
            id: id.clone(),
            input: input.clone(),
            like: current.clone(),
            range: (min, max),
            restart,
        };
        let change_sub = cx.subscribe_in(
            &input,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => field.typed(this, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    if let Some(typed) = this.typed_numbers.remove(&field.id) {
                        typed.field.finish(this, window, cx);
                    }
                }
                _ => {}
            },
        );
        self.fields.insert(
            id.clone(),
            FieldState::Number(input.clone(), vec![step_sub, change_sub]),
        );
        input
    }

    fn slider_state(
        &mut self,
        id: &SettingId,
        current: &ConfigValue,
        min: f64,
        max: f64,
        step: f64,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        if let Some(FieldState::Slider(state, _)) = self.fields.get(id) {
            return state.clone();
        }
        let value = value_text(current).parse().unwrap_or(min) as f32;
        let state = cx.new(|_| {
            SliderState::new()
                .min(min as f32)
                .max(max as f32)
                .step(step as f32)
                .default_value(value)
        });
        // The shown value follows the thumb.
        let setting = id.clone();
        let moved = cx.subscribe(&state, move |this, _, _: &SliderEvent, cx| {
            this.moved_sliders.insert(setting.clone());
            cx.notify();
        });
        self.fields
            .insert(id.clone(), FieldState::Slider(state.clone(), vec![moved]));
        state
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) fn text_state(
        &mut self,
        id: &SettingId,
        current: &ConfigValue,
        placeholder: Option<String>,
        multiline: bool,
        restart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(FieldState::Text(input, _)) = self.fields.get(id) {
            return input.clone();
        }
        let text = value_text(current);
        let secret = is_secret(id);
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).masked(secret);
            if multiline {
                state = state.multi_line().auto_grow(3, 12);
            }
            let state = state.default_value(text);
            match placeholder {
                Some(placeholder) => state.placeholder(placeholder),
                None => state,
            }
        });
        let like = current.clone();
        let setting = id.clone();
        let sub = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            match event {
                InputEvent::Change => {}
                // In a text of several lines Enter is a line break.
                InputEvent::PressEnter { .. } if multiline => return,
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.write_waiting(&setting, cx);
                    return;
                }
                _ => return,
            }
            let raw = input.read(cx).value().to_string();
            let held = store::read(&setting).map(|held| value_text(&held));
            match parse_like(&raw, &like) {
                Some(value) if held.as_deref() != Some(raw.as_str()) => {
                    write_later(this, &setting, value, restart, true, cx);
                }
                _ => {
                    this.waiting.remove(&setting);
                }
            }
        });
        self.fields
            .insert(id.clone(), FieldState::Text(input.clone(), vec![sub]));
        input
    }

    pub(super) fn color_state(
        &mut self,
        id: &SettingId,
        current: &ConfigValue,
        restart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ColorPickerState> {
        if let Some(FieldState::Color(state, _)) = self.fields.get(id) {
            return state.clone();
        }
        let initial = match current {
            ConfigValue::Color(color) => to_hsla(color),
            _ => gpui::black(),
        };
        let state = cx.new(|cx| ColorPickerState::new(window, cx).default_value(initial));
        let setting = id.clone();
        let sub = cx.subscribe(&state, move |this, _, event: &ColorPickerEvent, cx| {
            let ColorPickerEvent::Change(Some(hsla)) = event else {
                return;
            };
            let color = ConfigValue::Color(to_color(*hsla));
            write_later(this, &setting, color, restart, false, cx);
        });
        self.fields
            .insert(id.clone(), FieldState::Color(state.clone(), vec![sub]));
        state
    }
}

/// Whether the setting is a secret, which is shown masked.
fn is_secret(id: &SettingId) -> bool {
    id.namespace == pulsar_settings::editor::NS
        && pulsar_settings::editor::is_secret(&id.owner, &id.key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_submit_key_is_shown_masked() {
        let key = |key: &str| SettingId {
            namespace: pulsar_settings::editor::NS.to_owned(),
            owner: pulsar_settings::editor::nebula::OWNER.to_owned(),
            key: key.to_owned(),
        };
        assert!(is_secret(&key(pulsar_settings::editor::nebula::SUBMIT_KEY)));
        assert!(!is_secret(&key(
            pulsar_settings::editor::nebula::COORDINATORS
        )));
    }

    #[test]
    fn a_dropdown_over_integers_stores_integers() {
        assert_eq!(
            parse_like("8", &ConfigValue::Int(6)),
            Some(ConfigValue::Int(8))
        );
        assert_eq!(value_text(&ConfigValue::Int(6)), "6");
        assert_eq!(parse_like("x", &ConfigValue::Int(6)), None);
    }

    #[test]
    fn a_slider_writes_values_on_its_step() {
        assert_eq!(slider_value(0.35_f32, 0.25, 1.0, 0.05), 0.35);
        assert_eq!(slider_value(0.1, 0.25, 1.0, 0.05), 0.25);
        assert_eq!(slider_value(47.6, 8.0, 256.0, 1.0), 48.0);
        assert!(is_draggable(0.25, 1.0, 0.05));
        assert!(!is_draggable(10.0, 100_000.0, 10.0));
    }

    #[test]
    fn a_list_is_edited_as_comma_separated_text() {
        let list = parse_like("a, b,,c", &ConfigValue::Array(vec![])).unwrap();
        assert_eq!(value_text(&list), "a, b, c");
    }

    #[test]
    fn colors_round_trip_through_the_picker() {
        let color = Color {
            r: 10,
            g: 200,
            b: 30,
            a: 255,
        };
        assert_eq!(to_color(to_hsla(&color)), color);
    }
}

#[cfg(test)]
mod float_text_tests {
    #[test]
    fn a_single_precision_value_shows_as_written() {
        assert_eq!(super::float_text(f64::from(0.02_f32)), "0.02");
        assert_eq!(super::float_text(0.1), "0.1");
        assert_eq!(super::float_text(12.5), "12.5");
    }
}
