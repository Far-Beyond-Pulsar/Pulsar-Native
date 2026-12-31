//! Where a view's lens shows what: the drawn frame's picture is the scene seen
//! straight, bent by the optics on the view's camera
//! ([`super::render_features::ViewRayMapRegistration`]). Picking looks the way
//! the lens does, and what the editor draws over the finished picture is put
//! where the lens shows it.

use std::fmt;

use glam::{DVec3, Vec2, Vec3};

use super::render_features::ViewRayMap;

/// Steps [`DrawnLens::shown_at`] searches before it gives a point up.
const STEPS: usize = 24;
/// How near a found point must be, in picture sizes: a tenth of a pixel of an
/// 8K picture.
const TOLERANCE: f32 = 1.0e-5;
/// The step the map's slope is measured with.
const SLOPE_STEP: f32 = 1.0e-3;

/// The optics the last frame drew with.
#[derive(Clone)]
pub struct DrawnLens {
    pub(super) map: ViewRayMap,
    /// How much wider than its frame the scene was rendered: the lens shows
    /// nothing past it.
    pub(super) overscan: f32,
}

impl fmt::Debug for DrawnLens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DrawnLens")
            .field("overscan", &self.overscan)
            .finish_non_exhaustive()
    }
}

/// The basis and extents of the view a lens looks through.
#[derive(Clone, Copy, Debug)]
pub(super) struct LensView {
    pub eye: DVec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// Half the picture's width and height: at a distance of 1 for a
    /// perspective view, anywhere for an orthographic one.
    pub half: Vec2,
    pub orthographic: bool,
}

impl DrawnLens {
    /// The place in the straight picture (0 to 1 inside it, from the top left)
    /// that the lens shows at `shown`. Past what was rendered a lens repeats
    /// the rendered edge.
    pub fn seen_at(&self, shown: Vec2) -> Vec2 {
        let reach = 0.5 * self.overscan.max(1.0);
        let seen = Vec2::from_array((self.map)(shown.to_array()));
        (seen - 0.5).clamp(Vec2::splat(-reach), Vec2::splat(reach)) + 0.5
    }

    /// Where the lens shows the place `seen` of the straight picture: the
    /// inverse of [`Self::seen_at`]. `None` where the lens does not show it.
    pub fn shown_at(&self, seen: Vec2) -> Option<Vec2> {
        let map = |at: Vec2| Vec2::from_array((self.map)(at.to_array()));
        let mut at = seen;
        let mut miss = map(at) - seen;
        for _ in 0..STEPS {
            if miss.length() < TOLERANCE {
                return Some(at);
            }
            let across = (map(at + Vec2::X * SLOPE_STEP) - map(at - Vec2::X * SLOPE_STEP))
                / (2.0 * SLOPE_STEP);
            let down = (map(at + Vec2::Y * SLOPE_STEP) - map(at - Vec2::Y * SLOPE_STEP))
                / (2.0 * SLOPE_STEP);
            let slope = glam::Mat2::from_cols(across, down);
            let step = if slope.determinant().abs() > 1.0e-6 {
                slope.inverse() * miss
            } else {
                miss
            };
            // The whole step, or the part of it that comes nearer.
            let nearer = (0..8).find_map(|halvings| {
                let next = at - step * 0.5f32.powi(halvings);
                let left = map(next) - seen;
                (left.length() < miss.length()).then_some((next, left))
            });
            (at, miss) = nearer?;
        }
        (miss.length() < TOLERANCE).then_some(at)
    }

    /// `point` moved across the view, at its depth, so that a camera widened
    /// by the overscan draws it over the finished picture where the lens shows
    /// it. A point the lens does not show stays where the straight view has it.
    pub(super) fn over_picture(&self, point: DVec3, view: &LensView) -> DVec3 {
        let relative = (point - view.eye).as_vec3();
        let depth = relative.dot(view.forward);
        if depth <= 0.0 && !view.orthographic {
            return point;
        }
        let half = if view.orthographic {
            view.half
        } else {
            view.half * depth
        };
        let across = Vec2::new(relative.dot(view.right), -relative.dot(view.up));
        let seen = across / half * 0.5 + 0.5;
        let shown = self.shown_at(seen).unwrap_or(seen);
        let moved = (shown - 0.5) * 2.0 * half * self.overscan.max(1.0) - across;
        point + (view.right * moved.x - view.up * moved.y).as_dvec3()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A lens that shows more of the scene the farther from its centre.
    fn barrel() -> DrawnLens {
        DrawnLens {
            map: Arc::new(|[x, y]| {
                let from = Vec2::new(x - 0.5, y - 0.5);
                (from * (1.0 + 0.6 * from.length_squared()) + 0.5).to_array()
            }),
            overscan: 1.4,
        }
    }

    #[test]
    fn a_shown_place_is_found_back_from_what_it_shows() {
        let lens = barrel();
        for shown in [[0.5, 0.5], [0.0, 0.0], [1.0, 0.3], [0.2, 0.9]].map(Vec2::from_array) {
            let seen = lens.seen_at(shown);
            let found = lens.shown_at(seen).expect("the lens shows it");
            assert!(
                (found - shown).length() < 1.0e-4,
                "{shown} came back as {found}"
            );
        }
        assert!((lens.seen_at(Vec2::ZERO) - Vec2::ZERO).length() > 0.1);
    }

    #[test]
    fn a_place_no_lens_shows_is_not_made_up() {
        // Folds back at the edge: nothing shows what is farther out.
        let lens = DrawnLens {
            map: Arc::new(|[x, y]| [0.5 + 0.4 * (x - 0.5).sin(), y]),
            overscan: 1.0,
        };
        assert!(lens.shown_at(Vec2::new(2.0, 0.5)).is_none());
    }

    #[test]
    fn the_lens_shows_nothing_past_what_was_rendered() {
        let lens = DrawnLens {
            overscan: 1.1,
            ..barrel()
        };
        let seen = lens.seen_at(Vec2::ZERO);
        assert!((seen - Vec2::splat(-0.05)).length() < 1.0e-6, "{seen}");
    }

    /// The widened camera draws the moved point at the place the lens shows
    /// the original at, in both projections.
    #[test]
    fn what_is_drawn_over_the_picture_lands_on_what_the_lens_shows() {
        let lens = barrel();
        for orthographic in [false, true] {
            let view = LensView {
                eye: DVec3::new(1.0e6, 5.0, -3.0),
                forward: -Vec3::Z,
                right: Vec3::X,
                up: Vec3::Y,
                half: Vec2::new(1.6, 0.9),
                orthographic,
            };
            let shown = Vec2::new(0.9, 0.15);
            let depth = 4.0;
            let distance = if orthographic { 1.0 } else { depth };
            let place = |at: Vec2, widened: f32| {
                let from = (at - 0.5) * 2.0 * view.half * widened * distance;
                view.eye + Vec3::new(from.x, -from.y, -depth).as_dvec3()
            };
            let moved = lens.over_picture(place(lens.seen_at(shown), 1.0), &view);
            let expected = place(shown, lens.overscan);
            assert!(
                (moved - expected).length() < 1.0e-3,
                "{moved} is not {expected}"
            );
        }
    }
}
