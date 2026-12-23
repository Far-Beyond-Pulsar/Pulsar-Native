//! Reading a headset through OpenXR (feature `openxr`): the controllers and
//! the head, in the stage, as the rest of this crate takes them.

use glam::{DQuat, DVec2, DVec3, Mat4};
use helio_xr::{ControllerState, TrackingState, WgpuGraphics, XrInput, XrSession};

use crate::controls::Controller;
use crate::{Hand, Hands, Pose};

/// One frame's controllers.
pub struct Controls {
    /// Left and right.
    pub state: [Controller; 2],
    /// Each hand's aim pose in the stage.
    stage: Hands,
}

impl Controls {
    pub fn hands(&self, to_world: impl Fn(Pose) -> Pose) -> Hands {
        let mut hands = Hands::default();
        for hand in Hand::BOTH {
            hands.set(hand, self.stage.get(hand).map(&to_world));
        }
        hands
    }
}

fn pose(matrix: Mat4) -> Pose {
    let (_, rotation, translation) = matrix.to_scale_rotation_translation();
    Pose::new(translation.as_dvec3(), rotation.as_dquat().normalize())
}

/// How far a trigger or grip is pulled: its travel where the controller
/// reports it, else all or nothing from its click.
fn pull(value: f32, clicked: bool) -> f64 {
    if clicked {
        1.0
    } else {
        f64::from(value.clamp(0.0, 1.0))
    }
}

fn controller(state: &ControllerState, hand: usize) -> Controller {
    let stick = [state.left_stick, state.right_stick][hand];
    Controller {
        stick: DVec2::new(f64::from(stick.x), f64::from(stick.y)),
        trigger: pull(state.trigger_value[hand], state.trigger[hand]),
        grip: pull(state.squeeze_value[hand], state.squeeze[hand]),
        primary: state.primary[hand],
        secondary: state.secondary[hand],
        stick_click: state.stick_click[hand],
    }
}

fn aims(tracking: &TrackingState) -> Hands {
    let mut hands = Hands::default();
    for hand in Hand::BOTH {
        let at = hand.index();
        // A profile with no aim pose still has the grip's.
        hands.set(hand, tracking.aims[at].or(tracking.grips[at]).map(pose));
    }
    hands
}

/// The controllers at `time`. A session without focus reads them as let go.
pub fn read(
    input: &mut XrInput,
    session: &XrSession,
    time: openxr::Time,
) -> helio_xr::Result<Controls> {
    let handle: &openxr::Session<WgpuGraphics> = &session.session;
    // A runtime syncs input only to the focused application.
    let state = if session.is_focused() {
        input.sync(handle)?
    } else {
        ControllerState::default()
    };
    let tracking = input.tracking_state(handle, time, &Mat4::IDENTITY)?;
    Ok(Controls {
        state: [controller(&state, 0), controller(&state, 1)],
        stage: aims(&tracking),
    })
}

/// A view's pose in the stage.
pub fn view_pose(view: &openxr::View) -> Pose {
    let turn = view.pose.orientation;
    let at = view.pose.position;
    Pose::new(
        DVec3::new(f64::from(at.x), f64::from(at.y), f64::from(at.z)),
        DQuat::from_xyzw(
            f64::from(turn.x),
            f64::from(turn.y),
            f64::from(turn.z),
            f64::from(turn.w),
        )
        .normalize(),
    )
}

/// The head: between the two eyes, looking as the first does.
pub fn head(views: &[openxr::View]) -> Pose {
    let (left, right) = (view_pose(&views[0]), view_pose(&views[1]));
    Pose::new((left.position + right.position) * 0.5, left.rotation)
}
