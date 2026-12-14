//! The timeline's geometry: where frames, layers, tags and the controls of a
//! row sit in the surface the editor draws it into, and what a pointer
//! position hits. No UI: the editor's renderer draws from this, and its
//! pointer handlers ask it, so what is drawn is what is clicked.
//!
//! Units are the surface's logical pixels, its top left at 0, 0. Layer 0 is
//! the bottom of the stack and the bottom row; the top row is the topmost
//! layer.

use std::ops::Range;

pub const GUTTER: f32 = 168.0;
pub const TAG_H: f32 = 14.0;
pub const RULER_H: f32 = 30.0;
pub const ROW_H: f32 = 22.0;
pub const MIN_CELL: f32 = 6.0;
pub const MAX_CELL: f32 = 72.0;
pub const DEFAULT_CELL: f32 = 22.0;

/// What a pointer position is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    None,
    /// The frame numbers: scrub.
    Ruler {
        frame: usize,
    },
    /// A tag's bar.
    Tag {
        index: usize,
        frame: usize,
    },
    /// A cel.
    Cel {
        layer: usize,
        frame: usize,
    },
    Eye {
        layer: usize,
    },
    Lock {
        layer: usize,
    },
    Name {
        layer: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub cell_w: f32,
    pub scroll: [f32; 2],
    pub frames: usize,
    pub layers: usize,
}

impl Layout {
    pub fn new(
        frames: usize,
        layers: usize,
        cell_w: f32,
        scroll: [f32; 2],
        size: [f32; 2],
    ) -> Self {
        let mut l = Self {
            width: size[0],
            height: size[1],
            cell_w: cell_w.clamp(MIN_CELL, MAX_CELL),
            scroll,
            frames,
            layers,
        };
        l.clamp_scroll();
        l
    }

    /// The height of the tag row and the ruler together.
    pub fn header(&self) -> f32 {
        TAG_H + RULER_H
    }

    /// The area frames are drawn in.
    pub fn viewport(&self) -> [f32; 2] {
        [
            (self.width - GUTTER).max(0.0),
            (self.height - self.header()).max(0.0),
        ]
    }

    pub fn content(&self) -> [f32; 2] {
        [self.frames as f32 * self.cell_w, self.layers as f32 * ROW_H]
    }

    pub fn clamp_scroll(&mut self) {
        let (c, v) = (self.content(), self.viewport());
        self.scroll[0] = self.scroll[0].clamp(0.0, (c[0] - v[0]).max(0.0));
        self.scroll[1] = self.scroll[1].clamp(0.0, (c[1] - v[1]).max(0.0));
    }

    /// The left edge of frame `f`.
    pub fn frame_x(&self, f: usize) -> f32 {
        GUTTER + f as f32 * self.cell_w - self.scroll[0]
    }

    /// The top of row `row` (0 is the topmost layer).
    pub fn row_y(&self, row: usize) -> f32 {
        self.header() + row as f32 * ROW_H - self.scroll[1]
    }

    /// The row a layer is drawn in.
    pub fn row_of(&self, layer: usize) -> usize {
        self.layers.saturating_sub(1 + layer)
    }

    pub fn layer_of(&self, row: usize) -> usize {
        self.layers.saturating_sub(1 + row)
    }

    pub fn visible_frames(&self) -> Range<usize> {
        if self.frames == 0 {
            return 0..0;
        }
        let first = (self.scroll[0] / self.cell_w).floor().max(0.0) as usize;
        let last = ((self.scroll[0] + self.viewport()[0]) / self.cell_w).ceil() as usize;
        first.min(self.frames)..last.min(self.frames)
    }

    pub fn visible_rows(&self) -> Range<usize> {
        if self.layers == 0 {
            return 0..0;
        }
        let first = (self.scroll[1] / ROW_H).floor().max(0.0) as usize;
        let last = ((self.scroll[1] + self.viewport()[1]) / ROW_H).ceil() as usize;
        first.min(self.layers)..last.min(self.layers)
    }

    /// The frame under x, clamped to the frames there are.
    pub fn frame_at_x(&self, x: f32) -> usize {
        if self.frames == 0 {
            return 0;
        }
        let f = ((x - GUTTER + self.scroll[0]) / self.cell_w).floor();
        f.clamp(0.0, (self.frames - 1) as f32) as usize
    }

    /// Scroll just enough that frame `f` is in view.
    pub fn reveal_frame(&mut self, f: usize) {
        let (left, right) = (f as f32 * self.cell_w, (f + 1) as f32 * self.cell_w);
        let view = self.viewport()[0];
        if left < self.scroll[0] {
            self.scroll[0] = left;
        } else if right > self.scroll[0] + view {
            self.scroll[0] = right - view;
        }
        self.clamp_scroll();
    }

    /// Scroll just enough that `layer`'s row is in view.
    pub fn reveal_layer(&mut self, layer: usize) {
        let row = self.row_of(layer) as f32;
        let (top, bottom) = (row * ROW_H, (row + 1.0) * ROW_H);
        let view = self.viewport()[1];
        if top < self.scroll[1] {
            self.scroll[1] = top;
        } else if bottom > self.scroll[1] + view {
            self.scroll[1] = bottom - view;
        }
        self.clamp_scroll();
    }

    /// Zoom the cells by `factor`, keeping the frame under `x` where it is.
    pub fn zoom(&mut self, factor: f32, x: f32) {
        let anchor = (x - GUTTER + self.scroll[0]) / self.cell_w;
        self.cell_w = (self.cell_w * factor).clamp(MIN_CELL, MAX_CELL);
        self.scroll[0] = anchor * self.cell_w - (x - GUTTER);
        self.clamp_scroll();
    }

