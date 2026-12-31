//! A frame with something round in it, such as a planet, that zones share
//! evenly.
//!
//! It is cut across y into slabs, and a slab through the middle of x, or of x
//! and z. The ground of a ball between two planes has an area in proportion to
//! how far apart they are, so a slab for two zones is twice as thick as one for
//! one zone. The parts are as even as the 512 m grid allows, so those of a small
//! ball differ.

use super::tree::Tree;
use super::MapError;

/// Cuts in a frame are at multiples of this, in metres: the smallest cell that
/// is streamed.
pub(super) const GRID: f64 = 512.0;

/// How far from the middle of something round a cut may be, as a part of the
/// radius. There it meets the ground at 55 degrees; further out it lies flatter,
/// and a jump could change the server.
pub(super) const FARTHEST_CUT: f64 = 0.57;

/// How many times the smallest part the largest may be. Beyond this one server
/// has clearly more ground than another, and another number of zones fits better.
pub(super) const MOST_UNEVEN: f64 = 1.6;

/// Something round in a frame, in the frame's metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Round {
    pub middle: [f64; 3],
    /// Of its ground.
    pub radius: f64,
}

impl Round {
    pub fn is_some_size(&self) -> bool {
        self.middle.iter().all(|at| at.is_finite()) && self.radius.is_finite() && self.radius > 0.0
    }

    /// The cut across `axis` that is `off` from the middle: at the nearest
    /// multiple of [`GRID`], or at the one before it if that would be too far
    /// from the middle.
    fn cut(&self, axis: usize, off: f64) -> f64 {
        let middle = self.middle[axis];
        let nearest = ((middle + off) / GRID).round() * GRID;
        let cut = if (nearest - middle).abs() > FARTHEST_CUT * self.radius {
            nearest - (nearest - middle).signum() * GRID
        } else {
            nearest
        };
        // No -0.
        cut + 0.0
    }
}

/// Divide `round` among `zones`; `border` is that of the map.
pub(super) fn evenly(zones: &[String], round: &Round, border: f64) -> Result<Tree, MapError> {
    let count = zones.len();
    let slabs = slabs(count);
    let Some((top, lower)) = slabs.split_last() else {
        return Err(MapError::Share(count));
    };
    let radius = round.radius;
    let mut below = 0_usize;
    let mut cuts = Vec::new();
    for slab in lower {
        below += slab;
        cuts.push(round.cut(1, radius * (2.0 * below as f64 / count as f64 - 1.0)));
    }
    if count > 1 {
        let mut edges = vec![-radius];
        edges.extend(cuts.iter().map(|at| at - round.middle[1]));
        edges.push(radius);
        let wide: Vec<f64> = edges.windows(2).map(|edges| edges[1] - edges[0]).collect();
        let least = GRID.max(2.0 * border);
        // A slab that is cut through its middle has halves as wide as the radius.
        if radius < least || wide.iter().any(|wide| *wide < least) {
            return Err(MapError::TooSmall(count));
        }
        // The larger and the smaller side of a cut through the middle, as parts
        // of the whole: the grid may not go through it.
        let sides = |axis: usize| {
            let off = (round.cut(axis, 0.0) - round.middle[axis]).abs() / radius;
            [(1.0 + off) / 2.0, (1.0 - off) / 2.0]
        };
        let parts = wide.iter().zip(&slabs).flat_map(|(wide, zones)| {
            let across = [0, 2].into_iter().take(zones.ilog2() as usize);
            across.fold([*wide; 2], |[large, small], axis| {
                let sides = sides(axis);
                [large * sides[0], small * sides[1]]
            })
        });
        let parts: Vec<f64> = parts.collect();
        let largest = parts.iter().copied().fold(0.0, f64::max);
        let smallest = parts.iter().copied().fold(f64::INFINITY, f64::min);
        if largest > MOST_UNEVEN * smallest {
            return Err(MapError::Uneven(count));
        }
    }
    let halved = |zones: &[String]| halved(zones, round, &[0, 2]);
    let (mut left, zones) = zones.split_at(count - top);
    let mut tree = halved(zones);
    for (slab, at) in lower.iter().zip(cuts).rev() {
        let (rest, zones) = left.split_at(left.len() - slab);
        tree = Tree::cut(1, at, halved(zones), tree);
        left = rest;
    }
    Ok(tree)
}

/// Most zones that can share something evenly.
pub(super) fn most() -> usize {
    (1..).take_while(|count| !slabs(*count).is_empty()).count()
}

/// How many zones each slab is for, 1, 2 or 4, from below. Empty: the cut
/// next to a pole would be too flat with so many.
fn slabs(count: usize) -> Vec<usize> {
    match count {
        1 | 4 => return vec![count],
        8 => return vec![4, 4],
        _ => {}
    }
    let steep = |end: &usize| 1.0 - 2.0 * *end as f64 / count as f64 <= FARTHEST_CUT;
    let mut ends = [1, 2, 4].into_iter().filter(|end| 2 * end <= count);
    let Some(end) = ends.find(steep) else {
        return Vec::new();
    };
    let mut slabs = vec![end];
    let mut left = count - 2 * end;
    while left > 0 {
        let slab = [4, 2, 1].into_iter().find(|slab| *slab <= left);
        slabs.extend(slab);
        left -= slab.unwrap_or(left);
    }
    slabs.push(end);
    slabs
}

/// Cut through the middle of each of `axes`, until each part is one zone's.
fn halved(zones: &[String], round: &Round, axes: &[usize]) -> Tree {
    match (zones, axes) {
        ([_, _, ..], [axis, axes @ ..]) => {
            let (below, above) = zones.split_at(zones.len() / 2);
            let [below, above] = [below, above].map(|zones| halved(zones, round, axes));
            Tree::cut(*axis, round.cut(*axis, 0.0), below, above)
        }
        // There is one.
        _ => Tree::Zone(zones.concat()),
    }
}
