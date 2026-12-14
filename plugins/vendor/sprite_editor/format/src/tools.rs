//! Applying a brush to a cel: inks, selection clipping, symmetry, tiling.
//! The editor's tools turn pointer input into points and call these.

use crate::{
    composite::blend_pixel,
    edit::{hsl_to_rgb, rgb_to_hsl},
    raster::{self, BrushShape, Pt, Symmetry},
    BlendMode, Mask, Rgba,
};

/// What a stamp does to the pixel it covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    /// The color, blended over what is there (opaque colors replace).
    Color(Rgba),
    /// Clears to transparent.
    Erase,
    /// The color, only where the pixel is already opaque.
    LockAlpha(Rgba),
    /// Lightens what is there by this much (0..=1).
    Lighten(f32),
    /// Darkens what is there by this much (0..=1).
    Darken(f32),
    /// The color at a density (0..=1), in an ordered pattern.
    Dither(Rgba, f32),
}

#[derive(Clone, Debug)]
pub struct Brush {
    pub size: u32,
    pub shape: BrushShape,
    pub ink: Ink,
    pub pixel_perfect: bool,
    pub symmetry: Symmetry,
    /// Strokes wrap around the canvas edges (for seamless tiles).
    pub tiled: bool,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            size: 1,
            shape: BrushShape::Round,
            ink: Ink::Color([0, 0, 0, 255]),
            pixel_perfect: true,
            symmetry: Symmetry::default(),
            tiled: false,
        }
    }
}

fn shade(c: Rgba, amount: f32) -> Rgba {
    let (h, s, l) = rgb_to_hsl(c);
    hsl_to_rgb(h, s, (l + amount).clamp(0.0, 1.0), c[3])
}

/// Applies the ink to one pixel; false when the pixel is outside or masked.
fn ink_pixel(
    px: &mut [u8],
    w: u32,
    h: u32,
    p: Pt,
    ink: Ink,
    mask: Option<&Mask>,
    tiled: bool,
) -> bool {
    let p = if tiled {
        (p.0.rem_euclid(w as i32), p.1.rem_euclid(h as i32))
    } else {
        p
    };
    if p.0 < 0
        || p.1 < 0
        || p.0 >= w as i32
        || p.1 >= h as i32
        || mask.is_some_and(|m| !m.contains(p.0, p.1))
    {
        return false;
    }
    let i = ((p.1 as u32 * w + p.0 as u32) * 4) as usize;
    let cur = [px[i], px[i + 1], px[i + 2], px[i + 3]];
    let new = match ink {
        Ink::Color(c) => {
            if c[3] == 255 {
                c
            } else {
                let mut d = cur;
                blend_pixel(&mut d, c, BlendMode::Normal, 1.0);
                d
            }
        }
        Ink::Erase => [0, 0, 0, 0],
        Ink::LockAlpha(c) => {
            if cur[3] == 0 {
                cur
            } else {
                [c[0], c[1], c[2], cur[3]]
            }
        }
        Ink::Lighten(a) => {
            if cur[3] == 0 {
                cur
            } else {
                shade(cur, a)
            }
        }
        Ink::Darken(a) => {
            if cur[3] == 0 {
                cur
            } else {
                shade(cur, -a)
            }
        }
        Ink::Dither(c, density) => {
            if raster::dither_keep(p.0, p.1, density) {
                c
            } else {
                cur
            }
        }
    };
    px[i..i + 4].copy_from_slice(&new);
    true
}

/// Stamps the brush at each point (and its mirrors).
pub fn stamp(px: &mut [u8], w: u32, h: u32, brush: &Brush, points: &[Pt], mask: Option<&Mask>) {
    let offsets = raster::brush_offsets(brush.size, brush.shape);
    for &p in points {
        for q in brush.symmetry.expand(p) {
            for (dx, dy) in &offsets {
                ink_pixel(px, w, h, (q.0 + dx, q.1 + dy), brush.ink, mask, brush.tiled);
            }
        }
    }
}

/// The points a freehand stroke covers between pointer samples, joined with
/// lines and, with the brush's option, with the corner pixels filtered out.
pub fn stroke_points(samples: &[Pt], pixel_perfect: bool) -> Vec<Pt> {
    let mut pts = Vec::new();
    for pair in samples.windows(2) {
        let seg = raster::line(pair[0], pair[1]);
        pts.extend(if pts.is_empty() { &seg[..] } else { &seg[1..] });
    }
    if samples.len() == 1 {
        pts.push(samples[0]);
    }
    if pixel_perfect {
        pixel_perfect_points(&pts)
    } else {
        pts
    }
}

fn pixel_perfect_points(p: &[Pt]) -> Vec<Pt> {
    raster::pixel_perfect(p)
}

