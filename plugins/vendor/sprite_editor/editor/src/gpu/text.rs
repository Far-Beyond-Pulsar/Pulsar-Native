//! The glyphs a surface has drawn, as the UI rasterises them, packed into one
//! texture; and the lines of text already shaped. (Modelled on the profiler
//! timeline's cache, `ui_flamegraph::view::gpu::atlas`.)

use std::collections::HashMap;

use gpui::{Font, FontId, FontWeight, GlyphId, ShapedLine, SharedString, TextRun, Window};



pub const SIZE: u32 = 2048;
/// Shaped lines kept before the cache starts over.
const MAX_LINES: usize = 30_000;

/// Where a glyph's mask sits, and where it goes from the pen.
#[derive(Clone, Copy)]
pub struct Slot {
    pub texel: (u32, u32),
    pub size: (u32, u32),
    pub offset: (i32, i32),
}

/// A mask still to be copied to the texture.
pub struct Upload {
    pub texel: (u32, u32),
    pub size: (u32, u32),
    pub alpha: Vec<u8>,
}

#[derive(Default)]
pub struct Shelves {
    x: u32,
    y: u32,
    height: u32,
}

impl Shelves {
    /// A free `width` by `height` place, with a texel of room around it;
    /// `None` when the texture is full.
    pub fn place(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width + 1 > SIZE {
            return None;
        }
        if self.x + width + 1 > SIZE {
            self.y += self.height + 1;
            self.x = 0;
            self.height = 0;
        }
        if self.y + height + 1 > SIZE {
            return None;
        }
        let at = (self.x, self.y);
        self.x += width + 1;
        self.height = self.height.max(height);
        Some(at)
    }
}

#[derive(Default)]
pub struct TextCache {
    /// The UI's font, taken from a paint of the window.
    font: Option<Font>,
    scale: f32,
    /// The text size, in logical pixels.
    pub size: f32,
    /// Regular and bold, by text.
    lines: HashMap<String, [Option<ShapedLine>; 2]>,
    glyphs: HashMap<(FontId, GlyphId, u8), Option<Slot>>,
    shelves: Shelves,
    pub uploads: Vec<Upload>,
    /// The texture ran out of room: what was drawn this time is incomplete.
    pub full: bool,
}

impl TextCache {
    /// Called from a paint, where the window's text style is the UI's.
    pub fn prepare(&mut self, font: Font, scale: f32) {
        if self.font.as_ref() != Some(&font) {
            self.font = Some(font);
            self.lines.clear();
        }
        if self.scale != scale {
            self.scale = scale;
            self.lines.clear();
            self.forget_glyphs();
        }
    }

    pub fn forget_glyphs(&mut self) {
        self.glyphs.clear();
        self.uploads.clear();
        self.shelves = Shelves::default();
        self.full = false;
    }

    pub fn line(&mut self, window: &Window, content: &str, bold: bool) -> Option<ShapedLine> {
        let weight = usize::from(bold);
        if let Some(line) = self.lines.get(content).and_then(|l| l[weight].clone()) {
            return Some(line);
        }
        let mut font = self.font.clone()?;
        if bold {
            font.weight = FontWeight::SEMIBOLD;
        }
        // A label is one line whatever the name holds.
        let shown: SharedString = content.replace(['\n', '\r'], " ").into();
        let run = TextRun {
            len: shown.len(),
            font,
            color: gpui::black().into(),
            background_color: None,
            underline: None,
            strikethrough: None,
            letter_spacing: None,
        };
        let line = window
            .text_system()
            .shape_line(shown, gpui::px(self.size), &[run], None);
        if self.lines.len() >= MAX_LINES {
            self.lines.clear();
        }
        self.lines.entry(content.to_owned()).or_default()[weight] = Some(line.clone());
        Some(line)
    }

    pub fn glyph(
        &mut self,
        window: &Window,
        font: FontId,
        glyph: GlyphId,
        subpixel: u8,
    ) -> Option<Slot> {
        let key = (font, glyph, subpixel);
        if let Some(&slot) = self.glyphs.get(&key) {
            return slot;
        }
        let mask = window
            .text_system()
            .glyph_coverage(font, glyph, gpui::px(self.size), self.scale, subpixel)
            .ok()
            .flatten();
        let slot = match mask {
            None => None,
            Some(mask) => {
                let size = (mask.size.width.0 as u32, mask.size.height.0 as u32);
                // One byte a pixel, or the copy to the texture would fail.
                if mask.alpha.len() != size.0 as usize * size.1 as usize {
                    self.glyphs.insert(key, None);
                    return None;
                }
                let Some(texel) = self.shelves.place(size.0, size.1) else {
                    self.full = true;
                    return None;
                };
                self.uploads.push(Upload {
                    texel,
                    size,
                    alpha: mask.alpha,
                });
                Some(Slot {
                    texel,
                    size,
                    offset: (mask.offset.x.0, mask.offset.y.0),
                })
            }
        };
        self.glyphs.insert(key, slot);
        slot
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{Shelves, SIZE};

    #[test]
    fn places_never_overlap_and_the_texture_fills_up() {
        let mut shelves = Shelves::default();
        let mut taken: Vec<(u32, u32)> = Vec::new();
        while let Some(at) = shelves.place(100, 100) {
            assert!(at.0 + 100 <= SIZE && at.1 + 100 <= SIZE);
            assert!(taken
                .iter()
                .all(|t| t.0.abs_diff(at.0) > 100 || t.1.abs_diff(at.1) > 100));
            taken.push(at);
        }
        assert_eq!(taken.len(), (SIZE as usize / 101).pow(2));
    }
}
