//! The canvas as pixels: what the editor shows of a document at a zoom, drawn
//! on the CPU into an RGBA buffer of the viewport's size. Nearest-neighbour
//! sampling is the point (a zoomed pixel must stay a hard square), and the
//! overlays (grids, selection, slices, pivot, onion skin) are part of the
//! picture so they stay aligned to the pixels at any zoom.

use crate::{
    composite::{blend_pixel, flatten_with, FlattenOptions},
    document::Document,
    raster::{self, Pt},
    BlendMode, Rgba, SliceKind,
};

/// Pan and zoom. Lengths are in device pixels of the viewport image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Device pixels per sprite pixel.
    pub zoom: f32,
    /// Where the sprite's top-left corner sits in the viewport.
    pub pan: [f32; 2],
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 8.0,
            pan: [0.0, 0.0],
        }
    }
}

pub const ZOOM_MIN: f32 = 0.25;
pub const ZOOM_MAX: f32 = 128.0;

impl View {
    /// The sprite pixel under a viewport point.
    pub fn to_canvas(&self, p: [f32; 2]) -> Pt {
        (
            ((p[0] - self.pan[0]) / self.zoom).floor() as i32,
            ((p[1] - self.pan[1]) / self.zoom).floor() as i32,
        )
    }

    /// The viewport position of a sprite point.
    pub fn to_view(&self, p: [f32; 2]) -> [f32; 2] {
        [
            self.pan[0] + p[0] * self.zoom,
            self.pan[1] + p[1] * self.zoom,
        ]
    }

    /// Zooms by `factor` keeping the sprite point under `at` fixed.
    pub fn zoom_at(&mut self, at: [f32; 2], factor: f32) {
        let z = (self.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX);
        let k = z / self.zoom;
        self.pan = [
            at[0] - (at[0] - self.pan[0]) * k,
            at[1] - (at[1] - self.pan[1]) * k,
        ];
        self.zoom = z;
    }

    /// The largest whole zoom that fits the sprite with a margin, centred.
    pub fn fit(&mut self, vw: f32, vh: f32, sw: u32, sh: u32) {
        let z = ((vw - 32.0) / sw as f32).min((vh - 32.0) / sh as f32);
        self.zoom = if z >= 1.0 { z.floor() } else { z.max(ZOOM_MIN) };
        self.center(vw, vh, sw, sh);
    }

