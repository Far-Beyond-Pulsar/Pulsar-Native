//! Collaboration dock panel: who is in the shared level, at a glance, and
//! a way into the Collaboration window, where sessions are started, joined
//! and ended (`ui_multiplayer`; one place for chat, files and the live level).

use std::sync::Arc;

use gpui::{prelude::*, *};
use ui::{
    button::{Button, ButtonVariants as _},
    dock::{Panel, PanelEvent},
    h_flex,
    v_flex, ActiveTheme, Sizable,
};

use crate::core::collab::{self as session, Status};
use crate::state::LevelEditorState;

pub struct CollabPanel {
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    focus_handle: FocusHandle,
    shown: Option<Status>,
    pump_started: bool,
}

impl CollabPanel {
    pub fn new(state: Arc<parking_lot::RwLock<LevelEditorState>>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            state,
            focus_handle: cx.focus_handle(),
            shown: None,
            pump_started: false,
        }
    }

    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;
        ui_common::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, _window, cx| {
            let now = session::status(&this.state.read());
            if now != this.shown {
                this.shown = now;
                cx.notify();
            }
        });
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        session::leave(&mut self.state.write());
        cx.notify();
    }

    fn row(label: &'static str, cx: &App) -> Div {
        h_flex().gap_2().items_center().child(div().w(px(64.0)).text_sm().text_color(cx.theme().muted_foreground).child(label))
    }

    fn open_window(cx: &mut Context<Self>) {
        window_manager::WindowRegistry::update_global(cx, |reg, cx| reg.open("MultiplayerWindow", cx));
    }

    fn render_closed(&mut self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_2()
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                "Not sharing. Open the Collaboration window to host this level, or to join one.",
            ))
            .child(Button::new("collab-open").label("Open Collaboration window").small().primary().on_click(cx.listener(|_, _, _, cx| Self::open_window(cx))))
    }

    fn render_open(&mut self, s: &Status, cx: &mut Context<Self>) -> Div {
        let headline = if s.host {
            format!("Hosting on {}", s.endpoint)
        } else if !s.connected {
            format!("Connecting to {}...", s.endpoint)
        } else if s.live {
            format!("Joined {}", s.endpoint)
        } else {
            format!("Joining {}: receiving the level...", s.endpoint)
        };
        let token = s.token.clone();
        let mut col = v_flex().gap_2().child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(headline));
        if s.host && !token.is_empty() {
            let copy = token.clone();
            col = col.child(
                Self::row("Token", cx)
                    .child(div().flex_1().text_sm().child(token))
                    .child(Button::new("collab-copy").label("Copy").small().on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())))),
            );
        }
        if let Some(error) = &s.last_error {
            col = col.child(div().text_sm().text_color(cx.theme().danger).child(error.clone()));
        }
        col = col.child(div().text_sm().text_color(cx.theme().muted_foreground).child("In the session"));
        for (id, name, up, color) in &s.people {
            let you = Some(*id) == s.participant || (*id == 0 && s.host);
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(10.0)).rounded_full().bg(rgb(*color)))
                    .child(div().text_sm().child(format!("{name}{}", if *up { "" } else { " (away)" })))
                    .when(you && !s.host, |row| row.child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("#{id}")))),
            );
        }
        col.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Undo and redo take back your own edits and leave other people's."),
        )
        .child(
            h_flex()
                .gap_2()
                .child(Button::new("collab-open").label("Collaboration window").small().on_click(cx.listener(|_, _, _, cx| Self::open_window(cx))))
                .child(Button::new("collab-leave").label(if s.host { "Stop sharing" } else { "Leave level" }).small().on_click(cx.listener(|p, _, _, cx| p.leave(cx)))),
        )
    }
}

impl EventEmitter<PanelEvent> for CollabPanel {}

ui_common::panel_boilerplate!(CollabPanel);

impl Render for CollabPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.start_pump(window, cx);
        let status = session::status(&self.state.read());
        self.shown = status.clone();
        let body = match &status {
            Some(s) => self.render_open(s, cx),
            None => self.render_closed(cx),
        };
        v_flex()
            .size_full()
            .min_h_0()
            .p_3()
            .bg(cx.theme().sidebar)
            .child(body)
    }
}

impl Panel for CollabPanel {
    fn panel_name(&self) -> &'static str {
        "collaboration"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        "Collaborate".into_any_element()
    }
}
