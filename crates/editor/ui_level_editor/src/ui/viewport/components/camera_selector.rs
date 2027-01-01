//! Camera mode selector component.
//!
//! This component provides a floating toolbar for selecting camera modes
//! and adjusting camera speed.

use std::sync::Arc;

use gpui::*;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, ActiveTheme, Disableable, IconName, Selectable, Sizable,
};

use super::floating_toolbar::{create_drag_handle, toolbar_with_drag_handle, HandleSide};
use crate::extend::viewport::CameraToolbarInteger;
use crate::state::{CameraMode, LevelEditorState};
use crate::ui::toolbar::view_mode_dropdown::{ViewModeDropdown, ViewModePickerState};

/// Camera mode button configuration.
struct CameraModeButton {
    id: &'static str,
    icon: IconName,
    mode: CameraMode,
}

const CAMERA_MODES: &[CameraModeButton] = &[
    CameraModeButton {
        id: "camera_perspective",
        icon: IconName::Cube,
        mode: CameraMode::Perspective,
    },
    CameraModeButton {
        id: "camera_orthographic",
        icon: IconName::Square,
        mode: CameraMode::Orthographic,
    },
    CameraModeButton {
        id: "camera_top",
        icon: IconName::ArrowUp,
        mode: CameraMode::Top,
    },
    CameraModeButton {
        id: "camera_front",
        icon: IconName::ArrowRight,
        mode: CameraMode::Front,
    },
    CameraModeButton {
        id: "camera_side",
        icon: IconName::ArrowLeft,
        mode: CameraMode::Side,
    },
];

/// Render camera mode buttons. The modes a level's kind does not offer (a 2D
/// world: the 3D views) are absent, not disabled.
///
/// `state` is what `state_arc` holds, already read by the caller: see
/// [`crate::ui::viewport::ViewportPanel::render`] on why it is not read again.
fn camera_mode_buttons(
    state: &LevelEditorState,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    current_mode: CameraMode,
) -> impl IntoElement {
    let offered = crate::extend::offered_camera_modes(state.scene.current_scene.as_deref());
    let buttons = CAMERA_MODES
        .iter()
        .filter(|mode_btn| offered.contains(&mode_btn.mode))
        .map(|mode_btn| {
            let state_clone = state_arc.clone();
            let target_mode = mode_btn.mode;
            let icon = mode_btn.icon.clone();
            let id = mode_btn.id;

            // Translate tooltip dynamically
            let tooltip = match mode_btn.mode {
                CameraMode::Perspective => t!("LevelEditor.Camera.PerspectiveView"),
                CameraMode::Orthographic => t!("LevelEditor.Camera.OrthographicView"),
                CameraMode::Top => t!("LevelEditor.Camera.TopView"),
                CameraMode::Front => t!("LevelEditor.Camera.FrontView"),
                CameraMode::Side => t!("LevelEditor.Camera.SideView"),
            };

            Button::new(id)
                .icon(icon)
                .small()
                .tooltip(tooltip)
                .selected(matches!(current_mode, m if m == target_mode))
                .on_click(move |_, _, _| {
                    state_clone.write().editor.set_camera_mode(target_mode);
                })
        });
    h_flex().gap_1().children(buttons)
}

/// Render camera speed controls.
fn camera_speed_controls<S, V>(input_state: Arc<S>, cx: &Context<V>) -> impl IntoElement
where
    S: 'static + CameraSpeedControl,
    V: 'static + Render,
{
    let current_speed = input_state.get_move_speed();

    h_flex()
        .gap_1()
        .items_center()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t!("LevelEditor.Camera.Speed").to_string()),
        )
        .child({
            let input_clone = input_state.clone();
            Button::new("speed_down")
                .icon(IconName::Minus)
                .small()
                .tooltip(t!("LevelEditor.Camera.DecreaseSpeed"))
                .on_click(move |_, _, _| {
                    input_clone.adjust_move_speed(-2.0);
                })
        })
        .child(
            div()
                .text_xs()
                .min_w(px(40.0))
                .text_center()
                .font_weight(FontWeight::MEDIUM)
                .text_color(cx.theme().foreground)
                .child(format!("{:.1}", current_speed)),
        )
        .child({
            let input_clone = input_state.clone();
            Button::new("speed_up")
                .icon(IconName::Plus)
                .small()
                .tooltip(t!("LevelEditor.Camera.IncreaseSpeed"))
                .on_click(move |_, _, _| {
                    input_clone.adjust_move_speed(2.0);
                })
        })
}

/// Trait for camera speed control.
pub trait CameraSpeedControl {
    fn adjust_move_speed(&self, delta: f32);
    fn get_move_speed(&self) -> f32;
}

