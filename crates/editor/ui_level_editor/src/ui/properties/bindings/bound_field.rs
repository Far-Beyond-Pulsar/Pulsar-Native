//! Bound field components that connect UI inputs to scene data with automatic sync
//!
//! This module provides GPUI components that wrap input fields and bind them to scene data
//! using the FieldBinding system. Each field has its own Entity<InputState> and automatically
//! syncs changes bidirectionally between UI and scene data.

use gpui::{prelude::*, *};
use pulsar_reflection::prims::style;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use ui::{
    h_flex,
    input::{InputEvent, InputState, NumberInput, NumberInputEvent, StepAction, TextInput},
    ActiveTheme, Sizable,
};

use super::field_bindings::snap_to_step;
use super::field_bindings::{
    BoolFieldBinding, FieldBinding, NumberFieldBinding, StringFieldBinding,
};
use engine_backend::scene::SharedScene;

/// A new typing run.
pub(crate) fn next_run() -> u64 {
    static RUNS: AtomicU64 = AtomicU64::new(1);
    RUNS.fetch_add(1, Ordering::Relaxed)
}

// ============================================================================
// Number Bound Field - For numeric fields
// ============================================================================

/// A UI component that binds a NumberInput to a numeric (f64) field in scene data
pub struct NumberBoundField {
    binding: Arc<NumberFieldBinding>,
    pub input: Entity<InputState>,
    pub label: String,
    object_id: String,
    scene_db: SharedScene,
    /// The user typed into the field since it last gained focus.
    user_edited: bool,
    /// The typing under way, from its first change until Enter or leaving
    /// the field. Its changes are one undo step.
    run: Option<u64>,
    _subscription: Subscription,
    _step_subscription: Subscription,
}

