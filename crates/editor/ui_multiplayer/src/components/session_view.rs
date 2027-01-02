//! The running session: its state and invite details, the people in it, and
//! the chat of a relay session.

use gpui::prelude::FluentBuilder;
use gpui::*;
use project_session::{Connection, LinkState, Person, Status};
use ui::{
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    switch::Switch,
    v_flex, ActiveTheme as _, IconName,
};

use super::chat::render_chat;
use super::common::{error_box, label, note};
use crate::relay::Phase;
use crate::screen::MultiplayerWindow;
use crate::session_logic::peer_label;

/// A value with a copy button.
fn copyable(
    id: &'static str,
    name: &'static str,
    value: String,
    cx: &Context<MultiplayerWindow>,
) -> Div {
    let copied = SharedString::from(value.clone());
    h_flex()
        .items_center()
        .gap_2()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(label(name, cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(value),
                ),
        )
        .child(Clipboard::new(id).value_fn(move |_, _| copied.clone()))
}

fn state_line(status: &Status, cx: &Context<MultiplayerWindow>) -> Div {
    let (text, color) = match status.link {
        LinkState::Listening => ("Hosting", cx.theme().success),
        LinkState::Connecting => ("Connecting", cx.theme().warning),
        LinkState::Connected => ("Connected", cx.theme().success),
        LinkState::Reconnecting => ("Reconnecting", cx.theme().warning),
        LinkState::Failed => ("Failed", cx.theme().danger),
    };
    h_flex()
        .items_center()
        .gap_2()
        .child(div().size(px(8.)).rounded_full().bg(color))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(text),
        )
}

fn status_card(
    this: &MultiplayerWindow,
    status: Option<&Status>,
    cx: &mut Context<MultiplayerWindow>,
) -> Div {
    let relay = this.relay.read(cx);
    let credentials = (relay.phase == Phase::Connected).then(|| relay.credentials.clone());
    let relay_error = relay.error.clone();

    v_flex()
        .flex_shrink_0()
        .gap_3()
        .p_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .map(|card| match status {
            Some(status) => card
                .child(state_line(status, cx))
                .child(note(
                    format!(
                        "{} {}",
                        if status.host {
                            "You host"
                        } else {
                            "You joined"
                        },
                        if status.relay {
                            "through a relay server"
                        } else {
                            status.endpoint.as_str()
                        }
                    ),
                    cx,
                ))
                .child(note(format!("Project: {}", status.root.display()), cx))
                .child(note(
                    if status.sync_open {
                        "Project files are shared."
                    } else {
                        "The project files have not been read for sharing yet."
                    },
                    cx,
                ))
                .child(note(
                    if status.relay {
                        "Project data is encrypted end to end. Chat can be read by the relay server."
                    } else {
                        "The connection is encrypted."
                    },
                    cx,
                ))
                .when_some(status.error.clone(), |card, error| {
                    card.child(error_box(error, cx))
                })
                // A direct host's invite; a relay session's is below.
                .when(status.host && !status.relay, |card| {
                    card.child(copyable(
                        "copy-token",
                        "PASSWORD",
                        status.token.clone(),
                        cx,
                    ))
                    .child(note(
                        "Others join with this machine's address and the port above.",
                        cx,
                    ))
                }),
            None => card.child(note(
                "The project session has ended. You are still in the relay session.",
                cx,
            )),
        })
        .when_some(credentials, |card, credentials| {
            card.child(copyable(
                "copy-session-id",
                "SESSION ID",
                credentials.session_id,
                cx,
            ))
            .child(copyable(
                "copy-password",
                "PASSWORD",
                credentials.password,
                cx,
            ))
            .child(copyable(
                "copy-server",
                "RELAY SERVER",
                credentials.server,
                cx,
            ))
        })
        .when_some(relay_error, |card, error| card.child(error_box(error, cx)))
        .when_some(
            project_session::current().filter(|s| {
                !s.is_host()
                    && s.store().progress().phase
                        == engine_fs::sync_status::SessionPhase::AwaitingAccept
            }),
            |card, session| {
                card.child(
                    Button::new("review-sync")
                        .label("Review changes to this copy")
                        .w_full()
                        .on_click(move |_, _, cx| crate::session::open_sync_review(&session, cx)),
                )
            },
        )
        .child(
            Button::new("leave-session")
                .label(if status.is_some_and(|s| s.host) {
                    "Stop hosting"
                } else {
                    "Leave session"
                })
                .icon(IconName::Close)
                .w_full()
                .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
        )
}

