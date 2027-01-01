//! Viewport options toolbar component.
//!
//! Draggable transform and snap controls with an overlay menu.

use engine_backend::subsystems::render::helio_renderer::{GizmoPivot, GizmoSpace, ViewResolution};
use rust_i18n::t;
use std::sync::Arc;

use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    popup_menu::PopupMenuExt,
    ActiveTheme, IconName, Selectable, Sizable,
};

use super::floating_toolbar::{create_drag_handle, toolbar_with_drag_handle, HandleSide};
use crate::state::{LevelEditorState, TransformTool};
use crate::ui::toolbar::snap_controls::{SnapPanel, TransformSnapControls};

/// Keep diagnostics available without expanding the floating bar into a strip.
fn overlay_menu(
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    shared: Arc<parking_lot::RwLock<LevelEditorState>>,
) -> impl IntoElement {
    Button::new("viewport_overlays")
        .label(t!("LevelEditor.Viewport.Overlays"))
        .dropdown_caret(true)
        .small()
        .ghost()
        .popup_menu(move |menu, _, _| {
            let state = state_arc.read();
            let options: [(
                std::borrow::Cow<'static, str>,
                bool,
                fn(&mut crate::state::OverlayDomain, bool),
            ); 6] = [
                (
                    t!("LevelEditor.Performance.Title"),
                    state.overlays.state.show_performance_overlay,
                    crate::state::OverlayDomain::set_show_performance_overlay,
                ),
                (
                    t!("LevelEditor.Viewport.GpuPipeline"),
                    state.overlays.state.show_gpu_pipeline_overlay,
                    crate::state::OverlayDomain::set_show_gpu_pipeline_overlay,
                ),
                (
                    t!("LevelEditor.Viewport.RenderStats"),
                    state.overlays.state.show_render_stats_overlay,
                    crate::state::OverlayDomain::set_show_render_stats_overlay,
                ),
                (
                    t!("LevelEditor.Viewport.Stats"),
                    state.overlays.state.show_nerds_overlay,
                    crate::state::OverlayDomain::set_show_nerds_overlay,
                ),
                (
                    t!("LevelEditor.Viewport.Warnings"),
                    state.overlays.state.show_warnings_overlay,
                    crate::state::OverlayDomain::set_show_warnings_overlay,
                ),
                (
                    t!("LevelEditor.Viewport.CameraControls"),
                    state.overlays.state.show_camera_mode_selector,
                    crate::state::OverlayDomain::set_show_camera_mode_selector,
                ),
            ];
            // The plugins' debug overlays, shown by id.
            let plugin_overlays: Vec<(&'static str, &'static str, bool)> =
                crate::extend::viewport::debug_overlays()
                    .map(|overlay| {
                        (
                            overlay.id,
                            overlay.menu_label,
                            state.overlays.state.debug_overlays.contains(&overlay.id),
                        )
                    })
                    .collect();
            let resolution = state.overlays.state.resolution;
            drop(state);
            let mut menu = menu;
            for (id, label, enabled) in plugin_overlays {
                let state = state_arc.clone();
                let handler = move |_: &mut Window, _: &mut App| {
                    let mut state = state.write();
                    let shown = &mut state.overlays.state.debug_overlays;
                    shown.retain(|shown| *shown != id);
                    if !enabled {
                        shown.push(id);
                    }
                };
                menu = if enabled {
                    menu.menu_handler_with_icon(label, IconName::Check, handler)
                } else {
                    menu.menu_handler(label, handler)
                };
            }
            for (label, enabled, set_enabled) in options {
                let state = state_arc.clone();
                let handler = move |_: &mut Window, _: &mut App| {
                    set_enabled(&mut state.write().overlays, !enabled);
                };
                menu = if enabled {
                    menu.menu_handler_with_icon(label, IconName::Check, handler)
                } else {
                    menu.menu_handler(label, handler)
                };
            }
            menu = menu.separator();
            // This viewport's own resolution; unchecking it follows the project.
            for choice in ViewResolution::ALL {
                let state = state_arc.clone();
                let on = resolution == Some(choice);
                let handler = move |_: &mut Window, _: &mut App| {
                    state.write().overlays.state.resolution = (!on).then_some(choice);
                };
                menu = if on {
                    menu.menu_handler_with_icon(choice.label(), IconName::Check, handler)
                } else {
                    menu.menu_handler(choice.label(), handler)
                };
            }
            menu = menu.separator();
            let running = shared.read().editor.preview_speed;
            for (key, speed) in PREVIEWS {
                let label = t!(key);
                let shared = shared.clone();
                let on = running == Some(speed);
                let handler = move |_: &mut Window, _: &mut App| {
                    set_preview(&mut shared.write(), (!on).then_some(speed));
                };
                menu = if on {
                    menu.menu_handler_with_icon(label, IconName::Check, handler)
                } else {
                    menu.menu_handler(label, handler)
                };
            }
            menu
        })
}

/// The speeds at which the level's time can run while it is edited.
const PREVIEWS: [(&str, u32); 3] = [
    ("LevelEditor.Viewport.RunTime", 1),
    ("LevelEditor.Viewport.RunTime60", 60),
    ("LevelEditor.Viewport.RunTime600", 600),
];

/// Runs the level's time `speed` times as fast as real time, or stops it.
fn set_preview(state: &mut LevelEditorState, speed: Option<u32>) {
    state.editor.preview_speed = speed;
    // What runs is only seen in a viewport that goes on drawing.
    if speed.is_some() {
        state.editor.realtime_viewport = true;
    }
    state
        .scene
        .construct_pump
        .set_preview(speed.map(|speed| speed as f32));
}

