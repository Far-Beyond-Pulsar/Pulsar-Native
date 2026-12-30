//! The editors of pins that take a string from a list: the input mode, the
//! window mode, the graphics setting and the view blend's curve of the script
//! nodes. Each is a dropdown.

use gpui::{prelude::*, *};
use pulsar_reflection::{
    BoundPropertyEditor, PropertyEditorArgs, PropertyEditorFactory, PropertyWriteBack,
};
use pulsar_world_registry::graphics_pins::{GraphicsSettingName, WindowModeName};
use pulsar_world_registry::input_mode::InputModeName;
use pulsar_world_registry::view_blend::BlendCurveName;
use ui::{button::Button, menu::PopupMenuItem, Sizable};

/// A reflected string type with a list of values to pick from.
trait ChoicePin: std::ops::Deref<Target = str> + From<String> + Clone + Default + 'static {
    fn choices() -> Vec<String>;
}

impl ChoicePin for InputModeName {
    fn choices() -> Vec<String> {
        Self::CHOICES.map(str::to_owned).to_vec()
    }
}

impl ChoicePin for WindowModeName {
    fn choices() -> Vec<String> {
        Self::CHOICES.map(str::to_owned).to_vec()
    }
}

impl ChoicePin for BlendCurveName {
    fn choices() -> Vec<String> {
        Self::CHOICES.map(str::to_owned).to_vec()
    }
}

impl ChoicePin for GraphicsSettingName {
    fn choices() -> Vec<String> {
        pulsar_settings::project::rendering::player_setting_names()
    }
}

struct ChoiceEditor {
    label: String,
    id: SharedString,
    value: String,
    write_back: PropertyWriteBack,
    boxed: fn(String) -> Box<dyn std::any::Any + Send>,
    choices: fn() -> Vec<String>,
}

impl Render for ChoiceEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let selected = self.value.clone();
        let choices = self.choices;
        let control = Button::new(self.id.clone())
            .label(selected.clone())
            .dropdown_caret(true)
            .outline()
            .xsmall()
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                choices().into_iter().fold(menu, |menu, choice| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::new(choice.clone())
                            .checked(choice.eq_ignore_ascii_case(&selected))
                            .on_click(move |_, window, cx| {
                                let choice = choice.clone();
                                view.update(cx, |this, cx| {
                                    this.value = choice.clone();
                                    (this.write_back)((this.boxed)(choice), window, cx);
                                    cx.notify();
                                });
                            }),
                    )
                })
            });
        pulsar_reflection::prims::style::property_row(&self.label, control, cx)
    }
}

fn choice_editor<T: ChoicePin + Send>(
    args: &PropertyEditorArgs<'_>,
    _window: &mut Window,
    cx: &mut App,
) -> BoundPropertyEditor {
    let value = args
        .current_value
        .downcast_ref::<T>()
        .cloned()
        .unwrap_or_default();
    let editor = ChoiceEditor {
        label: args.display_name.to_owned(),
        id: format!("choice-pin-{}-{}", args.id_prefix, args.prop_name).into(),
        value: value.to_string(),
        write_back: args.write_back.clone(),
        boxed: |text| Box::new(T::from(text)),
        choices: T::choices,
    };
    let entity = cx.new(|_| editor);
    BoundPropertyEditor::new(
        entity,
        |editor: &mut ChoiceEditor, value: &T, _window, cx| {
            if editor.value != **value {
                editor.value = value.to_string();
                cx.notify();
            }
        },
    )
}

macro_rules! choice_pin_editor {
    ($type:ty) => {
        pulsar_reflection::inventory::submit! {
            pulsar_reflection::UiPropertyEditorHint {
                type_id: std::any::TypeId::of::<$type>(),
                fn_ptr: pulsar_reflection::erase_property_editor_fn_ptr(
                    choice_editor::<$type> as PropertyEditorFactory
                ),
            }
        }
    };
}

choice_pin_editor!(InputModeName);
choice_pin_editor!(WindowModeName);
choice_pin_editor!(GraphicsSettingName);
choice_pin_editor!(BlendCurveName);
