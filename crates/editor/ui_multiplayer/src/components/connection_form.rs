use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::{
    button::Button,
    input::{InputState, TextInput},
    v_flex, ActiveTheme as _, Disableable as _, IconName,
};

use super::common::{error_box, label, note};
use crate::relay::Phase;
use crate::screen::MultiplayerWindow;

fn card(title: &'static str, about: &'static str, cx: &Context<MultiplayerWindow>) -> Div {
    v_flex()
        .gap_3()
        .p_4()
        .rounded(px(10.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().sidebar)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(title),
        )
        .child(note(about, cx))
}

fn field(name: &'static str, input: &Entity<InputState>, cx: &Context<MultiplayerWindow>) -> Div {
    v_flex()
        .gap_1()
        .child(label(name, cx))
        .child(TextInput::new(input))
}

pub fn render_connection_form(
    this: &MultiplayerWindow,
    cx: &mut Context<MultiplayerWindow>,
) -> impl IntoElement {
    let relay = this.relay.read(cx);
    let connecting = relay.phase == Phase::Connecting;
    let relay_error = relay.error.clone();
    let project = crate::session::project_root();
    let blocked = connecting || project.is_err();
    let error = this.direct_error.clone().or(relay_error);

    let host = card(
        "Host directly",
        "Others connect to this machine. The connection is encrypted.",
        cx,
    )
    .child(field("PORT", &this.port_input, cx))
    .child(field("PASSWORD", &this.host_password_input, cx))
    .child(
        Button::new("host-direct")
            .label("Host session")
            .icon(IconName::Plus)
            .w_full()
            .disabled(blocked)
            .on_click(cx.listener(|this, _, _, cx| this.host_direct(cx))),
    );
    let join = card(
        "Join directly",
        "Enter the host's address and the session password.",
        cx,
    )
    .child(field("ADDRESS", &this.address_input, cx))
    .child(field("PASSWORD", &this.join_password_input, cx))
    .child(
        Button::new("join-direct")
            .label("Join session")
            .icon(IconName::LogIn)
            .w_full()
            .disabled(blocked)
            .on_click(cx.listener(|this, _, _, cx| this.join_direct(cx))),
    );
    let relay_card = card(
        "Through a relay server",
        "For machines that cannot reach each other. Project data is encrypted end to end; \
         chat messages can be read by the server.",
        cx,
    )
    .child(field("RELAY SERVER", &this.server_input, cx))
    .child(
        Button::new("host-relay")
            .label("Create session")
            .icon(IconName::Plus)
            .w_full()
            .disabled(blocked)
            .on_click(cx.listener(|this, _, _, cx| this.host_relay(cx))),
    )
    .child(field("SESSION ID", &this.session_id_input, cx))
    .child(field("PASSWORD", &this.relay_password_input, cx))
    .child(
        Button::new("join-relay")
            .label("Join session")
            .icon(IconName::LogIn)
            .w_full()
            .disabled(blocked)
            .on_click(cx.listener(|this, _, _, cx| this.join_relay(cx))),
    );

    v_flex()
        .size_full()
        .items_center()
        .overflow_y_scroll()
        .px_6()
        .py_5()
        .child(
            v_flex()
                .w_full()
                .max_w(px(520.))
                .gap_4()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(cx.theme().foreground)
                        .child("Work together"),
                )
                .child(note(
                    "Joining a session is all it takes: the project's files, open levels and \
                     text fields are shared from then on.",
                    cx,
                ))
                .when_some(project.err(), |form, message| {
                    form.child(error_box(message, cx))
                })
                .when_some(error, |form, message| form.child(error_box(message, cx)))
                .when(connecting, |form| {
                    form.child(note("Connecting to the relay server...", cx))
                        .child(
                            Button::new("cancel-connect")
                                .label("Cancel")
                                .w_full()
                                .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
                        )
                })
                .child(host)
                .child(join)
                .child(relay_card),
        )
}
