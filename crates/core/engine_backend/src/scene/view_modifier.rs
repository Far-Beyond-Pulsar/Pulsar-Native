//! Changes to the view a frame is drawn from, made after the camera was chosen.
//!
//! A host picks the frame's camera (a pushed one, the view target's, the
//! world's) and then hands its pose here. What a plugin registers changes that
//! pose only: nothing is written to the world, so the camera object, the point
//! of view gameplay sees and the camera choice itself are as they were.

use glam::{DVec3, Vec3};
use pulsar_scenedb::{Entity, World};

/// The view being drawn, for a modifier to change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModifiedView {
    /// World position, metres.
    pub position: DVec3,
    /// Unit view direction.
    pub forward: Vec3,
    /// Unit up of the view.
    pub up: Vec3,
    /// Vertical field of view, radians.
    pub fov_y: f32,
    /// The object the view is from, when a camera object of the world is it.
    pub camera: Option<Entity>,
}

/// One change to the view, registered by a plugin's root.
pub struct ViewModifierRegistration {
    pub origin: &'static str,
    /// Plugin-prefixed. Modifiers apply in the order of their names.
    pub name: &'static str,
    /// Reads the world, changes `view`. Called once for each frame drawn.
    pub apply: fn(&World, &mut ModifiedView),
}

impl pulsar_plugins::Contribution for ViewModifierRegistration {
    const CATEGORY: &'static str = "render.view_modifiers";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewModifierRegistration);

/// Apply every enabled plugin's modifier to `view`.
pub fn modify_view(world: &World, view: &mut ModifiedView) {
    let mut modifiers: Vec<_> = pulsar_plugins::registered::<ViewModifierRegistration>().collect();
    modifiers.sort_unstable_by_key(|modifier| modifier.name);
    for modifier in modifiers {
        (modifier.apply)(world, view);
    }
}
