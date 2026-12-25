//! The button, its menu, the dialog for a new start, and what is said when
//! something happens.

use std::sync::Once;
use std::time::Duration;

use gpui::{
    AnyView, App, AppContext as _, Context, IntoElement, Render, Window, div, prelude::*, px,
};
use live_edit_link::{EditResult, ToTool};
use rust_i18n::t;
use ui::{
    ActiveTheme as _, ContextModal as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{PopupMenuItem, context_menu::ContextMenuExt as _},
    notification::Notification,
    v_flex,
};

use crate::ReloadCode;
use crate::link::{Heard, link};
use crate::look::{Look, findings, look, reasons};

const SOURCE: &str = "Live edits";
/// How often what the tool said is looked at.
const LOOK: Duration = Duration::from_millis(200);

struct ReloadButton {
    number: u64,
}

struct LiveEditNotification;

pub(crate) fn build(cx: &mut App) -> AnyView {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        cx.on_action(|_: &ReloadCode, cx| {
            // A window is being drawn or handles a key: act after that.
            cx.defer(|cx| in_window(cx, reload));
        });
        if link().is_some() {
            tell(cx);
        }
    });
    cx.new(|cx: &mut Context<ReloadButton>| {
        if link().is_some() {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOOK).await;
                    let number = link().map_or(0, |link| link.number());
                    let alive = this.update(cx, |this, cx| {
                        if this.number != number {
                            this.number = number;
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        ReloadButton { number: 0 }
    })
    .into()
}

fn in_window(cx: &mut App, work: impl FnOnce(&mut Window, &mut App)) {
    let window = cx.active_window();
    let Some(window) = window.or_else(|| cx.windows().first().copied()) else {
        return;
    };
    // The window can have closed meanwhile.
    let _ = window.update(cx, |_, window, cx| work(window, cx));
}

/// Publish the errors and say what happened, once however many windows there are.
fn tell(cx: &mut App) {
    cx.spawn(async move |cx| {
        let (mut number, mut result, mut refused) = (0, 0, 0);
        loop {
            cx.background_executor().timer(LOOK).await;
            let Some(link) = link() else { break };
            if link.number() == number {
                continue;
            }
            let heard = link.heard();
            number = heard.number;
            cx.update(|cx| say(&heard, &mut result, &mut refused, cx));
        }
    })
    .detach();
}

fn say(heard: &Heard, result: &mut u64, refused: &mut u64, cx: &mut App) {
    let found = heard.state.as_ref().map(findings).unwrap_or_default();
    pulsar_findings::publish(SOURCE, found);

    let mut lines = Vec::new();
    let mut bad = false;
    let mut newest = *result;
    for one in heard.state.iter().flat_map(|state| &state.results) {
        if one.number <= *result {
            continue;
        }
        newest = newest.max(one.number);
        let package = one.package.as_str();
        let line = match &one.result {
            EditResult::Live {
                compiled_ms,
                applied_ms,
            } => {
                let seconds = format!("{:.1}", (compiled_ms + applied_ms) as f64 / 1000.0);
                t!("LiveEdit.Live", package = package, seconds = seconds)
            }
            EditResult::Unused => t!("LiveEdit.Unused", package = package),
            EditResult::Errors { .. } => {
                bad = true;
                t!("LiveEdit.DoesNotCompile", package = package)
            }
            EditResult::NewStart { .. } => {
                bad = true;
                t!("LiveEdit.NeedsNewStart", package = package)
            }
            EditResult::Failed { why } => {
                bad = true;
                t!("LiveEdit.Failed", package = package, why = why)
            }
        };
        lines.push(line.to_string());
    }
    *result = newest;
    if let Some((at, why)) = &heard.refused {
        if *at > *refused {
            *refused = *at;
            bad = true;
            lines.push(t!("LiveEdit.Refused", why = why).to_string());
        }
    }
    if lines.is_empty() {
        return;
    }
    let message = lines.join("\n");
    let note = if bad {
        Notification::warning(message)
    } else {
        Notification::success(message).autohide_delay(Duration::from_secs(3))
    };
    in_window(cx, |window, cx| {
        window.push_notification(note.id::<LiveEditNotification>(), cx);
    });
}

/// What the button and its shortcut do.
fn reload(window: &mut Window, cx: &mut App) {
    let state = link().and_then(|link| link.heard().state);
    let Some(state) = state else {
        window.push_notification(
            Notification::info(t!("LiveEdit.Unavailable").to_string()),
            cx,
        );
        return;
    };
    match look(&state) {
        Look::Waiting(_) | Look::Errors(_) => send(ToTool::Apply),
        Look::NewStart => ask_restart(window, cx),
        Look::Ready => window.push_notification(
            Notification::info(t!("LiveEdit.UpToDate").to_string())
                .id::<LiveEditNotification>()
                .autohide_delay(Duration::from_secs(2)),
            cx,
        ),
        Look::Preparing | Look::Building | Look::Applying(_) => {}
    }
}

fn send(message: ToTool) {
    if let Some(link) = link() {
        link.say(message);
    }
}

fn ask_restart(window: &mut Window, cx: &mut App) {
    let state = link().and_then(|link| link.heard().state);
    let reasons = state.as_ref().map(reasons).unwrap_or_default();
    window.open_modal(cx, move |modal, _, cx| {
        let mut about = vec![t!("LiveEdit.Kept").to_string()];
        if cfg!(windows) {
            about.push(t!("LiveEdit.ClosesFirst").to_string());
        }
        let muted = cx.theme().muted_foreground;
        let words = v_flex()
            .w_full()
            .gap_3()
            .text_sm()
            .children(reasons.iter().map(|reason| div().child(reason.clone())))
            .children(
                about
                    .into_iter()
                    .map(|text| div().text_color(muted).child(text)),
            );
        modal
            .width(px(460.))
            .title(t!("LiveEdit.NewStart").to_string())
            .show_close(true)
            .overlay_closable(true)
            .child(
                words.child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("live-edit-restart")
                                .primary()
                                .label(t!("LiveEdit.Restart").to_string())
                                .on_click(|_, window, cx| {
                                    send(ToTool::Restart);
                                    window.close_modal(cx);
                                }),
                        )
                        .child(
                            Button::new("live-edit-cancel")
                                .ghost()
                                .label(t!("LiveEdit.Cancel").to_string())
                                .on_click(|_, window, cx| window.close_modal(cx)),
                        ),
                ),
            )
    });
}