/// Render gizmo tool selector buttons.
fn gizmo_tool_buttons(
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    state: &LevelEditorState,
) -> impl IntoElement {
    h_flex()
        .gap_1()
        .child({
            let state_clone = state_arc.clone();
            Button::new("select_tool")
                .icon(IconName::PcMouse)
                .small()
                .ghost()
                .tooltip(t!("LevelEditor.Viewport.SelectTool"))
                .selected(state.editor.current_tool == TransformTool::Select)
                .on_click(move |_, _, _| {
                    state_clone.write().editor.set_tool(TransformTool::Select);
                })
        })
        .child({
            let state_clone = state_arc.clone();
            Button::new("move_tool")
                .icon(IconName::ArrowUnion)
                .small()
                .ghost()
                .tooltip(t!("LevelEditor.Viewport.MoveTool"))
                .selected(state.editor.current_tool == TransformTool::Move)
                .on_click(move |_, _, _| {
                    state_clone.write().editor.set_tool(TransformTool::Move);
                })
        })
        .child({
            let state_clone = state_arc.clone();
            Button::new("rotate_tool")
                .icon(IconName::Refresh)
                .small()
                .ghost()
                .tooltip(t!("LevelEditor.Viewport.RotateTool"))
                .selected(state.editor.current_tool == TransformTool::Rotate)
                .on_click(move |_, _, _| {
                    state_clone.write().editor.set_tool(TransformTool::Rotate);
                })
        })
        .child({
            let state_clone = state_arc.clone();
            Button::new("scale_tool")
                .icon(IconName::Maximize)
                .small()
                .ghost()
                .tooltip(t!("LevelEditor.Viewport.ScaleTool"))
                .selected(state.editor.current_tool == TransformTool::Scale)
                .on_click(move |_, _, _| {
                    state_clone.write().editor.set_tool(TransformTool::Scale);
                })
        })
        .child({
            let state_clone = state_arc.clone();
            let space = state.editor.gizmo_space;
            let (label, tooltip) = match space {
                GizmoSpace::World => (
                    t!("LevelEditor.Viewport.GizmoWorld"),
                    t!("LevelEditor.Viewport.GizmoWorldHint"),
                ),
                GizmoSpace::Parent => (
                    t!("LevelEditor.Viewport.GizmoParent"),
                    t!("LevelEditor.Viewport.GizmoParentHint"),
                ),
                GizmoSpace::Local => (
                    t!("LevelEditor.Viewport.GizmoLocal"),
                    t!("LevelEditor.Viewport.GizmoLocalHint"),
                ),
            };
            Button::new("gizmo_space")
                .label(label.to_string())
                .small()
                .ghost()
                .tooltip(tooltip.to_string())
                .on_click(move |_, _, _| {
                    state_clone
                        .write()
                        .editor
                        .set_gizmo_space(crate::state::next_gizmo_space(space));
                })
        })
        .child({
            let state_clone = state_arc.clone();
            let pivot = state.editor.gizmo_pivot;
            let label = match pivot {
                GizmoPivot::Average => t!("LevelEditor.Viewport.PivotAverage"),
                GizmoPivot::BoundsCenter => t!("LevelEditor.Viewport.PivotBounds"),
                GizmoPivot::Active => t!("LevelEditor.Viewport.PivotActive"),
                GizmoPivot::Individual => t!("LevelEditor.Viewport.PivotIndividual"),
            };
            Button::new("gizmo_pivot")
                .label(label.to_string())
                .small()
                .ghost()
                .tooltip(t!("LevelEditor.Viewport.PivotHint").to_string())
                .on_click(move |_, _, _| {
                    state_clone
                        .write()
                        .editor
                        .set_gizmo_pivot(crate::state::next_gizmo_pivot(pivot));
                })
        })
}

/// Render the complete viewport options toolbar.
///
/// `state` is the editor's shared state (tools and snaps); `view` is the
/// viewport's own (its overlay menu, collapse state and position).
pub fn render_viewport_options<V>(
    state: &LevelEditorState,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    view: &LevelEditorState,
    view_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    snap_panels: &[Entity<SnapPanel>; 3],
    panel: ui::panel_canvas::PanelRef,
    cx: &mut Context<V>,
) -> impl IntoElement
where
    V: 'static + EventEmitter<ui::dock::PanelEvent> + Render,
{
    if view.overlays.state.viewport_options_collapsed {
        return Button::new("expand_viewport_options")
            .icon(IconName::LayoutDashboard)
            .tooltip(t!("LevelEditor.Viewport.ViewportOptions"))
            .on_click(move |_, _, _| {
                view_arc
                    .write()
                    .overlays
                    .set_viewport_options_collapsed(false);
            })
            .into_any_element();
    }

    let drag_handle = create_drag_handle(panel, HandleSide::Left, cx);

    let toolbar_content = h_flex()
        .gap_2()
        .items_center()
        .child(gizmo_tool_buttons(state_arc.clone(), state))
        .child(div().h(px(20.0)).w_px().bg(cx.theme().border))
        .child(TransformSnapControls::render(snap_panels, state))
        .child(div().h(px(20.0)).w_px().bg(cx.theme().border))
        .child(overlay_menu(view_arc.clone(), state_arc.clone()))
        .child(
            Button::new("collapse_viewport_options")
                .icon(IconName::Close)
                .tooltip(t!("LevelEditor.Viewport.HideOptions"))
                .small()
                .ghost()
                .on_click(move |_, _, _| {
                    view_arc
                        .write()
                        .overlays
                        .set_viewport_options_collapsed(true);
                }),
        );

    h_flex()
        .gap_0()
        .child(toolbar_with_drag_handle(
            drag_handle,
            toolbar_content,
            HandleSide::Left,
            cx,
        ))
        .into_any_element()
}
