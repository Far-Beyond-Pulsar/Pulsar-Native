//! Drawing primitives: point lists for lines, shapes and brushes, pixel-perfect
//! filtering, flood fill, dithering patterns and symmetry.
//!
//! Everything returns point lists or masks; applying them to a cel (with
//! selection clipping, locking and the ink) is the tool layer's.

use crate::Rgba;

pub type Pt = (i32, i32);

/// Bresenham line, both ends included.
pub fn line(a: Pt, b: Pt) -> Vec<Pt> {
    let (mut x0, mut y0) = a;
    let (x1, y1) = b;
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut out = Vec::with_capacity((dx.max(-dy) + 1) as usize);
    loop {
        out.push((x0, y0));
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
    out
}

/// Removes the corner pixels that make a stroke thicker than one pixel
/// (the "pixel perfect" drawing mode).
pub fn pixel_perfect(points: &[Pt]) -> Vec<Pt> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut out: Vec<Pt> = Vec::with_capacity(points.len());
    for (i, &p) in points.iter().enumerate() {
        out.push(p);
        let n = out.len();
        if n >= 3 && i > 0 {
            let (a, b, c) = (out[n - 3], out[n - 2], out[n - 1]);
            let l_shape = (a.0 == b.0 && b.1 == c.1 || a.1 == b.1 && b.0 == c.0)
                && (a.0 - c.0).abs() == 1
                && (a.1 - c.1).abs() == 1;
            if l_shape {
                out.remove(n - 2);
            }
        }
    }
    out
}

/// Rectangle outline or fill between two corners (inclusive).
pub fn rect(a: Pt, b: Pt, filled: bool) -> Vec<Pt> {
    let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
    let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
    let mut out = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            if filled || x == x0 || x == x1 || y == y0 || y == y1 {
                out.push((x, y));
            }
        }
    }
    out
}

/// Ellipse inscribed in the box between two corners (inclusive).
pub fn ellipse(a: Pt, b: Pt, filled: bool) -> Vec<Pt> {
    let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
    let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
    let (cx, cy) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0);
    let (rx, ry) = ((x1 - x0 + 1) as f32 / 2.0, (y1 - y0 + 1) as f32 / 2.0);
    let inside = |x: i32, y: i32| {
        let nx = (x as f32 - cx) / rx;
        let ny = (y as f32 - cy) / ry;
        nx * nx + ny * ny <= 1.0
    };
    let mut out = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            if !inside(x, y) {
                continue;
            }
            let edge =
                !(inside(x - 1, y) && inside(x + 1, y) && inside(x, y - 1) && inside(x, y + 1));
            if filled || edge {
                out.push((x, y));
            }
        }
    }
    out
}

