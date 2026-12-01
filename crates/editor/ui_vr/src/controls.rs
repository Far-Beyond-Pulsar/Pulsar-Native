//! The preview's card, which an editor's viewport shows: where each panel
//! goes. The preview lives exactly as long as the card is on screen.

use std::sync::{Arc, Mutex};

use engine_backend::services::gpu_renderer::GpuRenderer;
use engine_backend::subsystems::render::helio_renderer::HelioEditorMailbox;
use gpui::{
    canvas, div, App, Context, IntoElement, ParentElement, Render, RenderOnce, SharedString,
    Styled, Window,
};
use ui::button::{Button, ButtonVariants as _};
use ui::{ActiveTheme as _, Selectable as _, Sizable as _};

use crate::panels::{PanelKind, Placement};
use crate::preview::VrPreview;
use pulsar_vr::Handedness;

/// The VR preview over a viewport drawn by `gpu`: show the returned element
/// somewhere in that viewport, and the preview runs for as long as it is on
/// screen. `mailbox` is the renderer's, when the caller already has it.
pub fn preview_card(
    gpu: Arc<Mutex<GpuRenderer>>,
    mailbox: Option<HelioEditorMailbox>,
) -> impl IntoElement {
    Card { gpu, mailbox }
}

#[derive(gpui::IntoElement)]
struct Card {
    gpu: Arc<Mutex<GpuRenderer>>,
    mailbox: Option<HelioEditorMailbox>,
}

impl RenderOnce for Card {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Dropped with the card, which ends the preview.
        window.use_keyed_state("vr-panel-preview", cx, move |_, cx| {
            VrPreview::new(self.gpu, self.mailbox, cx)
        })
    }
}

pub(crate) fn row(
    panel: PanelKind,
    current: Placement,
    place: impl Fn(PanelKind, Placement, &mut App) + Clone + 'static,
) -> gpui::Div {
    let choices = [
        (Placement::Off, "Off"),
        (Placement::Hand, "In hand"),
        (Placement::Floating, "Float"),
        (Placement::View, "In view"),
    ];
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().w_24().text_xs().child(panel.title))
        .children(choices.into_iter().map(|(placement, label)| {
            let place = place.clone();
            let id: SharedString = format!("vr-{}-{label}", panel.id).into();
            Button::new(id)
                .label(label)
                .xsmall()
                .ghost()
                .selected(current == placement)
                .on_click(move |_, _, cx| place(panel, placement, cx))
        }))
}

/// The two modes: which hand points. The other carries the panels.
pub(crate) fn hand_row(current: Handedness) -> gpui::Div {
    let choices = [(Handedness::Left, "Left"), (Handedness::Right, "Right")];
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().w_24().text_xs().child("Dominant hand"))
        .children(choices.into_iter().map(|(handedness, label)| {
            let id: SharedString = format!("vr-dominant-{label}").into();
            Button::new(id)
                .label(label)
                .xsmall()
                .ghost()
                .selected(current == handedness)
                .on_click(move |_, window, _| {
                    // The preview follows the setting on its next step.
                    crate::settings::set_handedness(handedness);
                    window.refresh();
                })
        }))
}

impl Render for VrPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        if !self.pump_started {
            self.pump_started = true;
            let mut last = None;
            ui_common::frame_pump::spawn_frame_pump(&entity, window, move |preview, window, cx| {
                preview.step(window, cx);
                let now = Some((
                    preview.workspace.listed(),
                    preview.workspace.off_screen(),
                    preview.handedness,
                ));
                if now != last {
                    last = now;
                    cx.notify();
                }
            });
        }
        let missing = self.workspace.off_screen();
        let listener = entity.clone();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().background.opacity(0.92))
            .text_color(cx.theme().foreground)
            .child(div().text_sm().child("VR Panel Preview"))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        "The mouse is the dominant hand's controller: click to use a panel or \
                         select. Over the viewport, [ and ] switch the panel in the other hand, \
                         or click a preview.",
                    ),
            )
            .child(hand_row(self.handedness))
            .children(
                self.workspace
                    .listed()
                    .into_iter()
                    .map(|(panel, current)| {
                        let entity = entity.clone();
                        row(panel, current, move |panel, placement, cx| {
                            entity.update(cx, |preview, cx| {
                                preview.workspace.place(panel, placement);
                                cx.notify();
                            });
                            cx.refresh_windows();
                        })
                    }),
            )
            .children((!missing.is_empty()).then(|| {
                div()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(format!(
                        "Bring to the front in the editor to use: {}",
                        missing.join(", ")
                    ))
            }))
            // Registers the mouse listeners each time the card paints.
            .child(canvas(
                |_, _, _| (),
                move |_, (), window, _| crate::forward::listen(listener.clone(), window),
            ))
    }
}
