//! VR in an editor's toolbar. Nothing shows until a VR runtime runs; then,
//! as headset support stands: how to get it, entering VR, or in VR, leaving
//! it. Beside them, the dominant hand and where each panel goes.

use std::sync::{Arc, Mutex};

use engine_backend::services::gpu_renderer::GpuRenderer;
use gpui::{
    div, App, AppContext as _, Context, Corner, IntoElement, ParentElement, Render, RenderOnce,
    SharedString, Styled, Window,
};
use pulsar_vr_runtime::Status;
use ui::button::{Button, ButtonVariants as _};
use ui::popover::{Popover, PopoverContent};
use ui::{notification::Notification, ActiveTheme as _, ContextModal as _, Sizable as _};

use crate::controls::{hand_row, row};
use crate::headset;
use crate::quick::QuickAction;

/// The VR controls for the toolbar of an editor whose viewport `gpu` draws:
/// that level is what the headset shows, and `quick_actions` are what its
/// quick menu offers there, clockwise from the top (none: no menu).
pub fn toolbar_button(
    gpu: Arc<Mutex<GpuRenderer>>,
    quick_actions: Vec<QuickAction>,
) -> impl IntoElement {
    Controls {
        gpu,
        quick_actions: quick_actions.into(),
    }
}

#[derive(gpui::IntoElement)]
struct Controls {
    gpu: Arc<Mutex<GpuRenderer>>,
    quick_actions: Arc<[QuickAction]>,
}

impl RenderOnce for Controls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gpu = self.gpu.clone();
        let quick_actions = self.quick_actions.clone();
        let state = window.use_keyed_state("vr-toolbar", cx, move |_, _| ToolbarVr {
            gpu: self.gpu,
            quick_actions: self.quick_actions,
            status: pulsar_vr_runtime::status(),
            reconnecting: false,
            pump_started: false,
        });
        // The state may have been made for another level's toolbar: VR shows
        // the level of the one being drawn.
        state.update(cx, |toolbar, _| {
            toolbar.gpu = gpu;
            toolbar.quick_actions = quick_actions;
        });
        state
    }
}

struct ToolbarVr {
    gpu: Arc<Mutex<GpuRenderer>>,
    quick_actions: Arc<[QuickAction]>,
    status: Status,
    reconnecting: bool,
    pump_started: bool,
}

fn notify(window: &mut Window, cx: &mut App, message: Notification) {
    window.push_notification(message, cx);
}

/// A button that says what stands between the user and VR. The headset takes
/// part in making the GPU, so only a new process can use it; restarting is
/// the user's, with their work saved.
fn explain(
    label: &'static str,
    tooltip: SharedString,
    title: &'static str,
    text: impl Into<SharedString>,
) -> Button {
    let text = text.into();
    Button::new("toolbar_vr_explain")
        .label(label)
        .small()
        .ghost()
        .tooltip(tooltip)
        .on_click(move |_, window, cx| {
            let message = Notification::info(title).message(text.clone());
            notify(window, cx, message);
        })
}

/// The `editor.renderer.backend_preference` setting, saved. Only ever on the
/// user's click.
fn choose_vulkan() -> anyhow::Result<()> {
    engine_state::GlobalSettings::new().set_and_save(
        "renderer",
        "backend_preference",
        engine_state::ConfigValue::String("vulkan".to_owned()),
    )
}

