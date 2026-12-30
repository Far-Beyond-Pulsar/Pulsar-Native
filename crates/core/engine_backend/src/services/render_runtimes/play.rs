//! Video memory while a game plays in the editor (#2349).
//!
//! The game has a renderer of its own on the editor's device, so a viewport
//! the Game tab covers would hold a second copy of the scene's GPU data for
//! nothing. While [`PlayHold`] is held, a hidden viewport frees its
//! renderer's GPU resources soon after it was hidden, whatever
//! `viewport.hidden_release_seconds` says, and builds them again when it is
//! shown, or once the game stopped. A viewport that is shown beside the game
//! keeps drawing as before. `viewport.free_hidden_while_playing` turns this
//! off.
//!
//! Until [`PlayHold::game_loaded`], hidden viewports are freed at once, and
//! the host waits for [`frees_pending`] to turn false before it loads the
//! game: freed first, the two copies are not both held. The host bounds that
//! wait and then loads beside them.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::{global, PacingPolicy, RuntimeState, UpdateMode};

static EXTERNAL: AtomicUsize = AtomicUsize::new(0);

/// A game the editor's Play started runs in a process of its own, for as long
/// as this is held. It holds its own copy of the scene, so viewports of
/// windows that are not focused free theirs too, shown or not, and build again
/// when their window is focused.
#[must_use]
pub struct ExternalPlayHold(());

/// Say that a played game runs in its own process, until the returned hold
/// drops.
pub fn hold_for_external_game() -> ExternalPlayHold {
    EXTERNAL.fetch_add(1, Ordering::AcqRel);
    PLAYING.fetch_add(1, Ordering::AcqRel);
    global().wake();
    ExternalPlayHold(())
}

impl Drop for ExternalPlayHold {
    fn drop(&mut self) {
        EXTERNAL.fetch_sub(1, Ordering::AcqRel);
        PLAYING.fetch_sub(1, Ordering::AcqRel);
        global().wake();
    }
}

/// Whether a viewport counts as shown: `visible`, except that while a game
/// runs in its own process a window that is not `focused` shows nothing the
/// video memory is worth keeping for.
pub(super) fn shown(visible: bool, focused: bool) -> bool {
    let external =
        EXTERNAL.load(Ordering::Acquire) > 0 && super::pacing::current().free_hidden_while_playing;
    counts_as_shown(visible, focused, external)
}

fn counts_as_shown(visible: bool, focused: bool, external: bool) -> bool {
    visible && (focused || !external)
}

/// How long a viewport stays hidden during Play before it is freed: long
/// enough that flicking between tabs does not rebuild it.
const HIDDEN_DURING_PLAY_SECS: f32 = 1.0;
/// The same while the game is about to load: the dock has already put the
/// Game tab in front, and the load waits for the memory. Not 0, which means
/// never.
const HIDDEN_WHILE_STARTING_SECS: f32 = 0.001;

static PLAYING: AtomicUsize = AtomicUsize::new(0);
/// Holds whose game has not loaded yet.
static STARTING: AtomicUsize = AtomicUsize::new(0);

/// A game is starting or playing in the editor, for as long as this is held.
#[must_use]
pub struct PlayHold {
    starting: bool,
}

/// Say that a game is about to load, and plays until the returned hold drops.
pub fn hold_for_play() -> PlayHold {
    PLAYING.fetch_add(1, Ordering::AcqRel);
    STARTING.fetch_add(1, Ordering::AcqRel);
    global().wake();
    PlayHold { starting: true }
}

