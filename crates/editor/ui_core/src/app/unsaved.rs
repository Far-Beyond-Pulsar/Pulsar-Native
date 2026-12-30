//! Asking before the editor window closes, or the editor quits, over tabs with
//! unsaved changes. Closing single tabs asks in the dock itself
//! (`TabPanel::close_panels`).

use gpui::{App, Context, SharedString, Window};
use ui::confirm::Confirmation;
use ui::dock::{live_popouts, unsaved_panel_names};

use super::PulsarApp;

impl PulsarApp {
    /// Whether this window may close now. When tabs of its dock have unsaved
    /// changes it may not: it asks, and closes itself on yes. Pop-outs stay
    /// open and ask for their own tabs.
    pub(crate) fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let unsaved = unsaved_panel_names(self.state.dock_area.read(cx), cx);
        if unsaved.is_empty() {
            return true;
        }
        Confirmation::discard_unsaved(&unsaved).ask_window(window, cx, |window, cx| {
            let id = window.window_handle().window_id();
            ui_common::close_hooks::discarding(Some(id), cx);
            ui_common::close_hooks::close_window_now(window, cx);
        });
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
        let mut unsaved: Vec<SharedString> = unsaved_panel_names(self.state.dock_area.read(cx), cx);
        for popout in live_popouts(cx) {
            if let Some(dock) = popout.dock_area.upgrade() {
                unsaved.extend(unsaved_panel_names(dock.read(cx), cx));
            }
        }
        // Tool windows, such as the settings, that hold edits of their own.
        unsaved.extend(ui_common::close_hooks::unsaved_windows(cx));
        if unsaved.is_empty() {
            quit(window, cx);
        } else {
            Confirmation::discard_unsaved(&unsaved).ask_window(window, cx, move |window, cx| {
                ui_common::close_hooks::discarding(None, cx);
                quit(window, cx);
            });
        }
    }
}
