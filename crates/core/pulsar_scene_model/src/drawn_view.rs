//! Where the points of the world are on the screen.
//!
//! [`DrawnView`] is a view as a frame was drawn with it: the camera the renderer
//! really used (the lens's field of view included), not one worked out again from
//! a camera component. The renderer that draws a game publishes its view on the
//! world ([`publish`]) and game code reads it back ([`last_drawn`]), so an answer
//! always fits the picture the player sees.
//!
//! What stands on a point of the world *in* a frame (a marker over an object)
//! takes the view of that frame from the renderer instead
//! (`RenderHostPart::set_view`): the published one is the frame before it.

use std::sync::{Arc, Mutex, PoisonError};

use glam::{DVec3, Mat4, Vec2};
use pulsar_scenedb::World;

/// Nearer the eye's plane than this (metres), a point has no place on screen.
const NEAREST: f32 = 1.0e-4;

/// The view of a drawn frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawnView {
    /// The eye in world space.
    pub eye: DVec3,
    /// World offsets from the eye to clip space, without what a frame is drawn
    /// wider or shifted by (overscan, jitter).
    pub view_proj: Mat4,
    /// The picture's size in pixels.
    pub size: [u32; 2],
}

/// A point of the world as a view shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenPoint {
    /// Across and down the picture, 0 to 1 inside it. For a point behind the
    /// camera only the side is right: a point behind on the right has an `x`
    /// over 0.5.
    pub position: Vec2,
    /// Whether the point is before the camera.
    pub in_front: bool,
}

impl ScreenPoint {
    /// Whether the point is inside the picture. Something may still hide it.
    pub fn on_screen(&self) -> bool {
        let inside = |v: f32| (0.0..=1.0).contains(&v);
        self.in_front && inside(self.position.x) && inside(self.position.y)
    }
}

impl DrawnView {
    /// Where `point` (world space) is in the picture.
    pub fn project(&self, point: DVec3) -> ScreenPoint {
        let clip = self.view_proj * (point - self.eye).as_vec3().extend(1.0);
        // An orthographic view has a `w` of 1 everywhere: nothing is behind it.
        let depth = clip.w.abs().max(NEAREST);
        ScreenPoint {
            position: Vec2::new((clip.x / depth + 1.0) * 0.5, (1.0 - clip.y / depth) * 0.5),
            in_front: clip.w > NEAREST,
        }
    }

    /// `point`'s place in pixels of the picture, from its top left corner.
    pub fn pixels(&self, point: &ScreenPoint) -> Vec2 {
        point.position * Vec2::new(self.size[0] as f32, self.size[1] as f32)
    }
}

/// The world's published view, on an entity of its own. Behind a lock, so that
/// a frame publishes it without writing to the world.
#[derive(Clone, Default)]
struct Published(Arc<Mutex<Option<DrawnView>>>);

fn published(world: &World) -> Option<&Published> {
    world.query::<&Published>().next().map(|(_, view)| view)
}

/// Say what `world`'s game was last drawn with. `false` until
/// [`prepare`] made the place for it.
pub fn publish(world: &World, view: DrawnView) -> bool {
    let Some(place) = published(world) else {
        return false;
    };
    *place.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(view);
    true
}

/// Make the place [`publish`] writes to (once a world).
pub fn prepare(world: &mut World) {
    if published(world).is_none() {
        let entity = world.spawn();
        world.insert(entity, Published::default());
    }
}

/// The view `world`'s game was last drawn with; `None` before its first frame
/// and where nothing draws it (a server).
pub fn last_drawn(world: &World) -> Option<DrawnView> {
    *published(world)?
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    /// Far from the origin, looking down -Z, 90 degrees high, twice as wide.
    fn view() -> DrawnView {
        // The projection's columns: x and y by the tangents, w = -z.
        let mut proj = Mat4::ZERO;
        proj.x_axis.x = 0.5;
        proj.y_axis.y = 1.0;
        proj.z_axis.w = -1.0;
        proj.w_axis.z = 0.1;
        DrawnView {
            eye: DVec3::new(6.0e6, 10.0, 0.0),
            view_proj: proj,
            size: [2000, 1000],
        }
    }

    fn at(x: f64, y: f64, z: f64) -> ScreenPoint {
        let view = view();
        view.project(view.eye + DVec3::new(x, y, z))
    }

    #[test]
    fn a_point_ahead_is_where_the_picture_shows_it() {
        let centre = at(0.0, 0.0, -10.0);
        assert_eq!(centre.position, Vec2::splat(0.5));
        assert!(centre.on_screen());
        // 90 degrees high: 10 m up at 10 m is the top edge, 20 m right the right one.
        let corner = at(10.0, 5.0, -10.0);
        assert_eq!(corner.position, Vec2::new(0.75, 0.25));
        assert_eq!(view().pixels(&corner), Vec2::new(1500.0, 250.0));
    }

    #[test]
    fn outside_and_behind_are_told_apart() {
        let outside = at(50.0, 0.0, -10.0);
        assert!(outside.in_front && !outside.on_screen());
        assert!(outside.position.x > 1.0);
        let behind = at(5.0, 0.0, 10.0);
        assert!(!behind.in_front && !behind.on_screen());
        assert!(behind.position.x > 0.5, "still on the right");
        let above = at(0.0, 5.0, 10.0);
        assert!(above.position.y < 0.5, "still above");
        // In the eye's own plane: no place, but a finite answer.
        let beside = at(1.0, 0.0, 0.0);
        assert!(!beside.in_front && beside.position.is_finite());
    }

    #[test]
    fn nothing_is_behind_an_orthographic_view() {
        let ortho = DrawnView {
            view_proj: Mat4::from_scale(Vec3::new(0.1, 0.1, 1.0)),
            ..view()
        };
        let point = ortho.project(ortho.eye + DVec3::new(5.0, 0.0, 30.0));
        assert_eq!(point.position, Vec2::new(0.75, 0.5));
        assert!(point.on_screen());
    }

    #[test]
    fn a_world_remembers_the_view_last_published() {
        let mut world = World::new();
        assert!(!publish(&world, view()), "no place yet");
        prepare(&mut world);
        prepare(&mut world);
        assert_eq!(world.query::<&Published>().count(), 1);
        assert_eq!(last_drawn(&world), None);
        assert!(publish(&world, view()));
        assert_eq!(last_drawn(&world), Some(view()));
    }
}
