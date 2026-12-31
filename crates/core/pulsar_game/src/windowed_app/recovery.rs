//! A game goes on after its GPU device is lost.
//!
//! The event loop looks for a loss before it does anything else
//! ([`PulsarApp::follow_device_loss`]). It then lets go of all that lives on the
//! device and asks for another, on which it builds the windows' surfaces and
//! renderers again. The scene's GPU copy moves along as the first of those
//! renderers is built (`scene::ensure_gpu_mirror`), from the data SceneDB holds.
//!
//! The driver may need a while to come back. The event loop keeps running
//! meanwhile, with the windows in [`PulsarApp::waiting`], and tries again from
//! time to time. When no device comes, or devices are lost over and over
//! ([`Recovery`]), the game closes with an error in its log.

use super::gpu::GpuError;
use super::gpu_work::{leave_scene_copy, let_go, Panic};
use super::{GameWindow, PulsarApp};
use crate::clock::Instant;
use crate::freecam::FreeCam;
use crate::window::WindowHandle;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::services::device_loss::{DeviceLoss, OUT_OF_GPU_MEMORY};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::Window;

/// How long after a failed try the next one comes.
const TRY_AGAIN: Duration = Duration::from_millis(500);
/// How long a driver gets to come back after a loss.
const RECOVER_WITHIN: Duration = Duration::from_secs(20);
/// More losses than this in [`LOSSES_WITHIN`] are the game's own doing or a dying
/// GPU: another device would be lost too, and each reset disturbs the whole
/// system.
const MAX_LOSSES: usize = 5;
const LOSSES_WITHIN: Duration = Duration::from_secs(120);

/// Whether the game has a device, and when it asks for another.
#[derive(Default)]
pub(super) struct Recovery {
    /// The losses of the last [`LOSSES_WITHIN`].
    losses: Vec<Instant>,
    /// The last loss came from the graphics card's memory running out.
    out_of_memory: bool,
    state: State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    /// The windows are on a device, or none has opened yet.
    #[default]
    Drawing,
    /// Lost at `since`; the next device is asked for at `next`.
    Lost {
        since: Instant,
        next: Instant,
    },
    GivenUp,
}

/// What the event loop does about its device.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Draw,
    AskForDevice,
    WaitUntil(Instant),
    Close,
}

impl Recovery {
    /// The windows' device was lost. One that goes before the windows are on it
    /// is a failed try ([`Self::failed`]) of the same loss.
    fn lost(&mut self, now: Instant) {
        if self.state != State::Drawing {
            return;
        }
        self.losses.retain(|at| now - *at < LOSSES_WITHIN);
        self.losses.push(now);
        self.state = if self.losses.len() > MAX_LOSSES {
            State::GivenUp
        } else {
            State::Lost {
                since: now,
                next: now,
            }
        };
    }

    fn step(&self, now: Instant) -> Step {
        match self.state {
            State::Drawing => Step::Draw,
            State::Lost { next, .. } if next > now => Step::WaitUntil(next),
            State::Lost { .. } => Step::AskForDevice,
            State::GivenUp => Step::Close,
        }
    }

    /// There was no device, or it was not enough to draw on.
    fn failed(&mut self, now: Instant) {
        if let State::Lost { since, .. } = self.state {
            self.state = if now - since > RECOVER_WITHIN {
                State::GivenUp
            } else {
                State::Lost {
                    since,
                    next: now + TRY_AGAIN,
                }
            };
        }
    }

    /// No device was asked for in the background, so that time does not count.
    pub(super) fn back_in_foreground(&mut self, now: Instant) {
        if let State::Lost { .. } = self.state {
            self.state = State::Lost {
                since: now,
                next: now,
            };
        }
    }

    fn recovered(&mut self) {
        self.state = State::Drawing;
    }

    /// Whether windows wait for a device ([`PulsarApp::waiting`]).
    pub(super) fn is_waiting(&self) -> bool {
        self.state != State::Drawing
    }

    /// What the player is told when the game closes for it.
    fn why_closed(&self) -> &'static str {
        if self.out_of_memory {
            OUT_OF_GPU_MEMORY
        } else {
            "The graphics driver stopped, and did not come back or stopped again and again."
        }
    }

    fn has_lost_lately(&self) -> bool {
        !self.losses.is_empty()
    }
}

/// Why the windows are not on a new device yet.
#[derive(Debug, thiserror::Error)]
enum RecoveryError {
    #[error("no surface to find a GPU with: {0}")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error("the new device was lost too")]
    LostAgain,
    #[error("building the windows on it panicked")]
    Panicked,
}

