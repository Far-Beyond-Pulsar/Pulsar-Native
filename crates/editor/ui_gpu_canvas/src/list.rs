//! What the timeline draws into: shapes in window coordinates, as the UI's own
//! paint calls take them, collected as instances for one GPU draw.

use gpui::{Bounds, Hsla, Pixels, RenderImage, Rgba, Window, GLYPH_SUBPIXEL_STEPS};
use ui::PixelsExt as _;

use crate::atlas::TextCache;
use crate::images::ImageCache;

pub const BOX: f32 = 0.0;
pub const DASHED: f32 = 1.0;
pub const GLYPH: f32 = 2.0;
pub const SEGMENT: f32 = 3.0;
pub const TRIANGLE: f32 = 4.0;
pub const IMAGE: f32 = 5.0;
pub const DIAMOND: f32 = 6.0;

/// One shape, in the surface's device pixels (see `graph.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub extra: [f32; 4],
    pub clip: [f32; 4],
    pub shape: [f32; 4],
}

/// The line height text is placed in, as `style::text` paints it.
const LINE_HEIGHT: f32 = 14.0;

fn rgba(color: Hsla) -> [f32; 4] {
    let c: Rgba = color.into();
    [c.r, c.g, c.b, c.a]
}

pub struct DrawList<'a> {
    window: &'a Window,
    text: &'a mut TextCache,
    images: &'a mut ImageCache,
    out: &'a mut Vec<Instance>,
    scale: f32,
    /// The surface's top left in the window's device pixels, on a whole pixel.
    origin: (f32, f32),
    clip: [f32; 4],
}

impl<'a> DrawList<'a> {
    /// A list for a surface covering `bounds` of the window.
    pub(crate) fn new(
        window: &'a Window,
        text: &'a mut TextCache,
        images: &'a mut ImageCache,
        out: &'a mut Vec<Instance>,
        bounds: Bounds<Pixels>,
        scale: f32,
    ) -> Self {
        out.clear();
        let origin = (
            (bounds.origin.x.as_f32() * scale).round(),
            (bounds.origin.y.as_f32() * scale).round(),
        );
        let clip = [
            0.0,
            0.0,
            bounds.size.width.as_f32() * scale,
            bounds.size.height.as_f32() * scale,
        ];
        Self {
            window,
            text,
            images,
            out,
            scale,
            origin,
            clip,
        }
    }

    fn x(&self, x: f32) -> f32 {
        x * self.scale - self.origin.0
    }

    fn y(&self, y: f32) -> f32 {
        y * self.scale - self.origin.1
    }

    fn push(&mut self, kind: f32, rect: [f32; 4], color: Hsla, extra: [f32; 4], shape: (f32, f32)) {
        self.out.push(Instance {
            rect,
            color: rgba(color),
            extra,
            clip: self.clip,
            shape: [shape.0, shape.1, kind, 0.0],
        });
    }

    /// Draw within `bounds` only (and within what already clips).
    pub fn clip(&mut self, bounds: Bounds<Pixels>, draw: impl FnOnce(&mut Self)) {
        let before = self.clip;
        let (x, y) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
        self.clip = [
            self.x(x).max(before[0]),
            self.y(y).max(before[1]),
            self.x(x + bounds.size.width.as_f32()).min(before[2]),
            self.y(y + bounds.size.height.as_f32()).min(before[3]),
        ];
        if self.clip[0] < self.clip[2] && self.clip[1] < self.clip[3] {
            draw(self);
        }
        self.clip = before;
    }

    fn outside(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        x + w < self.clip[0] || y + h < self.clip[1] || x > self.clip[2] || y > self.clip[3]
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let rect = [self.x(x), self.y(y), w * self.scale, h * self.scale];
        if !self.outside(rect[0], rect[1], rect[2], rect[3]) {
            self.push(BOX, rect, color, [0.0; 4], (0.0, 0.0));
        }
    }

