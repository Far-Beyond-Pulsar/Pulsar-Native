//! Small controls the editor's panels share.

use crate::panel::SpriteEditor;
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex, v_flex, ActiveTheme as _, IconName, Sizable as _,
};

pub type Cx<'a> = Context<'a, SpriteEditor>;

/// Straight-alpha bytes as a UI color.
pub fn color(c: [u8; 4]) -> Hsla {
    Rgba {
        r: c[0] as f32 / 255.0,
        g: c[1] as f32 / 255.0,
        b: c[2] as f32 / 255.0,
        a: c[3] as f32 / 255.0,
    }
    .into()
}

/// A UI color as straight-alpha bytes.
pub fn bytes(c: Hsla) -> [u8; 4] {
    let r: Rgba = c.into();
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [q(r.r), q(r.g), q(r.b), q(r.a)]
}

/// A labelled push button; `active` marks it as the chosen option.
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &mut Cx,
    f: impl Fn(&mut SpriteEditor, &mut Window, &mut Cx) + 'static,
) -> Button {
    let b = Button::new(id).label(label).compact().small();
    let b = if active { b.primary() } else { b.ghost() };
    b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| f(this, window, cx)))
}

/// An icon button with a tooltip.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tip: &str,
    active: bool,
    cx: &mut Cx,
    f: impl Fn(&mut SpriteEditor, &mut Window, &mut Cx) + 'static,
) -> Button {
    let b = Button::new(id).icon(icon).tooltip(tip.to_owned()).small();
    let b = if active { b.primary() } else { b.ghost() };
    b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| f(this, window, cx)))
}

/// A checkbox that sets a document option.
pub fn toggle(
    id: impl Into<ElementId>,
    label: &str,
    checked: bool,
    cx: &mut Cx,
    f: impl Fn(&mut SpriteEditor, bool, &mut Window, &mut Cx) + 'static,
) -> Checkbox {
    Checkbox::new(id)
        .label(label.to_owned())
        .checked(checked)
        .on_click(cx.listener(move |this, v: &bool, window, cx| f(this, *v, window, cx)))
}

/// `label  [-] value [+]`.
pub fn stepper(
    id: &str,
    label: &str,
    value: impl Into<SharedString>,
    cx: &mut Cx,
    dec: impl Fn(&mut SpriteEditor, &mut Window, &mut Cx) + 'static,
    inc: impl Fn(&mut SpriteEditor, &mut Window, &mut Cx) + 'static,
) -> Div {
    let theme = cx.theme().clone();
    h_flex()
        .gap_1()
        .items_center()
        .child(
            div()
                .w(px(78.0))
                .text_xs()
                .text_color(theme.foreground.opacity(0.7))
                .child(label.to_owned()),
        )
        .child(chip(format!("{id}-dec"), "-", false, cx, dec))
        .child(
            div()
                .min_w(px(36.0))
                .text_center()
                .text_sm()
                .text_color(theme.foreground)
                .child(value.into()),
        )
        .child(chip(format!("{id}-inc"), "+", false, cx, inc))
}

/// A section heading.
pub fn heading(text: &str, cx: &mut Cx) -> Div {
    let theme = cx.theme().clone();
    div()
        .w_full()
        .pt_2()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.foreground.opacity(0.6))
        .child(text.to_uppercase())
}

/// A vertical stack with the panel's spacing.
pub fn column() -> Div {
    v_flex().w_full().gap_1().px_2().py_1()
}