impl PlayHold {
    /// The game has loaded: hidden viewports are no longer in its way.
    pub fn game_loaded(&mut self) {
        if std::mem::take(&mut self.starting) {
            STARTING.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for PlayHold {
    fn drop(&mut self) {
        self.game_loaded();
        PLAYING.fetch_sub(1, Ordering::AcqRel);
        global().wake();
    }
}

/// Whether a hidden viewport still holds GPU resources that Play is going to
/// free. A game loaded while this is true is held beside them.
pub fn frees_pending() -> bool {
    if !super::pacing::current().free_hidden_while_playing {
        return false;
    }
    let service = global();
    let runtimes: Vec<_> = service
        .runtimes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    runtimes.iter().any(|runtime| {
        let windowed = runtime
            .description
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mode
            == UpdateMode::WhenVisible;
        // The scheduler leaves these alone, so waiting would not free them.
        let held = matches!(
            *runtime.held.lock().unwrap_or_else(|e| e.into_inner()),
            Some(RuntimeState::Paused | RuntimeState::Stopped)
        );
        let failed = matches!(
            runtime.state(),
            RuntimeState::Lost | RuntimeState::Failed(_)
        );
        let drawable = runtime
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|output| {
                let (width, height) = output.size();
                width > 0 && height > 0 && !output.is_lost()
            });
        let shown = runtimes.iter().any(|other| {
            Arc::ptr_eq(&other.renderer, &runtime.renderer) && other.visible.load(Ordering::Acquire)
        });
        // A renderer someone has locked (a build in flight) holds resources.
        let built = || {
            runtime
                .renderer
                .try_lock()
                .map_or(true, |renderer| renderer.is_initialized())
        };
        windowed && drawable && !held && !failed && !shown && built()
    })
}

/// `policy` as it applies now.
pub(super) fn applied(policy: PacingPolicy) -> PacingPolicy {
    if PLAYING.load(Ordering::Acquire) == 0 {
        policy
    } else {
        while_playing(policy, STARTING.load(Ordering::Acquire) > 0)
    }
}

/// `policy` during Play: hidden viewports are released, sooner if the setting
/// already releases them sooner.
fn while_playing(mut policy: PacingPolicy, starting: bool) -> PacingPolicy {
    if !policy.free_hidden_while_playing {
        return policy;
    }
    let delay = if starting {
        HIDDEN_WHILE_STARTING_SECS
    } else {
        HIDDEN_DURING_PLAY_SECS
    };
    let set = policy.hidden_release_secs;
    if set <= 0.0 || set > delay {
        policy.hidden_release_secs = delay;
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(set: f32, starting: bool, free: bool) -> f32 {
        let policy = PacingPolicy {
            hidden_release_secs: set,
            free_hidden_while_playing: free,
            ..PacingPolicy::default()
        };
        let playing = while_playing(policy, starting);
        assert_eq!(playing.unfocused_fps, policy.unfocused_fps);
        assert_eq!(playing.ambient_fps, policy.ambient_fps);
        playing.hidden_release_secs
    }

    #[test]
    fn play_releases_hidden_viewports_and_changes_nothing_else() {
        assert_eq!(
            release(0.0, false, true),
            HIDDEN_DURING_PLAY_SECS,
            "off by default"
        );
        assert_eq!(release(60.0, false, true), HIDDEN_DURING_PLAY_SECS);
        assert_eq!(
            release(0.5, false, true),
            0.5,
            "the user's sooner release stays"
        );
    }

    #[test]
    fn a_game_in_its_own_process_frees_unfocused_viewports() {
        assert!(
            counts_as_shown(true, true, true),
            "the one being used stays"
        );
        assert!(!counts_as_shown(true, false, true));
        assert!(counts_as_shown(true, false, false), "no such game");
        assert!(!counts_as_shown(false, true, false));
    }

    #[test]
    fn a_game_about_to_load_frees_them_at_once() {
        let at_once = release(0.0, true, true);
        assert!(at_once > 0.0, "0 would mean never");
        assert!(at_once < 0.01, "the load waits for it");
    }

    #[test]
    fn switched_off_play_keeps_the_users_setting() {
        for starting in [false, true] {
            assert_eq!(release(0.0, starting, false), 0.0);
            assert_eq!(release(60.0, starting, false), 60.0);
        }
    }
}