fn row(dot: Option<u32>, name: String, detail: String, cx: &Context<MultiplayerWindow>) -> Div {
    h_flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .when_some(dot, |row, color| {
            row.child(div().size(px(8.)).rounded_full().bg(rgb(color)))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .child(note(detail, cx))
}

/// The host's choice for one participant: what they may do, and a click for
/// the other.
fn access_button(id: u32, view_only: bool) -> Button {
    Button::new(("access", id as usize))
        .label(if view_only { "Can view" } else { "Can edit" })
        .ghost()
        .compact()
        .tooltip(if view_only {
            "Let them change the project"
        } else {
            "Let them only look at the project"
        })
        .on_click(move |_, _, _| {
            if let Some(session) = project_session::current() {
                session.set_view_only(id, !view_only);
            }
        })
}

/// How a participant's connection is doing, for their row.
fn connection_text(person: &Person) -> String {
    let lag = person.lag_ms.unwrap_or_default();
    match person.connection() {
        _ if !person.connected => "Disconnected".to_string(),
        Connection::Unmeasured => "Connected".to_string(),
        Connection::Good => format!("Connected, {lag} ms"),
        Connection::Slow => format!("Slow, {lag} ms: edits arrive late"),
        Connection::NotResponding => "Not responding".to_string(),
    }
}

fn people(
    this: &MultiplayerWindow,
    status: Option<&Status>,
    cx: &mut Context<MultiplayerWindow>,
) -> impl IntoElement {
    let session_rows: Vec<Div> = status
        .map(|status| {
            status
                .people
                .iter()
                .map(|person| {
                    let mut name = person.name.clone();
                    if person.id == status.me {
                        name.push_str(" (you)");
                    }
                    let mut detail = connection_text(person);
                    if person.id == 0 {
                        detail.push_str(", host");
                    }
                    let (id, view_only) = (person.id, person.view_only);
                    let choose = status.host && id != 0;
                    row(Some(person.color), name, detail, cx)
                        .when(!choose && view_only, |row| row.child(note("Can view", cx)))
                        .when(choose, |row| row.child(access_button(id, view_only)))
                })
                .collect()
        })
        .unwrap_or_default();

    let relay = this.relay.read(cx);
    let hosting = relay.hosting;
    #[expect(clippy::needless_collect, reason = "a row needs the context mutably")]
    let members: Vec<(String, String, bool, bool)> = relay
        .peers
        .iter()
        .enumerate()
        .map(|(index, peer)| {
            (
                peer.clone(),
                peer_label(peer, &relay.profiles),
                relay.me.as_ref() == Some(peer),
                index == 0,
            )
        })
        .collect();
    let member_rows: Vec<Div> = members
        .into_iter()
        .map(|(peer, mut name, is_me, is_host)| {
            if is_me {
                name.push_str(" (you)");
            }
            let detail = if is_host { "host" } else { "" };
            row(None, name, detail.to_string(), cx).when(hosting && !is_me, |row| {
                row.child(
                    Button::new(SharedString::from(format!("kick-{peer}")))
                        .icon(IconName::Close)
                        .ghost()
                        .compact()
                        .tooltip("Remove from the relay session")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let peer = peer.clone();
                            this.relay.update(cx, |relay, cx| relay.kick(peer, cx));
                        })),
                )
            })
        })
        .collect();

    div().flex_1().min_h_0().overflow_y_scroll().p_2().child(
        v_flex()
            .gap_1()
            .child(label("PEOPLE", cx))
            .when(session_rows.is_empty(), |list| {
                list.child(note("Nobody is listed yet.", cx))
            })
            .children(session_rows)
            .when_some(status.filter(|s| s.host), |list, status| {
                list.child(
                    div().px_2().py_1().text_xs().child(
                        Switch::new("newcomers-may-edit")
                            .label("People who join later can edit")
                            .checked(!status.newcomers_view_only)
                            .on_click(|may_edit, _, _| {
                                if let Some(session) = project_session::current() {
                                    session.set_newcomers_view_only(!may_edit);
                                }
                            }),
                    ),
                )
            })
            .when(!member_rows.is_empty(), |list| {
                list.child(div().pt_3().child(label("RELAY SESSION", cx)))
                    .children(member_rows)
            }),
    )
}

pub fn render_session(
    this: &MultiplayerWindow,
    status: Option<&Status>,
    cx: &mut Context<MultiplayerWindow>,
) -> impl IntoElement {
    let chat = this.relay.read(cx).phase == Phase::Connected;
    h_flex()
        .size_full()
        .min_h_0()
        .min_w_0()
        .child(
            v_flex()
                .w(px(420.))
                .h_full()
                .flex_shrink_0()
                .min_h_0()
                .border_r_1()
                .border_color(cx.theme().border)
                .child(status_card(this, status, cx))
                .child(people(this, status, cx)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .map(|side| {
                    if chat {
                        side.child(render_chat(this, cx))
                    } else {
                        side.p_4()
                            .child(note("Chat is available in relay sessions.", cx))
                    }
                }),
        )
}
