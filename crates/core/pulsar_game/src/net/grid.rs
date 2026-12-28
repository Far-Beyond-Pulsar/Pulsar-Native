//! Where the objects are that players near them see, for the side that talks
//! to the players.

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_scenedb::cells::{Frame, Layout, Place, Publisher, State};
use pulsar_state_sync::Schema;

use super::orders::{Placed, Steps};
use super::{id_of, Lanes};

/// How far from the origin a position goes along each axis, in metres. An
/// `f64` still tells whole millimetres apart there, the smallest step.
const REACH: f64 = (1u64 << 43) as f64;

pub(super) enum Grid {
    /// In segments, whose changes the network thread gets.
    Arena(Cells),
    /// Said to the gateways, which have the segments.
    Told {
        schema: Arc<Schema>,
        known: HashMap<u32, Steps>,
        placed: Vec<Placed>,
    },
}

/// Why players are not told where an object is. They have it where it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unplaced {
    /// There is no room for it.
    Full,
    Far(Far),
}

/// An object is out of reach, or at no finite place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Far {
    position: [f64; 3],
    reach: f64,
}

impl Far {
    /// Report it, unless it was `said` of this object before.
    pub fn say(self, stable_id: &str, said: &mut bool) {
        if !std::mem::replace(said, true) {
            tracing::error!(
                object = stable_id,
                position = ?self.position,
                reach_m = self.reach,
                "An object is too far from the origin, or at no finite place; \
                 players are not told where it is"
            );
        }
    }
}

/// `lanes` can be sent to where positions go as far as `reach`.
fn check(lanes: &Lanes, reach: f64) -> Result<(), Unplaced> {
    let position = [lanes[0], lanes[1], lanes[2]];
    let near = position.iter().all(|at| at.abs() <= reach);
    if near && lanes.iter().all(|lane| lane.is_finite()) {
        return Ok(());
    }
    Err(Unplaced::Far(Far { position, reach }))
}

/// `lanes`, as they are sent.
fn round(schema: &Schema, lanes: &Lanes) -> Steps {
    let steps = |lane: usize| schema.quantise(lane, lanes[lane]);
    Steps {
        position: std::array::from_fn(steps),
        rest: std::array::from_fn(|lane| {
            steps(3 + lane).clamp(i32::MIN.into(), i32::MAX.into()) as i32
        }),
    }
}

/// What was rounded, as lanes again.
pub(super) fn widen(schema: &Schema, steps: &Steps) -> Lanes {
    std::array::from_fn(|lane| {
        let steps = match lane {
            0..3 => steps.position[lane],
            _ => steps.rest[lane - 3].into(),
        };
        schema.dequantise(lane, steps)
    })
}

/// The segments of the objects.
pub(super) struct Cells {
    publisher: Publisher,
    reach: f64,
}

impl Cells {
    pub fn new(layout: &Layout) -> Self {
        Self {
            publisher: Publisher::new(layout),
            // Cells are counted in 32 bits, and one further out is taken for
            // the last.
            reach: REACH.min(layout.cell_size() * f64::from(i32::MAX)),
        }
    }

    /// Object `net` is at `lanes`.
    pub fn set(
        &mut self,
        net: u32,
        place: &mut Option<Place>,
        lanes: &Lanes,
    ) -> Result<(), Unplaced> {
        check(lanes, self.reach)?;
        let state = State {
            numbers: lanes,
            bytes: &[],
        };
        let has_room = self.publisher.set(id_of(net), place, state);
        has_room.then_some(()).ok_or(Unplaced::Full)
    }

    pub fn remove(&mut self, place: Place) {
        self.publisher.remove(place);
    }

    /// What changed since the last call.
    pub fn publish(&mut self) -> Frame {
        self.publisher.publish()
    }
}

impl Grid {
    pub fn arena(layout: &Layout) -> Self {
        Self::Arena(Cells::new(layout))
    }

    pub fn told(schema: Arc<Schema>) -> Self {
        Self::Told {
            schema,
            known: HashMap::new(),
            placed: Vec::new(),
        }
    }

    /// Object `net` is at `lanes`.
    pub fn set(
        &mut self,
        net: u32,
        place: &mut Option<Place>,
        lanes: &Lanes,
    ) -> Result<(), Unplaced> {
        match self {
            Grid::Arena(cells) => cells.set(net, place, lanes),
            Grid::Told {
                schema,
                known,
                placed,
            } => {
                check(lanes, REACH)?;
                let lanes = round(schema, lanes);
                if known.insert(net, lanes) != Some(lanes) {
                    placed.push(Placed { net, lanes });
                }
                Ok(())
            }
        }
    }

    pub fn remove(&mut self, net: u32, place: Option<Place>) {
        match self {
            Grid::Arena(cells) => {
                if let Some(place) = place {
                    cells.remove(place);
                }
            }
            Grid::Told { known, placed, .. } => {
                if known.remove(&net).is_some() {
                    placed.retain(|placed| placed.net != net);
                }
            }
        }
    }

    /// What changed since the last call.
    pub fn publish(&mut self) -> (Option<Frame>, Vec<Placed>) {
        match self {
            Grid::Arena(cells) => (Some(cells.publish()), Vec::new()),
            Grid::Told { placed, .. } => (None, std::mem::take(placed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{layout, schema};
    use super::*;

    fn at(x: f64) -> Lanes {
        [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    }

    fn is_far(result: Result<(), Unplaced>) -> bool {
        matches!(result, Err(Unplaced::Far(_)))
    }

    #[test]
    fn gateways_are_told_of_places_up_to_the_reach_and_of_none_beyond() {
        // The smallest step there is.
        let schema = schema(0.001);
        let mut grid = Grid::told(schema.clone());
        for x in [5e6, -5e6, REACH - 0.25, REACH, -REACH] {
            assert_eq!(grid.set(1, &mut None, &at(x)), Ok(()));
            let (_, placed) = grid.publish();
            let [placed] = &placed[..] else {
                panic!("{x}: it moved");
            };
            let told = widen(&schema, &placed.lanes);
            // An `f64` near the reach is this far from the next.
            assert!((told[0] - x).abs() <= 0.001, "{} for {x}", told[0]);
        }
        for x in [REACH * 1.01, f64::MAX, f64::NAN, f64::NEG_INFINITY] {
            assert!(is_far(grid.set(1, &mut None, &at(x))), "{x}");
        }
        let mut turned = at(0.0);
        turned[4] = f64::NAN;
        assert!(is_far(grid.set(1, &mut None, &turned)));
        assert_eq!(grid.publish().1, [], "it stays where it was");
    }

    #[test]
    fn segments_reach_as_far_as_their_cells_are_counted() {
        for (cell_size, reach) in [(50.0, 50.0 * f64::from(i32::MAX)), (100_000.0, REACH)] {
            let mut grid = Grid::arena(&layout(0.002, cell_size));
            let mut place = None;
            assert_eq!(grid.set(1, &mut place, &at(reach)), Ok(()));
            let before = place;
            assert!(is_far(grid.set(1, &mut place, &at(reach * 1.01))));
            assert_eq!(place, before, "it stays where it was");
        }
    }
}
