//! Space cut into cells, and what an object's state is made of.

use std::sync::Arc;

use crate::Schema;

/// How far past its cell's edge an object goes before it changes cell, as a
/// fraction of the cell: one that walks along an edge stays put.
const STAY: i64 = 16;

/// A cube of the grid, by its place along x, y and z.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cell(pub [i32; 3]);

/// The lanes of an object's state and the size of a cell. Both ends must use
/// the same one. The first three lanes are the position, with one step.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    schema: Arc<Schema>,
    /// A cell's side in position steps.
    side: i64,
    /// What a lane is taken to be before anything was received.
    rest: Vec<i32>,
}

impl Layout {
    /// `rest` is an object's usual state (a scale of one, say): a new object
    /// that has it costs least. Lanes it does not name rest at zero.
    pub fn new(schema: Arc<Schema>, cell_size: f64, rest: &[f64]) -> Self {
        assert!(schema.len() >= 3, "a position comes first");
        let side = (cell_size / schema.lane(0).step).round();
        let rest = (0..schema.len())
            .map(|lane| {
                let value = rest.get(lane).copied().unwrap_or(0.0);
                clamp(schema.quantise(lane, value))
            })
            .collect();
        Self {
            side: (side as i64).clamp(16, i64::from(i32::MAX / 4)),
            schema,
            rest,
        }
    }

    /// Lanes of one object.
    pub fn lanes(&self) -> usize {
        self.schema.len()
    }

    /// A cell's side.
    pub fn cell_size(&self) -> f64 {
        self.side as f64 * self.schema.lane(0).step
    }

    pub(crate) fn schema(&self) -> &Schema {
        &self.schema
    }

    pub(crate) fn rest(&self) -> &[i32] {
        &self.rest
    }

    /// The furthest an object may be outside its cell.
    pub(crate) fn overhang(&self) -> f64 {
        self.cell_size() / STAY as f64
    }

    /// The cell and the lanes of an object. It stays in `home` while it is no
    /// further out than the overhang.
    pub(crate) fn place(&self, values: &[f64], home: Option<Cell>, out: &mut [i32]) -> Cell {
        let mut position = [0i64; 3];
        for (axis, steps) in position.iter_mut().enumerate() {
            *steps = self.schema.quantise(axis, values[axis]);
        }
        let stays = |home: &Cell| {
            (0..3).all(|axis| {
                let local = position[axis].saturating_sub(self.origin(*home, axis));
                (-self.side / STAY..self.side + self.side / STAY).contains(&local)
            })
        };
        let cell = home
            .filter(stays)
            .unwrap_or_else(|| Cell(position.map(|steps| clamp(steps.div_euclid(self.side)))));
        for (lane, out) in out.iter_mut().enumerate() {
            *out = if lane < 3 {
                clamp(position[lane].saturating_sub(self.origin(cell, lane)))
            } else {
                clamp(self.schema.quantise(lane, values[lane]))
            };
        }
        cell
    }

    /// The values of an object's lanes.
    pub(crate) fn values(&self, cell: Cell, lanes: &[i32], out: &mut Vec<f64>) {
        out.clear();
        out.extend(lanes.iter().enumerate().map(|(lane, &steps)| {
            let origin = if lane < 3 { self.origin(cell, lane) } else { 0 };
            self.schema.dequantise(lane, origin + i64::from(steps))
        }));
    }

    /// The cells a coordinate range touches, overhang included.
    pub(crate) fn span(&self, from: f64, to: f64) -> (i32, i32) {
        let cell = |v: f64| (v / self.cell_size()).floor() as i32;
        (cell(from - self.overhang()), cell(to + self.overhang()))
    }

    /// How far `point` is from the nearest place an object of `cell` can be,
    /// squared.
    pub(crate) fn distance2(&self, point: [f64; 3], cell: Cell) -> f64 {
        let size = self.cell_size();
        (0..3)
            .map(|axis| {
                let low = f64::from(cell.0[axis]) * size - self.overhang();
                let high = low + size + 2.0 * self.overhang();
                let out = (low - point[axis]).max(point[axis] - high).max(0.0);
                out * out
            })
            .sum()
    }

    fn origin(&self, cell: Cell, axis: usize) -> i64 {
        i64::from(cell.0[axis]) * self.side
    }
}

fn clamp(steps: i64) -> i32 {
    steps.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout::new(Schema::transform(), 50.0, &[])
    }

    #[test]
    fn a_position_is_as_exact_far_away_as_near() {
        let layout = layout();
        for origin in [0.0, -1.0e6, 3.0e7] {
            let values = [
                origin + 12.3456,
                -7.1,
                origin * 0.5,
                10.0,
                0.0,
                0.0,
                1.0,
                1.0,
                1.0,
            ];
            let mut lanes = [0; 9];
            let cell = layout.place(&values, None, &mut lanes);
            let mut back = Vec::new();
            layout.values(cell, &lanes, &mut back);
            for lane in 0..3 {
                assert!((back[lane] - values[lane]).abs() <= 0.5 / 2048.0 + 1e-6);
            }
        }
    }

    #[test]
    fn an_object_on_an_edge_stays_in_its_cell() {
        let layout = layout();
        let mut lanes = [0; 9];
        let mut at = |x: f64, home| {
            let values = [x, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            layout.place(&values, home, &mut lanes)
        };
        let home = at(49.9, None);
        assert_eq!(home, Cell([0, 0, 0]));
        assert_eq!(at(50.5, Some(home)), home);
        assert_eq!(at(54.0, Some(home)), Cell([1, 0, 0]));
        assert_eq!(at(-0.5, None), Cell([-1, 0, 0]));
    }
}
