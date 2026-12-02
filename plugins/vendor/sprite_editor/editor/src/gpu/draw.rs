//! What a surface draws into: shapes in the surface's own logical pixels (its
//! top left is 0, 0), collected as instances for one GPU draw. Modelled on the
//! profiler timeline's list (`ui_flamegraph::view::gpu::list`), with the
//! sprite editor's own shapes added: images, checkerboards, grids and
//! selection ants.

use gpui::{Hsla, Rgba, Window, GLYPH_SUBPIXEL_STEPS};
use ui::PixelsExt as _;

use super::text::TextCache;

pub const BOX: f32 = 0.0;
pub const DASHED: f32 = 1.0;
pub const GLYPH: f32 = 2.0;
pub const SEGMENT: f32 = 3.0;
pub const TRIANGLE: f32 = 4.0;
pub const IMAGE: f32 = 5.0;
pub const CHECKER: f32 = 6.0;
pub const GRID: f32 = 7.0;
pub const ANTS: f32 = 8.0;

/// One shape, in the surface's device pixels (see `shader.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub extra: [f32; 4],
    pub clip: [f32; 4],
    pub shape: [f32; 4],
}

/// The line height text is placed in.
pub const LINE_HEIGHT: f32 = 14.0;

pub fn rgba(color: Hsla) -> [f32; 4] {
    let c: Rgba = color.into();
    [c.r, c.g, c.b, c.a]
}

/// A rectangle in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

pub struct DrawList<'a> {
    window: &'a Window,
    text: &'a mut TextCache,
    out: &'a mut Vec<Instance>,
    scale: f32,
    clip: [f32; 4],
}

impl<'a> DrawList<'a> {
    /// A list for a surface `width` by `height` logical pixels big.
    pub fn new(
        window: &'a Window,
        text: &'a mut TextCache,
        out: &'a mut Vec<Instance>,
        width: f32,
        height: f32,
        scale: f32,
    ) -> Self {
        out.clear();
        Self {
            window,
            text,
            out,
            scale,
            clip: [0.0, 0.0, width * scale, height * scale],
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    fn x(&self, x: f32) -> f32 {
        x * self.scale
    }

    fn y(&self, y: f32) -> f32 {
        y * self.scale
    }

    fn push(
        &mut self,
        kind: f32,
        rect: [f32; 4],
        color: [f32; 4],
        extra: [f32; 4],
        shape: [f32; 4],
    ) {
        let mut shape = shape;
        shape[2] = kind;
        self.out.push(Instance {
            rect,
            color,
            extra,
            clip: self.clip,
            shape,
        });
    }

    /// Draw within `area` only (and within what already clips).
    pub fn clip(&mut self, area: Rect, draw: impl FnOnce(&mut Self)) {
        let before = self.clip;
        self.clip = [
            self.x(area.x).max(before[0]),
            self.y(area.y).max(before[1]),
            self.x(area.x + area.w).min(before[2]),
            self.y(area.y + area.h).min(before[3]),
        ];
        if self.clip[0] < self.clip[2] && self.clip[1] < self.clip[3] {
            draw(self);
        }
        self.clip = before;
    }

    fn outside(&self, r: [f32; 4]) -> bool {
        r[0] + r[2] < self.clip[0]
            || r[1] + r[3] < self.clip[1]
            || r[0] > self.clip[2]
            || r[1] > self.clip[3]
    }

    fn device(&self, r: Rect) -> [f32; 4] {
        [self.x(r.x), self.y(r.y), r.w * self.scale, r.h * self.scale]
    }

    pub fn fill(&mut self, r: Rect, color: Hsla) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let d = self.device(r);
        if !self.outside(d) {
            self.push(BOX, d, rgba(color), [0.0; 4], [0.0; 4]);
        }
    }

    /// A box with rounded corners and a border, dashed or solid.
    pub fn quad(
        &mut self,
        r: Rect,
        radius: f32,
        fill: Hsla,
        border: f32,
        border_color: Hsla,
        dashed: bool,
    ) {
        let d = self.device(r);
        if self.outside(d) {
            return;
        }
        let radius = (radius * self.scale)
            .min(d[2] / 2.0)
            .min(d[3] / 2.0)
            .max(0.0);
        self.push(
            if dashed { DASHED } else { BOX },
            d,
            rgba(fill),
            rgba(border_color),
            [radius, border * self.scale, 0.0, 0.0],
        );
    }

    /// A one-device-pixel outline just inside `r`.
    pub fn outline(&mut self, r: Rect, color: Hsla) {
        self.quad(
            r,
            0.0,
            gpui::transparent_black(),
            1.0 / self.scale,
            color,
            false,
        );
    }

    pub fn segment(&mut self, from: (f32, f32), to: (f32, f32), width: f32, color: Hsla) {
        let rect = [self.x(from.0), self.y(from.1), self.x(to.0), self.y(to.1)];
        self.push(
            SEGMENT,
            rect,
            rgba(color),
            [0.0; 4],
            [0.0, width * self.scale, 0.0, 0.0],
        );
    }

    pub fn triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: Hsla) {
        let rect = [self.x(a.0), self.y(a.1), self.x(b.0), self.y(b.1)];
        let third = [self.x(c.0), self.y(c.1), 0.0, 0.0];
        self.push(TRIANGLE, rect, rgba(color), third, [0.0; 4]);
    }