/// A window without what lives on a device, to build it again on another.
pub(super) struct WaitingWindow {
    pub(super) handle: WindowHandle,
    pub(super) window: Arc<Window>,
    pub(super) freecam: FreeCam,
    pub(super) editor_mode: bool,
}

impl GameWindow {
    /// Drop what of the window lives on its device, one by one, as each of these
    /// drops can panic when the device is lost. Answers the rest of the window
    /// and the first panic.
    pub(super) fn leave_device(self) -> (WaitingWindow, Option<Panic>) {
        let GameWindow {
            handle,
            window,
            surface,
            device,
            queue,
            renderer,
            scene_target,
            output,
            runtime,
            mut freecam,
            editor_mode,
            ..
        } = self;
        // No key reaches it while the window waits.
        freecam.forget_keys();
        // The surface after the renderer: textures and command buffers of the
        // frame that was lost can still hold its image.
        let panics = [
            let_go(|| drop((runtime, output, scene_target))),
            let_go(|| drop(renderer)),
            let_go(|| drop(queue)),
            let_go(|| drop(surface)),
            let_go(|| drop(device)),
        ];
        let window = WaitingWindow {
            handle,
            window,
            freecam,
            editor_mode,
        };
        (window, panics.into_iter().flatten().next())
    }
}

impl PulsarApp {
    /// Replace a lost device. False while there is none to draw on, and when the
    /// game closes for it.
    pub(super) fn follow_device_loss(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let now = Instant::now();
        if self.gpu.is_lost() {
            tracing::warn!("GPU device lost; making another and rebuilding the game's windows");
            let ran_out = self.gpu.loss().is_some_and(DeviceLoss::ran_out_of_memory);
            self.recovery.out_of_memory = ran_out;
            self.recovery.lost(now);
            self.leave_lost_device();
        }
        match self.recovery.step(now) {
            Step::Draw => {}
            Step::AskForDevice => {
                if let Err(error) = self.try_new_device() {
                    tracing::warn!("The game has no GPU device yet: {error}");
                    event_loop.set_control_flow(ControlFlow::Poll);
                    return false;
                }
                tracing::info!(
                    windows = self.windows.len(),
                    "The game has a GPU device again"
                );
            }
            Step::WaitUntil(at) => {
                event_loop.set_control_flow(ControlFlow::WaitUntil(at));
                return false;
            }
            Step::Close => {
                tracing::error!(
                    "The GPU device does not come back or is lost over and over ({} times in {} s): closing the game",
                    self.recovery.losses.len(),
                    LOSSES_WITHIN.as_secs()
                );
                crate::crash_report::cannot_draw(self.recovery.why_closed());
                event_loop.exit();
                return false;
            }
        }
        // A tick that panicked on the lost device takes its thread along, and
        // the game would be drawn but stand still.
        let tick_ended = (self.ecs_thread.as_ref()).is_some_and(|thread| thread.is_finished());
        if tick_ended && self.recovery.has_lost_lately() {
            tracing::error!("The tick thread ended with a lost GPU device: closing the game");
            event_loop.exit();
            return false;
        }
        true
    }

    /// Let go of all that the app has on a lost device.
    fn leave_lost_device(&mut self) {
        leave_scene_copy(&self.scene_store);
        for (_, window) in self.windows.drain() {
            self.waiting.push(window.leave_device().0);
        }
        self.gpu.leave_device();
    }

    fn try_new_device(&mut self) -> Result<(), RecoveryError> {
        // A new renderer fills the scene's GPU copy. No tick writes the scene
        // before a copy that broke with the device is gone.
        let scene = self.scene_store.clone();
        let _turn = scene.turn();
        let built = std::panic::catch_unwind(AssertUnwindSafe(|| self.rebuild_windows()))
            .unwrap_or(Err(RecoveryError::Panicked));
        if built.is_ok() {
            self.recovery.recovered();
        } else {
            self.leave_lost_device();
            self.recovery.failed(Instant::now());
        }
        built
    }

