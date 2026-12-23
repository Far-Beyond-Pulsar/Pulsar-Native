//! Number fields that edit a [`Document`], one row each in an inspector.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Styled as _, Subscription, Window, div, px,
};
use rust_i18n::t;
use ui::input::{InputEvent, InputState, NumberInput, NumberInputEvent, StepAction};
use ui::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};

use super::document::{Asset, Document};

type Get<A> = Rc<dyn Fn(&A) -> Option<f64>>;
type Set<A> = Rc<dyn Fn(&mut A, f64)>;

/// A number of the file and how it is edited. `min`, `max` and `step` are in
/// the file's unit; `scale` makes it the unit shown.
pub struct NumberSpec<A> {
    /// Where it is in the file, as findings name it.
    pub field: String,
    /// A locale key.
    pub label: &'static str,
    pub unit: &'static str,
    pub step: f64,
    pub min: f64,
    pub max: f64,
    pub scale: f64,
    pub decimals: usize,
    /// `None`: the file has no such value now.
    pub get: Get<A>,
    pub set: Set<A>,
}

impl<A> Clone for NumberSpec<A> {
    fn clone(&self) -> Self {
        Self {
            field: self.field.clone(),
            get: self.get.clone(),
            set: self.set.clone(),
            ..*self
        }
    }
}

impl<A> NumberSpec<A> {
    pub fn new(
        field: impl Into<String>,
        label: &'static str,
        [min, max, step]: [f64; 3],
        get: impl Fn(&A) -> Option<f64> + 'static,
        set: impl Fn(&mut A, f64) + 'static,
    ) -> Self {
        Self {
            field: field.into(),
            label,
            unit: "",
            step,
            min,
            max,
            scale: 1.0,
            decimals: 2,
            get: Rc::new(get),
            set: Rc::new(set),
        }
    }

    /// Shown in `unit`, multiplied by `scale`, with this many decimals.
    pub fn shown(mut self, unit: &'static str, scale: f64, decimals: usize) -> Self {
        (self.unit, self.scale, self.decimals) = (unit, scale, decimals);
        self
    }

    fn text(&self, value: f64) -> String {
        format!("{:.*}", self.decimals, value * self.scale)
    }
}

pub struct NumberField<A> {
    spec: NumberSpec<A>,
    input: Entity<InputState>,
    _changes: [Subscription; 2],
}

impl<A: Asset> NumberField<A> {
    pub fn new<V: 'static>(
        doc: &Entity<Document<A>>,
        spec: NumberSpec<A>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let value = (spec.get)(doc.read(cx).value()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(spec.text(value)));
        let put = {
            let (doc, spec) = (doc.clone(), spec.clone());
            move |value: f64, cx: &mut Context<V>| {
                // Typed in another unit, 205 mm is 0.205 m and no more digits.
                let value = (value.clamp(spec.min, spec.max) * 1.0e6).round() / 1.0e6;
                doc.update(cx, |doc, cx| {
                    let now = (spec.get)(doc.value());
                    if now.is_some_and(|now| spec.text(now) != spec.text(value)) {
                        let set = spec.set.clone();
                        doc.edit(spec.label, spec.field.clone(), cx, |file| set(file, value));
                    }
                });
            }
        };
        let (typed, scale) = (put.clone(), spec.scale);
        let on_text = cx.subscribe(
            &input,
            move |_, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value();
                    let number = text.trim().parse::<f64>().ok();
                    if let Some(number) = number.filter(|n| n.is_finite()) {
                        typed(number / scale, cx);
                    }
                }
                // The row shows the file's value again once it is left.
                InputEvent::Blur => cx.notify(),
                _ => {}
            },
        );
        let (read, get, step) = (doc.clone(), spec.get.clone(), spec.step);
        let on_step = cx.subscribe_in(
            &input,
            window,
            move |_, input, event: &NumberInputEvent, window, cx| {
                let NumberInputEvent::Step { action, fine } = event;
                let by = if *fine { step * 0.1 } else { step };
                let by = match action {
                    StepAction::Increment => by,
                    StepAction::Decrement => -by,
                };
                let Some(now) = get(read.read(cx).value()) else {
                    return;
                };
                put(now + by, cx);
                // The input has the focus, so drawing leaves its text alone.
                let shown = get(read.read(cx).value()).unwrap_or(now);
                let text = format!("{}", (shown * scale * 1.0e4).round() / 1.0e4);
                input.update(cx, |input, cx| input.set_value_silent(text, window, cx));
            },
        );
        Self {
            spec,
            input,
            _changes: [on_text, on_step],
        }
    }

    pub fn field(&self) -> &str {
        &self.spec.field
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.input.focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Shows the file's value, unless the author is typing here.
    fn follow(&self, value: f64, window: &mut Window, cx: &mut App) {
        if self.input.focus_handle(cx).contains_focused(window, cx) {
            return;
        }
        let text = self.spec.text(value);
        if self.input.read(cx).value().as_ref() != text {
            self.input
                .update(cx, |input, cx| input.set_value_silent(text, window, cx));
        }
    }

    /// The input alone, this many pixels wide.
    pub fn input(
        &self,
        doc: &Entity<Document<A>>,
        width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let read = doc.read(cx);
        let (open, value) = (read.is_open(), (self.spec.get)(read.value()));
        if let Some(value) = value {
            self.follow(value, window, cx);
        }
        let selector = format!("field-{}", self.spec.field);
        let muted = cx.theme().muted_foreground;
        let unit = (!self.spec.unit.is_empty())
            .then(|| div().text_xs().text_color(muted).child(self.spec.unit));
        div()
            .debug_selector(move || selector)
            .w(px(width))
            .flex_none()
            .child(
                NumberInput::new(&self.input)
                    .small()
                    .disabled(!open)
                    .when_some(unit, NumberInput::suffix),
            )
            .into_any_element()
    }

    /// The label and the input; `marked`: the bench pointed at it.
    pub fn row(
        &self,
        doc: &Entity<Document<A>>,
        marked: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let input = self.input(doc, 118.0, window, cx);
        row(t!(self.spec.label).to_string(), marked, input, cx)
    }
}

/// A labelled row of an inspector.
pub fn row(
    label: impl Into<SharedString>,
    marked: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let mark = cx.theme().info.opacity(0.18);
    h_flex()
        .w_full()
        .gap_2()
        .rounded(cx.theme().radius)
        .when(marked, |row| row.bg(mark))
        .child(div().flex_1().min_w_0().text_sm().child(label.into()))
        .child(control)
        .into_any_element()
}