impl NumberBoundField {
    pub fn new(
        binding: NumberFieldBinding,
        label: impl Into<String>,
        object_id: String,
        scene_db: SharedScene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let binding = Arc::new(binding);
        let input = cx.new(|cx| InputState::new(window, cx));

        // Initialize input with current value from scene database
        if let Some(value) = binding.get(&object_id, &scene_db) {
            let text = binding.to_string(&value);
            input.update(cx, |state, cx| {
                state.set_value(&text, window, cx);
            });
        }

        // Subscribe to input events for bidirectional sync
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this, _state, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        // `InputState::set_value` emits `Change` too, so a
                        // value pushed in by `show`/`refresh` (a gizmo drag
                        // streaming transforms) arrives here as if typed.
                        // Writing that rounded, a-frame-stale text back
                        // fights the drag and makes the object jump. Only a
                        // focused field is being edited by the user.
                        if !this.input.read(cx).focus_handle(cx).is_focused(window) {
                            return;
                        }
                        this.user_edited = true;
                        // Parse and update on every keystroke, but don't reformat yet
                        let run = *this.run.get_or_insert_with(next_run);
                        this.input.update(cx, |state, _cx| {
                            let text = state.text().to_string();
                            if let Ok(value) = this.binding.from_string(&text) {
                                if this.binding.validate(&value).is_ok() {
                                    // `binding.set` -- whether this is
                                    // undo-tracked depends entirely on which
                                    // `FieldBinding` was constructed with:
                                    // every live caller
                                    // now uses a `*_with_db` binding whose
                                    // setter runs `execute_command` (see
                                    // `TransformSection`/
                                    // `ObjectHeaderSection`), so it IS
                                    // undo-tracked in practice today -- but
                                    // this type itself doesn't guarantee
                                    // that, since the plain `new()`
                                    // whole-object constructor's `set()`
                                    // still calls `db.update_object`
                                    // directly, which is NOT undo-tracked.
                                    let changed = this.binding.set_in_run(
                                        &this.object_id,
                                        value,
                                        Some(run),
                                        &this.scene_db,
                                    );
                                    // The panel draws what is held.
                                    if changed {
                                        window.refresh();
                                    }
                                }
                            }
                        });
                    }
                    // Enter commits a snapped field as leaving it does.
                    InputEvent::PressEnter { .. } => {
                        if this.binding.snap_step().is_some()
                            && std::mem::take(&mut this.user_edited)
                        {
                            this.commit(window, cx);
                        }
                        this.run = None;
                    }
                    InputEvent::Blur => {
                        // Focusing and leaving without typing must not
                        // write the displayed (rounded) text into the scene.
                        if std::mem::take(&mut this.user_edited) {
                            // On blur, parse, update, and reformat to canonical form
                            this.commit(window, cx);
                        }
                        this.run = None;
                    }
                    _ => {}
                }
            },
        );

        // Subscribe to step events (increment/decrement buttons)
        let step_subscription = cx.subscribe_in(
            &input,
            window,
            move |this, _state, event: &NumberInputEvent, window, cx| {
                match event {
                    NumberInputEvent::Step { action, fine } => {
                        // Each step is its own undo step.
                        this.run = None;
                        this.input.update(cx, |state, cx| {
                            let text = state.text().to_string();
                            if let Ok(mut value) = this.binding.from_string(&text) {
                                // A snapped field's buttons move by the snap
                                // step; a fine step stays free.
                                let snap = this.binding.snap_step().filter(|_| !*fine);
                                let step = snap.unwrap_or(if *fine { 0.1 } else { 1.0 });
                                match action {
                                    StepAction::Increment => value += step,
                                    StepAction::Decrement => value -= step,
                                }
                                value = snap_to_step(value, snap);

                                if this.binding.validate(&value).is_ok() {
                                    // Update scene database
                                    let changed = this.binding.set_in_run(
                                        &this.object_id,
                                        value,
                                        None,
                                        &this.scene_db,
                                    );
                                    if changed {
                                        window.refresh();
                                    }
                                    // Update display
                                    let formatted = this.binding.to_string(&value);
                                    state.set_value(&formatted, window, cx);
                                }
                            }
                        });
                    }
                }
            },
        );

        Self {
            binding,
            input,
            label: label.into(),
            object_id,
            scene_db,
            user_edited: false,
            run: None,
            _subscription: subscription,
            _step_subscription: step_subscription,
        }
    }

    /// Write the typed text, rounded to the snap step if the field has one,
    /// and show it in canonical form.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |state, cx| {
            let text = state.text().to_string();
            if let Ok(value) = self.binding.from_string(&text) {
                let value = snap_to_step(value, self.binding.snap_step());
                if self.binding.validate(&value).is_ok() {
                    let changed =
                        self.binding
                            .set_in_run(&self.object_id, value, self.run, &self.scene_db);
                    if changed {
                        window.refresh();
                    }
                    let formatted = self.binding.to_string(&value);
                    state.set_value(&formatted, window, cx);
                }
            }
        });
    }

    /// Show `value` even in a focused field, and drop what was typed: the
    /// hold the text stood for has ended.
    pub fn reset(&mut self, value: f64, window: &mut Window, cx: &mut App) {
        self.user_edited = false;
        self.run = None;
        let text = self.binding.to_string(&value);
        // Typed back to the object's own value: nothing to put back, and the
        // typing goes on.
        let typed = self.input.read(cx).text().to_string();
        if self.binding.from_string(&typed).ok() == self.binding.from_string(&text).ok() {
            return;
        }
        if self.input.read(cx).focus_handle(cx).is_focused(window) {
            window.blur();
        }
        self.input.update(cx, |state, cx| {
            state.set_value(&text, window, cx);
        });
    }

    /// Show `value`, delivered by the object's subscription, without
    /// reading the scene. A field being typed into keeps the user's text:
    /// the delivered value is the echo of their own edit.
    pub fn show(&self, value: f64, window: &mut Window, cx: &mut App) {
        if self.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let text = self.binding.to_string(&value);
        self.input.update(cx, |state, cx| {
            state.set_value(&text, window, cx);
        });
    }
}

impl Render for NumberBoundField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .w(px(60.0))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.label.clone()),
            )
            .child(NumberInput::new(&self.input).xsmall())
    }
}

// ============================================================================
// String Bound Field - For text fields
// ============================================================================

