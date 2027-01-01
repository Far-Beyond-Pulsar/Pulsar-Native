//! Asking before the editor window closes, or the editor quits, over tabs with
//! unsaved changes. Closing single tabs asks in the dock itself
//! (`TabPanel::close_panels`).
//!
//! Where a tab can save ([`PanelView::can_save_tab`]) the question offers
//! Save, Discard and Cancel; where none can, Discard or Cancel. Save writes the
//! tabs that can and then asks again about what is left. A save that fails
//! keeps everything open.

use std::rc::Rc;

use gpui::{div, AnyWindowHandle, App, Context, ParentElement as _, SharedString, Window};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::Confirmation;
use ui::dock::{live_popouts, unsaved_panels, DockArea};
use ui::modal::ModalButtonProps;
use ui::notification::Notification;
use ui::ContextModal as _;
use ui_common::close_hooks::SaveWindow;

use super::PulsarApp;

/// One thing that closing would lose.
struct Unsaved {
    name: SharedString,
    /// Its window and how to save it, when it can save itself.
    save: Option<(AnyWindowHandle, SaveWindow)>,
}

impl Unsaved {
    fn in_dock(dock: &DockArea, window: AnyWindowHandle, cx: &App) -> Vec<Self> {
        unsaved_panels(dock, cx)
            .into_iter()
            .map(|(name, panel)| Self {
                name,
                save: panel.can_save_tab(cx).then(|| {
                    let save: SaveWindow = Rc::new(move |window, cx| panel.save_tab(window, cx));
                    (window, save)
                }),
            })
            .collect()
    }
}

/// Ask about `unsaved`, which is not empty. `discard` runs when the person
/// throws the changes away. `saved` runs when every tab that can save has;
/// it asks again about whatever is still unsaved.
fn ask(
    unsaved: Vec<Unsaved>,
    window: &mut Window,
    cx: &mut App,
    discard: impl Fn(&mut Window, &mut App) + 'static,
    saved: impl Fn(&mut Window, &mut App) + 'static,
) {
    let names: Vec<SharedString> = unsaved.iter().map(|item| item.name.clone()).collect();
    let savable: Vec<_> = unsaved
        .into_iter()
        .filter_map(|item| item.save.map(|(window, save)| (item.name, window, save)))
        .collect();
    if savable.is_empty() {
        Confirmation::discard_unsaved(&names).ask_window(window, cx, discard);
        return;
    }
    if window.has_active_modal(cx) {
        return;
    }
    let listed = names
        .iter()
        .map(|name| name.as_ref())
        .collect::<Vec<_>>()
        .join(", ");
    let savable = Rc::new(savable);
    let discard: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(discard);
    let saved: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(saved);
    window.open_modal(cx, move |modal, _, _| {
        let (savable, discard, saved) = (savable.clone(), discard.clone(), saved.clone());
        modal
            .confirm()
            .title(div().child(t!("Unsaved.Title").to_string()))
            .child(div().child(t!("Unsaved.Message", names = listed.as_str()).to_string()))
            .button_props(ModalButtonProps::default().ok_text(t!("Unsaved.Save").to_string()))
            .footer(move |save, cancel, window, cx| {
                let discard = discard.clone();
                vec![
                    gpui::IntoElement::into_any_element(
                        Button::new("discard")
                            .label(t!("Unsaved.Discard").to_string())
                            .danger()
                            .on_click(move |_, window, cx| {
                                window.close_modal(cx);
                                let discard = discard.clone();
                                window.defer(cx, move |window, cx| discard(window, cx));
                            }),
                    ),
                    cancel(window, cx),
                    save(window, cx),
                ]
            })
            // Enter saves: the answer that loses nothing.
            .on_ok(move |_, window, cx| {
                save_all(savable.clone(), saved.clone(), window, cx);
                true
            })
    });
}

/// Save the tabs one after another, then run `saved`, or say which could not be
/// written and leave everything as it is.
fn save_all(
    tabs: Rc<Vec<(SharedString, AnyWindowHandle, SaveWindow)>>,
    saved: Rc<dyn Fn(&mut Window, &mut App)>,
    window: &mut Window,
    cx: &mut App,
) {
    let asking = window.window_handle();
    cx.spawn(async move |cx| {
        let mut failed = Vec::new();
        for (name, window, write) in tabs.iter() {
            let save = window.update(cx, |_, window, cx| write(window, cx));
            let written = match save {
                Ok(save) => save.await,
                // Its window closed since, and asked for itself.
                Err(error) => Err(error.to_string()),
            };
            if let Err(why) = written {
                failed.push(format!("{name}: {why}"));
            }
        }
        let _ = asking.update(cx, |_, window, cx| {
            if failed.is_empty() {
                saved(window, cx);
            } else {
                let message = failed.join("\n");
                window.push_notification(
                    Notification::error(t!("Unsaved.NotSaved").to_string()).message(message),
                    cx,
                );
            }
        });
    })
    .detach();
}

impl PulsarApp {
    /// Whether this window may close now. When tabs of its dock have unsaved
    /// changes it may not: it asks, and closes itself once they are saved or
    /// discarded. Pop-outs stay open and ask for their own tabs.
    pub(crate) fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let unsaved = Unsaved::in_dock(self.state.dock_area.read(cx), window.window_handle(), cx);
        if unsaved.is_empty() {
            return true;
        }
        let app = cx.weak_entity();
        ask(
            unsaved,
            window,
            cx,
            |window, cx| {
                let id = window.window_handle().window_id();
                ui_common::close_hooks::discarding(Some(id), cx);
                ui_common::close_hooks::close_window_now(window, cx);
            },
            move |window, cx| {
                // Closing runs hooks that update this view: not from inside it.
                let may = app.update(cx, |app, cx| app.may_close(window, cx));
                if may.unwrap_or(false) {
                    ui_common::close_hooks::close_window_now(window, cx);
                }
            },
        );
        false
    }

    /// Run `quit`, first asking when a tab of this window or of a pop-out, or
    /// another window, has unsaved changes.
    pub(crate) fn quit_after_asking(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        quit: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        self.quit_once_clean(window, cx, Rc::new(quit));
    }

    fn quit_once_clean(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        quit: Rc<dyn Fn(&mut Window, &mut App)>,
    ) {
        let mut unsaved =
            Unsaved::in_dock(self.state.dock_area.read(cx), window.window_handle(), cx);
        for popout in live_popouts(cx) {
            if let Some(dock) = popout.dock_area.upgrade() {
                unsaved.extend(Unsaved::in_dock(dock.read(cx), popout.window, cx));
            }
        }
        // Tool windows, such as the settings, that hold edits of their own.
        unsaved.extend(
            ui_common::close_hooks::unsaved_windows_to_save(cx)
                .into_iter()
                .map(|(name, save)| Unsaved { name, save }),
        );
        if unsaved.is_empty() {
            quit(window, cx);
            return;
        }
        let app = cx.weak_entity();
        let discarded = quit.clone();
        ask(
            unsaved,
            window,
            cx,
            move |window, cx| {
                ui_common::close_hooks::discarding(None, cx);
                discarded(window, cx);
            },
            move |window, cx| {
                let quit = quit.clone();
                let _ = app.update(cx, |app, cx| app.quit_once_clean(window, cx, quit));
            },
        );
    }
}

#[cfg(test)]
mod tests;
