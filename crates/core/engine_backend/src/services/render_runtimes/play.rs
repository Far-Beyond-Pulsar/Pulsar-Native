//! Video memory while a game plays in the editor (#2349).
//!
//! The game has a renderer of its own on the editor's device, so a viewport
//! the Game tab covers would hold a second copy of the scene's GPU data for
//! nothing. While [`PlayHold`] is held, a hidden viewport frees its
//! renderer's GPU resources soon after it was hidden, whatever
//! `viewport.hidden_release_seconds` says, and builds them again when it is
//! shown, or once the game stopped. A viewport that is shown beside the game
//! keeps drawing as before.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::{global, PacingPolicy};

/// How long a viewport stays hidden during Play before it is freed: long
/// enough for the dock to settle which tab is in front.
const HIDDEN_DURING_PLAY_SECS: f32 = 1.0;

static PLAYING: AtomicUsize = AtomicUsize::new(0);

/// A game is playing in the editor, for as long as this is held.
#[must_use]
pub struct PlayHold(());

/// Say that a game plays in the editor until the returned hold drops.
pub fn hold_for_play() -> PlayHold {
    PLAYING.fetch_add(1, Ordering::AcqRel);
    global().wake();
    PlayHold(())
}

impl Drop for PlayHold {
    fn drop(&mut self) {
        PLAYING.fetch_sub(1, Ordering::AcqRel);
        global().wake();
    }
}

/// `policy` as it applies now.
pub(super) fn applied(policy: PacingPolicy) -> PacingPolicy {
    if PLAYING.load(Ordering::Acquire) == 0 {
        policy
    } else {
        while_playing(policy)
    }
}

/// `policy` during Play: hidden viewports are released, sooner if the setting
/// already releases them sooner.
fn while_playing(mut policy: PacingPolicy) -> PacingPolicy {
    let set = policy.hidden_release_secs;
    if set <= 0.0 || set > HIDDEN_DURING_PLAY_SECS {
        policy.hidden_release_secs = HIDDEN_DURING_PLAY_SECS;
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_releases_hidden_viewports_and_changes_nothing_else() {
        let release = |set: f32| {
            let policy = PacingPolicy {
                hidden_release_secs: set,
                ..PacingPolicy::default()
            };
            let playing = while_playing(policy);
            assert_eq!(playing.unfocused_fps, policy.unfocused_fps);
            assert_eq!(playing.ambient_fps, policy.ambient_fps);
            playing.hidden_release_secs
        };
        assert_eq!(release(0.0), HIDDEN_DURING_PLAY_SECS, "off by default");
        assert_eq!(release(60.0), HIDDEN_DURING_PLAY_SECS);
        assert_eq!(release(0.5), 0.5, "the user's sooner release stays");
    }
}