    /// Make a device and, on it, the windows that wait for one.
    fn rebuild_windows(&mut self) -> Result<(), RecoveryError> {
        let Some(first) = self.waiting.last() else {
            // The next window that opens makes the device.
            return Ok(());
        };
        let probe = self.gpu.instance.create_surface(first.window.clone())?;
        self.gpu.ensure_device(&probe)?;
        drop(probe);
        // The engine's own handle on the old device goes here, where a panic of
        // its drop does not take a new window with it.
        let (device, queue) = (self.gpu.device(), self.gpu.queue());
        let_go(|| {
            engine_backend::services::render_runtimes::global()
                .offer_device((*device).clone(), (*queue).clone());
        });
        while let Some(next) = self.waiting.last() {
            let mut window = GameWindow::new(
                next.handle,
                next.window.clone(),
                &self.gpu,
                next.editor_mode,
                &self.scene_store,
            );
            // Not every call says so when the device goes meanwhile.
            if self.gpu.is_lost() {
                window.leave_device();
                return Err(RecoveryError::LostAgain);
            }
            if let Some(next) = self.waiting.pop() {
                window.freecam = next.freecam;
                // It may have changed while the window waited.
                window.focused = next.window.has_focus();
                window.window.request_redraw();
                self.windows.insert(next.handle, window);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOMENT: Duration = Duration::from_millis(1);

    #[test]
    fn a_device_is_asked_for_at_once_and_then_from_time_to_time() {
        let mut recovery = Recovery::default();
        let start = Instant::now();
        assert_eq!(recovery.step(start), Step::Draw);
        assert!(!recovery.is_waiting());

        recovery.lost(start);
        assert_eq!(recovery.step(start), Step::AskForDevice);
        recovery.failed(start);
        assert!(recovery.is_waiting());
        let next = start + TRY_AGAIN;
        assert_eq!(recovery.step(next - MOMENT), Step::WaitUntil(next));
        assert_eq!(recovery.step(next), Step::AskForDevice);
        recovery.recovered();
        assert_eq!(recovery.step(next), Step::Draw);
        assert!(!recovery.is_waiting() && recovery.has_lost_lately());
    }

    #[test]
    fn a_device_that_does_not_come_back_closes_the_game() {
        let mut recovery = Recovery::default();
        let start = Instant::now();
        recovery.lost(start);
        recovery.failed(start + RECOVER_WITHIN);
        assert_eq!(
            recovery.step(start + RECOVER_WITHIN + TRY_AGAIN),
            Step::AskForDevice
        );
        recovery.failed(start + RECOVER_WITHIN + TRY_AGAIN);
        assert_eq!(
            recovery.step(start + RECOVER_WITHIN + TRY_AGAIN),
            Step::Close
        );
        assert_ne!(recovery.why_closed(), OUT_OF_GPU_MEMORY);
        recovery.out_of_memory = true;
        assert_eq!(recovery.why_closed(), OUT_OF_GPU_MEMORY);
        // For good.
        recovery.lost(start + RECOVER_WITHIN * 2);
        assert_eq!(recovery.step(start + RECOVER_WITHIN * 2), Step::Close);
    }

    #[test]
    fn devices_lost_over_and_over_close_the_game() {
        let mut recovery = Recovery::default();
        let start = Instant::now();
        let mut at = start;
        // Far enough apart: any number of them.
        for _ in 0..MAX_LOSSES * 3 {
            recovery.lost(at);
            assert_eq!(recovery.step(at), Step::AskForDevice);
            recovery.recovered();
            at += LOSSES_WITHIN / MAX_LOSSES as u32;
        }
        let mut recovery = Recovery::default();
        for _ in 0..MAX_LOSSES {
            recovery.lost(at);
            assert_eq!(recovery.step(at), Step::AskForDevice);
            recovery.recovered();
            at += MOMENT;
        }
        recovery.lost(at);
        assert_eq!(recovery.step(at), Step::Close);
    }

    /// New devices that go before the windows are on them are tries of one loss:
    /// the driver has all of its time, and no more.
    #[test]
    fn new_devices_lost_too_are_tries_of_the_same_loss() {
        let mut recovery = Recovery::default();
        let start = Instant::now();
        recovery.lost(start);
        let mut at = start;
        while at <= start + RECOVER_WITHIN {
            assert_eq!(recovery.step(at), Step::AskForDevice);
            recovery.lost(at);
            recovery.failed(at);
            at += TRY_AGAIN;
        }
        assert_eq!(recovery.losses.len(), 1);
        recovery.failed(at);
        assert_eq!(recovery.step(at), Step::Close);
    }

    #[test]
    fn the_time_in_the_background_does_not_count() {
        let mut recovery = Recovery::default();
        let start = Instant::now();
        recovery.lost(start);
        recovery.failed(start);
        let back = start + RECOVER_WITHIN * 2;
        recovery.back_in_foreground(back);
        assert_eq!(recovery.step(back), Step::AskForDevice);
        recovery.failed(back);
        assert_eq!(recovery.step(back + TRY_AGAIN), Step::AskForDevice);
        recovery.recovered();
        recovery.back_in_foreground(back);
        assert_eq!(recovery.step(back), Step::Draw);
    }
}
