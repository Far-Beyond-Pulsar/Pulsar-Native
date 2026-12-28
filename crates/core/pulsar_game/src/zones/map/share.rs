//! A planet that zones share evenly.
//!
//! It is cut across y into slabs, and a slab through the middle of x, or of x
//! and z. The ground of a ball between two planes has an area in proportion to
//! how far apart they are, so a slab for two zones is twice as thick as one for
//! one zone. The parts are as even as the 512 m grid allows, so those of a small
//! planet differ.

use super::tree::Tree;
use super::MapError;

/// Cuts in a frame are at multiples of this, in metres: the smallest cell that
/// is streamed.
pub(super) const GRID: f64 = 512.0;

/// How far from a planet's middle a cut may be, as a part of the radius. There
/// it meets the ground at 55 degrees; further out it lies flatter, and a jump
/// could change the server.
pub(super) const FARTHEST_CUT: f64 = 0.57;

/// How many times the smallest part the largest may be. Beyond this one server
/// has clearly more ground than another, and another number of zones fits better.
pub(super) const MOST_UNEVEN: f64 = 1.6;

/// Divide a planet among `zones`; `border` is that of the map.
pub(super) fn evenly(zones: &[String], radius: Option<f64>, border: f64) -> Result<Tree, MapError> {
    let count = zones.len();
    let slabs = slabs(count);
    let Some((top, lower)) = slabs.split_last() else {
        return Err(MapError::Share(count));
    };
    let mut below = 0_usize;
    let mut cuts = Vec::new();
    for slab in lower {
        below += slab;
        cuts.push(if below * 2 == count {
            0.0
        } else {
            let radius = radius.ok_or(MapError::NoRadius(count))?;
            on_grid(radius * (2.0 * below as f64 / count as f64 - 1.0), radius)
        });
    }
    if let Some(radius) = radius.filter(|_| count > 1) {
        let mut edges = vec![-radius];
        edges.extend(&cuts);
        edges.push(radius);
        let wide: Vec<f64> = edges.windows(2).map(|edges| edges[1] - edges[0]).collect();
        let least = GRID.max(2.0 * border);
        // A slab that is cut through its middle has halves as wide as the radius.
        if radius < least || wide.iter().any(|wide| *wide < least) {
            return Err(MapError::TooSmall(count));
        }
        let parts = wide.iter().zip(&slabs);
        let parts: Vec<f64> = parts.map(|(wide, zones)| wide / *zones as f64).collect();
        let largest = parts.iter().copied().fold(0.0, f64::max);
        let smallest = parts.iter().copied().fold(f64::INFINITY, f64::min);
        if largest > MOST_UNEVEN * smallest {
            return Err(MapError::Uneven(count));
        }
    }
    let (mut left, zones) = zones.split_at(count - top);
    let mut tree = halved(zones, &[0, 2]);
    for (slab, at) in lower.iter().zip(cuts).rev() {
        let (rest, zones) = left.split_at(left.len() - slab);
        tree = Tree::cut(1, at, halved(zones, &[0, 2]), tree);
        left = rest;
    }
    Ok(tree)
}

/// The multiple of [`GRID`] that is nearest to `at`, or the one before it if that
/// would be too far from the middle.
fn on_grid(at: f64, radius: f64) -> f64 {
    let nearest = (at / GRID).round() * GRID;
    let cut = if nearest.abs() > FARTHEST_CUT * radius {
        (at / GRID).trunc() * GRID
    } else {
        nearest
    };
    // No -0.
    cut + 0.0
}

/// Most zones that can share a planet evenly.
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
fn halved(zones: &[String], axes: &[usize]) -> Tree {
    match (zones, axes) {
        ([_, _, ..], [axis, axes @ ..]) => {
            let (below, above) = zones.split_at(zones.len() / 2);
            Tree::cut(*axis, 0.0, halved(below, axes), halved(above, axes))
        }
        // There is one.
        _ => Tree::Zone(zones.concat()),
    }
}
