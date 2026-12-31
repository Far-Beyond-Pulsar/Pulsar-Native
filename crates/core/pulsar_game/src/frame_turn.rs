//! A frame of the game's window draws the world as one tick left it.
//!
//! The frame reads its camera first and the objects later, up to the upload. The
//! tick runs beside it on a thread of its own. A tick that writes the world in
//! between would put the objects a tick ahead of their camera, and what the
//! camera follows would jump for that frame.
//!
//! So the frame's turn with the scene (`engine_backend::scene::lock`, "Turns")
//! begins before it reads the camera, and it begins between two ticks: a tick
//! starts in a turn of its own, so none starts while the frame has this one. The
//! turn ends where the frame has read its last of the scene, and the rest of the
//! frame runs beside the next tick.
//!
//! The frame waits for a running tick to end before it takes the turn, never
//! while it has it: the tick needs turns for its phases. A tick that does not end
//! in time is not waited for. The frame then draws the world between two of its
//! phases, as the lock's turns give it, and shows no motion ahead of that tick
//! ([`crate::late_look`]).

use crate::pointer::PointerSampler;
use engine_backend::scene::lock::SceneTurn;
use std::time::Duration;

/// How long the frame waits for a running tick to end. The tick costs a fraction
/// of a millisecond.
const TICK_WAIT: Duration = Duration::from_millis(2);
/// Turns taken, when a tick starts between the wait and the turn, before the
/// frame goes on beside one.
const ATTEMPTS: usize = 3;

/// A frame's turn with the scene, over when dropped.
pub struct FrameTurn {
    _turn: SceneTurn,
    between_ticks: bool,
}

impl FrameTurn {
    /// Take the turn `begin` answers (`SceneRenderer::begin_frame`) between two
    /// ticks of the loop that drains `ticks`, or during one that does not end.
    pub fn take(ticks: &PointerSampler, begin: impl Fn() -> SceneTurn) -> Self {
        for _ in 1..ATTEMPTS {
            if !ticks.wait_for_idle_tick(TICK_WAIT) {
                break;
            }
            let turn = Self::begun(ticks, &begin);
            if turn.between_ticks {
                return turn;
            }
        }
        Self::begun(ticks, &begin)
    }

    fn begun(ticks: &PointerSampler, begin: impl Fn() -> SceneTurn) -> Self {
        Self {
            _turn: begin(),
            // Read with the turn held: a tick starts only in one.
            between_ticks: !ticks.tick_is_running(),
        }
    }

    /// Whether the world is as a finished tick left it, for all of this turn.
    pub fn is_between_ticks(&self) -> bool {
        self.between_ticks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tick::TickLoop;
    use engine_backend::scene::lock::SceneLockExt as _;
    use pulsar_core::TickMode;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    /// The real loop, with a tick that writes in its input flush and again in its
    /// systems, beside frames that read both, wait and read again.
    #[test]
    fn a_frame_beside_the_running_loop_sees_one_tick() {
        const FRAMES: usize = 200;
        let mut game = TickLoop::new(
            TickMode::Fixed {
                dt: Duration::from_micros(500),
            },
            1,
        );
        let ticks = PointerSampler::new();
        ticks.set_captured(true);
        game.set_pointer_sampler(ticks.clone());
        let written = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let input = written.clone();
        let _moved = game
            .events
            .bus()
            .subscribe(move |_: &pulsar_events::builtin::MouseMoved| {
                input[0].store(input[1].load(Ordering::Acquire) + 1, Ordering::Release);
            });
        let (systems, mouse) = (written.clone(), ticks.clone());
        game.schedule.add_system("moves everything", move |_, _| {
            systems[1].fetch_add(1, Ordering::AcqRel);
            // For the next tick's input.
            mouse.add_motion(1.0, 0.0, crate::latency::stamp());
        });
        ticks.add_motion(1.0, 0.0, crate::latency::stamp());
        let (scene, running) = (game.scene_store.clone(), game.running_flag.clone());
        let looping = std::thread::spawn(move || game.run_blocking());
        while written[1].load(Ordering::Acquire) == 0 {
            std::thread::yield_now();
        }

        let read = || [0, 1].map(|at: usize| written[at].load(Ordering::Acquire));
        let (mut frames, mut whole, mut torn) = (0, 0, 0);
        // A loaded machine gives the loop fewer turns: take frames until it
        // has had enough of them, or gets none for so long that it has stopped.
        let patience = std::time::Instant::now() + Duration::from_secs(30);
        while frames < FRAMES || (read()[1] <= 50 && std::time::Instant::now() < patience) {
            frames += 1;
            let turn = FrameTurn::take(&ticks, || scene.turn());
            if turn.is_between_ticks() {
                let camera = read();
                std::thread::sleep(Duration::from_millis(1));
                whole += 1;
                torn += usize::from(camera[0] != camera[1] || read() != camera);
            }
        }
        running.store(false, Ordering::SeqCst);
        looping.join().expect("the loop ends");
        assert!(written[1].load(Ordering::Acquire) > 50, "the loop ran");
        assert!(whole > frames / 2, "{whole} frames fell between two ticks");
        assert_eq!(torn, 0, "of {whole} frames, those that saw two ticks");
    }

    #[test]
    fn a_tick_that_does_not_end_is_not_waited_for_and_shows_no_motion() {
        let dt = Duration::from_millis(1);
        let scene = TickLoop::new(TickMode::Fixed { dt }, 1).scene_store.clone();
        let ticks = PointerSampler::new();
        ticks.set_captured(true);
        ticks.attach_tick_consumer();
        ticks.add_motion(2.0, 0.0, crate::latency::stamp());
        ticks.begin_tick();
        let turn = FrameTurn::take(&ticks, || scene.turn());
        assert!(!turn.is_between_ticks());
        assert_eq!(crate::late_look::pending_motion(&ticks, &turn), None);
        drop(turn);

        ticks.end_tick();
        let turn = FrameTurn::take(&ticks, || scene.turn());
        assert!(turn.is_between_ticks());
        // That tick took nothing: the motion is still to come.
        assert_eq!(
            crate::late_look::pending_motion(&ticks, &turn),
            Some([2.0, 0.0])
        );
    }
}
