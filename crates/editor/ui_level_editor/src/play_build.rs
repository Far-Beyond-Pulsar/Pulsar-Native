//! What the level editor asks of the build system. It does not depend on the
//! crate that builds (`ui_build`), so that a change there does not rebuild it:
//! the application shell hands one in with [`set_play_build`] before it makes
//! the toolbar. Without one there are no build buttons and Play in a window of
//! its own does nothing.

use std::sync::OnceLock;

use engine_state::build_config::{BuildConfigurations, TargetPlatform};
use engine_state::playback::PlaybackState;
use gpui::{AnyElement, App, Window};
use pulsar_platforms::{Devices, Publishers, Requirement};

/// The build system, as the level editor uses it.
pub trait PlayBuild: Send + Sync {
    /// Load the project's build configurations and make one toolbar's buttons.
    fn toolbar_buttons(&self, window: &mut Window, cx: &mut App) -> Box<dyn BuildButtons>;
    /// Build and run the game in a window of its own, for Play.
    fn run_for_play(&self, game_args: Vec<String>, window: &mut Window, cx: &mut App);
    /// Cancel the running build, when it is a Play's.
    fn cancel_play_build(&self);
    fn play_build_running(&self) -> bool;
    /// Stop the game a run started.
    fn stop_game(&self);
    /// Show what a build found missing, with what installs it.
    fn show_missing_tools(
        &self,
        platform: TargetPlatform,
        missing: Vec<Requirement>,
        name: String,
        window: &mut Window,
        cx: &mut App,
    );
}

/// The global toolbar's build controls.
pub trait BuildButtons {
    fn play(&self, state: &PlaybackState, configs: &BuildConfigurations) -> AnyElement;
    fn device(
        &self,
        devices: &Devices,
        configs: &BuildConfigurations,
        state: &PlaybackState,
    ) -> AnyElement;
    fn publish(
        &self,
        publishers: &Publishers,
        configs: &BuildConfigurations,
        state: &PlaybackState,
    ) -> AnyElement;
}

static PLAY_BUILD: OnceLock<Box<dyn PlayBuild>> = OnceLock::new();

/// Hand in the build system. The first one stays.
pub fn set_play_build(build: Box<dyn PlayBuild>) {
    let _ = PLAY_BUILD.set(build);
}

pub(crate) fn play_build() -> Option<&'static dyn PlayBuild> {
    PLAY_BUILD.get().map(|build| build.as_ref())
}

pub(crate) fn play_build_running() -> bool {
    play_build().is_some_and(|build| build.play_build_running())
}

pub(crate) fn cancel_play_build() {
    if let Some(build) = play_build() {
        build.cancel_play_build();
    }
}

pub(crate) fn stop_game() {
    if let Some(build) = play_build() {
        build.stop_game();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static STOPPED: AtomicUsize = AtomicUsize::new(0);
    static CANCELLED: AtomicUsize = AtomicUsize::new(0);

    struct Fake;

    impl PlayBuild for Fake {
        fn toolbar_buttons(&self, _: &mut Window, _: &mut App) -> Box<dyn BuildButtons> {
            unreachable!("no window here")
        }
        fn run_for_play(&self, _: Vec<String>, _: &mut Window, _: &mut App) {}
        fn cancel_play_build(&self) {
            CANCELLED.fetch_add(1, Ordering::SeqCst);
        }
        fn play_build_running(&self) -> bool {
            true
        }
        fn stop_game(&self) {
            STOPPED.fetch_add(1, Ordering::SeqCst);
        }
        fn show_missing_tools(
            &self,
            _: TargetPlatform,
            _: Vec<Requirement>,
            _: String,
            _: &mut Window,
            _: &mut App,
        ) {
        }
    }

    /// The one test that hands a build in: it stays for the whole process.
    #[test]
    fn calls_reach_the_build_that_was_handed_in() {
        set_play_build(Box::new(Fake));
        stop_game();
        cancel_play_build();
        assert!(play_build_running());
        assert_eq!(STOPPED.load(Ordering::SeqCst), 1);
        assert_eq!(CANCELLED.load(Ordering::SeqCst), 1);
    }
}