/// A closed polygon's filled interior (even-odd), used by the lasso.
pub fn polygon_fill(poly: &[Pt]) -> Vec<Pt> {
    if poly.len() < 3 {
        return poly.to_vec();
    }
    let ymin = poly.iter().map(|p| p.1).min().unwrap();
    let ymax = poly.iter().map(|p| p.1).max().unwrap();
    let mut out = Vec::new();
    for y in ymin..=ymax {
        let yc = y as f32 + 0.5;
        let mut xs: Vec<f32> = Vec::new();
        for i in 0..poly.len() {
            let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
            let (py, qy) = (p.1 as f32 + 0.5, q.1 as f32 + 0.5);
            if (py <= yc && qy > yc) || (qy <= yc && py > yc) {
                let t = (yc - py) / (qy - py);
                xs.push(p.0 as f32 + 0.5 + t * (q.0 - p.0) as f32);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for pair in xs.chunks_exact(2) {
            let (s, e) = (
                (pair[0] - 0.5).round() as i32,
                (pair[1] - 0.5).round() as i32,
            );
            for x in s..=e {
                out.push((x, y));
            }
        }
    }
    // Keep the outline itself selected.
    for i in 0..poly.len() {
        out.extend(line(poly[i], poly[(i + 1) % poly.len()]));
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrushShape {
    #[default]
    Round,
    Square,
}

/// Offsets from the brush centre that a brush of `size` covers.
pub fn brush_offsets(size: u32, shape: BrushShape) -> Vec<Pt> {
    let size = size.max(1) as i32;
    if size == 1 {
        return vec![(0, 0)];
    }
    let lo = -((size - 1) / 2);
    let hi = lo + size - 1;
    let c = (lo + hi) as f32 / 2.0;
    let r = size as f32 / 2.0;
    let mut out = Vec::new();
    for y in lo..=hi {
        for x in lo..=hi {
            let keep = match shape {
                BrushShape::Square => true,
                BrushShape::Round => {
                    let (dx, dy) = (x as f32 - c, y as f32 - c);
                    dx * dx + dy * dy <= r * r - r * 0.5 + 0.25
                }
            };
            if keep {
                out.push((x, y));
            }
        }
    }
    out
}

/// Flood fill from a seed on an RGBA buffer: which pixels it would change.
/// `tolerance` is the largest per-channel difference to the seed color that
/// still counts as the same; `contiguous` limits it to the connected area.
pub fn flood_mask(
    pixels: &[u8],
    w: u32,
    h: u32,
    seed: Pt,
    tolerance: u8,
    contiguous: bool,
) -> Vec<bool> {
    let (w, h) = (w as i32, h as i32);
    let mut mask = vec![false; (w * h) as usize];
    if seed.0 < 0 || seed.1 < 0 || seed.0 >= w || seed.1 >= h {
        return mask;
    }
    let at = |x: i32, y: i32| -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    let target = at(seed.0, seed.1);
    let same = |c: [u8; 4]| {
        if target[3] == 0 && c[3] == 0 {
            return true;
        }
        (0..4).all(|k| (c[k] as i32 - target[k] as i32).abs() <= tolerance as i32)
    };
    if !contiguous {
        for y in 0..h {
            for x in 0..w {
                mask[(y * w + x) as usize] = same(at(x, y));
            }
        }
        return mask;
    }
    let mut stack = vec![seed];
    while let Some((x, y)) = stack.pop() {
        if x < 0 || y < 0 || x >= w || y >= h || mask[(y * w + x) as usize] || !same(at(x, y)) {
            continue;
        }
        // Scanline: extend left and right, then queue the rows above and below.
        let (mut l, mut r) = (x, x);
        while l > 0 && !mask[(y * w + l - 1) as usize] && same(at(l - 1, y)) {
            l -= 1;
        }
        while r < w - 1 && !mask[(y * w + r + 1) as usize] && same(at(r + 1, y)) {
            r += 1;
        }
        for i in l..=r {
            mask[(y * w + i) as usize] = true;
            stack.push((i, y - 1));
            stack.push((i, y + 1));
        }
    }
    mask
}

/// A dithering pattern: whether the pixel at (x, y) takes the ink at a
/// density (0..=1). Ordered Bayer 4x4, so densities stack predictably.
pub fn dither_keep(x: i32, y: i32, density: f32) -> bool {
    const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let t = (BAYER[(y.rem_euclid(4)) as usize][(x.rem_euclid(4)) as usize] as f32 + 0.5) / 16.0;
    density > t
}

/// Symmetry axes: mirror lines in canvas coordinates (a pixel boundary at
/// `axis / 2.0`, so an odd canvas width centres on a pixel).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Symmetry {
    pub horizontal: bool,
    pub vertical: bool,
    /// Mirror axis x position in half pixels (`width` puts it at the centre).
    pub axis_x2: i32,
    pub axis_y2: i32,
}

impl Symmetry {
    pub fn centred(w: u32, h: u32) -> Self {
        Self {
            horizontal: false,
            vertical: false,
            axis_x2: w as i32 - 1,
            axis_y2: h as i32 - 1,
        }
    }

    /// The point and its mirrors.
    pub fn expand(&self, p: Pt) -> Vec<Pt> {
        let mut out = vec![p];
        if self.horizontal {
            out.push((self.axis_x2 - p.0, p.1));
        }
        if self.vertical {
            out.push((p.0, self.axis_y2 - p.1));
        }
        if self.horizontal && self.vertical {
            out.push((self.axis_x2 - p.0, self.axis_y2 - p.1));
        }
        out
    }
}

/// Reads the pixel at (x, y) (transparent outside).
pub fn get(pixels: &[u8], w: u32, h: u32, x: i32, y: i32) -> Rgba {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return [0; 4];
    }
    let i = ((y as u32 * w + x as u32) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// Writes the pixel at (x, y); false when outside.
pub fn put(pixels: &mut [u8], w: u32, h: u32, x: i32, y: i32, c: Rgba) -> bool {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return false;
    }
    let i = ((y as u32 * w + x as u32) * 4) as usize;
    pixels[i..i + 4].copy_from_slice(&c);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_includes_both_ends() {
        let l = line((0, 0), (5, 2));
        assert_eq!(l.first(), Some(&(0, 0)));
        assert_eq!(l.last(), Some(&(5, 2)));
        assert_eq!(l.len(), 6);
    }

    #[test]
    fn pixel_perfect_drops_corners() {
        let pts = [(0, 0), (1, 0), (1, 1), (2, 1)];
        assert_eq!(pixel_perfect(&pts), vec![(0, 0), (1, 1), (2, 1)]);
    }

    #[test]
    fn rect_outline_and_fill() {
        assert_eq!(rect((0, 0), (2, 2), false).len(), 8);
        assert_eq!(rect((2, 2), (0, 0), true).len(), 9);
    }

    #[test]
    fn ellipse_fill_is_symmetric() {
        let e = ellipse((0, 0), (8, 8), true);
        assert!(e.contains(&(4, 4)) && !e.contains(&(0, 0)));
        for &(x, y) in &e {
            assert!(e.contains(&(8 - x, y)) && e.contains(&(x, 8 - y)));
        }
    }

    #[test]
    fn brush_sizes() {
        assert_eq!(brush_offsets(1, BrushShape::Round), vec![(0, 0)]);
        assert_eq!(brush_offsets(3, BrushShape::Square).len(), 9);
        assert!(brush_offsets(5, BrushShape::Round).len() < 25);
    }

    #[test]
    fn flood_fill_stays_contiguous() {
        // 3x1: [a][b][a]; filling the first a does not reach the last.
        let a = [10, 10, 10, 255];
        let b = [200, 0, 0, 255];
        let px: Vec<u8> = [a, b, a].concat();
        let m = flood_mask(&px, 3, 1, (0, 0), 0, true);
        assert_eq!(m, vec![true, false, false]);
        let g = flood_mask(&px, 3, 1, (0, 0), 0, false);
        assert_eq!(g, vec![true, false, true]);
    }

    #[test]
    fn flood_tolerance_widens() {
        let px: Vec<u8> = [[10, 10, 10, 255], [14, 10, 10, 255]].concat();
        assert_eq!(flood_mask(&px, 2, 1, (0, 0), 0, true), vec![true, false]);
        assert_eq!(flood_mask(&px, 2, 1, (0, 0), 5, true), vec![true, true]);
    }

    #[test]
    fn dither_density_extremes() {
        let all = (0..16).all(|i| dither_keep(i % 4, i / 4, 1.0));
        let none = (0..16).all(|i| !dither_keep(i % 4, i / 4, 0.0));
        assert!(all && none);
        let half = (0..16).filter(|i| dither_keep(i % 4, i / 4, 0.5)).count();
        assert_eq!(half, 8);
    }

    #[test]
    fn symmetry_mirrors() {
        let mut s = Symmetry::centred(8, 8);
        s.horizontal = true;
        s.vertical = true;
        let pts = s.expand((1, 2));
        assert_eq!(pts.len(), 4);
        assert!(pts.contains(&(6, 5)));
    }

    #[test]
    fn polygon_fill_triangle() {
        let t = polygon_fill(&[(0, 0), (6, 0), (0, 6)]);
        assert!(t.contains(&(1, 1)) && !t.contains(&(6, 6)));
    }
}
