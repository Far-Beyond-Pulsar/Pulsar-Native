//! The window: its form fields, and a view of the project session and the relay
//! session. Nothing here owns a connection, so closing it ends nothing.

use std::time::Duration;
use ui_common::tokens;

use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::input::{InputEvent, InputState};
use ui::{
    button::Button, h_flex, v_flex, ActiveTheme as _, Icon, IconName, StyledExt as _, TitleBar,
};

use crate::components::{render_connection_form, render_session};
use crate::relay::{Phase, Relay};

pub struct MultiplayerWindow {
    pub(crate) port_input: Entity<InputState>,
    pub(crate) host_password_input: Entity<InputState>,
    pub(crate) address_input: Entity<InputState>,
    pub(crate) join_password_input: Entity<InputState>,
    pub(crate) server_input: Entity<InputState>,
    pub(crate) session_id_input: Entity<InputState>,
    pub(crate) relay_password_input: Entity<InputState>,
    pub(crate) chat_input: Entity<InputState>,
    pub(crate) relay: Entity<Relay>,
    /// Why the last direct host or join did not start.
    pub(crate) direct_error: Option<String>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
    /// Repaints when the project session changes, whoever changed it.
    _watch: Task<()>,
}

fn input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<MultiplayerWindow>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_placeholder(placeholder, window, cx);
        state
    })
}

/// Moves with everything the window shows of the project session.
fn session_version() -> (u64, u64) {
    let generation = project_session::current().map_or(0, |s| s.generation());
    (project_session::changes(), generation)
}

impl MultiplayerWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chat_input = input("Type a message...", window, cx);
        let relay = Relay::global(cx);
        let subscriptions = vec![
            cx.observe(&relay, |_, _, cx| cx.notify()),
            cx.subscribe_in(&chat_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.send_chat(window, cx);
                }
                cx.notify();
            }),
        ];
        let watch = cx.spawn(async move |this, cx| {
            let mut shown = session_version();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let now = session_version();
                let changed = now != shown;
                shown = now;
                let alive = this.update(cx, |_, cx| {
                    if changed {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            port_input: input("7777", window, cx),
            host_password_input: input("Leave empty to generate one", window, cx),
            address_input: input("192.168.1.10:7777", window, cx),
            join_password_input: input("Session password", window, cx),
            server_input: input("ws://localhost:8080", window, cx),
            session_id_input: input("Session ID", window, cx),
            relay_password_input: input("Session password", window, cx),
            chat_input,
            relay,
            direct_error: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
            _watch: watch,
        }
    }

    pub(crate) fn host_direct(&mut self, cx: &mut Context<Self>) {
        let port = self.port_input.read(cx).text().to_string();
        let password = self.host_password_input.read(cx).text().to_string();
        self.relay.update(cx, |relay, _| relay.error = None);
        self.direct_error = crate::session::host_direct(&port, &password).err();
        cx.notify();
    }

    pub(crate) fn join_direct(&mut self, cx: &mut Context<Self>) {
        let address = self.address_input.read(cx).text().to_string();
        let password = self.join_password_input.read(cx).text().to_string();
        self.relay.update(cx, |relay, _| relay.error = None);
        self.direct_error = crate::session::join_direct(&address, &password).err();
        cx.notify();
    }

    pub(crate) fn host_relay(&mut self, cx: &mut Context<Self>) {
        self.direct_error = None;
        let server = self.server_input.read(cx).text().to_string();
        let server = server.trim().to_string();
        self.relay.update(cx, |relay, cx| relay.host(server, cx));
    }

    pub(crate) fn join_relay(&mut self, cx: &mut Context<Self>) {
        self.direct_error = None;
        let text = |input: &Entity<InputState>, cx: &App| {
            input.read(cx).text().to_string().trim().to_string()
        };
        let server = text(&self.server_input, cx);
        let session_id = text(&self.session_id_input, cx);
        let password = text(&self.relay_password_input, cx);
        self.relay
            .update(cx, |relay, cx| relay.join(server, session_id, password, cx));
    }

    /// Leave the project session and any relay session.
    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        self.direct_error = None;
        self.relay.update(cx, |relay, cx| relay.leave(cx));
        cx.notify();
    }

    pub(crate) fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.chat_input.read(cx).text().to_string();
        if message.trim().is_empty() {
            return;
        }
        self.chat_input.update(cx, |state, cx| {
            state.set_value("".to_string(), window, cx);
        });
        self.relay
            .update(cx, |relay, cx| relay.send_chat(message, cx));
    }
}

impl Focusable for MultiplayerWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MultiplayerWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = project_session::current().map(|session| session.status());
        let in_relay = self.relay.read(cx).phase == Phase::Connected;
        let connected = status
            .as_ref()
            .map(|s| s.people.iter().filter(|p| p.connected).count());

        let kick_reason = engine_state::EngineContext::global().and_then(|ctx| {
            ctx.multiuser()
                .and_then(|multiuser| match multiuser.status {
                    engine_state::MultiuserStatus::Error(ref message)
                        if message.contains("Kicked from session") =>
                    {
                        Some(message.clone())
                    }
                    _ => None,
                })
        });

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::User)
                                .size(tokens::ICON_BUTTON)
                                .text_color(cx.theme().primary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(cx.theme().foreground)
                                .child("COLLABORATION"),
                        )
                        .child(div().flex_1())
                        .when_some(connected, |row, count| {
                            row.child(
                                div()
                                    .px_2()
                                    .text_xs()
                                    .text_color(cx.theme().foreground)
                                    .child(format!("{count} connected")),
                            )
                        }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(if status.is_some() || in_relay {
                        render_session(self, status.as_ref(), cx).into_any_element()
                    } else {
                        render_connection_form(self, cx).into_any_element()
                    }),
            )
            .when_some(kick_reason, |this, reason| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::rgba(0x000000dd))
                        .child(
                            v_flex()
                                .w(px(520.))
                                .gap_4()
                                .p_6()
                                .rounded(px(12.))
                                .bg(cx.theme().background)
                                .border_1()
                                .border_color(cx.theme().border)
                                .shadow_lg()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .items_center()
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .size(tokens::ICON_LARGE)
                                                .text_color(cx.theme().danger),
                                        )
                                        .child(
                                            div()
                                                .text_lg()
                                                .font_semibold()
                                                .text_color(cx.theme().foreground)
                                                .child("Session ended"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(reason),
                                )
                                .child(
                                    Button::new("dismiss-kick")
                                        .label("Close")
                                        .w_full()
                                        .on_click(cx.listener(|_, _, _window, cx| {
                                            if let Some(ctx) = engine_state::EngineContext::global()
                                            {
                                                ctx.clear_multiuser();
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for MultiplayerWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "MultiplayerWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1280.0, 820.0)
    }

    fn build(_: (), window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
        cx.new(|cx| MultiplayerWindow::new(window, cx))
    }
}