/// Fills a flood mask with the brush's ink (size and symmetry ignored).
pub fn fill_mask(
    px: &mut [u8],
    w: u32,
    h: u32,
    flood: &[bool],
    ink: Ink,
    mask: Option<&Mask>,
    symmetry: Symmetry,
) {
    let mut done = vec![false; flood.len()];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if flood[(y as u32 * w + x as u32) as usize] {
                for q in symmetry.expand((x, y)) {
                    if q.0 >= 0 && q.1 >= 0 && q.0 < w as i32 && q.1 < h as i32 {
                        done[(q.1 as u32 * w + q.0 as u32) as usize] = true;
                    }
                }
            }
        }
    }
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if done[(y as u32 * w + x as u32) as usize] {
                ink_pixel(px, w, h, (x, y), ink, mask, false);
            }
        }
    }
}

/// Which pixel color a pointer position picks (the eyedropper): the cel's
/// own pixel, or the flattened frame's.
pub fn pick(px: &[u8], w: u32, h: u32, p: Pt) -> Option<Rgba> {
    let c = raster::get(px, w, h, p.0, p.1);
    (c[3] != 0).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank() -> Vec<u8> {
        vec![0; 8 * 8 * 4]
    }

    #[test]
    fn opaque_ink_replaces_and_translucent_blends() {
        let mut px = blank();
        let b = Brush {
            ink: Ink::Color([10, 20, 30, 255]),
            ..Default::default()
        };
        stamp(&mut px, 8, 8, &b, &[(1, 1)], None);
        assert_eq!(raster::get(&px, 8, 8, 1, 1), [10, 20, 30, 255]);
        let b = Brush {
            ink: Ink::Color([255, 255, 255, 128]),
            ..Default::default()
        };
        stamp(&mut px, 8, 8, &b, &[(1, 1)], None);
        let c = raster::get(&px, 8, 8, 1, 1);
        assert!(c[0] > 100 && c[3] == 255);
    }

    #[test]
    fn selection_clips() {
        let mut px = blank();
        let m = Mask::rect(8, 8, (0, 0), (1, 1));
        let b = Brush::default();
        stamp(&mut px, 8, 8, &b, &[(1, 1), (5, 5)], Some(&m));
        assert_eq!(raster::get(&px, 8, 8, 1, 1)[3], 255);
        assert_eq!(raster::get(&px, 8, 8, 5, 5)[3], 0);
    }

    #[test]
    fn erase_and_lock_alpha() {
        let mut px = blank();
        raster::put(&mut px, 8, 8, 2, 2, [9, 9, 9, 255]);
        let lock = Brush {
            ink: Ink::LockAlpha([1, 2, 3, 255]),
            ..Default::default()
        };
        stamp(&mut px, 8, 8, &lock, &[(2, 2), (3, 3)], None);
        assert_eq!(raster::get(&px, 8, 8, 2, 2), [1, 2, 3, 255]);
        assert_eq!(raster::get(&px, 8, 8, 3, 3)[3], 0);
        let er = Brush {
            ink: Ink::Erase,
            ..Default::default()
        };
        stamp(&mut px, 8, 8, &er, &[(2, 2)], None);
        assert_eq!(raster::get(&px, 8, 8, 2, 2)[3], 0);
    }

    #[test]
    fn symmetry_and_tiling() {
        let mut px = blank();
        let mut b = Brush::default();
        b.symmetry = Symmetry::centred(8, 8);
        b.symmetry.horizontal = true;
        stamp(&mut px, 8, 8, &b, &[(1, 3)], None);
        assert_eq!(raster::get(&px, 8, 8, 6, 3)[3], 255);
        let mut px = blank();
        let mut t = Brush::default();
        t.tiled = true;
        stamp(&mut px, 8, 8, &t, &[(-1, 0)], None);
        assert_eq!(raster::get(&px, 8, 8, 7, 0)[3], 255);
    }

    #[test]
    fn darken_changes_lightness_only_on_opaque() {
        let mut px = blank();
        raster::put(&mut px, 8, 8, 0, 0, [200, 200, 200, 255]);
        let b = Brush {
            ink: Ink::Darken(0.2),
            ..Default::default()
        };
        stamp(&mut px, 8, 8, &b, &[(0, 0), (1, 0)], None);
        assert!(raster::get(&px, 8, 8, 0, 0)[0] < 200);
        assert_eq!(raster::get(&px, 8, 8, 1, 0), [0; 4]);
    }

    #[test]
    fn stroke_joins_samples() {
        let pts = stroke_points(&[(0, 0), (4, 0), (4, 3)], false);
        assert_eq!(pts.len(), 8);
        assert_eq!(stroke_points(&[(2, 2)], true), vec![(2, 2)]);
    }

    #[test]
    fn fill_respects_mask() {
        let mut px = blank();
        let flood = raster::flood_mask(&px, 8, 8, (0, 0), 0, true);
        let m = Mask::rect(8, 8, (0, 0), (3, 3));
        fill_mask(
            &mut px,
            8,
            8,
            &flood,
            Ink::Color([5, 5, 5, 255]),
            Some(&m),
            Symmetry::default(),
        );
        assert_eq!(raster::get(&px, 8, 8, 3, 3)[3], 255);
        assert_eq!(raster::get(&px, 8, 8, 4, 4)[3], 0);
    }
}