    /// Where the eye, lock and name of a row's gutter sit: the x ranges.
    pub fn eye_x() -> Range<f32> {
        6.0..22.0
    }
    pub fn lock_x() -> Range<f32> {
        24.0..40.0
    }
    pub fn name_x() -> Range<f32> {
        44.0..GUTTER
    }

    /// What the position is over; `tags` are each tag's frame range.
    pub fn hit(&self, x: f32, y: f32, tags: &[(usize, usize)]) -> Hit {
        if x < 0.0 || y < 0.0 || x >= self.width || y >= self.height {
            return Hit::None;
        }
        if y < TAG_H {
            if x < GUTTER {
                return Hit::None;
            }
            let frame = self.frame_at_x(x);
            return tags
                .iter()
                .position(|&(a, b)| a <= frame && frame <= b)
                .map_or(Hit::None, |index| Hit::Tag { index, frame });
        }
        if y < self.header() {
            return if x >= GUTTER {
                Hit::Ruler {
                    frame: self.frame_at_x(x),
                }
            } else {
                Hit::None
            };
        }
        let row = ((y - self.header() + self.scroll[1]) / ROW_H).floor();
        if row < 0.0 || row as usize >= self.layers {
            return Hit::None;
        }
        let layer = self.layer_of(row as usize);
        if x < GUTTER {
            return if Self::eye_x().contains(&x) {
                Hit::Eye { layer }
            } else if Self::lock_x().contains(&x) {
                Hit::Lock { layer }
            } else if Self::name_x().contains(&x) {
                Hit::Name { layer }
            } else {
                Hit::None
            };
        }
        let col = ((x - GUTTER + self.scroll[0]) / self.cell_w).floor();
        if col < 0.0 || col as usize >= self.frames {
            return Hit::None;
        }
        Hit::Cel {
            layer,
            frame: col as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout::new(
            10,
            4,
            20.0,
            [0.0, 0.0],
            [GUTTER + 100.0, TAG_H + RULER_H + 2.0 * ROW_H],
        )
    }

    #[test]
    fn the_top_layer_is_the_top_row() {
        let l = layout();
        assert_eq!(l.row_of(3), 0);
        assert_eq!(l.layer_of(0), 3);
        assert_eq!(l.row_of(0), 3);
    }

    #[test]
    fn a_cel_hit_names_its_layer_and_frame() {
        let l = layout();
        let y = l.row_y(1) + 3.0;
        assert_eq!(
            l.hit(GUTTER + 45.0, y, &[]),
            Hit::Cel { layer: 2, frame: 2 }
        );
    }

    #[test]
    fn the_gutter_hits_eye_lock_and_name() {
        let l = layout();
        let y = l.row_y(0) + 3.0;
        assert_eq!(l.hit(10.0, y, &[]), Hit::Eye { layer: 3 });
        assert_eq!(l.hit(30.0, y, &[]), Hit::Lock { layer: 3 });
        assert_eq!(l.hit(80.0, y, &[]), Hit::Name { layer: 3 });
    }

    #[test]
    fn the_ruler_scrubs_and_the_tag_row_picks_tags() {
        let l = layout();
        assert_eq!(
            l.hit(GUTTER + 5.0, TAG_H + 4.0, &[]),
            Hit::Ruler { frame: 0 }
        );
        assert_eq!(
            l.hit(GUTTER + 45.0, 3.0, &[(1, 3)]),
            Hit::Tag { index: 0, frame: 2 }
        );
        assert_eq!(l.hit(GUTTER + 5.0, 3.0, &[(1, 3)]), Hit::None);
    }

    #[test]
    fn scrolling_is_held_to_the_content() {
        let mut l = layout();
        l.scroll = [10_000.0, 10_000.0];
        l.clamp_scroll();
        assert_eq!(l.scroll[0], 10.0 * 20.0 - 100.0);
        assert_eq!(l.scroll[1], 4.0 * ROW_H - 2.0 * ROW_H);
        // Hits follow the scroll.
        let y = l.row_y(2) + 3.0;
        assert!(matches!(
            l.hit(GUTTER + 1.0, y, &[]),
            Hit::Cel { layer: 1, .. }
        ));
    }

    #[test]
    fn only_what_is_in_view_is_visible() {
        let mut l = layout();
        assert_eq!(l.visible_frames(), 0..5);
        l.scroll[0] = 50.0;
        assert_eq!(l.visible_frames(), 2..8);
        assert_eq!(l.visible_rows(), 0..2);
    }

    #[test]
    fn revealing_a_frame_scrolls_it_into_view() {
        let mut l = layout();
        l.reveal_frame(9);
        assert!(l.frame_x(9) >= GUTTER && l.frame_x(9) + 20.0 <= GUTTER + 100.0 + 0.01);
        l.reveal_frame(0);
        assert_eq!(l.scroll[0], 0.0);
    }

    #[test]
    fn zooming_keeps_the_frame_under_the_pointer() {
        let mut l = Layout::new(100, 2, 20.0, [100.0, 0.0], [GUTTER + 300.0, 80.0]);
        let x = GUTTER + 150.0;
        let before = (x - GUTTER + l.scroll[0]) / l.cell_w;
        l.zoom(1.5, x);
        let after = (x - GUTTER + l.scroll[0]) / l.cell_w;
        assert!((before - after).abs() < 0.01);
        assert_eq!(l.cell_w, 30.0);
    }

    #[test]
    fn nothing_is_hit_outside_the_surface_or_below_the_layers() {
        let l = layout();
        assert_eq!(l.hit(-1.0, 5.0, &[]), Hit::None);
        let big = Layout::new(10, 1, 20.0, [0.0, 0.0], [300.0, 200.0]);
        assert_eq!(big.hit(GUTTER + 5.0, big.row_y(1) + 3.0, &[]), Hit::None);
    }
}