impl ToolbarVr {
    fn follow_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;
        ui_common::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, _, cx| {
            let status = pulsar_vr_runtime::status();
            let reconnecting = headset::is_reconnecting();
            if status != this.status || reconnecting != this.reconnecting {
                this.status = status;
                this.reconnecting = reconnecting;
                cx.notify();
            }
        });
    }

    fn enter_button(&self, label: &'static str, tooltip: SharedString) -> Button {
        let gpu = self.gpu.clone();
        let quick_actions = self.quick_actions.clone();
        Button::new("toolbar_vr_enter")
            .label(label)
            .small()
            .primary()
            .tooltip(tooltip)
            .on_click(move |_, window, cx| {
                if let Err(error) = headset::enter(gpu.clone(), quick_actions.clone(), window, cx) {
                    tracing::error!("Could not enter VR: {error:#}");
                    let message = Notification::error("VR").message(format!("{error:#}"));
                    notify(window, cx, message);
                }
            })
    }

    fn primary(&self) -> Option<Button> {
        if self.reconnecting {
            return Some(
                Button::new("toolbar_vr_reconnecting")
                    .label("VR: reconnecting (cancel)")
                    .small()
                    .ghost()
                    .tooltip(
                        "VR dropped out and will be entered again once the editor has \
                         recovered. Click to stop trying",
                    )
                    .on_click(|_, _, cx| {
                        headset::headset(cx).update(cx, |headset, cx| headset.cancel_reconnect(cx));
                    }),
            );
        }
        Some(match &self.status {
            Status::NoRuntime => return None,
            Status::NeedsVulkan { chosen: true } => explain(
                "VR: restart",
                "Vulkan is chosen; the next start can use VR".into(),
                "Restart the editor to use VR",
                "Vulkan is now the graphics backend. With the headset connected and its \
                 runtime running, save your work, close the editor and open it again.",
            ),
            Status::NeedsVulkan { chosen: false }
                if let Some(advice) = engine_state::known_issues::advice() =>
            {
                explain(
                    "VR: not safe here",
                    advice.issue.title.clone().into(),
                    "VR needs Vulkan, which is dangerous here",
                    advice.issue.description.clone(),
                )
            }
            Status::NeedsVulkan { chosen: false } => Button::new("toolbar_vr_vulkan")
                .label("VR: switch to Vulkan")
                .small()
                .ghost()
                .tooltip(
                    "VR needs the Vulkan graphics backend, and another one is chosen in Editor \
                     Settings (Renderer / Device). Click to choose Vulkan",
                )
                .on_click(|_, window, cx| {
                    let message = match choose_vulkan() {
                        Ok(()) => Notification::info("Graphics backend set to Vulkan").message(
                            "Save your work, close the editor and open it again with the headset \
                             connected.",
                        ),
                        Err(error) => Notification::error("Could not choose Vulkan")
                            .message(format!("{error:#}")),
                    };
                    notify(window, cx, message);
                }),
            Status::DeviceLost => explain(
                "VR: restart (GPU lost)",
                "The GPU was lost, and no new one could be made for VR".into(),
                "Restart the editor to use VR again",
                "The GPU stopped responding and the editor could not make a replacement the \
                 headset can use. Save your work, close the editor and open it again.",
            ),
            Status::NeedsRestart { why } => {
                let why: SharedString = match why {
                    Some(why) => format!("VR was not available at startup: {why}").into(),
                    None => "A VR runtime started after the editor did".into(),
                };
                explain(
                    "VR: restart",
                    why.clone(),
                    "Restart the editor to use VR",
                    format!(
                        "{why}. With the headset connected and its runtime running, save your \
                         work, close the editor and open it again."
                    ),
                )
            }
            Status::Ready { headset } => self.enter_button(
                "Enter VR",
                format!("Edit in the headset ({headset}), from this viewport's camera").into(),
            ),
            Status::Failed { why, .. } => {
                self.enter_button("Enter VR", format!("The last session ended: {why}").into())
            }
            Status::Running { headset, worn } => Button::new("toolbar_vr_exit")
                .label(if *worn {
                    "Exit VR"
                } else {
                    "Exit VR (put on headset)"
                })
                .small()
                .danger()
                .tooltip(format!("Leave VR ({headset})"))
                .on_click(|_, _, _| pulsar_vr_runtime::stop()),
        })
    }
}

/// The dominant hand and where each panel goes.
fn options(cx: &mut App) -> gpui::AnyElement {
    let headset = headset::headset(cx);
    let (listed, missing) =
        headset.update(cx, |headset, cx| (headset.listed(cx), headset.off_screen()));
    let muted = cx.theme().muted_foreground;
    let warning = cx.theme().warning;
    let rows = listed.into_iter().map(|(panel, current)| {
        let headset = headset.clone();
        row(panel, current, move |panel, placement, cx| {
            headset.update(cx, |headset, cx| {
                headset.place(panel, placement);
                cx.notify();
            });
            cx.refresh_windows();
        })
    });
    let active = headset::is_active();
    gpui::IntoElement::into_any_element(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .w_80()
            .child(hand_row(crate::settings::handedness()))
            .children(rows)
            .child(div().text_xs().text_color(muted).child(
                "Dominant hand: trigger uses panels and selects, grip moves the selection, A/X \
                 adds to it, B/Y cancels, stick scrolls and turns. Other hand: stick flies (grip \
                 held: up and down), stick click shows the next panel, X/A undoes, Y/B redoes.",
            ))
            .children((active && !missing.is_empty()).then(|| {
                div().text_xs().text_color(warning).child(format!(
                    "Bring to the front in the editor to use: {}",
                    missing.join(", ")
                ))
            })),
    )
}

impl Render for ToolbarVr {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_status(window, cx);
        let primary = self.primary();
        let shown = primary.is_some();
        div()
            .flex()
            .items_center()
            .gap_1()
            .children(primary)
            .children(shown.then(|| {
                Popover::new("toolbar_vr_options")
                    .anchor(Corner::TopRight)
                    .trigger(
                        Button::new("toolbar_vr_options_button")
                            .label("VR options")
                            .small()
                            .ghost(),
                    )
                    .content(|window, cx| {
                        cx.new(|cx| PopoverContent::new(window, cx, |_, cx| options(cx)))
                    })
            }))
    }
}