    /// A sprite image from the surface's image atlas: `source` is where the
    /// picture sits in it (texels), `into` where it goes. Sampled nearest.
    pub fn image(&mut self, source: [u32; 4], into: Rect, tint: [f32; 4]) {
        let d = self.device(into);
        if d[2] <= 0.0 || d[3] <= 0.0 || self.outside(d) {
            return;
        }
        let extra = [
            source[0] as f32,
            source[1] as f32,
            source[2] as f32,
            source[3] as f32,
        ];
        self.push(IMAGE, d, tint, extra, [0.0; 4]);
    }

    /// A checkerboard of `cell` logical pixels, in two colours.
    pub fn checker(&mut self, r: Rect, cell: f32, a: Hsla, b: Hsla) {
        let d = self.device(r);
        if self.outside(d) {
            return;
        }
        self.push(
            CHECKER,
            d,
            rgba(a),
            rgba(b),
            [cell * self.scale, 0.0, 0.0, 0.0],
        );
    }

    /// Lines every `cell` (w, h) logical pixels, one of whose crossings is at
    /// `origin`, drawn within `r`.
    pub fn grid(&mut self, r: Rect, cell: (f32, f32), origin: (f32, f32), line: f32, color: Hsla) {
        let d = self.device(r);
        if self.outside(d) || cell.0 <= 0.0 || cell.1 <= 0.0 {
            return;
        }
        let extra = [
            cell.0 * self.scale,
            cell.1 * self.scale,
            self.x(origin.0),
            self.y(origin.1),
        ];
        self.push(
            GRID,
            d,
            rgba(color),
            extra,
            [line.max(1.0 / self.scale) * self.scale, 0.0, 0.0, 0.0],
        );
    }

    /// The marching ants of a selection mask at `mask` (texel x, y, width,
    /// height in the mask atlas), whose sprite pixels are `zoom` logical
    /// pixels big and start at `into`'s top left.
    pub fn ants(&mut self, mask: [u32; 4], into: Rect, zoom: f32, phase: f32) {
        let d = self.device(into);
        if self.outside(d) {
            return;
        }
        let extra = [
            mask[0] as f32,
            mask[1] as f32,
            mask[2] as f32,
            mask[3] as f32,
        ];
        self.push(
            ANTS,
            d,
            [1.0; 4],
            extra,
            [zoom * self.scale, 1.0 * self.scale, 0.0, phase],
        );
    }

    /// A dashed line along one axis (for guides and axes).
    pub fn dashed_line(&mut self, from: (f32, f32), to: (f32, f32), color: Hsla) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let (dash, gap) = (4.0, 3.0);
        let mut t = 0.0;
        while t < len {
            let e = (t + dash).min(len);
            self.segment(
                (from.0 + ux * t, from.1 + uy * t),
                (from.0 + ux * e, from.1 + uy * e),
                1.0,
                color,
            );
            t += dash + gap;
        }
    }

    pub fn text_width(&mut self, content: &str) -> f32 {
        self.text
            .line(self.window, content, false)
            .map_or(0.0, |line| line.width.as_f32())
    }

    /// One line of text with its top left at (`x`, `y`); returns its width.
    pub fn text(&mut self, content: &str, x: f32, y: f32, color: Hsla, bold: bool) -> f32 {
        let Some(line) = self.text.line(self.window, content, bold) else {
            return 0.0;
        };
        let width = line.width.as_f32();
        let (left, top) = (self.x(x), self.y(y));
        if self.outside([left, top, width * self.scale, LINE_HEIGHT * self.scale]) {
            return width;
        }
        let baseline = y
            + (LINE_HEIGHT - line.ascent.as_f32() - line.descent.as_f32()) / 2.0
            + line.ascent.as_f32();
        let ink = rgba(color);
        for run in &line.runs {
            for glyph in &run.glyphs {
                if glyph.is_emoji {
                    continue;
                }
                // The pen in device pixels: a whole pixel and a step within it.
                let pen_x = (x + glyph.position.x.as_f32()) * self.scale;
                let pen_y = (baseline + glyph.position.y.as_f32()) * self.scale;
                let steps = f32::from(GLYPH_SUBPIXEL_STEPS);
                let step = ((pen_x - pen_x.floor()) * steps).floor() as u8;
                // Left of the clip or right of it: not even rasterised.
                if pen_x > self.clip[2] || pen_x < self.clip[0] - 32.0 * self.scale {
                    continue;
                }
                let Some(slot) = self.text.glyph(self.window, run.font_id, glyph.id, step) else {
                    continue;
                };
                let rect = [
                    pen_x.floor() + slot.offset.0 as f32,
                    pen_y.floor() + slot.offset.1 as f32,
                    slot.size.0 as f32,
                    slot.size.1 as f32,
                ];
                self.out.push(Instance {
                    rect,
                    color: ink,
                    extra: [slot.texel.0 as f32, slot.texel.1 as f32, 0.0, 0.0],
                    clip: self.clip,
                    shape: [0.0, 0.0, GLYPH, 0.0],
                });
            }
        }
        width
    }

    /// `content` centred in `r`.
    pub fn text_centered(&mut self, content: &str, r: Rect, color: Hsla, bold: bool) {
        let w = self.text_width(content);
        self.text(
            content,
            r.x + (r.w - w) / 2.0,
            r.y + (r.h - LINE_HEIGHT) / 2.0,
            color,
            bold,
        );
    }
}