    pub fn center(&mut self, vw: f32, vh: f32, sw: u32, sh: u32) {
        self.pan = [
            (vw - sw as f32 * self.zoom) / 2.0,
            (vh - sh as f32 * self.zoom) / 2.0,
        ];
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Onion {
    pub enabled: bool,
    pub before: usize,
    pub after: usize,
    pub opacity: f32,
}

impl Default for Onion {
    fn default() -> Self {
        Self {
            enabled: false,
            before: 1,
            after: 1,
            opacity: 0.35,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewOptions {
    pub pixel_grid: bool,
    pub user_grid: bool,
    pub onion: Onion,
    /// Draw the sprite repeated around itself, to check that a tile joins.
    pub tile_preview: bool,
    pub show_slices: bool,
    pub show_pivot: bool,
    pub show_selection: bool,
    pub show_reference: bool,
    /// Animates the selection's dashes.
    pub ants_phase: u32,
    pub checker: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            pixel_grid: false,
            user_grid: false,
            onion: Onion::default(),
            tile_preview: false,
            show_slices: true,
            show_pivot: true,
            show_selection: true,
            show_reference: true,
            ants_phase: 0,
            checker: true,
        }
    }
}

const PANEL_BG: Rgba = [30, 30, 35, 255];

fn put(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, c: Rgba) {
    if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
        let i = ((y as u32 * w + x as u32) * 4) as usize;
        blend_pixel(&mut buf[i..i + 4], c, BlendMode::Normal, 1.0);
    }
}

fn hline(buf: &mut [u8], w: u32, h: u32, x0: i32, x1: i32, y: i32, c: Rgba) {
    for x in x0.max(0)..=x1.min(w as i32 - 1) {
        put(buf, w, h, x, y, c);
    }
}

fn vline(buf: &mut [u8], w: u32, h: u32, x: i32, y0: i32, y1: i32, c: Rgba) {
    for y in y0.max(0)..=y1.min(h as i32 - 1) {
        put(buf, w, h, x, y, c);
    }
}

fn dashed(i: i32, phase: u32) -> bool {
    ((i + phase as i32).div_euclid(4)) % 2 == 0
}

/// The overlay rectangle outline of a sprite-space rect.
fn rect_outline(buf: &mut [u8], w: u32, h: u32, v: &View, r: [i32; 4], c: Rgba) {
    let a = v.to_view([r[0] as f32, r[1] as f32]);
    let b = v.to_view([(r[0] + r[2]) as f32, (r[1] + r[3]) as f32]);
    let (x0, y0, x1, y1) = (
        a[0].round() as i32,
        a[1].round() as i32,
        b[0].round() as i32 - 1,
        b[1].round() as i32 - 1,
    );
    hline(buf, w, h, x0, x1, y0, c);
    hline(buf, w, h, x0, x1, y1, c);
    vline(buf, w, h, x0, y0, y1, c);
    vline(buf, w, h, x1, y0, y1, c);
}

/// Draws the document's current frame into a `w`x`h` RGBA buffer.
pub fn render(doc: &Document, view: &View, opts: &ViewOptions, w: u32, h: u32) -> Vec<u8> {
    let s = &doc.sprite;
    let mut out = vec![0u8; (w * h * 4) as usize];
    for p in out.chunks_exact_mut(4) {
        p.copy_from_slice(&PANEL_BG);
    }
    let flat_opts = FlattenOptions {
        include_hidden: false,
        include_reference: opts.show_reference,
    };
    let current = flatten_with(s, doc.frame, flat_opts);

    // Onion skin: neighbouring frames, tinted (earlier red, later blue).
    let mut onion: Vec<(Vec<u8>, [u8; 3])> = Vec::new();
    if opts.onion.enabled {
        for k in 1..=opts.onion.before {
            if doc.frame >= k {
                onion.push((flatten_with(s, doc.frame - k, flat_opts), [255, 90, 90]));
            }
        }
        for k in 1..=opts.onion.after {
            if doc.frame + k < s.frames.len() {
                onion.push((flatten_with(s, doc.frame + k, flat_opts), [90, 140, 255]));
            }
        }
    }

    let (sw, sh) = (s.width as i32, s.height as i32);
    let z = view.zoom;
    // Per column and per row: which sprite pixel, and whether it is the first
    // device pixel of that sprite pixel (where the pixel grid draws).
    let cols: Vec<(i32, bool)> = (0..w as i32)
        .map(|x| {
            let f = (x as f32 - view.pan[0]) / z;
            (
                f.floor() as i32,
                ((x as f32 - 1.0 - view.pan[0]) / z).floor() as i32 != f.floor() as i32,
            )
        })
        .collect();
    let rows: Vec<(i32, bool)> = (0..h as i32)
        .map(|y| {
            let f = (y as f32 - view.pan[1]) / z;
            (
                f.floor() as i32,
                ((y as f32 - 1.0 - view.pan[1]) / z).floor() as i32 != f.floor() as i32,
            )
        })
        .collect();
    let grid_on = opts.pixel_grid && z >= 6.0;
    let reps = if opts.tile_preview { 1 } else { 0 };

    for y in 0..h as i32 {
        let (ry, row_edge) = rows[y as usize];
        for x in 0..w as i32 {
            let (rx, col_edge) = cols[x as usize];
            // The sprite coordinate, with the tile preview repeating it.
            let (mut tx, mut ty) = (rx, ry);
            let inside = rx >= 0 && ry >= 0 && rx < sw && ry < sh;
            if !inside {
                if !opts.tile_preview {
                    continue;
                }
                if rx < -reps * sw
                    || ry < -reps * sh
                    || rx >= (reps + 1) * sw
                    || ry >= (reps + 1) * sh
                {
                    continue;
                }
                tx = rx.rem_euclid(sw);
                ty = ry.rem_euclid(sh);
            }
            let o = ((y as u32 * w + x as u32) * 4) as usize;
            let mut px: Rgba = if opts.checker {
                crate::composite::checker(
                    (x - view.pan[0] as i32).max(0) as u32,
                    (y - view.pan[1] as i32).max(0) as u32,
                    8,
                )
            } else {
                [40, 40, 46, 255]
            };
            if let Some(bg) = doc.sprite.background {
                blend_pixel(&mut px, bg, BlendMode::Normal, 1.0);
            }
            let si = ((ty * sw + tx) * 4) as usize;
            for (frame_px, tint) in &onion {
                let c = &frame_px[si..si + 4];
                if c[3] != 0 {
                    let t = [
                        ((c[0] as u16 + tint[0] as u16) / 2) as u8,
                        ((c[1] as u16 + tint[1] as u16) / 2) as u8,
                        ((c[2] as u16 + tint[2] as u16) / 2) as u8,
                        c[3],
                    ];
                    blend_pixel(&mut px, t, BlendMode::Normal, opts.onion.opacity);
                }
            }
            let c = [
                current[si],
                current[si + 1],
                current[si + 2],
                current[si + 3],
            ];
            if c[3] != 0 {
                blend_pixel(
                    &mut px,
                    c,
                    BlendMode::Normal,
                    if inside { 1.0 } else { 0.55 },
                );
            } else if !inside {
                // Dim the empty tile copies a little.
            }
            if !inside {
                // Tile copies are shown dimmed.
                blend_pixel(&mut px, [0, 0, 0, 90], BlendMode::Normal, 1.0);
            }
            if grid_on && inside && (col_edge || row_edge) {
                blend_pixel(&mut px, [255, 255, 255, 36], BlendMode::Normal, 1.0);
            }
            out[o..o + 4].copy_from_slice(&px);
        }
    }

    // The canvas border.
    // Move the border one device pixel outward so it never covers pixels.
    let tl = view.to_view([0.0, 0.0]);
    let br = view.to_view([sw as f32, sh as f32]);
    hline(
        &mut out,
        w,
        h,
        tl[0] as i32 - 1,
        br[0] as i32,
        tl[1] as i32 - 1,
        [255, 255, 255, 60],
    );
    hline(
        &mut out,
        w,
        h,
        tl[0] as i32 - 1,
        br[0] as i32,
        br[1] as i32,
        [255, 255, 255, 60],
    );
    vline(
        &mut out,
        w,
        h,
        tl[0] as i32 - 1,
        tl[1] as i32 - 1,
        br[1] as i32,
        [255, 255, 255, 60],
    );
    vline(
        &mut out,
        w,
        h,
        br[0] as i32,
        tl[1] as i32 - 1,
        br[1] as i32,
        [255, 255, 255, 60],
    );

    // The user's grid.
    if opts.user_grid && z >= 2.0 {
        let g = s.grid;
        let step = (g.w.max(1) as f32 * z, g.h.max(1) as f32 * z);
        let mut gx = g.x;
        while gx <= sw {
            let x = view.to_view([gx as f32, 0.0])[0].round() as i32;
            vline(
                &mut out,
                w,
                h,
                x,
                tl[1] as i32,
                br[1] as i32,
                [80, 200, 255, 110],
            );
            gx += g.w.max(1) as i32;
        }
        let mut gy = g.y;
        while gy <= sh {
            let y = view.to_view([0.0, gy as f32])[1].round() as i32;
            hline(
                &mut out,
                w,
                h,
                tl[0] as i32,
                br[0] as i32,
                y,
                [80, 200, 255, 110],
            );
            gy += g.h.max(1) as i32;
        }
        let _ = step;
    }

    // Symmetry axes.
    if doc.settings.mirror_x {
        let x = view.to_view([sw as f32 / 2.0, 0.0])[0].round() as i32;
        for y in tl[1] as i32..br[1] as i32 {
            if dashed(y, 0) {
                put(&mut out, w, h, x, y, [255, 80, 200, 200]);
            }
        }
    }
    if doc.settings.mirror_y {
        let y = view.to_view([0.0, sh as f32 / 2.0])[1].round() as i32;
        for x in tl[0] as i32..br[0] as i32 {
            if dashed(x, 0) {
                put(&mut out, w, h, x, y, [255, 80, 200, 200]);
            }
        }
    }

    // Slices.
    if opts.show_slices {
        for sl in &s.slices {
            let c = match sl.kind {
                SliceKind::Region => [80, 220, 255, 255],
                SliceKind::Hitbox => [255, 80, 80, 255],
                SliceKind::Hurtbox => [90, 230, 120, 255],
                SliceKind::Socket => [255, 220, 60, 255],
            };
            if sl.kind == SliceKind::Socket {
                let p = view.to_view([
                    sl.rect[0] as f32 + sl.rect[2] as f32 / 2.0,
                    sl.rect[1] as f32 + sl.rect[3] as f32 / 2.0,
                ]);
                let (cx, cy) = (p[0] as i32, p[1] as i32);
                hline(&mut out, w, h, cx - 5, cx + 5, cy, c);
                vline(&mut out, w, h, cx, cy - 5, cy + 5, c);
            } else {
                rect_outline(&mut out, w, h, view, sl.rect, c);
            }
            if let Some(n) = sl.nine {
                let guides = [
                    (true, sl.rect[0] + n[0]),
                    (true, sl.rect[0] + sl.rect[2] - n[2]),
                    (false, sl.rect[1] + n[1]),
                    (false, sl.rect[1] + sl.rect[3] - n[3]),
                ];
                for (vertical, at) in guides {
                    if vertical {
                        let x = view.to_view([at as f32, 0.0])[0].round() as i32;
                        let (y0, y1) = (
                            view.to_view([0.0, sl.rect[1] as f32])[1] as i32,
                            view.to_view([0.0, (sl.rect[1] + sl.rect[3]) as f32])[1] as i32,
                        );
                        for y in y0..y1 {
                            if dashed(y, 0) {
                                put(&mut out, w, h, x, y, c);
                            }
                        }
                    } else {
                        let y = view.to_view([0.0, at as f32])[1].round() as i32;
                        let (x0, x1) = (
                            view.to_view([sl.rect[0] as f32, 0.0])[0] as i32,
                            view.to_view([(sl.rect[0] + sl.rect[2]) as f32, 0.0])[0] as i32,
                        );
                        for x in x0..x1 {
                            if dashed(x, 0) {
                                put(&mut out, w, h, x, y, c);
                            }
                        }
                    }
                }
            }
        }
        if let Some(r) = doc.preview_slice {
            rect_outline(&mut out, w, h, view, r, [80, 220, 255, 255]);
        }
    }

    // The pivot.
    if opts.show_pivot {
        let p = view.to_view(s.pivot);
        let (cx, cy) = (p[0].round() as i32, p[1].round() as i32);
        hline(&mut out, w, h, cx - 6, cx + 6, cy, [255, 120, 40, 255]);
        vline(&mut out, w, h, cx, cy - 6, cy + 6, [255, 120, 40, 255]);
    }

    // The selection's marching ants, along the edges between selected and
    // unselected pixels.
    if opts.show_selection {
        if let Some(m) = &doc.selection {
            let mut n = 0i32;
            for sy in 0..sh {
                for sx in 0..sw {
                    if !m.contains(sx, sy) {
                        continue;
                    }
                    let a = view.to_view([sx as f32, sy as f32]);
                    let b = view.to_view([sx as f32 + 1.0, sy as f32 + 1.0]);
                    let (x0, y0, x1, y1) = (
                        a[0].round() as i32,
                        a[1].round() as i32,
                        b[0].round() as i32 - 1,
                        b[1].round() as i32 - 1,
                    );
                    if x1 < 0 || y1 < 0 || x0 >= w as i32 || y0 >= h as i32 {
                        continue;
                    }
                    let ant = |i: i32, phase: u32| {
                        if dashed(i, phase) {
                            [255, 255, 255, 255]
                        } else {
                            [0, 0, 0, 255]
                        }
                    };
                    if !m.contains(sx, sy - 1) {
                        for x in x0.max(0)..=x1.min(w as i32 - 1) {
                            put(&mut out, w, h, x, y0, ant(x, opts.ants_phase));
                        }
                    }
                    if !m.contains(sx, sy + 1) {
                        for x in x0.max(0)..=x1.min(w as i32 - 1) {
                            put(&mut out, w, h, x, y1, ant(x, opts.ants_phase));
                        }
                    }
                    if !m.contains(sx - 1, sy) {
                        for y in y0.max(0)..=y1.min(h as i32 - 1) {
                            put(&mut out, w, h, x0, y, ant(y, opts.ants_phase));
                        }
                    }
                    if !m.contains(sx + 1, sy) {
                        for y in y0.max(0)..=y1.min(h as i32 - 1) {
                            put(&mut out, w, h, x1, y, ant(y, opts.ants_phase));
                        }
                    }
                    n += 1;
                }
            }
            let _ = n;
        }
    }

    // The lasso being drawn.
    if doc.lasso.len() > 1 {
        for pair in doc.lasso.windows(2) {
            for p in raster::line(pair[0], pair[1]) {
                let v = view.to_view([p.0 as f32 + 0.5, p.1 as f32 + 0.5]);
                put(
                    &mut out,
                    w,
                    h,
                    v[0] as i32,
                    v[1] as i32,
                    [255, 255, 255, 255],
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sprite;

    #[test]
    fn coordinates_round_trip() {
        let v = View {
            zoom: 4.0,
            pan: [10.0, 20.0],
        };
        assert_eq!(v.to_canvas([10.0, 20.0]), (0, 0));
        assert_eq!(v.to_canvas([13.9, 23.9]), (0, 0));
        assert_eq!(v.to_canvas([14.0, 20.0]), (1, 0));
        assert_eq!(v.to_canvas([9.0, 19.0]), (-1, -1));
        assert_eq!(v.to_view([2.0, 1.0]), [18.0, 24.0]);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_cursor() {
        let mut v = View {
            zoom: 4.0,
            pan: [10.0, 20.0],
        };
        let at = [50.0, 60.0];
        let before = v.to_canvas(at);
        v.zoom_at(at, 2.0);
        assert_eq!(v.zoom, 8.0);
        assert_eq!(v.to_canvas(at), before);
        v.zoom_at(at, 1000.0);
        assert_eq!(v.zoom, ZOOM_MAX);
    }

    #[test]
    fn fit_centres_the_sprite() {
        let mut v = View::default();
        v.fit(200.0, 100.0, 16, 16);
        assert_eq!(v.zoom, 4.0);
        assert_eq!(v.pan, [(200.0 - 64.0) / 2.0, (100.0 - 64.0) / 2.0]);
    }

    #[test]
    fn render_shows_pixels_as_hard_squares() {
        let mut d = Document::new(Sprite::new(4, 4).unwrap());
        raster::put(
            &mut d.sprite.cel_mut(0, 0).pixels,
            4,
            4,
            1,
            1,
            [255, 0, 0, 255],
        );
        let v = View {
            zoom: 8.0,
            pan: [4.0, 4.0],
        };
        let buf = render(
            &d,
            &v,
            &ViewOptions {
                checker: false,
                ..Default::default()
            },
            48,
            48,
        );
        let at = |x: u32, y: u32| {
            let i = ((y * 48 + x) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2]]
        };
        // Sprite pixel (1,1) covers viewport 12..20.
        assert_eq!(at(12, 12), [255, 0, 0]);
        assert_eq!(at(19, 19), [255, 0, 0]);
        assert_ne!(at(20, 20), [255, 0, 0]);
        assert_ne!(at(11, 12), [255, 0, 0]);
    }

    #[test]
    fn selection_and_slices_draw_without_panicking() {
        let mut d = Document::new(Sprite::new(8, 8).unwrap());
        d.select_all();
        d.sprite.add_slice(SliceKind::Hitbox, [1, 1, 3, 3]);
        d.sprite.add_slice(SliceKind::Socket, [4, 4, 1, 1]);
        d.sprite.slices[0].nine = Some([1, 1, 1, 1]);
        let mut v = View::default();
        v.fit(120.0, 120.0, 8, 8);
        let opts = ViewOptions {
            pixel_grid: true,
            user_grid: true,
            tile_preview: true,
            onion: Onion {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let buf = render(&d, &v, &opts, 120, 120);
        assert_eq!(buf.len(), 120 * 120 * 4);
    }
}

/// The zoom levels the wheel steps through (whole numbers keep pixels square).
pub const ZOOM_STEPS: [f32; 17] = [
    0.25, 0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 80.0, 96.0, 128.0,
];

/// The next level above (or below) a zoom.
pub fn step_zoom(zoom: f32, up: bool) -> f32 {
    if up {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|z| *z > zoom + 1e-3)
            .unwrap_or(ZOOM_MAX)
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|z| *z < zoom - 1e-3)
            .unwrap_or(ZOOM_MIN)
    }
}

impl View {
    /// Zooms to the next level around `at`.
    pub fn step_at(&mut self, at: [f32; 2], up: bool) {
        let target = step_zoom(self.zoom, up);
        self.zoom_at(at, target / self.zoom);
    }
}

#[cfg(test)]
mod step_tests {
    use super::*;

    #[test]
    fn steps_walk_the_levels() {
        assert_eq!(step_zoom(1.0, true), 2.0);
        assert_eq!(step_zoom(8.0, false), 6.0);
        assert_eq!(step_zoom(5.0, true), 6.0);
        assert_eq!(step_zoom(ZOOM_MAX, true), ZOOM_MAX);
        assert_eq!(step_zoom(ZOOM_MIN, false), ZOOM_MIN);
        let mut v = View {
            zoom: 4.0,
            pan: [0.0, 0.0],
        };
        v.step_at([10.0, 10.0], true);
        assert_eq!(v.zoom, 6.0);
    }
}
