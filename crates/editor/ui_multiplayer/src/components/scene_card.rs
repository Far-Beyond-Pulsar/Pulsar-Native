//! The shared level's card: share or join it, who is in it, stop.

use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, IconName,
};
use ui_level_editor::core::collab::Status;

use crate::screen::MultiplayerWindow;

fn people(status: &Status, cx: &Context<MultiplayerWindow>) -> Div {
    v_flex().gap_1().children(status.people.iter().map(|(id, name, up, color)| {
        h_flex()
            .gap_2()
            .items_center()
            .child(div().size(px(9.)).rounded_full().bg(rgb(*color)))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground)
                    .child(format!("{name}{}", if *up { "" } else { " (away)" })),
            )
            .when(Some(*id) == status.participant && !status.host, |row| {
                row.child(div().text_size(px(10.)).text_color(cx.theme().muted_foreground).child("you"))
            })
    }))
}

/// `in_session`: the relay session is open (offers come from it); otherwise
/// the card is the direct (LAN) connection's.
pub fn render_scene_card(
    this: &MultiplayerWindow,
    in_session: bool,
    is_host: bool,
    cx: &mut Context<MultiplayerWindow>,
) -> impl IntoElement {
    let status = this.scene_status();
    let title = if in_session { "Shared level" } else { "Direct connection (LAN)" };
    let card = v_flex()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().sidebar)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::Globe).size(px(13.)).text_color(cx.theme().primary))
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(cx.theme().foreground).child(title)),
        );

    let muted = |text: String, cx: &Context<MultiplayerWindow>| div().text_xs().text_color(cx.theme().muted_foreground).child(text);

    let body = match status {
        Some(s) => {
            let headline = if s.host {
                format!("Sharing your level ({})", s.endpoint)
            } else if !s.connected {
                "Connecting to the host...".to_string()
            } else if s.live {
                "Editing the host's level together".to_string()
            } else {
                "Receiving the host's level...".to_string()
            };
            v_flex()
                .gap_2()
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(cx.theme().foreground).child(headline))
                .when(s.host && !s.token.is_empty() && !in_session, |col| {
                    let token = s.token.clone();
                    col.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(muted(format!("Password: {token}"), cx))
                            .child(ui::clipboard::Clipboard::new("copy-direct-token").value_fn(move |_, _| SharedString::from(token.clone()))),
                    )
                })
                .when_some(s.last_error.clone(), |col, e| col.child(div().text_xs().text_color(cx.theme().danger).child(e)))
                .child(people(&s, cx))
                .child(muted("Undo and redo take back only your own edits.".into(), cx))
                .child(
                    Button::new("scene-stop")
                        .label(if s.host { "Stop sharing" } else { "Leave level" })
                        .on_click(cx.listener(|this, _, _, cx| this.stop_scene(cx))),
                )
                .into_any_element()
        }
        None if in_session && is_host => v_flex()
            .gap_2()
            .child(muted("Let everyone in this session edit the level you have open, live.".into(), cx))
            .child(
                Button::new("scene-share")
                    .label("Share open level")
                    .icon(IconName::Globe)
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.share_open_level(cx))),
            )
            .into_any_element(),
        None if in_session => {
            if this.scene.offered {
                v_flex()
                    .gap_2()
                    .child(muted("The host is sharing a level. Joining replaces the level you have open here.".into(), cx))
                    .child(
                        Button::new("scene-join")
                            .label("Join shared level")
                            .icon(IconName::LogIn)
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.join_shared_level(cx))),
                    )
                    .into_any_element()
            } else {
                muted("Waiting for the host to share a level.".into(), cx).into_any_element()
            }
        }
        None => v_flex()
            .gap_2()
            .child(muted(
                "No relay needed. Host the open level on the port in the server field (default 7777), or join one by its address:port. The password above keeps strangers out; the connection is not encrypted, so use a trusted network or a VPN.".into(),
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("direct-host").label("Host open level").on_click(cx.listener(|this, _, _, cx| this.host_direct(cx))))
                    .child(Button::new("direct-join").label("Join level").on_click(cx.listener(|this, _, _, cx| this.join_direct(cx)))),
            )
            .into_any_element(),
    };
    let error = this.scene.error.clone();
    card.child(body)
        .when_some(error, |c, e| c.child(div().text_xs().text_color(cx.theme().danger).child(e)))
}
