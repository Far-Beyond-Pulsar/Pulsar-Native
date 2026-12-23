//! Whole-cel and whole-sprite edits.

use crate::{raster, Mask, Result, Rgba, Sprite, SpriteError, MAX_DIM};

fn px_mut(p: &mut [u8], i: usize) -> &mut [u8] {
    &mut p[i * 4..i * 4 + 4]
}

/// Flips a buffer of `w`x`h` pixels; with a mask only the mask's bounds flip.
pub fn flip(pixels: &mut [u8], w: u32, h: u32, horizontal: bool, region: Option<[i32; 4]>) {
    let [rx, ry, rw, rh] = region.unwrap_or([0, 0, w as i32, h as i32]);
    let src = pixels.to_vec();
    for y in 0..rh {
        for x in 0..rw {
            let (sx, sy) = if horizontal {
                (rw - 1 - x, y)
            } else {
                (x, rh - 1 - y)
            };
            let s = raster::get(&src, w, h, rx + sx, ry + sy);
            raster::put(pixels, w, h, rx + x, ry + y, s);
        }
    }
}

/// Shifts a buffer by (dx, dy), wrapping around the edges.
pub fn shift_wrap(pixels: &mut [u8], w: u32, h: u32, dx: i32, dy: i32) {
    let src = pixels.to_vec();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let s = raster::get(
                &src,
                w,
                h,
                (x - dx).rem_euclid(w as i32),
                (y - dy).rem_euclid(h as i32),
            );
            raster::put(pixels, w, h, x, y, s);
        }
    }
}

/// Rotates a buffer by a quarter turn, returning the new buffer (w and h swap).
pub fn rotate90(pixels: &[u8], w: u32, h: u32, clockwise: bool) -> Vec<u8> {
    let mut out = vec![0u8; pixels.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = if clockwise {
                (h - 1 - y, x)
            } else {
                (y, w - 1 - x)
            };
            let s = raster::get(pixels, w, h, x as i32, y as i32);
            raster::put(&mut out, h, w, nx as i32, ny as i32, s);
        }
    }
    out
}

/// Nearest-neighbour resample.
pub fn scale_nearest(pixels: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        for x in 0..nw {
            let s = raster::get(pixels, w, h, (x * w / nw) as i32, (y * h / nh) as i32);
            raster::put(&mut out, nw, nh, x as i32, y as i32, s);
        }
    }
    out
}

/// Which corner or edge of the old canvas stays put when the canvas resizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Centre,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    fn factors(self) -> (i32, i32) {
        match self {
            Anchor::TopLeft => (0, 0),
            Anchor::Top => (1, 0),
            Anchor::TopRight => (2, 0),
            Anchor::Left => (0, 1),
            Anchor::Centre => (1, 1),
            Anchor::Right => (2, 1),
            Anchor::BottomLeft => (0, 2),
            Anchor::Bottom => (1, 2),
            Anchor::BottomRight => (2, 2),
        }
    }
}

fn check_dims(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
        return Err(SpriteError::Invalid(format!(
            "canvas {w}x{h} is outside 1..={MAX_DIM}"
        )));
    }
    Ok(())
}

/// Resizes the canvas (no scaling) keeping `anchor`; slices and the pivot move with it.
pub fn resize_canvas(s: &mut Sprite, nw: u32, nh: u32, anchor: Anchor) -> Result<()> {
    check_dims(nw, nh)?;
    let (fx, fy) = anchor.factors();
    let ox = (nw as i32 - s.width as i32) * fx / 2;
    let oy = (nh as i32 - s.height as i32) * fy / 2;
    let (w, h) = (s.width, s.height);
    for l in &mut s.layers {
        for cel in l.cels.iter_mut().flatten() {
            let mut out = vec![0u8; (nw * nh * 4) as usize];
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let c = raster::get(&cel.pixels, w, h, x, y);
                    if c[3] != 0 {
                        raster::put(&mut out, nw, nh, x + ox, y + oy, c);
                    }
                }
            }
            cel.pixels = out.into();
        }
    }
    for sl in &mut s.slices {
        sl.rect[0] += ox;
        sl.rect[1] += oy;
        if let Some(p) = &mut sl.pivot {
            p[0] += ox;
            p[1] += oy;
        }
    }
    s.pivot = [s.pivot[0] + ox as f32, s.pivot[1] + oy as f32];
    s.width = nw;
    s.height = nh;
    Ok(())
}

