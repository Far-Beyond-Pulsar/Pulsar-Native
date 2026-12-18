//! The join screen in a window of its own.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use ui::{v_flex, TitleBar};
use ui_common::PulsarWindowExt as _;

use super::{JoinEvent, JoinScreen};
use crate::utils::backend::JoinBackend;

/// The window holding a [`JoinScreen`]. It closes itself when the person leaves
/// the session; closing it before the sync finished leaves the session too.
pub struct JoinWindow {
    screen: Entity<JoinScreen>,
}

impl JoinWindow {
    pub fn screen(&self) -> &Entity<JoinScreen> {
        &self.screen
    }
}

impl Render for JoinWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(
                TitleBar::new().child(
                    div()
                        .px_2()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Join session"),
                ),
            )
            .child(div().flex_1().min_h_0().child(self.screen.clone()))
    }
}

impl window_manager::PulsarWindow for JoinWindow {
    type Params = Arc<dyn JoinBackend>;

    fn window_name() -> &'static str {
        "SessionJoinWindow"
    }

    fn window_options(_: &Self::Params) -> WindowOptions {
        window_manager::default_window_options(1100.0, 760.0)
    }

    fn build(backend: Self::Params, window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let screen = cx.new(|cx| JoinScreen::new(backend, window, cx));
            cx.subscribe_in(&screen, window, |_, _, event, window, _| {
                if *event == JoinEvent::Left {
                    window.remove_window();
                }
            })
            .detach();
            Self { screen }
        })
    }
}

/// Show the join screen for a session whose files differ from this copy.
pub fn open_join_window(backend: Arc<dyn JoinBackend>, cx: &mut App) {
    JoinWindow::open(backend, cx);
}
