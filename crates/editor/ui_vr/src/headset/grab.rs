//! Moving the selection with the dominant hand's grip, like holding it at the
//! end of the pointer: it follows the point as far along the hand's ray as it
//! was taken, so both moving and turning the hand carry it.

use glam::DVec3;
use pulsar_vr::Ray;

/// How far along the ray the selection is held when the grip closes on
/// nothing, metres.
const EMPTY_REACH: f64 = 1.5;
/// A hand this still moves nothing, metres: tracking shakes.
const STILL: f64 = 5e-4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GrabStep {
    /// Move the selection this far.
    Move(DVec3),
    /// The grip opened: the move is done.
    End,
}

#[derive(Default)]
pub(crate) struct RayGrab {
    /// How far along the ray, where that was last, and whether it has moved.
    held: Option<(f64, DVec3, bool)>,
    /// The grip has not opened since it last closed, so it takes nothing.
    closed: bool,
}

impl RayGrab {
    pub fn is_holding(&self) -> bool {
        self.held.is_some()
    }

    /// One frame. `may_take`: the pointer is free to take the selection (not
    /// on a panel). `object`: how far along `ray` the first object is.
    pub fn update(
        &mut self,
        grip: bool,
        may_take: bool,
        ray: Option<Ray>,
        object: Option<f64>,
    ) -> Option<GrabStep> {
        if !grip {
            self.closed = false;
            let (.., moved) = self.held.take()?;
            return moved.then_some(GrabStep::End);
        }
        let first = !std::mem::replace(&mut self.closed, true);
        let ray = ray?;
        match &mut self.held {
            Some((reach, last, moved)) => {
                let now = ray.at(*reach);
                let delta = now - *last;
                if delta.length() < STILL {
                    return None;
                }
                *last = now;
                *moved = true;
                Some(GrabStep::Move(delta))
            }
            None => {
                if first && may_take {
                    let reach = object.unwrap_or(EMPTY_REACH);
                    self.held = Some((reach, ray.at(reach), false));
                }
                None
            }
        }
    }

    /// Give up the move, until the grip opens and closes again.
    pub fn cancel(&mut self) {
        self.held = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ray(x: f64, direction: DVec3) -> Ray {
        Ray {
            origin: DVec3::new(x, 0.0, 0.0),
            direction: direction.normalize(),
        }
    }

    #[test]
    fn what_is_held_follows_the_point_it_was_taken_at() {
        let mut grab = RayGrab::default();
        let ahead = DVec3::NEG_Z;
        assert_eq!(
            grab.update(true, true, Some(ray(0.0, ahead)), Some(4.0)),
            None
        );
        assert!(grab.is_holding());
        // The hand a metre right carries it a metre right.
        let moved = grab.update(true, true, Some(ray(1.0, ahead)), None);
        assert_eq!(moved, Some(GrabStep::Move(DVec3::X)));
        // Turning the hand a quarter turn swings it round at 4 m.
        let Some(GrabStep::Move(delta)) = grab.update(true, true, Some(ray(1.0, DVec3::X)), None)
        else {
            panic!("no move");
        };
        assert!(delta.abs_diff_eq(DVec3::new(4.0, 0.0, 4.0), 1e-9));
        assert_eq!(grab.update(false, true, None, None), Some(GrabStep::End));
        assert!(!grab.is_holding());
    }

    #[test]
    fn a_grip_closed_on_a_panel_takes_nothing_until_it_opens() {
        let mut grab = RayGrab::default();
        let at = Some(ray(0.0, DVec3::NEG_Z));
        assert_eq!(grab.update(true, false, at, None), None);
        // Dragged off the panel while still closed: still nothing.
        assert_eq!(grab.update(true, true, at, None), None);
        assert!(!grab.is_holding());
        grab.update(false, true, at, None);
        grab.update(true, true, at, None);
        assert!(grab.is_holding());
        // Opened without moving: nothing to finish.
        assert_eq!(grab.update(false, true, at, None), None);
    }

    #[test]
    fn a_cancelled_move_does_not_start_again_by_itself() {
        let mut grab = RayGrab::default();
        let at = Some(ray(0.0, DVec3::NEG_Z));
        grab.update(true, true, at, None);
        grab.cancel();
        assert_eq!(
            grab.update(true, true, Some(ray(1.0, DVec3::NEG_Z)), None),
            None
        );
        assert!(!grab.is_holding());
    }
}
