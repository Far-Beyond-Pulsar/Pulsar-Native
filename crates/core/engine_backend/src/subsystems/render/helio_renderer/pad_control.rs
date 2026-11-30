//! Game controller input for the editor viewport: what the controller asks
//! for, and what its translation controls drive.
//!
//! The editor reads the device and shapes it (dead zones, response curves)
//! into [`PadInput`], which it publishes in
//! [`CameraInput`](super::core::CameraInput). The render thread applies it
//! once a frame, scaled by the frame's duration, so speeds do not depend on
//! the frame rate. The look stick always turns the camera. The move stick and
//! the triggers fly the camera while nothing movable is selected, and move
//! the selection otherwise ([`PadRouter`]).

use pulsar_scenedb::Entity;

/// Turn rate at full deflection of the look stick, radians per second.
pub const LOOK_YAW_RATE: f32 = 2.6;
/// Pitch rate at full deflection of the look stick, radians per second.
pub const LOOK_PITCH_RATE: f32 = 1.8;
/// How much faster the camera and the selection move with the fast button held.
pub const BOOST: f32 = 3.0;
/// Zoom steps per second at full trigger in an axis-aligned view.
pub const AXIS_VIEW_ZOOM_RATE: f32 = 10.0;
/// How long the translation controls rest before a move of the selection ends
/// (and becomes one undo step), so passing through the centre of the stick
/// does not split one move in two.
pub const MOVE_REST_SECONDS: f32 = 0.15;
/// The selection's speed per metre between it and the camera, so it crosses
/// the screen about as fast near or far; metres per second per metre.
const SELECTION_SPEED_PER_METRE: f64 = 0.6;
/// The selection's speed never falls below this, metres per second.
const SELECTION_MIN_SPEED: f64 = 1.0;

/// How fast the selection moves at full deflection, `distance` metres from
/// the camera (or, for an orthographic view, with that half height).
pub fn selection_speed(distance: f64, boost: bool) -> f64 {
    let speed = (distance * SELECTION_SPEED_PER_METRE).max(SELECTION_MIN_SPEED);
    if boost {
        speed * f64::from(BOOST)
    } else {
        speed
    }
}

/// The controller as of now. Held state, not deltas: it stays until the
/// editor writes another.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadInput {
    /// The controller is the input in use, and this viewport takes it. When
    /// false the rest is ignored and a move in progress ends.
    pub engaged: bool,
    /// The move stick: right and forward, each in -1..1, length at most 1.
    pub move_stick: [f32; 2],
    /// Up (right trigger) less down (left trigger), -1..1.
    pub vertical: f32,
    /// The look stick: turn right and look up, each in -1..1.
    pub look: [f32; 2],
    /// The fast button is held.
    pub boost: bool,
    /// The button that flies the camera while keeping the selection is held.
    pub fly_camera: bool,
    /// The viewport may select and move objects (not while another tool mode
    /// or Play owns it).
    pub edit: bool,
}

impl PadInput {
    /// Whether the move stick or a trigger is deflected.
    pub fn translates(&self) -> bool {
        self.engaged && (self.move_stick != [0.0; 2] || self.vertical != 0.0)
    }

    /// Whether any stick or trigger is deflected.
    pub fn is_active(&self) -> bool {
        self.translates() || (self.engaged && self.look != [0.0; 2])
    }
}

/// A controller button that acts once per press: on the selection, at the
/// crosshair in the middle of the view, or on the edit history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadAction {
    /// Select the object under the crosshair; nothing there clears the
    /// selection.
    Select,
    /// Add the object under the crosshair to the selection, or take it out.
    ToggleSelect,
    /// Revert the move in progress; without one, clear the selection.
    Back,
    /// Undo the last edit; a move in progress ends first and is that edit.
    Undo,
    /// Redo the last undone edit.
    Redo,
}

/// What the move stick and the triggers drive this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadDrive {
    Camera,
    Selection,
    /// Held over from before the target changed: nothing until released.
    Nothing,
}

/// Chooses between the camera and the selection. A stick held while the
/// target changes (selecting something while flying, or deselecting while
/// moving it) drives nothing until it is released, so what was flying the
/// camera does not suddenly fling an object, or the other way round.
#[derive(Debug, Default)]
pub struct PadRouter {
    /// The selection's primary object, when the selection is the target.
    target: Option<Entity>,
    was_translating: bool,
    waits_for_rest: bool,
}

impl PadRouter {
    /// `selection` is the primary object of a selection the controller can
    /// move now, if any; `translating` whether the move stick or a trigger
    /// is deflected.
    pub fn route(&mut self, selection: Option<Entity>, translating: bool) -> PadDrive {
        if selection != self.target {
            self.target = selection;
            self.waits_for_rest |= self.was_translating;
        }
        self.was_translating = translating;
        self.waits_for_rest &= translating;
        match (self.waits_for_rest, self.target) {
            (true, _) => PadDrive::Nothing,
            (false, Some(_)) => PadDrive::Selection,
            (false, None) => PadDrive::Camera,
        }
    }

    /// Ignore the translation controls until they are released.
    pub fn require_rest(&mut self) {
        self.waits_for_rest |= self.was_translating;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{SceneWorldExt, SpawnObject};
    use pulsar_scenedb::World;

    fn an_object(world: &mut World) -> Entity {
        world
            .spawn_object(SpawnObject::new("object").with_id("object"))
            .unwrap()
    }

    #[test]
    fn a_first_push_drives_whatever_is_targeted() {
        let mut world = World::new();
        let object = an_object(&mut world);
        assert_eq!(PadRouter::default().route(None, true), PadDrive::Camera);
        assert_eq!(
            PadRouter::default().route(Some(object), true),
            PadDrive::Selection
        );
    }

    #[test]
    fn a_stick_held_across_a_change_of_target_waits_for_release() {
        let mut world = World::new();
        let object = an_object(&mut world);
        let mut router = PadRouter::default();
        assert_eq!(router.route(None, true), PadDrive::Camera);
        // Selected while flying: the held stick does not move the object.
        assert_eq!(router.route(Some(object), true), PadDrive::Nothing);
        assert_eq!(router.route(Some(object), true), PadDrive::Nothing);
        assert_eq!(router.route(Some(object), false), PadDrive::Selection);
        assert_eq!(router.route(Some(object), true), PadDrive::Selection);
        // Deselected while moving: the camera does not take off.
        assert_eq!(router.route(None, true), PadDrive::Nothing);
        assert_eq!(router.route(None, false), PadDrive::Camera);
    }

    #[test]
    fn rest_can_be_required_without_a_change_of_target() {
        let mut router = PadRouter::default();
        router.route(None, true);
        router.require_rest();
        assert_eq!(router.route(None, true), PadDrive::Nothing);
        assert_eq!(router.route(None, false), PadDrive::Camera);
    }

    #[test]
    fn a_disengaged_controller_asks_for_nothing() {
        let pad = PadInput {
            move_stick: [1.0, 0.0],
            look: [0.0, 1.0],
            ..Default::default()
        };
        assert!(!pad.translates() && !pad.is_active());
    }

    #[test]
    fn the_selection_moves_faster_far_away_and_with_boost() {
        assert_eq!(selection_speed(0.1, false), SELECTION_MIN_SPEED);
        assert_eq!(selection_speed(100.0, false), 60.0);
        assert_eq!(selection_speed(100.0, true), 180.0);
    }
}