impl Render for ReloadButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = link().and_then(|link| link.heard().state);
        let muted = cx.theme().muted_foreground;
        let button = Button::new("reload-code").ghost().px_2().py_1();
        let Some(state) = state else {
            // Only who builds from source can start `just live`.
            if !engine_state::DevContext::detect().is_source_build {
                return div().into_any_element();
            }
            return button
                .icon(Icon::new(IconName::Refresh).size(px(14.)).text_color(muted))
                .tooltip(t!("LiveEdit.Unavailable").to_string())
                .into_any_element();
        };
        let shown = look(&state);
        let (icon, colour) = match &shown {
            Look::Preparing | Look::Building | Look::Applying(_) => (IconName::Loader, muted),
            Look::Errors(_) => (IconName::Refresh, cx.theme().danger),
            Look::NewStart => (IconName::Refresh, cx.theme().warning),
            Look::Waiting(_) => (IconName::Refresh, cx.theme().primary),
            Look::Ready => (IconName::Refresh, muted),
        };
        let label = match &shown {
            Look::Preparing => t!("LiveEdit.Preparing").to_string(),
            Look::Building => t!("LiveEdit.Building").to_string(),
            Look::Applying(package) => t!("LiveEdit.Applying", package = package).to_string(),
            Look::NewStart => t!("LiveEdit.NewStart").to_string(),
            Look::Waiting(count) | Look::Errors(count) if *count > 0 => {
                format!("{} {count}", t!("LiveEdit.Button"))
            }
            _ => t!("LiveEdit.Button").to_string(),
        };
        let tooltip = if state.waiting.is_empty() {
            label.clone()
        } else {
            t!("LiveEdit.Waiting", packages = state.waiting.join(", ")).to_string()
        };
        let button = button
            .icon(Icon::new(icon).size(px(14.)).text_color(colour))
            .label(label)
            .tooltip(tooltip)
            .on_click(|_, window, cx| reload(window, cx));
        let (on_save, waiting) = (state.on_save, state.waiting.join(", "));
        // In a block the menu would lie below the button, and hear no click on it.
        h_flex()
            .id("reload-code-menu")
            .child(button)
            .context_menu(move |mut menu, _, _| {
                if !waiting.is_empty() {
                    menu = menu
                        .label(t!("LiveEdit.Waiting", packages = &waiting).to_string())
                        .separator();
                }
                menu.item(
                    // Also what needed a new start is looked at again.
                    PopupMenuItem::new(t!("LiveEdit.Button").to_string())
                        .on_click(|_, _, _| send(ToTool::Apply)),
                )
                .item(
                    PopupMenuItem::new(t!("LiveEdit.OnSave").to_string())
                        .checked(on_save)
                        .on_click(move |_, _, _| send(ToTool::OnSave(!on_save))),
                )
                .item(
                    PopupMenuItem::new(t!("LiveEdit.Restart").to_string())
                        .on_click(|_, window, cx| ask_restart(window, cx)),
                )
            })
            .into_any_element()
    }
}
