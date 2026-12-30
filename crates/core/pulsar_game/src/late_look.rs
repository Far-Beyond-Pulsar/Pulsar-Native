//! The look the frame applies late.
//!
//! The camera shows what the last simulation tick wrote, so a mouse movement
//! that arrives after that tick (up to a tick, a few milliseconds) is not in the
//! picture. The standard remedy (another engine's late camera update, the VR runtimes'
//! late-latched head pose) is to read the newest input at the last moment before
//! the camera goes into the frame's uniforms and turn the view by it, as a
//! rotation over the simulated pose.
//!
//! Here the frame never writes the world. It asks the plugins what the motion
//! no tick has consumed yet will turn the view by
//! ([`engine_backend::scene::game_hooks::pending_view_turn`]: the input
//! plugin says what value the look action takes for that motion, the character
//! plugin what that value turns its control rotation by) and gives the
//! camera selection that rotation ([`crate::camera_selection::turned_rig`]).
//! The next tick takes the same motion from the sampler and applies it through
//! its own look path, by the same rules, so the world reaches the view the frame
//! showed and the motion is counted once: [`PointerSampler`]'s totals, read in a
//! turn with the scene that no tick starts in ([`crate::frame_turn`]), make "not
//! consumed yet" exact.

use crate::frame_turn::FrameTurn;
use crate::pointer::PointerSampler;

/// The pointer motion the world the frame reads in `turn` lacks (device counts, x
/// right and y down): what no finished tick has applied. `None` when no tick loop
/// consumes the sampler, or when a tick runs beside the frame, which may have
/// applied it already.
pub fn pending_motion(pointer: &PointerSampler, turn: &FrameTurn) -> Option<[f32; 2]> {
    turn.is_between_ticks()
        .then(|| pointer.unapplied_motion())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn captured() -> std::sync::Arc<PointerSampler> {
        let sampler = PointerSampler::new();
        sampler.set_captured(true);
        sampler.attach_tick_consumer();
        sampler
    }

    fn add(sampler: &PointerSampler, dx: f64, dy: f64) {
        sampler.add_motion(dx, dy, crate::latency::stamp());
    }

    /// Motion is unapplied from the moment it arrives until the tick that took it
    /// ends, and counted by no frame after that: once, never twice, never lost.
    #[test]
    fn motion_is_pending_until_the_tick_that_took_it_ends() {
        let sampler = captured();
        assert_eq!(sampler.unapplied_motion(), Some([0.0, 0.0]));
        add(&sampler, 5.0, -2.0);
        assert_eq!(sampler.unapplied_motion(), Some([5.0, -2.0]));

        sampler.begin_tick();
        let sample = sampler.drain().expect("the tick takes it");
        assert_eq!((sample.dx, sample.dy), (5.0, -2.0));
        // Taken but not yet in the world: still pending, and a tick is running.
        assert_eq!(sampler.unapplied_motion(), Some([5.0, -2.0]));
        assert!(!sampler.wait_for_idle_tick(Duration::from_micros(200)));
        add(&sampler, 1.0, 1.0);
        sampler.end_tick();

        // What arrived during the tick is pending, what the tick took is not.
        assert_eq!(sampler.unapplied_motion(), Some([1.0, 1.0]));
        assert!(sampler.wait_for_idle_tick(Duration::ZERO));
        sampler.begin_tick();
        let next = sampler.drain().unwrap();
        assert_eq!((next.dx, next.dy), (1.0, 1.0));
        sampler.end_tick();
        assert_eq!(sampler.unapplied_motion(), Some([0.0, 0.0]));
    }

    #[test]
    fn nothing_is_pending_without_a_tick_that_consumes_it() {
        let sampler = PointerSampler::new();
        sampler.set_captured(true);
        add(&sampler, 4.0, 4.0);
        assert_eq!(sampler.unapplied_motion(), None);
    }

    #[test]
    fn releasing_the_cursor_forgets_the_pending_motion() {
        let sampler = captured();
        add(&sampler, 4.0, 4.0);
        sampler.set_captured(false);
        sampler.set_captured(true);
        assert_eq!(sampler.unapplied_motion(), Some([0.0, 0.0]));
        assert!(sampler.drain().is_none());
    }
}
