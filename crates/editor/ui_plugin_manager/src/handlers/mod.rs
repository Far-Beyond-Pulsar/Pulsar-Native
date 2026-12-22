//! Handlers of the plugin manager window.

use gpui::*;

use crate::screen::PluginManagerWindow;

pub fn on_refresh(
    this: &mut PluginManagerWindow,
    _: &ClickEvent,
    _window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) {
    this.refresh(cx);
}

/// The narrow layout's back bar: return from an entry's details to the list.
pub fn on_close_detail(
    this: &mut PluginManagerWindow,
    _: &ClickEvent,
    _window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) {
    this.detail_open = false;
    cx.notify();
}
