//! Selections: a mask the size of the canvas.

use crate::raster::{self, Pt};

#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub w: u32,
    pub h: u32,
    pub bits: Vec<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    Replace,
    Add,
    Subtract,
    Intersect,
}

impl Mask {
    pub fn empty(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            bits: vec![false; (w * h) as usize],
        }
    }

    pub fn all(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            bits: vec![true; (w * h) as usize],
        }
    }

    pub fn from_points(w: u32, h: u32, pts: &[Pt]) -> Self {
        let mut m = Self::empty(w, h);
        for &(x, y) in pts {
            m.set(x, y, true);
        }
        m
    }

    pub fn rect(w: u32, h: u32, a: Pt, b: Pt) -> Self {
        Self::from_points(w, h, &raster::rect(a, b, true))
    }

    pub fn ellipse(w: u32, h: u32, a: Pt, b: Pt) -> Self {
        Self::from_points(w, h, &raster::ellipse(a, b, true))
    }

    pub fn lasso(w: u32, h: u32, poly: &[Pt]) -> Self {
        Self::from_points(w, h, &raster::polygon_fill(poly))
    }

    /// Magic wand: the pixels of a buffer similar to the one at `seed`.
    pub fn wand(pixels: &[u8], w: u32, h: u32, seed: Pt, tolerance: u8, contiguous: bool) -> Self {
        Self {
            w,
            h,
            bits: raster::flood_mask(pixels, w, h, seed, tolerance, contiguous),
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= 0
            && y >= 0
            && x < self.w as i32
            && y < self.h as i32
            && self.bits[(y as u32 * self.w + x as u32) as usize]
    }

    pub fn set(&mut self, x: i32, y: i32, v: bool) {
        if x >= 0 && y >= 0 && x < self.w as i32 && y < self.h as i32 {
            self.bits[(y as u32 * self.w + x as u32) as usize] = v;
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.bits.iter().any(|b| *b)
    }

    pub fn count(&self) -> usize {
        self.bits.iter().filter(|b| **b).count()
    }

    /// x, y, w, h of the selected pixels.
    pub fn bounds(&self) -> Option<[i32; 4]> {
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for y in 0..self.h as i32 {
            for x in 0..self.w as i32 {
                if self.contains(x, y) {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        (x1 >= x0).then(|| [x0, y0, x1 - x0 + 1, y1 - y0 + 1])
    }

    pub fn invert(&mut self) {
        for b in &mut self.bits {
            *b = !*b;
        }
    }

    pub fn combine(&mut self, other: &Mask, how: Combine) {
        for (a, b) in self.bits.iter_mut().zip(&other.bits) {
            *a = match how {
                Combine::Replace => *b,
                Combine::Add => *a || *b,
                Combine::Subtract => *a && !*b,
                Combine::Intersect => *a && *b,
            };
        }
    }

    /// Grows (positive) or shrinks (negative) the selection by `n` pixels.
    pub fn grow(&mut self, n: i32) {
        for _ in 0..n.abs() {
            let src = self.clone();
            for y in 0..self.h as i32 {
                for x in 0..self.w as i32 {
                    let nb = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .map(|(dx, dy)| src.contains(x + dx, y + dy));
                    let v = if n > 0 {
                        src.contains(x, y) || nb.into_iter().any(|b| b)
                    } else {
                        src.contains(x, y) && nb.into_iter().all(|b| b)
                    };
                    self.set(x, y, v);
                }
            }
        }
    }

    /// The mask moved by (dx, dy); pixels moved off the canvas are lost.
    pub fn translated(&self, dx: i32, dy: i32) -> Mask {
        let mut m = Mask::empty(self.w, self.h);
        for y in 0..self.h as i32 {
            for x in 0..self.w as i32 {
                if self.contains(x, y) {
                    m.set(x + dx, y + dy, true);
                }
            }
        }
        m
    }

    /// The edge pixels of the selection (for the marching ants).
    pub fn outline(&self) -> Vec<Pt> {
        let mut out = Vec::new();
        for y in 0..self.h as i32 {
            for x in 0..self.w as i32 {
                if self.contains(x, y)
                    && !(self.contains(x - 1, y)
                        && self.contains(x + 1, y)
                        && self.contains(x, y - 1)
                        && self.contains(x, y + 1))
                {
                    out.push((x, y));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_bounds_and_count() {
        let m = Mask::rect(8, 8, (1, 2), (3, 4));
        assert_eq!(m.count(), 9);
        assert_eq!(m.bounds(), Some([1, 2, 3, 3]));
    }

    #[test]
    fn combine_modes() {
        let a = Mask::rect(4, 1, (0, 0), (1, 0));
        let b = Mask::rect(4, 1, (1, 0), (2, 0));
        let mut m = a.clone();
        m.combine(&b, Combine::Add);
        assert_eq!(m.count(), 3);
        let mut m = a.clone();
        m.combine(&b, Combine::Subtract);
        assert_eq!(m.count(), 1);
        let mut m = a.clone();
        m.combine(&b, Combine::Intersect);
        assert_eq!(m.count(), 1);
    }

    #[test]
    fn grow_and_shrink() {
        let mut m = Mask::rect(9, 9, (4, 4), (4, 4));
        m.grow(1);
        assert_eq!(m.count(), 5);
        m.grow(-1);
        assert_eq!(m.count(), 1);
    }

    #[test]
    fn translate_clips() {
        let m = Mask::rect(4, 4, (3, 3), (3, 3)).translated(1, 0);
        assert!(m.is_empty());
    }
}
