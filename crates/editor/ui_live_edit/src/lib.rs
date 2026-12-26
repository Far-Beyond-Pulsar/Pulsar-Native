//! The Reload Code button at the right end of the status bar, for an editor that
//! `just live` started (`docs/public/docs/engine-dev/building/live-edit.md`): how many crates wait, what
//! became of each edit, and the new start when one is needed.
//!
//! The tool owns the state and this shows it. Nothing here patches anything.
//! The shell names none of this: it is registered with it (`editor_shell`).

rust_i18n::i18n!("locales", fallback = "en");

mod button;
mod link;
mod look;

gpui::actions!(live_edit, [ReloadCode]);

inventory::submit! {
    ui_shell::editor_tools::StatusBarItemRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "live_edit.reload_code",
        order: 0,
        build: button::build,
    }
}
