//! What moves, and the solid cells it needs around it.
//!
//! A cell that holds something solid ([`super::SolidClassRegistration`]) is in
//! the world where a body is or is going, whether or not anybody looks: a crate
//! at rest far away keeps its floor. Plugins say what moves
//! ([`StreamingBodiesRegistration`]), so the engine names no kind of body.

use std::collections::{BTreeSet, HashMap};

use pulsar_scenedb::World;

use super::plan::{Cell, Place};
use super::{Box3, StreamedCells};

/// The seconds of its motion for which a body's ground is brought in ahead, on
/// the tick's budget.
const AHEAD_SECONDS: f64 = 2.0;
/// The seconds for which it has to be there now, whatever the budget. Two of
/// the longest steps physics takes in one go (0.25 s): what arrives at the end
/// of a tick is solid from the next one's step on.
const NOW_SECONDS: f64 = 0.5;
/// Metres around a body beyond that, for what pushes it all of a sudden.
const AROUND: f64 = 4.0;
/// Metres a body may be off the way it was going before its cells are looked
/// for again; so much more around it is looked at.
const SLACK: f64 = 2.0;
/// The seconds it may go on that way before they are, and so much further ahead
/// is looked at.
const GOES_ON_SECONDS: f64 = 0.25;
/// Its multiples are spread evenly between whole numbers.
const GOLDEN: f64 = 0.618_033_988_749_895;
/// How much further off, as a share of a smallest cell, a body lets go of a
/// cell, so one at its edge does not make it come and go.
const LEAVE_BEYOND: f64 = 0.25;

/// Something that falls or walks, and so needs what is solid around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamingBody {
    /// In the world, metres.
    pub position: [f64; 3],
    /// Metres a second.
    pub velocity: [f64; 3],
    /// How far its shape goes from `position`, in metres.
    pub radius: f64,
}

impl StreamingBody {
    /// Whether what was found for `was` holds for this: it went on the way
    /// `was` went, for at most `share` of the time it may, and goes on so.
    fn goes_on_from(&self, was: &Self, share: f64) -> bool {
        let axes = [0, 1, 2];
        let moved = axes.map(|axis| self.position[axis] - was.position[axis]);
        let dot = |a: [f64; 3], b: [f64; 3]| axes.map(|axis| a[axis] * b[axis]).iter().sum::<f64>();
        let speed = dot(was.velocity, was.velocity);
        let seconds = if speed > 0.0 {
            (dot(moved, was.velocity) / speed).max(0.0)
        } else {
            0.0
        };
        let off = |axis: usize| {
            (moved[axis] - was.velocity[axis] * seconds).abs()
                + (self.velocity[axis] - was.velocity[axis]).abs() * AHEAD_SECONDS
        };
        self.radius == was.radius
            && seconds <= GOES_ON_SECONDS * share
            && axes.into_iter().all(|axis| off(axis) <= SLACK)
    }
}

/// A plugin's bodies ([`StreamingBody`]).
pub struct StreamingBodiesRegistration {
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the bodies of the world that may move by themselves, those at rest
    /// too. Asked every tick of a streaming level that has something solid.
    pub bodies: fn(&World, &mut Vec<StreamingBody>),
}

impl pulsar_plugins::Contribution for StreamingBodiesRegistration {
    const CATEGORY: &'static str = "level.streaming_bodies";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(StreamingBodiesRegistration);

/// How much a cell is needed by the body that needs it most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Need {
    /// It stays if it is in.
    Stay,
    /// It comes in, before what is only looked at.
    Soon,
    /// It is in before the tick ends.
    Now,
}

/// The cells the world's bodies need.
pub(super) struct Needed {
    /// The cells with something solid, by their place.
    solid: HashMap<Place, usize>,
    /// The grid levels those are on.
    levels: BTreeSet<i32>,
    /// The bodies as they were when their cells were looked for, each with
    /// the cells it needs.
    bodies: Vec<(StreamingBody, Vec<(usize, Need)>)>,
    cells: HashMap<usize, Need>,
}

