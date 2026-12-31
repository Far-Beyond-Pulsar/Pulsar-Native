//! Systems that keep a game's log and crashes themselves (phones), or have no
//! disk (browsers): no files are written there.

use pulsar_content::ContentRoot;

use crate::standalone::LaunchOptions;

pub(crate) fn told_player() -> bool {
    false
}

pub(crate) fn set_version(_version: &'static str) {}

pub(crate) fn set_engine(_engine: &'static str) {}

pub(crate) fn start_printing() -> pulsar_std::console::Printing {
    pulsar_std::console::start()
}

pub(crate) fn run<R>(
    _options: &LaunchOptions,
    work: impl FnOnce() -> Result<R, String>,
) -> Result<R, String> {
    work()
}

pub(crate) fn begin(_content: &ContentRoot) {}

#[cfg(feature = "client")]
pub(crate) fn cannot_draw(_why: &str) {}

#[cfg(feature = "client")]
pub(crate) fn ask_player(_question: &str) -> Option<bool> {
    None
}

#[cfg_attr(
    not(feature = "client"),
    expect(dead_code, reason = "a server build has no tick thread")
)]
pub(crate) fn watch_tick<R>(_quit: impl FnOnce(), tick: impl FnOnce() -> R) -> R {
    tick()
}
