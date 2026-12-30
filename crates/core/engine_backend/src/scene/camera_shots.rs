//! Which camera a view looks through, what it is mixed from while it blends
//! between two, and when a change of it is a cut.

use pulsar_scenedb::Entity;

/// Which scene camera a view looks through. It travels with the frame's
/// camera to the renderer: a change of it is a camera cut ([`Shots`]), and
/// what is on `object` (its lens, its post-process) is the view's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraIdentity {
    /// The object the camera is on.
    pub object: Entity,
    /// The camera component instance; `None` for an object that is the
    /// camera by itself (`ObjectType::Camera`).
    pub component: Option<Entity>,
}

/// One camera's part in a view that blends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraShare {
    /// The object the camera is on; `None` for a camera that is no object.
    pub object: Option<Entity>,
    /// Its own vertical field of view, radians, before any optics.
    pub fov_y: f32,
    /// Its part of the view. The parts of a view add up to 1.
    pub weight: f32,
}

/// The cameras a view stands between while it blends; empty while it looks
/// through one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraShares([Option<CameraShare>; CameraShares::MAX]);

impl CameraShares {
    /// The most cameras one view is mixed from.
    pub const MAX: usize = 6;

    pub fn is_empty(&self) -> bool {
        self.0[0].is_none()
    }

    pub fn iter(&self) -> impl Iterator<Item = CameraShare> + '_ {
        self.0.iter().flatten().copied()
    }

    /// These shares, or `alone` with all of the view when there are none.
    pub fn or_alone(self, alone: CameraShare) -> Self {
        if !self.is_empty() {
            return self;
        }
        let mut shares = Self::default();
        shares.0[0] = Some(CameraShare {
            weight: 1.0,
            ..alone
        });
        shares
    }

    /// `self` moved `weight` of the way to `to`. A camera on both sides has
    /// one share. Past [`Self::MAX`] the smallest share goes to its neighbour.
    pub fn mixed(self, to: Self, weight: f32) -> Self {
        let mut all: Vec<CameraShare> = Vec::with_capacity(2 * Self::MAX);
        let from = self.iter().map(|share| (share, 1.0 - weight));
        for (share, part) in from.chain(to.iter().map(|share| (share, weight))) {
            let weight = share.weight * part;
            let same =
                |held: &&mut CameraShare| held.object == share.object && held.fov_y == share.fov_y;
            match all.iter_mut().find(same) {
                Some(held) => held.weight += weight,
                None => all.push(CameraShare { weight, ..share }),
            }
        }
        while all.len() > Self::MAX {
            let smallest = (0..all.len())
                .min_by(|&a, &b| all[a].weight.total_cmp(&all[b].weight))
                .unwrap_or(0);
            let gone = all.remove(smallest);
            let heir = smallest.min(all.len() - 1);
            all[heir].weight += gone.weight;
        }
        let mut shares = Self::default();
        for (slot, share) in shares.0.iter_mut().zip(all) {
            *slot = Some(share);
        }
        shares
    }

    /// The field of view of a blend whose own is `fov_y`, with each camera's
    /// optics (`optics`, radians) in place of its own field of view, by its
    /// share.
    pub fn with_optics(&self, fov_y: f32, optics: impl Fn(Option<Entity>) -> Option<f32>) -> f32 {
        self.iter().fold(fov_y, |fov_y, share| {
            let change = optics(share.object).map_or(0.0, |optics| optics - share.fov_y);
            fov_y + share.weight * change
        })
    }
}

/// Counts the shots of a view: each cut starts one. Looking through another
/// camera is a cut, unless the view got there by blending, which is one
/// movement: what the renderer keeps from frame to frame stays good. A cut
/// that game code asks for (`pulsar_scene_model::camera_cuts`) is one always.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shots {
    camera: Option<CameraIdentity>,
    /// The cuts asked for, as the last frame came with them.
    cuts: u64,
    shot: u64,
}

impl Shots {
    /// The shot of a frame seen through `camera`, whose view `is_blending` or
    /// stands still in one camera, with `cuts` asked for by then.
    pub fn follow(&mut self, camera: Option<CameraIdentity>, is_blending: bool, cuts: u64) -> u64 {
        if std::mem::replace(&mut self.cuts, cuts) != cuts {
            self.shot += 1;
        }
        if self.camera != camera {
            self.camera = camera;
            if !is_blending {
                self.shot += 1;
            }
        }
        self.shot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(bits: u64) -> Option<CameraIdentity> {
        Some(CameraIdentity {
            object: Entity::from_bits(bits),
            component: None,
        })
    }

    fn alone(bits: u64, fov_y: f32) -> CameraShares {
        CameraShares::default().or_alone(CameraShare {
            object: Some(Entity::from_bits(bits)),
            fov_y,
            weight: 0.0,
        })
    }

    #[test]
    fn another_camera_is_another_shot_unless_the_view_blended_there() {
        let mut shots = Shots::default();
        let first = shots.follow(camera(1), false, 0);
        assert_eq!(shots.follow(camera(1), false, 0), first, "it only moved");
        assert_eq!(shots.follow(camera(1), true, 0), first);
        assert_eq!(shots.follow(camera(2), true, 0), first, "halfway there");
        assert_eq!(shots.follow(camera(2), false, 0), first, "arrived");
        let back = shots.follow(camera(1), false, 0);
        assert_ne!(back, first, "a cut, also to a camera seen before");
        assert_ne!(shots.follow(None, false, 0), back, "the host's own camera");
    }

    #[test]
    fn a_cut_asked_for_starts_a_shot_of_the_same_camera() {
        let mut shots = Shots::default();
        let first = shots.follow(camera(1), false, 0);
        let second = shots.follow(camera(1), false, 1);
        assert_ne!(second, first, "it jumped");
        assert_eq!(shots.follow(camera(1), false, 1), second, "told once");
        assert_ne!(shots.follow(camera(1), true, 2), second, "also in a blend");
    }

    #[test]
    fn shares_add_up_and_a_camera_has_one() {
        let half = alone(1, 1.0).mixed(alone(2, 2.0), 0.5);
        let back = half.mixed(alone(1, 1.0), 0.5);
        let weights: Vec<_> = back.iter().map(|share| share.weight).collect();
        assert_eq!(weights, [0.75, 0.25]);

        let many = (3..20).fold(back, |shares, n| shares.mixed(alone(n, 1.0), 0.3));
        assert_eq!(many.iter().count(), CameraShares::MAX);
        let sum: f32 = many.iter().map(|share| share.weight).sum();
        assert!((sum - 1.0).abs() < 1e-5, "{sum}");
    }

    #[test]
    fn optics_change_the_field_of_view_by_their_cameras_share() {
        let half = alone(1, 1.0).mixed(alone(2, 2.0), 0.5);
        let lens_on = |bits, fov| {
            move |object: Option<Entity>| (object == Some(Entity::from_bits(bits))).then_some(fov)
        };
        assert_eq!(half.with_optics(1.5, |_| None), 1.5);
        assert_eq!(half.with_optics(1.5, lens_on(2, 0.4)), 0.7);
        assert!((half.with_optics(1.5, |_| Some(0.4)) - 0.4).abs() < 1e-6);
    }
}
