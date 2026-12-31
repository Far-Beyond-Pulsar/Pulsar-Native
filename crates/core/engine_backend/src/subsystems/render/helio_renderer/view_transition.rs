//! A world's fade and dissolve (`pulsar_scene_model::view_transition`) as a
//! frame draws them: the pass's payload, and the one frame of the outgoing
//! view a dissolve starts from.

use pulsar_scene_model::view_transition::ViewTransition;

use super::{FrameProjection, FrameView};

/// What one renderer remembers to start a dissolve.
#[derive(Default)]
pub(super) struct OutgoingView {
    /// The `hold` of the dissolve running, if any.
    held: Option<u64>,
    /// The view of the last frame a dissolve could start from.
    last: Option<FrameView>,
}

impl OutgoingView {
    /// The view this frame draws, and what the pass does over it. The first
    /// frame of a dissolve draws the view shown before, so that the image the
    /// pass holds is the outgoing one.
    ///
    /// A headset eye and a tile of a larger picture have no dissolve (one held
    /// image per renderer); the fade is theirs too.
    pub(super) fn frame(
        &mut self,
        mut transition: ViewTransition,
        view: FrameView,
    ) -> (FrameView, helio_frame_api::view::ViewTransition) {
        let whole = view.crop.is_none() && !matches!(view.projection, FrameProjection::Eye { .. });
        if !whole {
            transition.dissolve = 0.0;
        }
        let mut drawn = view;
        if transition.dissolve > 0.0 {
            if self.held != Some(transition.hold) {
                self.held = Some(transition.hold);
                drawn = self.last.unwrap_or(view);
                drawn.aspect = view.aspect;
            }
        } else {
            self.held = None;
        }
        if whole {
            self.last = Some(drawn);
        }
        let pass = helio_frame_api::view::ViewTransition {
            fade_color: transition.fade_color,
            fade: transition.fade,
            dissolve: transition.dissolve,
            hold: transition.hold,
        };
        (drawn, pass)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64) -> FrameView {
        FrameView {
            eye: glam::DVec3::new(x, 0.0, 0.0),
            coordinate_space: None,
            identity: None,
            blend: Default::default(),
            cuts: 0,
            forward: glam::Vec3::NEG_Z,
            up: glam::Vec3::Y,
            aspect: 1.5,
            projection: FrameProjection::Orthographic { half_height: 1.0 },
            crop: None,
        }
    }

    fn dissolve(hold: u64, dissolve: f32) -> ViewTransition {
        ViewTransition {
            hold,
            dissolve,
            ..Default::default()
        }
    }

    #[test]
    fn a_dissolve_starts_on_the_view_shown_before_then_follows_the_new_one() {
        let mut outgoing = OutgoingView::default();
        let mut eye = |transition, view| outgoing.frame(transition, view).0.eye.x;
        assert_eq!(eye(ViewTransition::default(), at(1.0)), 1.0);
        assert_eq!(eye(dissolve(7, 1.0), at(2.0)), 1.0, "the outgoing view");
        assert_eq!(eye(dissolve(7, 0.9), at(2.0)), 2.0);
        assert_eq!(eye(dissolve(7, 0.1), at(3.0)), 3.0);
        assert_eq!(eye(dissolve(8, 1.0), at(4.0)), 3.0, "a new dissolve");
        assert_eq!(eye(dissolve(8, 0.0), at(4.0)), 4.0);
        assert_eq!(eye(dissolve(8, 1.0), at(5.0)), 4.0, "started again");
    }

    #[test]
    fn a_first_frame_and_a_tile_start_no_dissolve() {
        let mut outgoing = OutgoingView::default();
        assert_eq!(outgoing.frame(dissolve(1, 1.0), at(2.0)).0.eye.x, 2.0);
        let mut tile = at(9.0);
        tile.crop = Some(super::super::FrameCrop {
            full_size: [8, 8],
            origin: [0, 0],
            tile_size: [4, 4],
        });
        let (view, pass) = outgoing.frame(dissolve(2, 1.0), tile);
        assert_eq!((view.eye.x, pass.dissolve), (9.0, 0.0));
    }
}