/// Crops the canvas to a rectangle (x, y, w, h), clipped to the canvas.
pub fn crop(s: &mut Sprite, rect: [i32; 4]) -> Result<()> {
    let x0 = rect[0].max(0);
    let y0 = rect[1].max(0);
    let x1 = (rect[0] + rect[2]).min(s.width as i32);
    let y1 = (rect[1] + rect[3]).min(s.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return Err(SpriteError::Invalid("crop rectangle is empty".into()));
    }
    let (nw, nh) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let (w, h) = (s.width, s.height);
    for l in &mut s.layers {
        for cel in l.cels.iter_mut().flatten() {
            let mut out = vec![0u8; (nw * nh * 4) as usize];
            for y in 0..nh as i32 {
                for x in 0..nw as i32 {
                    let c = raster::get(&cel.pixels, w, h, x0 + x, y0 + y);
                    raster::put(&mut out, nw, nh, x, y, c);
                }
            }
            cel.pixels = out.into();
        }
    }
    for sl in &mut s.slices {
        sl.rect[0] -= x0;
        sl.rect[1] -= y0;
        if let Some(p) = &mut sl.pivot {
            p[0] -= x0;
            p[1] -= y0;
        }
    }
    s.pivot = [s.pivot[0] - x0 as f32, s.pivot[1] - y0 as f32];
    s.width = nw;
    s.height = nh;
    Ok(())
}

/// The bounds of every non-transparent pixel across all cels.
pub fn content_bounds(s: &Sprite) -> Option<[i32; 4]> {
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for l in &s.layers {
        for cel in l.cels.iter().flatten() {
            for y in 0..s.height as i32 {
                for x in 0..s.width as i32 {
                    if raster::get(&cel.pixels, s.width, s.height, x, y)[3] != 0 {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                }
            }
        }
    }
    (x1 >= x0).then(|| [x0, y0, x1 - x0 + 1, y1 - y0 + 1])
}

/// Crops the canvas to its content.
pub fn trim(s: &mut Sprite) -> Result<()> {
    let b = content_bounds(s).ok_or_else(|| SpriteError::Invalid("nothing to trim to".into()))?;
    crop(s, b)
}

/// Scales the whole sprite (all cels, slices, pivot) with nearest neighbour.
pub fn scale_sprite(s: &mut Sprite, nw: u32, nh: u32) -> Result<()> {
    check_dims(nw, nh)?;
    let (w, h) = (s.width, s.height);
    let (kx, ky) = (nw as f32 / w as f32, nh as f32 / h as f32);
    for l in &mut s.layers {
        for cel in l.cels.iter_mut().flatten() {
            cel.pixels = scale_nearest(&cel.pixels, w, h, nw, nh).into();
        }
    }
    for sl in &mut s.slices {
        sl.rect = [
            (sl.rect[0] as f32 * kx).round() as i32,
            (sl.rect[1] as f32 * ky).round() as i32,
            ((sl.rect[2] as f32 * kx).round() as i32).max(1),
            ((sl.rect[3] as f32 * ky).round() as i32).max(1),
        ];
        if let Some(p) = &mut sl.pivot {
            *p = [
                (p[0] as f32 * kx).round() as i32,
                (p[1] as f32 * ky).round() as i32,
            ];
        }
    }
    s.pivot = [s.pivot[0] * kx, s.pivot[1] * ky];
    s.width = nw;
    s.height = nh;
    Ok(())
}

/// Rotates the whole sprite by a quarter turn.
pub fn rotate_sprite(s: &mut Sprite, clockwise: bool) {
    let (w, h) = (s.width, s.height);
    for l in &mut s.layers {
        for cel in l.cels.iter_mut().flatten() {
            cel.pixels = rotate90(&cel.pixels, w, h, clockwise).into();
        }
    }
    let rot = |x: f32, y: f32| {
        if clockwise {
            (h as f32 - y, x)
        } else {
            (y, w as f32 - x)
        }
    };
    for sl in &mut s.slices {
        let (x, y, rw, rh) = (
            sl.rect[0] as f32,
            sl.rect[1] as f32,
            sl.rect[2] as f32,
            sl.rect[3] as f32,
        );
        let (a, b) = rot(x, y);
        let (c, d) = rot(x + rw, y + rh);
        sl.rect = [
            a.min(c) as i32,
            b.min(d) as i32,
            (a - c).abs() as i32,
            (b - d).abs() as i32,
        ];
        sl.pivot = None;
    }
    s.pivot = {
        let (a, b) = rot(s.pivot[0], s.pivot[1]);
        [a, b]
    };
    s.width = h;
    s.height = w;
}

/// Color adjustments, applied per pixel to the selected area (or all).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Adjust {
    Invert,
    Grayscale,
    /// Hue shift in degrees.
    Hue(f32),
    /// Saturation multiplier.
    Saturation(f32),
    /// Brightness offset, -1..=1.
    Brightness(f32),
    /// Contrast multiplier around mid grey.
    Contrast(f32),
    /// Levels per channel.
    Posterize(u8),
    /// Alpha above this becomes opaque, below transparent (removes soft edges).
    AlphaThreshold(u8),
}

