//! Rendering for a [`ToolMode`](crate::tool_modes::ToolMode)'s
//! declarative [`ToolWidget`] list in the horizontal toolbar strip
//! (`ui/toolbar/mod.rs`).

use gpui::*;
use rust_i18n::t;
use std::sync::Arc;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, ActiveTheme, Disableable, Icon, IconName, Sizable,
};
use ui_common::tokens::ICON_ROW;

use crate::state::LevelEditorState;
use crate::tool_modes::dispatcher::{ToolModeDispatcher, ToolWidgetEdit};
use crate::tool_modes::{CameraFrame, ToolModeContext, ToolWidget, ViewportFrame};

/// The active tool mode's `toolbar_controls()`, or `None` if it returned
/// nothing (the toolbar treats that as "render nothing").
pub fn active_mode_widgets(
    state: &LevelEditorState,
    gpu_engine: &Arc<std::sync::Mutex<engine_backend::services::gpu_renderer::GpuRenderer>>,
) -> Vec<ToolWidget> {
    let _scope = gpui::render_stats::scope("toolbar: active mode widgets");
    let mut state_clone = state.clone_for_tool_query();
    let ctx = ToolModeContext {
        state: &mut state_clone,
        gpu_engine,
        camera: CameraFrame::default(),
        viewport: ViewportFrame::default(),
    };
    let registry = &state.editor.tool_mode_registry;
    registry
        .active_ids(state)
        .into_iter()
        .filter_map(|id| registry.mode(id))
        .flat_map(|mode| mode.toolbar_controls(&ctx))
        .collect()
}

/// Render one mode's widget list as a toolbar strip.
///
/// Returns an empty, zero-size element when `controls` is empty so callers
/// can render this unconditionally without their own emptiness check.
pub fn render_mode_widgets<V>(
    controls: Vec<ToolWidget>,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    gpu_engine: Arc<std::sync::Mutex<engine_backend::services::gpu_renderer::GpuRenderer>>,
    cx: &mut Context<V>,
) -> AnyElement
where
    V: 'static + EventEmitter<ui::dock::PanelEvent> + Render,
{
    let _scope = gpui::render_stats::scope("toolbar: mode widget elements");
    if controls.is_empty() {
        return div().into_any_element();
    }

    let theme = cx.theme();
    let mut container = h_flex().gap_2().items_center();

    for widget in controls {
        match widget {
            ToolWidget::Segmented {
                id,
                options,
                selected,
            } => {
                let mut seg_group = h_flex()
                    .items_center()
                    .rounded(px(6.0))
                    .bg(theme.muted.opacity(0.1))
                    .p_0p5()
                    .gap_1();

                for (opt_label, opt_value) in options {
                    let is_sel = opt_value == selected;
                    let state_clone = state_arc.clone();
                    let engine = gpu_engine.clone();
                    let opt_val_static = opt_value;
                    let btn = Button::new(format!("{id}_{opt_value}"))
                        .label(opt_label.clone())
                        .small()
                        .on_click(move |_, window, _| {
                            let mut st = state_clone.write();
                            ToolModeDispatcher::dispatch_widget_edit(
                                &mut st,
                                &engine,
                                &ToolWidgetEdit::SetSegmented {
                                    id,
                                    value: opt_val_static,
                                },
                            );
                            window.refresh();
                        });

                    let btn = if is_sel { btn.primary() } else { btn.ghost() };
                    seg_group = seg_group.child(btn);
                }
                container = container.child(seg_group);
            }
            ToolWidget::Slider {
                id,
                label,
                value,
                min,
                max,
                step,
            } => {
                let state_clone_dec = state_arc.clone();
                let dec_engine = gpu_engine.clone();
                let state_clone_inc = state_arc.clone();
                let inc_engine = gpu_engine.clone();
                let dec_val = (value - step).clamp(min, max);
                let inc_val = (value + step).clamp(min, max);

                let mut slider_widget = h_flex().gap_1().items_center();

                slider_widget = slider_widget
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{label}:")),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new(format!("{id}_dec"))
                                    .icon(IconName::Minus)
                                    .tooltip(t!("LevelEditor.Camera.Decrease"))
                                    .small()
                                    .ghost()
                                    .disabled(value <= min)
                                    .on_click(move |_, window, _| {
                                        let mut st = state_clone_dec.write();
                                        ToolModeDispatcher::dispatch_widget_edit(
                                            &mut st,
                                            &dec_engine,
                                            &ToolWidgetEdit::SetSlider { id, value: dec_val },
                                        );
                                        window.refresh();
                                    }),
                            )
                            .child(
                                div()
                                    .min_w(px(32.0))
                                    .text_center()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if step < 1.0 {
                                        format!("{:.1}", value)
                                    } else {
                                        format!("{:.0}", value)
                                    }),
                            )
                            .child(
                                Button::new(format!("{id}_inc"))
                                    .icon(IconName::Plus)
                                    .tooltip(t!("LevelEditor.Camera.Increase"))
                                    .small()
                                    .ghost()
                                    .disabled(value >= max)
                                    .on_click(move |_, window, _| {
                                        let mut st = state_clone_inc.write();
                                        ToolModeDispatcher::dispatch_widget_edit(
                                            &mut st,
                                            &inc_engine,
                                            &ToolWidgetEdit::SetSlider { id, value: inc_val },
                                        );
                                        window.refresh();
                                    }),
                            ),
                    );

                container = container.child(slider_widget);
            }
            ToolWidget::Toggle { id, label, on } => {
                let state_clone = state_arc.clone();
                let engine = gpu_engine.clone();
                let btn =
                    Button::new(id)
                        .label(label.clone())
                        .small()
                        .on_click(move |_, window, _| {
                            let mut st = state_clone.write();
                            ToolModeDispatcher::dispatch_widget_edit(
                                &mut st,
                                &engine,
                                &ToolWidgetEdit::SetToggle { id, on: !on },
                            );
                            window.refresh();
                        });

                let btn = if on { btn.primary() } else { btn.ghost() };
                container = container.child(btn);
            }
            ToolWidget::Action { id, label } => {
                let state_clone = state_arc.clone();
                let engine = gpu_engine.clone();
                let btn = Button::new(id)
                    .icon(IconName::Plus)
                    .label(label.clone())
                    .small()
                    .ghost()
                    .on_click(move |_, window, _| {
                        let mut st = state_clone.write();
                        ToolModeDispatcher::dispatch_widget_edit(
                            &mut st,
                            &engine,
                            &ToolWidgetEdit::Invoke { id },
                        );
                        window.refresh();
                    });
                container = container.child(btn);
            }
            ToolWidget::Note { text } => {
                container = container.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .text_sm()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(ICON_ROW)
                                .text_color(theme.warning),
                        )
                        .child(text),
                );
            }
            ToolWidget::Divider => {
                container = container.child(div().h_5().w_px().bg(theme.border.opacity(0.4)));
            }
        }
    }

    container.into_any_element()
}
