//! Handlers of the plugin manager window.

use gpui::*;
use pulsar_project::local_plugins::TrustStore;

use crate::screen::PluginManagerWindow;

/// The user allows the open project's own plugins to be built.
pub fn on_allow_project_plugins(
    this: &mut PluginManagerWindow,
    _: &ClickEvent,
    _window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) {
    this.change_trust(TrustStore::allow, cx);
}

pub fn on_revoke_project_plugins(
    this: &mut PluginManagerWindow,
    _: &ClickEvent,
    _window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) {
    this.change_trust(TrustStore::revoke, cx);
}

/// Build the project's plugins for the editor. The one thing that starts a
/// build.
pub fn on_build_project_plugins(
    _this: &mut PluginManagerWindow,
    _: &ClickEvent,
    _window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) {
    crate::build_project_plugins(cx);
    cx.notify();
}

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