pub fn rgb_to_hsl(c: Rgba) -> (f32, f32, f32) {
    let (r, g, b) = (
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (h, s, l)
}

pub fn hsl_to_rgb(h: f32, s: f32, l: f32, a: u8) -> Rgba {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let q = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    [q(r), q(g), q(b), a]
}

pub fn adjust_pixel(p: Rgba, how: Adjust) -> Rgba {
    if p[3] == 0 {
        return p;
    }
    match how {
        Adjust::Invert => [255 - p[0], 255 - p[1], 255 - p[2], p[3]],
        Adjust::Grayscale => {
            let g = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32).round() as u8;
            [g, g, g, p[3]]
        }
        Adjust::Hue(d) => {
            let (h, s, l) = rgb_to_hsl(p);
            hsl_to_rgb(h + d, s, l, p[3])
        }
        Adjust::Saturation(k) => {
            let (h, s, l) = rgb_to_hsl(p);
            hsl_to_rgb(h, (s * k).clamp(0.0, 1.0), l, p[3])
        }
        Adjust::Brightness(o) => {
            let f = |v: u8| ((v as f32 / 255.0 + o).clamp(0.0, 1.0) * 255.0).round() as u8;
            [f(p[0]), f(p[1]), f(p[2]), p[3]]
        }
        Adjust::Contrast(k) => {
            let f = |v: u8| {
                (((v as f32 / 255.0 - 0.5) * k + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
            };
            [f(p[0]), f(p[1]), f(p[2]), p[3]]
        }
        Adjust::Posterize(n) => {
            let n = n.clamp(2, 255) as f32 - 1.0;
            let f = |v: u8| ((v as f32 / 255.0 * n).round() / n * 255.0).round() as u8;
            [f(p[0]), f(p[1]), f(p[2]), p[3]]
        }
        Adjust::AlphaThreshold(t) => [p[0], p[1], p[2], if p[3] >= t { 255 } else { 0 }],
    }
}

pub fn adjust(pixels: &mut [u8], w: u32, h: u32, how: Adjust, mask: Option<&Mask>) {
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if mask.map_or(true, |m| m.contains(x, y)) {
                let p = raster::get(pixels, w, h, x, y);
                raster::put(pixels, w, h, x, y, adjust_pixel(p, how));
            }
        }
    }
}

/// Replaces every pixel within `tolerance` of `from` by `to`.
pub fn replace_color(
    pixels: &mut [u8],
    from: Rgba,
    to: Rgba,
    tolerance: u8,
    mask: Option<&Mask>,
    w: u32,
) {
    for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i as u32 % w) as i32, (i as u32 / w) as i32);
        if mask.map_or(false, |m| !m.contains(x, y)) {
            continue;
        }
        if (0..4).all(|k| (p[k] as i32 - from[k] as i32).abs() <= tolerance as i32) {
            p.copy_from_slice(&to);
        }
    }
}