/// A UI component that binds a TextInput to a String field in scene data
pub struct StringBoundField {
    binding: Arc<StringFieldBinding>,
    pub input: Entity<InputState>,
    pub label: String,
    object_id: String,
    scene_db: SharedScene,
    _subscription: Subscription,
}

impl StringBoundField {
    pub fn new(
        binding: StringFieldBinding,
        label: impl Into<String>,
        object_id: String,
        scene_db: SharedScene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let binding = Arc::new(binding);
        let input = cx.new(|cx| InputState::new(window, cx));

        // Initialize input with current value
        if let Some(value) = binding.get(&object_id, &scene_db) {
            let text = binding.to_string(&value);
            input.update(cx, |state, cx| {
                state.set_value(&text, window, cx);
            });
        }

        // Subscribe to input events

        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this, _state, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        // Update on keystroke without reformatting
                        this.input.update(cx, |state, _cx| {
                            let text = state.text().to_string();
                            if let Ok(value) = this.binding.from_string(&text) {
                                if this.binding.validate(&value).is_ok() {
                                    this.binding.set(&this.object_id, value, &this.scene_db);
                                }
                            }
                        });
                    }
                    InputEvent::Blur => {
                        let text = this.input.read(cx).text().to_string();
                        if let Ok(value) = this.binding.from_string(&text) {
                            if this.binding.validate(&value).is_ok() {
                                this.binding.set(&this.object_id, value, &this.scene_db);
                                // The scene may keep another text than was typed.
                                this.show(window, cx);
                            }
                        }
                    }
                    _ => {}
                }
            },
        );

        Self {
            binding,
            input,
            label: label.into(),
            object_id,
            scene_db,
            _subscription: subscription,
        }
    }

    /// Show the value that the scene has now, whoever has the focus: something
    /// beside the field set it.
    pub fn show(&self, window: &mut Window, cx: &mut App) {
        if let Some(value) = self.binding.get(&self.object_id, &self.scene_db) {
            let text = self.binding.to_string(&value);
            self.input
                .update(cx, |state, cx| state.set_value_silent(&text, window, cx));
        }
    }

    /// Update the field when scene data changes externally
    pub fn refresh(&self, window: &mut Window, cx: &mut App) {
        if self.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        if let Some(value) = self.binding.get(&self.object_id, &self.scene_db) {
            let text = self.binding.to_string(&value);
            self.input.update(cx, |state, cx| {
                state.set_value(&text, window, cx);
            });
        }
    }
}

impl Render for StringBoundField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        style::property_row(
            &self.label,
            style::control_box(TextInput::new(&self.input).xsmall().w_full()),
            cx,
        )
    }
}

// ============================================================================
// Bool Bound Field - For boolean fields
// ============================================================================

/// A UI component that binds a Checkbox to a boolean field in scene data
pub struct BoolBoundField {
    binding: Arc<BoolFieldBinding>,
    label: String,
    object_id: String,
    scene_db: SharedScene,
    checked: bool,
}

impl BoolBoundField {
    pub fn new(
        binding: BoolFieldBinding,
        label: impl Into<String>,
        object_id: String,
        scene_db: SharedScene,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Self {
        let binding = Arc::new(binding);

        // Get initial value
        let checked = binding.get(&object_id, &scene_db).unwrap_or(false);

        Self {
            binding,
            label: label.into(),
            object_id,
            scene_db,
            checked,
        }
    }

    /// Update the field when scene data changes externally
    pub fn refresh(&self, _window: &mut Window, _cx: &mut App) {
        // Re-render will happen automatically on next render
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.checked = !self.checked;
        self.binding
            .set(&self.object_id, self.checked, &self.scene_db);
        cx.notify();
    }
}

impl Render for BoolBoundField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Refresh checked state from scene database
        if let Some(value) = self.binding.get(&self.object_id, &self.scene_db) {
            self.checked = value;
        }

        let toggle = div()
            .id("checkbox")
            .cursor_pointer()
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.toggle(cx);
            }))
            .child(style::bool_value(self.checked, cx));
        style::property_row(&self.label, toggle, cx)
    }
}
