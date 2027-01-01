use gpui::{prelude::FluentBuilder as _, *};
use rust_i18n::t;
use std::sync::Arc;
use ui::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{InputState, TextInput},
    popover::Popover,
    v_flex, ActiveTheme as _, IconName, Sizable as _,
};

use crate::LevelEditorState;

#[derive(Clone, Copy)]
pub enum SnapKind {
    Location,
    Rotation,
    Scale,
}

impl SnapKind {
    fn title(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Location => t!("LevelEditor.Snap.Location"),
            Self::Rotation => t!("LevelEditor.Properties.Rotation"),
            Self::Scale => t!("LevelEditor.Properties.Scale"),
        }
    }
    fn current(self, state: &LevelEditorState) -> f32 {
        match self {
            Self::Location => state.editor.location_snap,
            Self::Rotation => state.editor.rotation_snap,
            Self::Scale => state.editor.scale_snap,
        }
    }
    fn values(self) -> &'static [f32] {
        match self {
            Self::Location => &[0.0, 0.1, 0.5, 1.0, 5.0, 10.0],
            Self::Rotation => &[0.0, 1.0, 5.0, 10.0, 15.0, 30.0, 45.0, 90.0],
            Self::Scale => &[0.0, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0],
        }
    }
    fn glyph(self) -> &'static str {
        match self {
            Self::Location => "↔",
            Self::Rotation => "⟳",
            Self::Scale => "↗",
        }
    }
    fn set(self, state: &mut LevelEditorState, value: f32) {
        match self {
            Self::Location => state.editor.location_snap = value,
            Self::Rotation => state.editor.rotation_snap = value,
            Self::Scale => state.editor.scale_snap = value,
        }
    }
}

pub struct SnapPanel {
    focus: FocusHandle,
    kind: SnapKind,
    input: Entity<InputState>,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    mailbox: Option<engine_backend::subsystems::render::HelioEditorMailbox>,
}

impl SnapPanel {
    pub fn new(
        cx: &mut Context<Self>,
        kind: SnapKind,
        input: Entity<InputState>,
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        mailbox: Option<engine_backend::subsystems::render::HelioEditorMailbox>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            kind,
            input,
            state,
            mailbox,
        }
    }

    fn set_snap_typed(&self, on: bool) {
        self.state.write().editor.snap_typed_values = on;
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "viewport",
            "snap_typed_values",
            engine_state::ConfigValue::Bool(on),
        ) {
            tracing::warn!(%error, "Could not persist viewport snap setting");
        }
    }

    fn choose(&self, value: f32) {
        let (location, rotation, scale) = {
            let mut state = self.state.write();
            self.kind.set(&mut state, value);
            state.editor.gizmo_snaps()
        };
        let key = match self.kind {
            SnapKind::Location => "location_snap",
            SnapKind::Rotation => "rotation_snap",
            SnapKind::Scale => "scale_snap",
        };
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "viewport",
            key,
            engine_state::ConfigValue::Float(value as f64),
        ) {
            tracing::warn!(%error, "Could not persist viewport snap setting");
        }
        if let Some(mailbox) = &self.mailbox {
            mailbox.set_gizmo_snap_settings(location, rotation, scale);
        }
    }
}

impl EventEmitter<DismissEvent> for SnapPanel {}
impl Focusable for SnapPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SnapPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.kind.title();
        let current = self.kind.current(&self.state.read());
        let snap_typed = self.state.read().editor.snap_typed_values;
        let surface_snap = self.state.read().editor.surface_snap;
        let surfaces = matches!(self.kind, SnapKind::Location).then(|| {
            let panel = cx.entity();
            Checkbox::new("snap-to-surfaces")
                .label(t!("LevelEditor.Snap.Surfaces").to_string())
                .checked(surface_snap)
                .on_click(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        this.state.write().editor.set_surface_snap(!surface_snap);
                        cx.notify();
                    })
                })
        });
        let typed = matches!(self.kind, SnapKind::Location).then(|| {
            let panel = cx.entity();
            Checkbox::new("snap-typed-positions")
                .label(t!("LevelEditor.Snap.TypedPositions").to_string())
                .checked(snap_typed)
                .on_click(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        this.set_snap_typed(!snap_typed);
                        cx.notify();
                    })
                })
        });
        let values = self.kind.values();
        let theme = cx.theme();
        let mut choices = v_flex().gap_0p5();
        for value in values {
            let selected = (*value - current).abs() < 0.0001;
            let value = *value;
            let panel = cx.entity();
            choices = choices.child(
                h_flex()
                    .id(format!("snap-choice-{title}-{value}"))
                    .w_full()
                    .h_7()
                    .items_center()
                    .justify_start()
                    .gap_2()
                    .px_2()
                    .rounded_sm()
                    .text_sm()
                    .text_left()
                    .when(selected, |row| row.bg(theme.input))
                    .child(div().flex_1().text_left().child(compact(value)))
                    .when(selected, |row| row.child(div().child("✓")))
                    .on_click(move |_, _, cx| panel.update(cx, |this, _| this.choose(value))),
            );
        }
        v_flex()
            .w(px(160.0))
            .gap_2()
            .p_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{title} Snap")),
            )
            .child(choices)
            .child(div().flex_1())
            .child(div().h_px().w_full().bg(theme.border))
            .child(TextInput::new(&self.input).w_full())
            .children(typed)
            .children(surfaces)
    }
}

pub struct TransformSnapControls;

impl TransformSnapControls {
    pub fn render(panels: &[Entity<SnapPanel>; 3], state: &LevelEditorState) -> impl IntoElement {
        h_flex()
            .gap_1()
            .items_center()
            .child(trigger(
                "snap-location",
                SnapKind::Location,
                panels[0].clone(),
                state.editor.location_snap,
            ))
            .child(trigger(
                "snap-rotation",
                SnapKind::Rotation,
                panels[1].clone(),
                state.editor.rotation_snap,
            ))
            .child(trigger(
                "snap-scale",
                SnapKind::Scale,
                panels[2].clone(),
                state.editor.scale_snap,
            ))
    }
}

fn trigger(
    id: &'static str,
    kind: SnapKind,
    panel: Entity<SnapPanel>,
    current: f32,
) -> impl IntoElement {
    Popover::<SnapPanel>::new(id)
        .anchor(Corner::TopLeft)
        .trigger(
            Button::new(id)
                .label(format!("{} {}", kind.glyph(), compact(current)))
                .icon(IconName::ChevronDown)
                .small()
                .ghost()
                .tooltip(t!("LevelEditor.Snap.Tooltip", kind = kind.title())),
        )
        .content(move |_, _| panel.clone())
}

fn compact(value: f32) -> String {
    if value == 0.0 {
        t!("LevelEditor.WorldSettings.Off").to_string()
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}