impl Needed {
    pub(super) fn new(plan: &StreamedCells) -> Self {
        let solid: HashMap<Place, usize> = plan
            .cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.solid != Box3::EMPTY)
            .map(|(index, cell)| (cell.place, index))
            .collect();
        Self {
            levels: solid.keys().map(|(level, _)| *level).collect(),
            solid,
            bodies: Vec::new(),
            cells: HashMap::new(),
        }
    }

    pub(super) fn of(&self, cell: usize) -> Option<Need> {
        self.cells.get(&cell).copied()
    }

    /// The cells that have to be in now.
    pub(super) fn now(&self) -> Vec<usize> {
        let now = self.cells.iter().filter(|(_, need)| **need == Need::Now);
        let mut now: Vec<usize> = now.map(|(cell, _)| *cell).collect();
        now.sort_unstable();
        now
    }

    /// Look at the bodies of `world`. Whether what they need changed: a cell
    /// that is not `loaded` is needed, or one is no longer.
    pub(super) fn follow(&mut self, world: &World, plan: &StreamedCells, loaded: &[bool]) -> bool {
        if self.solid.is_empty() {
            return false;
        }
        profiling::profile_scope!("level_streaming::bodies");
        let mut bodies = Vec::new();
        for registration in pulsar_plugins::registered::<StreamingBodiesRegistration>() {
            (registration.bodies)(world, &mut bodies);
        }
        // A body that is nowhere needs nothing.
        bodies.retain(|body| {
            let numbers = body.position.iter().chain(&body.velocity);
            numbers.chain([&body.radius]).all(|n| n.is_finite())
        });
        // Most lie still or are where they were going, and need what they
        // needed.
        let mut changed = bodies.len() != self.bodies.len();
        let mut known = std::mem::take(&mut self.bodies).into_iter();
        self.bodies = bodies
            .into_iter()
            .enumerate()
            // Each has a time of its own, so they do not all look at once.
            .map(|(n, body)| (0.5 + (n as f64 * GOLDEN).fract() * 0.5, body))
            .map(|(share, body)| match known.next() {
                Some((was, cells)) if body.goes_on_from(&was, share) => (was, cells),
                before => {
                    let cells = self.around(&body, plan);
                    changed |= before.is_none_or(|(_, needed)| needed != cells);
                    (body, cells)
                }
            })
            .collect();
        if !changed {
            return false;
        }
        let before = std::mem::take(&mut self.cells);
        for (cell, need) in self.bodies.iter().flat_map(|(_, cells)| cells) {
            let most = self.cells.entry(*cell).or_insert(*need);
            *most = (*most).max(*need);
        }
        let missing = |(cell, need): (&usize, &Need)| *need > Need::Stay && !loaded[*cell];
        self.cells.iter().any(missing) || before.keys().any(|cell| !self.cells.contains_key(cell))
    }

    /// The cells `body` needs.
    fn around(&self, body: &StreamingBody, plan: &StreamedCells) -> Vec<(usize, Need)> {
        let smallest = plan.settings.cell_size;
        let margin = body.radius.max(0.0) + AROUND + SLACK;
        let stay = margin + smallest * LEAVE_BEYOND;
        let ahead = AHEAD_SECONDS + GOES_ON_SECONDS;
        let need = |cell: &Cell| {
            if passes(body, NOW_SECONDS + GOES_ON_SECONDS, margin, &cell.solid) {
                Some(Need::Now)
            } else if passes(body, ahead, margin, &cell.solid) {
                Some(Need::Soon)
            } else {
                passes(body, ahead, stay, &cell.solid).then_some(Need::Stay)
            }
        };
        let mut found = Vec::new();
        for level in &self.levels {
            let side = smallest * f64::from(*level).exp2();
            // What a cell holds is centred in its place and no wider than it.
            let grown = stay + side * 0.5;
            let places = [0, 1, 2].map(|axis| {
                let from = body.position[axis];
                let to = from + body.velocity[axis] * ahead;
                (
                    ((from.min(to) - grown) / side).floor(),
                    ((from.max(to) + grown) / side).floor(),
                )
            });
            let many: f64 = places.iter().map(|(low, high)| high - low + 1.0).product();
            if many > self.solid.len() as f64 {
                let here = self.solid.iter().filter(|((of, _), _)| of == level);
                found.extend(here.filter_map(|(_, cell)| Some((*cell, need(&plan.cells[*cell])?))));
                continue;
            }
            let [x, y, z] = places.map(|(low, high)| low as i64..=high as i64);
            for x in x {
                for y in y.clone() {
                    for z in z.clone() {
                        if let Some(cell) = self.solid.get(&(*level, [x, y, z])) {
                            found.extend(need(&plan.cells[*cell]).map(|need| (*cell, need)));
                        }
                    }
                }
            }
        }
        found
    }
}

/// Whether `body`, going on as it does, comes within `margin` of `bounds` in
/// the next `seconds`.
fn passes(body: &StreamingBody, seconds: f64, margin: f64, bounds: &Box3) -> bool {
    let (mut enters, mut leaves) = (0.0_f64, seconds);
    for axis in 0..3 {
        let low = bounds.min[axis] - margin - body.position[axis];
        let high = bounds.max[axis] + margin - body.position[axis];
        let speed = body.velocity[axis];
        if speed == 0.0 {
            if low > 0.0 || high < 0.0 {
                return false;
            }
            continue;
        }
        let (a, b) = (low / speed, high / speed);
        enters = enters.max(a.min(b));
        leaves = leaves.min(a.max(b));
    }
    enters <= leaves
}
