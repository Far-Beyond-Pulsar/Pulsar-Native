//! The palette's swatch grid: where each colour sits for a width, and which
//! colour a position is over. No UI: the editor draws from it and its
//! pointer handlers ask it.

pub const CELL: f32 = 18.0;
pub const GAP: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub width: f32,
}

impl Grid {
    pub fn new(width: f32) -> Self {
        Self {
            width: width.max(CELL),
        }
    }

    pub fn columns(&self) -> usize {
        (((self.width + GAP) / (CELL + GAP)).floor() as usize).max(1)
    }

    pub fn rows(&self, count: usize) -> usize {
        count.div_ceil(self.columns())
    }

    /// The height `count` swatches take (at least one row, so an empty
    /// palette still shows its place).
    pub fn height(&self, count: usize) -> f32 {
        let rows = self.rows(count).max(1) as f32;
        rows * CELL + (rows - 1.0) * GAP
    }

    /// Where swatch `i` is: x, y, size.
    pub fn rect(&self, i: usize) -> [f32; 3] {
        let (col, row) = (i % self.columns(), i / self.columns());
        [col as f32 * (CELL + GAP), row as f32 * (CELL + GAP), CELL]
    }

    /// The swatch under a position, if any of the `count` is.
    pub fn hit(&self, x: f32, y: f32, count: usize) -> Option<usize> {
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let (col, row) = (
            (x / (CELL + GAP)).floor() as usize,
            (y / (CELL + GAP)).floor() as usize,
        );
        // The gap between two swatches is not either.
        if x - col as f32 * (CELL + GAP) > CELL || y - row as f32 * (CELL + GAP) > CELL {
            return None;
        }
        if col >= self.columns() {
            return None;
        }
        let i = row * self.columns() + col;
        (i < count).then_some(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swatches_wrap_at_the_width() {
        let g = Grid::new(100.0);
        assert_eq!(g.columns(), 5);
        assert_eq!(g.rows(11), 3);
        assert_eq!(g.rect(5), [0.0, 20.0, 18.0]);
    }

    #[test]
    fn a_position_names_its_swatch() {
        let g = Grid::new(100.0);
        assert_eq!(g.hit(1.0, 1.0, 11), Some(0));
        assert_eq!(g.hit(21.0, 1.0, 11), Some(1));
        assert_eq!(g.hit(1.0, 21.0, 11), Some(5));
        assert_eq!(g.hit(19.0, 1.0, 11), None, "the gap");
        assert_eq!(g.hit(1.0, 41.0, 11), Some(10));
        assert_eq!(g.hit(21.0, 41.0, 11), None, "past the last swatch");
        assert_eq!(g.hit(-1.0, 1.0, 11), None);
    }

    #[test]
    fn an_empty_palette_keeps_a_row() {
        assert_eq!(Grid::new(100.0).height(0), CELL);
        assert_eq!(Grid::new(100.0).height(6), 2.0 * CELL + GAP);
    }
}