    /// A box with rounded corners and a border, dashed or solid.
    #[allow(clippy::too_many_arguments)] // one box's geometry and looks
    pub fn quad(
        &mut self,
        bounds: Bounds<Pixels>,
        radius: f32,
        fill: Hsla,
        border: f32,
        border_color: Hsla,
        dashed: bool,
    ) {
        let rect = [
            self.x(bounds.origin.x.as_f32()),
            self.y(bounds.origin.y.as_f32()),
            bounds.size.width.as_f32() * self.scale,
            bounds.size.height.as_f32() * self.scale,
        ];
        if self.outside(rect[0], rect[1], rect[2], rect[3]) {
            return;
        }
        let radius = (radius * self.scale)
            .min(rect[2] / 2.0)
            .min(rect[3] / 2.0)
            .max(0.0);
        self.push(
            if dashed { DASHED } else { BOX },
            rect,
            fill,
            rgba(border_color),
            (radius, border * self.scale),
        );
    }

    pub fn segment(&mut self, from: (f32, f32), to: (f32, f32), width: f32, color: Hsla) {
        let rect = [self.x(from.0), self.y(from.1), self.x(to.0), self.y(to.1)];
        self.push(SEGMENT, rect, color, [0.0; 4], (0.0, width * self.scale));
    }

    pub fn triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: Hsla) {
        let rect = [self.x(a.0), self.y(a.1), self.x(b.0), self.y(b.1)];
        let third = [self.x(c.0), self.y(c.1), 0.0, 0.0];
        self.push(TRIANGLE, rect, color, third, (0.0, 0.0));
    }

    /// A diamond centred on (`x`, `y`), `rx` to its sides and `ry` to its
    /// points.
    pub fn diamond(&mut self, x: f32, y: f32, rx: f32, ry: f32, color: Hsla) {
        let rect = [
            self.x(x - rx),
            self.y(y - ry),
            2.0 * rx * self.scale,
            2.0 * ry * self.scale,
        ];
        if !self.outside(rect[0], rect[1], rect[2], rect[3]) {
            self.push(DIAMOND, rect, color, [0.0; 4], (0.0, 0.0));
        }
    }

    /// `image` over `bounds`. `false` when there was no room for it this
    /// frame, so the caller can draw a stand-in.
    pub fn image(&mut self, image: &RenderImage, bounds: Bounds<Pixels>) -> bool {
        let rect = [
            self.x(bounds.origin.x.as_f32()),
            self.y(bounds.origin.y.as_f32()),
            bounds.size.width.as_f32() * self.scale,
            bounds.size.height.as_f32() * self.scale,
        ];
        if self.outside(rect[0], rect[1], rect[2], rect[3]) {
            return true;
        }
        let Some(uv) = self.images.uv(image) else {
            return false;
        };
        self.push(IMAGE, rect, gpui::white(), uv, (0.0, 0.0));
        true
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
        if self.outside(left, top, width * self.scale, LINE_HEIGHT * self.scale) {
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
                // The pen in the window's device pixels, as the UI places it:
                // a whole pixel and a step within it.
                let pen_x = (x + glyph.position.x.as_f32()) * self.scale;
                let pen_y = (baseline + glyph.position.y.as_f32()) * self.scale;
                let steps = f32::from(GLYPH_SUBPIXEL_STEPS);
                let step = ((pen_x - pen_x.floor()) * steps).floor() as u8;
                // Left of the clip or right of it: not even rasterised.
                let local = pen_x - self.origin.0;
                if local > self.clip[2] || local < self.clip[0] - 32.0 * self.scale {
                    continue;
                }
                let Some(slot) = self.text.glyph(self.window, run.font_id, glyph.id, step) else {
                    continue;
                };
                let rect = [
                    pen_x.floor() + slot.offset.0 as f32 - self.origin.0,
                    pen_y.floor() + slot.offset.1 as f32 - self.origin.1,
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
}
