//! What the headset's session and the editor tell each other. Both sides copy
//! in and out under short locks: neither waits on the other's frame.

use std::sync::Arc;

use glam::DVec2;
use parking_lot::Mutex;
use pulsar_vr::controls::{VrAction, VrInput};
use pulsar_vr::{Handedness, Hands, Pose};
use pulsar_vr_overlay::OverlayFrame;

/// The headset's latest frame, in level space.
#[derive(Clone, Copy, Debug)]
pub struct Tracking {
    pub head: Pose,
    /// Where each controller aims from: -Z along its pointer.
    pub hands: Hands,
    /// The dominant trigger and grip are held.
    pub trigger: bool,
    pub grab: bool,
    /// The dominant stick's push for scrolling a pointed-at panel, -1..=1.
    pub scroll: f64,
    /// Flying, so nothing is being pointed at on purpose.
    pub moving: bool,
    /// The quick menu is held open (`VrInput::menu`), with the dominant
    /// stick while it is.
    pub menu: bool,
    pub menu_stick: DVec2,
}

#[derive(Default)]
struct Shared {
    tracking: Option<Tracking>,
    /// Presses the editor has not taken, oldest first.
    actions: Vec<VrAction>,
    overlay: Option<Arc<OverlayFrame>>,
    handedness: Handedness,
}

/// An editor that stopped taking presses does not collect them forever.
const MOST_ACTIONS: usize = 64;

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    tracking: None,
    actions: Vec::new(),
    overlay: None,
    handedness: Handedness::Right,
});

/// The latest tracked frame; `None` while no session draws.
pub fn tracking() -> Option<Tracking> {
    SHARED.lock().tracking
}

/// The presses since the last call.
pub fn take_actions() -> Vec<VrAction> {
    std::mem::take(&mut SHARED.lock().actions)
}

/// What to draw in both eyes besides the level. Points following a hand are
/// placed with that hand's newest pose each headset frame, so what a hand
/// holds never trails it, however slowly this is called.
pub fn set_overlay(frame: Option<Arc<OverlayFrame>>) {
    SHARED.lock().overlay = frame;
}

/// Which hand points.
pub fn set_handedness(handedness: Handedness) {
    SHARED.lock().handedness = handedness;
}

pub(crate) fn handedness() -> Handedness {
    SHARED.lock().handedness
}

pub(crate) fn overlay() -> Option<Arc<OverlayFrame>> {
    SHARED.lock().overlay.clone()
}

/// The session's side: this frame's tracking and presses.
pub(crate) fn publish(tracking: Tracking, input: &VrInput) {
    let mut shared = SHARED.lock();
    shared.tracking = Some(tracking);
    shared.actions.extend_from_slice(&input.actions);
    let spare = shared.actions.len().saturating_sub(MOST_ACTIONS);
    shared.actions.drain(..spare);
}

/// The session ended: nothing is tracked and nothing waits.
pub(crate) fn clear() {
    let mut shared = SHARED.lock();
    shared.tracking = None;
    shared.actions.clear();
    shared.overlay = None;
}

/// A stick's push as the editor's fly input.
pub(crate) fn is_moving(fly: DVec2, rise: f64) -> bool {
    fly != DVec2::ZERO || rise != 0.0
}