/// Draws a one-pixel outline around the opaque shapes of a buffer.
pub fn outline(pixels: &mut [u8], w: u32, h: u32, color: Rgba, diagonals: bool) {
    let src = pixels.to_vec();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if raster::get(&src, w, h, x, y)[3] != 0 {
                continue;
            }
            let mut dirs = vec![(1, 0), (-1, 0), (0, 1), (0, -1)];
            if diagonals {
                dirs.extend([(1, 1), (-1, 1), (1, -1), (-1, -1)]);
            }
            if dirs
                .iter()
                .any(|(dx, dy)| raster::get(&src, w, h, x + dx, y + dy)[3] != 0)
            {
                px_mut(pixels, (y as u32 * w + x as u32) as usize).copy_from_slice(&color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s2() -> Sprite {
        let mut s = Sprite::new(2, 2).unwrap();
        s.cel_mut(0, 0).pixels[..4].copy_from_slice(&[255, 0, 0, 255]);
        s
    }

    #[test]
    fn flip_moves_pixel() {
        let mut s = s2();
        let (w, h) = (s.width, s.height);
        flip(&mut s.cel_mut(0, 0).pixels, w, h, true, None);
        assert_eq!(&s.cel(0, 0).unwrap().pixels[4..8], &[255, 0, 0, 255]);
        assert_eq!(s.cel(0, 0).unwrap().pixels[3], 0);
    }

    #[test]
    fn rotate_four_times_is_identity() {
        let mut p = vec![0u8; 3 * 2 * 4];
        p[..4].copy_from_slice(&[1, 2, 3, 255]);
        let mut q = p.clone();
        let (mut w, mut h) = (3, 2);
        for _ in 0..4 {
            q = rotate90(&q, w, h, true);
            std::mem::swap(&mut w, &mut h);
        }
        assert_eq!(p, q);
    }

    #[test]
    fn resize_anchor_keeps_content_place() {
        let mut s = s2();
        resize_canvas(&mut s, 4, 4, Anchor::BottomRight).unwrap();
        let c = s.cel(0, 0).unwrap();
        assert_eq!(raster::get(&c.pixels, 4, 4, 2, 2), [255, 0, 0, 255]);
        resize_canvas(&mut s, 4, 4, Anchor::Centre).unwrap();
    }

    #[test]
    fn trim_crops_to_content() {
        let mut s = Sprite::new(8, 8).unwrap();
        raster::put(&mut s.cel_mut(0, 0).pixels, 8, 8, 3, 4, [1, 1, 1, 255]);
        trim(&mut s).unwrap();
        assert_eq!((s.width, s.height), (1, 1));
        assert!(Sprite::new(2, 2).and_then(|mut e| trim(&mut e)).is_err());
    }

    #[test]
    fn scale_doubles() {
        let mut s = s2();
        scale_sprite(&mut s, 4, 4).unwrap();
        let c = s.cel(0, 0).unwrap();
        assert_eq!(raster::get(&c.pixels, 4, 4, 1, 1), [255, 0, 0, 255]);
        assert_eq!(raster::get(&c.pixels, 4, 4, 2, 0)[3], 0);
    }

    #[test]
    fn rotate_sprite_swaps_dims() {
        let mut s = Sprite::new(4, 2).unwrap();
        rotate_sprite(&mut s, true);
        assert_eq!((s.width, s.height), (2, 4));
    }

    #[test]
    fn hue_round_trip_and_invert() {
        let c = [200, 50, 90, 255];
        let (h, sat, l) = rgb_to_hsl(c);
        let back = hsl_to_rgb(h, sat, l, 255);
        assert!((0..3).all(|i| (back[i] as i32 - c[i] as i32).abs() <= 1));
        assert_eq!(
            adjust_pixel([10, 20, 30, 255], Adjust::Invert),
            [245, 235, 225, 255]
        );
        assert_eq!(
            adjust_pixel([10, 20, 30, 0], Adjust::Invert),
            [10, 20, 30, 0]
        );
    }

    #[test]
    fn replace_and_outline() {
        let mut p = vec![255, 0, 0, 255, 0, 0, 0, 0];
        replace_color(&mut p, [255, 0, 0, 255], [0, 255, 0, 255], 0, None, 2);
        assert_eq!(&p[..4], &[0, 255, 0, 255]);
        outline(&mut p, 2, 1, [0, 0, 0, 255], false);
        assert_eq!(&p[4..], &[0, 0, 0, 255]);
    }

    #[test]
    fn shift_wraps() {
        let mut p = vec![1, 1, 1, 255, 0, 0, 0, 0];
        shift_wrap(&mut p, 2, 1, 1, 0);
        assert_eq!(&p[4..], &[1, 1, 1, 255]);
    }
}