fn camera_toolbar_integer(
    control: &'static CameraToolbarInteger,
    cx: &App,
) -> Option<impl IntoElement> {
    use engine_backend::subsystems::render::helio_renderer::project_settings;
    use engine_state::settings::renderer_settings;
    use engine_state::settings::{global_config, NS_PROJECT};
    use helio::helio_settings::Kind;

    let setting = control.group.setting(control.key)?;
    let Kind::Integer { min, max } = setting.kind else {
        return None;
    };
    global_config().owner_handle(NS_PROJECT, control.group.key)?;
    let value = project_settings::resolved(control.group).number(control.key) as i64;
    let button = |direction, icon, step, disabled| {
        Button::new(SharedString::from(format!(
            "{}.{}.{}",
            control.group.key, control.key, direction
        )))
        .icon(icon)
        .small()
        .disabled(disabled)
        .tooltip(format!("{direction} {}", setting.label))
        .on_click(move |_, _, cx| {
            let value = project_settings::resolved(control.group).number(control.key) as i64;
            let next = value.saturating_add(step).clamp(min, max);
            if next != value {
                match renderer_settings::set(global_config(), control.group.key, control.key, (next as f64).into()) {
                    Ok(()) => cx.refresh_windows(),
                    Err(error) => tracing::warn!(setting = control.key, %error, "Could not update camera toolbar setting"),
                }
            }
        })
    };

    Some(
        h_flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(control.label),
            )
            .child(button(
                t!("LevelEditor.Camera.Decrease"),
                IconName::Minus,
                -1,
                value <= min,
            ))
            .child(
                div()
                    .text_xs()
                    .min_w(px(20.0))
                    .text_center()
                    .child(value.to_string()),
            )
            .child(button(
                t!("LevelEditor.Camera.Increase"),
                IconName::Plus,
                1,
                value >= max,
            )),
    )
}

/// Render the complete camera mode selector overlay.
pub fn render_camera_selector<V, S>(
    state: &LevelEditorState,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    camera_mode: CameraMode,
    input_state: Arc<S>,
    view_mode_picker: &Entity<ViewModePickerState>,
    view_mode_label: SharedString,
    panel: ui::panel_canvas::PanelRef,
    cx: &mut Context<V>,
) -> impl IntoElement
where
    V: EventEmitter<ui::dock::PanelEvent> + Render + 'static,
    S: CameraSpeedControl + 'static,
{
    if state.overlays.state.camera_mode_selector_collapsed {
        return Button::new("expand_camera_mode")
            .icon(IconName::Cube)
            .tooltip(t!("LevelEditor.Camera.CameraMode"))
            .on_click(move |_, _, _| {
                state_arc
                    .write()
                    .overlays
                    .set_camera_mode_selector_collapsed(false);
            })
            .into_any_element();
    }

    let drag_handle = create_drag_handle(panel, HandleSide::Right, cx);

    let collapse_state = state_arc.clone();
    // Left-to-right child order keeps view mode at the left end and the
    // collapse control next to the right-hand grip.
    let toolbar_content = h_flex()
        .gap_2()
        .items_center()
        .child(ViewModeDropdown::render(view_mode_picker, view_mode_label))
        .child(div().h(px(20.0)).w_px().bg(cx.theme().border))
        .child(camera_speed_controls(input_state, cx))
        .child(div().h(px(20.0)).w_px().bg(cx.theme().border))
        .child(camera_mode_buttons(state, state_arc.clone(), camera_mode))
        .child(
            Button::new("follow_space_transitions")
                .label(t!("LevelEditor.Camera.FollowSpaceTransitions"))
                .tooltip(t!("LevelEditor.Camera.FollowSpaceTransitionsTooltip"))
                .small()
                .selected(state.overlays.state.follow_space_transitions)
                .on_click(move |_, _, cx| {
                    let mut state = state_arc.write();
                    state.overlays.state.follow_space_transitions =
                        !state.overlays.state.follow_space_transitions;
                    drop(state);
                    cx.refresh_windows();
                }),
        )
        .children(
            pulsar_plugins::registered::<CameraToolbarInteger>()
                .filter_map(|control| camera_toolbar_integer(control, cx)),
        )
        .child(
            Button::new("collapse_camera_mode")
                .icon(IconName::Close)
                .tooltip(t!("LevelEditor.Viewport.HideCameraOptions"))
                .small()
                .ghost()
                .on_click(move |_, _, _| {
                    collapse_state
                        .write()
                        .overlays
                        .set_camera_mode_selector_collapsed(true);
                }),
        );

    h_flex()
        .gap_0()
        .child(toolbar_with_drag_handle(
            drag_handle,
            toolbar_content,
            HandleSide::Right,
            cx,
        ))
        .into_any_element()
}
