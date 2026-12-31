//! The open document: the sprite, what is selected and active, the tool
//! settings, the stroke in progress and the undo history. No UI in here, so
//! it is tested without a window.

use crate::{
    edit,
    history::Edit,
    io,
    raster::{self, BrushShape, Pt, Symmetry},
    selection::Combine,
    tools::{self, Brush, Ink},
    Mask, Rgba, Sprite,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One undo step.
struct Entry {
    label: String,
    edit: Edit,
}

/// What the document's history did, for a host that mirrors it (the editor's
/// shared undo history and its Edit menu).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEvent {
    Push(String),
    Undo(String),
    Redo(String),
    Saved,
    /// This many of the oldest undo steps are gone: they no longer fit the
    /// history's memory ([`HISTORY_BYTES`]).
    Forgot(usize),
}

/// The most undo steps a document keeps.
pub const HISTORY_CAP: usize = 200;

/// The most pixel memory its undo and redo steps hold. The latest step stays
/// whatever it takes. Layer, frame and tag changes share the cels they leave
/// alone, so only what rewrites whole cels (a scale, a rotation) comes near.
const HISTORY_BYTES: usize = 512 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Pencil,
    Eraser,
    Line,
    Rect,
    Ellipse,
    Fill,
    Eyedropper,
    SelectRect,
    SelectEllipse,
    Lasso,
    Wand,
    Move,
    Slice,
    Pivot,
    Pan,
}

impl Tool {
    pub const ALL: [Tool; 15] = [
        Tool::Pencil,
        Tool::Eraser,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Fill,
        Tool::Eyedropper,
        Tool::SelectRect,
        Tool::SelectEllipse,
        Tool::Lasso,
        Tool::Wand,
        Tool::Move,
        Tool::Slice,
        Tool::Pivot,
        Tool::Pan,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pencil => "Pencil (B)",
            Tool::Eraser => "Eraser (E)",
            Tool::Line => "Line (L)",
            Tool::Rect => "Rectangle (R)",
            Tool::Ellipse => "Ellipse (O)",
            Tool::Fill => "Fill (G)",
            Tool::Eyedropper => "Eyedropper (I)",
            Tool::SelectRect => "Rectangle select (M)",
            Tool::SelectEllipse => "Ellipse select",
            Tool::Lasso => "Lasso (Q)",
            Tool::Wand => "Magic wand (W)",
            Tool::Move => "Move selection (V)",
            Tool::Slice => "Slice (S)",
            Tool::Pivot => "Pivot (P)",
            Tool::Pan => "Pan (H)",
        }
    }

    /// The key that picks the tool.
    pub fn key(self) -> Option<&'static str> {
        Some(match self {
            Tool::Pencil => "b",
            Tool::Eraser => "e",
            Tool::Line => "l",
            Tool::Rect => "r",
            Tool::Ellipse => "o",
            Tool::Fill => "g",
            Tool::Eyedropper => "i",
            Tool::SelectRect => "m",
            Tool::Lasso => "q",
            Tool::Wand => "w",
            Tool::Move => "v",
            Tool::Slice => "s",
            Tool::Pivot => "p",
            Tool::Pan => "h",
            Tool::SelectEllipse => return None,
        })
    }
}

/// How the pencil's ink behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InkKind {
    Normal,
    LockAlpha,
    Lighten,
    Darken,
    Dither,
}

impl InkKind {
    pub const ALL: [InkKind; 5] = [
        InkKind::Normal,
        InkKind::LockAlpha,
        InkKind::Lighten,
        InkKind::Darken,
        InkKind::Dither,
    ];

    pub fn label(self) -> &'static str {
        match self {
            InkKind::Normal => "Normal",
            InkKind::LockAlpha => "Lock alpha",
            InkKind::Lighten => "Lighten",
            InkKind::Darken => "Darken",
            InkKind::Dither => "Dither",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolSettings {
    pub brush_size: u32,
    pub shape: BrushShape,
    pub ink: InkKind,
    /// Dither density, or shading strength, 0..=1.
    pub amount: f32,
    pub pixel_perfect: bool,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub tiled: bool,
    pub tolerance: u8,
    pub contiguous: bool,
    pub shape_filled: bool,
    pub select_mode: Combine,
    /// The wand, fill and eyedropper read the flattened frame, not the cel.
    pub sample_all_layers: bool,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            brush_size: 1,
            shape: BrushShape::Round,
            ink: InkKind::Normal,
            amount: 0.5,
            pixel_perfect: true,
            mirror_x: false,
            mirror_y: false,
            tiled: false,
            tolerance: 0,
            contiguous: true,
            shape_filled: false,
            select_mode: Combine::Replace,
            sample_all_layers: false,
        }
    }
}

/// Copied pixels, shared by every open sprite editor.
#[derive(Clone)]
pub struct Clip {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>,
}

static CLIPBOARD: Mutex<Option<Clip>> = Mutex::new(None);

struct Stroke {
    tool: Tool,
    layer: usize,
    frame: usize,
    start: Pt,
    samples: Vec<Pt>,
    before: crate::model::Pixels,
    /// The selection when the stroke began (the move tool's lifted area, or
    /// what a new selection combines with).
    lifted: Option<Mask>,
    copy: bool,
    ink: Ink,
}

pub struct Document {
    pub sprite: Sprite,
    pub path: Option<PathBuf>,
    pub layer: usize,
    pub frame: usize,
    pub tool: Tool,
    pub settings: ToolSettings,
    pub fg: Rgba,
    pub bg: Rgba,
    pub selection: Option<Mask>,
    undo_stack: Vec<Entry>,
    redo_stack: Vec<Entry>,
    saved_at: Option<usize>,
    events: Vec<HistoryEvent>,
    /// A slice being dragged, in canvas pixels, for the overlay.
    pub preview_slice: Option<[i32; 4]>,
    /// Lasso points so far.
    pub lasso: Vec<Pt>,
    stroke: Option<Stroke>,
    revision: u64,
    /// The last thing that went wrong or was done, for the status line.
    pub status: String,
}

impl Document {
    pub fn new(sprite: Sprite) -> Self {
        let fg = sprite
            .palette
            .colors
            .get(1)
            .copied()
            .unwrap_or([0, 0, 0, 255]);
        Self {
            sprite,
            path: None,
            layer: 0,
            frame: 0,
            tool: Tool::Pencil,
            settings: ToolSettings::default(),
            fg,
            bg: [0, 0, 0, 0],
            selection: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            saved_at: Some(0),
            events: Vec::new(),
            preview_slice: None,
            lasso: Vec::new(),
            stroke: None,
            revision: 1,
            status: String::new(),
        }
    }

    /// A document from the file's bytes; none or blank bytes are a new 32x32 sprite.
    pub fn from_file(path: Option<&Path>, bytes: Option<&[u8]>) -> Result<Self, String> {
        let sprite = match bytes {
            Some(b) if !b.iter().all(u8::is_ascii_whitespace) => {
                io::from_bytes(b).map_err(|e| e.to_string())?
            }
            _ => Sprite::new(32, 32).map_err(|e| e.to_string())?,
        };
        let mut d = Self::new(sprite);
        d.path = path.map(Path::to_path_buf);
        Ok(d)
    }

    /// Bumped by every change the canvas or panels show.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn touch(&mut self) {
        self.revision += 1;
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_at != Some(self.undo_stack.len())
    }

    pub fn is_stroking(&self) -> bool {
        self.stroke.is_some()
    }

    fn clamp_active(&mut self) {
        self.layer = self.layer.min(self.sprite.layers.len() - 1);
        self.frame = self.frame.min(self.sprite.frames.len() - 1);
        if self
            .selection
            .as_ref()
            .is_some_and(|m| (m.w, m.h) != (self.sprite.width, self.sprite.height))
        {
            self.selection = None;
        }
    }

    pub fn can_edit_active(&self) -> bool {
        let l = &self.sprite.layers[self.layer];
        !l.locked && l.visible
    }

    fn brush(&self, erase: bool) -> Brush {
        let s = &self.settings;
        let ink = if erase {
            Ink::Erase
        } else {
            match s.ink {
                InkKind::Normal => Ink::Color(self.fg),
                InkKind::LockAlpha => Ink::LockAlpha(self.fg),
                InkKind::Lighten => Ink::Lighten(s.amount * 0.3),
                InkKind::Darken => Ink::Darken(s.amount * 0.3),
                InkKind::Dither => Ink::Dither(self.fg, s.amount),
            }
        };
        let mut sym = Symmetry::centred(self.sprite.width, self.sprite.height);
        sym.horizontal = s.mirror_x;
        sym.vertical = s.mirror_y;
        Brush {
            size: s.brush_size,
            shape: s.shape,
            ink,
            pixel_perfect: s.pixel_perfect && s.brush_size == 1,
            symmetry: sym,
            tiled: s.tiled,
        }
    }

    fn start_stroke(&mut self, tool: Tool, p: Pt, copy: bool, with_pixels: bool) {
        let before = if with_pixels {
            self.sprite.cel_mut(self.layer, self.frame).pixels.clone()
        } else {
            crate::model::Pixels::default()
        };
        let ink = self.brush(tool == Tool::Eraser).ink;
        self.stroke = Some(Stroke {
            tool,
            layer: self.layer,
            frame: self.frame,
            start: p,
            samples: vec![p],
            before,
            lifted: self.selection.clone(),
            copy,
            ink,
        });
    }

    // ── pointer-driven edits ────────────────────────────────────────────────

    /// A press at canvas pixel `p`. `alt` copies instead of moves for the move tool.
    pub fn begin(&mut self, p: Pt, alt: bool) {
        if self.stroke.is_some() {
            return;
        }
        let (w, h) = (self.sprite.width, self.sprite.height);
        match self.tool {
            Tool::Eyedropper => {
                let px = if self.settings.sample_all_layers {
                    crate::flatten(&self.sprite, self.frame)
                } else {
                    self.sprite
                        .cel(self.layer, self.frame)
                        .map(|c| c.pixels.to_vec())
                        .unwrap_or_default()
                };
                if !px.is_empty() {
                    if let Some(c) = tools::pick(&px, w, h, p) {
                        self.fg = c;
                        self.status = format!("Picked #{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                    }
                }
                self.touch();
            }
            Tool::Pencil
            | Tool::Eraser
            | Tool::Line
            | Tool::Rect
            | Tool::Ellipse
            | Tool::Move
            | Tool::Fill => {
                if !self.can_edit_active() {
                    self.status = "The active layer is locked or hidden".into();
                    self.touch();
                    return;
                }
                if self.tool == Tool::Move && self.selection.is_none() {
                    self.selection = Some(Mask::all(w, h));
                }
                self.start_stroke(self.tool, p, alt, true);
                self.rebuild_stroke(p);
                if self.tool == Tool::Fill {
                    self.end();
                }
            }
            Tool::SelectRect | Tool::SelectEllipse => {
                self.start_stroke(self.tool, p, false, false);
                self.rebuild_stroke(p);
            }
            Tool::Lasso => {
                self.lasso = vec![p];
                self.start_stroke(Tool::Lasso, p, false, false);
            }
            Tool::Wand => {
                let src = if self.settings.sample_all_layers {
                    crate::flatten(&self.sprite, self.frame)
                } else {
                    self.sprite.cel_mut(self.layer, self.frame).pixels.to_vec()
                };
                let m = Mask::wand(
                    &src,
                    w,
                    h,
                    p,
                    self.settings.tolerance,
                    self.settings.contiguous,
                );
                let prev = self.selection.clone();
                self.combine_selection(prev, m);
                if self.selection.as_ref().is_some_and(Mask::is_empty) {
                    self.selection = None;
                }
                self.touch();
            }
            Tool::Slice => {
                self.start_stroke(Tool::Slice, p, false, false);
                self.preview_slice = Some([p.0, p.1, 1, 1]);
                self.touch();
            }
            Tool::Pivot => {
                let before = self.sprite.clone();
                self.sprite.pivot = [p.0 as f32 + 0.5, p.1 as f32 + 0.5];
                let after = self.sprite.clone();
                self.push("Set pivot", Edit::whole(&before, &after));
            }
            Tool::Pan => {}
        }
    }

    /// The pointer moved with the button down.
    pub fn drag(&mut self, p: Pt) {
        let Some(s) = &mut self.stroke else { return };
        if s.samples.last() == Some(&p) {
            return;
        }
        s.samples.push(p);
        if s.tool == Tool::Lasso {
            self.lasso.push(p);
        }
        self.rebuild_stroke(p);
    }

    fn rebuild_stroke(&mut self, p: Pt) {
        let (w, h) = (self.sprite.width, self.sprite.height);
        let Some(s) = self.stroke.as_ref() else {
            return;
        };
        let mask = self.selection.clone();
        let (tool, layer, frame, start, ink) = (s.tool, s.layer, s.frame, s.start, s.ink);
        match tool {
            Tool::Pencil | Tool::Eraser | Tool::Line | Tool::Rect | Tool::Ellipse | Tool::Fill => {
                let brush = self.brush(tool == Tool::Eraser);
                let mut px = s.before.clone();
                match tool {
                    Tool::Pencil | Tool::Eraser => {
                        let pts = tools::stroke_points(&s.samples, brush.pixel_perfect);
                        tools::stamp(&mut px, w, h, &brush, &pts, mask.as_ref());
                    }
                    Tool::Line => tools::stamp(
                        &mut px,
                        w,
                        h,
                        &brush,
                        &raster::line(start, p),
                        mask.as_ref(),
                    ),
                    Tool::Rect => tools::stamp(
                        &mut px,
                        w,
                        h,
                        &brush,
                        &raster::rect(start, p, self.settings.shape_filled),
                        mask.as_ref(),
                    ),
                    Tool::Ellipse => tools::stamp(
                        &mut px,
                        w,
                        h,
                        &brush,
                        &raster::ellipse(start, p, self.settings.shape_filled),
                        mask.as_ref(),
                    ),
                    Tool::Fill => {
                        let src = if self.settings.sample_all_layers {
                            crate::flatten(&self.sprite, frame)
                        } else {
                            s.before.to_vec()
                        };
                        let flood = raster::flood_mask(
                            &src,
                            w,
                            h,
                            p,
                            self.settings.tolerance,
                            self.settings.contiguous,
                        );
                        tools::fill_mask(&mut px, w, h, &flood, ink, mask.as_ref(), brush.symmetry);
                    }
                    _ => unreachable!(),
                }
                self.sprite.cel_mut(layer, frame).pixels = px;
            }
            Tool::Move => {
                let (dx, dy) = (p.0 - start.0, p.1 - start.1);
                let lifted = s.lifted.clone().unwrap_or_else(|| Mask::all(w, h));
                let mut px = s.before.clone();
                if !s.copy {
                    for y in 0..h as i32 {
                        for x in 0..w as i32 {
                            if lifted.contains(x, y) {
                                raster::put(&mut px, w, h, x, y, [0; 4]);
                            }
                        }
                    }
                }
                for y in 0..h as i32 {
                    for x in 0..w as i32 {
                        if !lifted.contains(x, y) {
                            continue;
                        }
                        let c = raster::get(&s.before, w, h, x, y);
                        let (nx, ny) = (x + dx, y + dy);
                        if c[3] != 0 && nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                            let i = ((ny as u32 * w + nx as u32) * 4) as usize;
                            let mut d = [px[i], px[i + 1], px[i + 2], px[i + 3]];
                            crate::composite::blend_pixel(&mut d, c, crate::BlendMode::Normal, 1.0);
                            px[i..i + 4].copy_from_slice(&d);
                        }
                    }
                }
                self.sprite.cel_mut(layer, frame).pixels = px;
                self.selection = Some(lifted.translated(dx, dy));
            }
            Tool::SelectRect | Tool::SelectEllipse => {
                let shape = if tool == Tool::SelectRect {
                    Mask::rect(w, h, start, p)
                } else {
                    Mask::ellipse(w, h, start, p)
                };
                let prev = s.lifted.clone();
                self.combine_selection(prev, shape);
            }
            Tool::Slice => {
                let (x0, y0) = (start.0.min(p.0), start.1.min(p.1));
                self.preview_slice =
                    Some([x0, y0, (start.0 - p.0).abs() + 1, (start.1 - p.1).abs() + 1]);
            }
            Tool::Lasso => {
                let shape = Mask::lasso(w, h, &self.lasso);
                let prev = s.lifted.clone();
                self.combine_selection(prev, shape);
            }
            _ => {}
        }
        self.touch();
    }

    fn combine_selection(&mut self, previous: Option<Mask>, shape: Mask) {
        let mode = self.settings.select_mode;
        self.selection = Some(match previous {
            Some(mut prev) if mode != Combine::Replace => {
                prev.combine(&shape, mode);
                prev
            }
            _ => shape,
        });
    }

    /// The button went up: the stroke becomes one undo step.
    pub fn end(&mut self) {
        let Some(s) = self.stroke.take() else { return };
        let (w, h) = (self.sprite.width, self.sprite.height);
        match s.tool {
            Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso => {
                self.lasso.clear();
                if self.selection.as_ref().is_some_and(Mask::is_empty) {
                    self.selection = None;
                }
            }
            Tool::Slice => {
                if let Some(r) = self.preview_slice.take() {
                    let before = self.sprite.clone();
                    self.sprite.add_slice(crate::SliceKind::Region, r);
                    let after = self.sprite.clone();
                    self.push("Add slice", Edit::whole(&before, &after));
                }
            }
            tool => {
                let now = self.sprite.cel_mut(s.layer, s.frame).pixels.clone();
                if let Some(patch) = Edit::diff_cel(s.layer, s.frame, &s.before, &now, w, h) {
                    let label = match tool {
                        Tool::Pencil => "Draw",
                        Tool::Eraser => "Erase",
                        Tool::Line => "Line",
                        Tool::Rect => "Rectangle",
                        Tool::Ellipse => "Ellipse",
                        Tool::Fill => "Fill",
                        Tool::Move => "Move",
                        _ => "Edit",
                    };
                    self.push(label, Edit::Pixels(vec![patch]));
                } else if s.before.iter().all(|b| *b == 0) {
                    // Nothing changed: leave no empty cel behind.
                    self.sprite.layers[s.layer].cels[s.frame] = None;
                }
            }
        }
        self.touch();
    }

    fn push(&mut self, label: &str, edit: Edit) {
        {
            if !self.redo_stack.is_empty() {
                self.redo_stack.clear();
                if self.saved_at.is_some_and(|s| s > self.undo_stack.len()) {
                    self.saved_at = None;
                }
            }
            self.undo_stack.push(Entry {
                label: label.to_owned(),
                edit,
            });
            if self.undo_stack.len() > HISTORY_CAP {
                self.forget_oldest(1);
            }
            self.events.push(HistoryEvent::Push(label.to_owned()));
            self.fit_history(HISTORY_BYTES);
        }
        self.touch();
    }

    fn forget_oldest(&mut self, count: usize) {
        self.undo_stack.drain(..count);
        self.saved_at = self.saved_at.and_then(|saved| saved.checked_sub(count));
    }

    /// Drops the oldest steps until the rest hold at most `budget` bytes of
    /// pixels, keeping the latest.
    fn fit_history(&mut self, budget: usize) {
        let mut held = 0;
        let kept = self
            .undo_stack
            .iter()
            .rev()
            .take_while(|entry| {
                held += entry.edit.bytes();
                held <= budget
            })
            .count()
            .max(1);
        let forgotten = self.undo_stack.len().saturating_sub(kept);
        if forgotten > 0 {
            self.forget_oldest(forgotten);
            self.events.push(HistoryEvent::Forgot(forgotten));
        }
    }

    // ── structural and whole-cel edits ──────────────────────────────────────

    /// Runs `f` on the sprite and records one undo step covering the change.
    pub fn structural(
        &mut self,
        label: &str,
        f: impl FnOnce(&mut Sprite) -> crate::Result<()>,
    ) -> bool {
        let before = self.sprite.clone();
        match f(&mut self.sprite) {
            Ok(()) => {
                if self.sprite == before {
                    return false;
                }
                let after = self.sprite.clone();
                self.clamp_active();
                self.push(label, Edit::whole(&before, &after));
                true
            }
            Err(e) => {
                self.sprite = before;
                self.status = e.to_string();
                self.touch();
                false
            }
        }
    }

    /// Runs `f` on the active cel (with the selection) as one step.
    pub fn edit_cel(&mut self, label: &str, f: impl FnOnce(&mut Vec<u8>, u32, u32, Option<&Mask>)) {
        if !self.can_edit_active() {
            self.status = "The active layer is locked or hidden".into();
            self.touch();
            return;
        }
        let (w, h) = (self.sprite.width, self.sprite.height);
        let mask = self.selection.clone();
        let before = self.sprite.cel_mut(self.layer, self.frame).pixels.clone();
        let mut px = before.clone();
        f(&mut px, w, h, mask.as_ref());
        if let Some(patch) = Edit::diff_cel(self.layer, self.frame, &before, &px, w, h) {
            self.sprite.cel_mut(self.layer, self.frame).pixels = px;
            self.push(label, Edit::Pixels(vec![patch]));
        } else if before.iter().all(|b| *b == 0) {
            self.sprite.layers[self.layer].cels[self.frame] = None;
        }
    }

    pub fn flip_cel(&mut self, horizontal: bool) {
        let region = self.selection.as_ref().and_then(Mask::bounds);
        let label = if horizontal {
            "Flip horizontal"
        } else {
            "Flip vertical"
        };
        self.edit_cel(label, |px, w, h, _| {
            edit::flip(px, w, h, horizontal, region)
        });
    }

    pub fn adjust_cel(&mut self, how: edit::Adjust) {
        self.edit_cel("Adjust colors", |px, w, h, m| {
            edit::adjust(px, w, h, how, m)
        });
    }

    pub fn replace_color(&mut self, from: Rgba, to: Rgba) {
        let tol = self.settings.tolerance;
        self.edit_cel("Replace color", |px, w, _h, m| {
            edit::replace_color(px, from, to, tol, m, w)
        });
    }

    pub fn outline_cel(&mut self) {
        let c = self.fg;
        self.edit_cel("Outline", |px, w, h, _| edit::outline(px, w, h, c, false));
    }

    pub fn clear_selection_pixels(&mut self) {
        self.edit_cel("Delete", |px, w, h, m| {
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    if m.is_none_or(|m| m.contains(x, y)) {
                        raster::put(px, w, h, x, y, [0; 4]);
                    }
                }
            }
        });
    }

    pub fn fill_selection(&mut self) {
        let c = self.fg;
        self.edit_cel("Fill selection", |px, w, h, m| {
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    if m.is_none_or(|m| m.contains(x, y)) {
                        raster::put(px, w, h, x, y, c);
                    }
                }
            }
        });
    }

    // ── selection ───────────────────────────────────────────────────────────

    pub fn select_all(&mut self) {
        self.selection = Some(Mask::all(self.sprite.width, self.sprite.height));
        self.touch();
    }

    pub fn deselect(&mut self) {
        self.selection = None;
        self.touch();
    }

    pub fn invert_selection(&mut self) {
        let (w, h) = (self.sprite.width, self.sprite.height);
        let mut m = self.selection.take().unwrap_or_else(|| Mask::empty(w, h));
        m.invert();
        self.selection = (!m.is_empty()).then_some(m);
        self.touch();
    }

    pub fn grow_selection(&mut self, n: i32) {
        if let Some(m) = &mut self.selection {
            m.grow(n);
        }
        if self.selection.as_ref().is_some_and(Mask::is_empty) {
            self.selection = None;
        }
        self.touch();
    }

    // ── clipboard ───────────────────────────────────────────────────────────

    pub fn copy(&mut self) {
        let (w, h) = (self.sprite.width, self.sprite.height);
        let Some(cel) = self.sprite.cel(self.layer, self.frame) else {
            return;
        };
        let region = self
            .selection
            .as_ref()
            .and_then(Mask::bounds)
            .unwrap_or([0, 0, w as i32, h as i32]);
        let mut pixels = vec![0u8; (region[2] * region[3] * 4) as usize];
        for y in 0..region[3] {
            for x in 0..region[2] {
                let (sx, sy) = (region[0] + x, region[1] + y);
                if self.selection.as_ref().is_none_or(|m| m.contains(sx, sy)) {
                    let c = raster::get(&cel.pixels, w, h, sx, sy);
                    raster::put(&mut pixels, region[2] as u32, region[3] as u32, x, y, c);
                }
            }
        }
        *CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner()) = Some(Clip {
            w: region[2] as u32,
            h: region[3] as u32,
            pixels,
        });
        self.status = "Copied".into();
        self.touch();
    }

    pub fn cut(&mut self) {
        self.copy();
        self.clear_selection_pixels();
    }

    /// Pastes at the selection's corner (or the canvas's), selecting what was pasted.
    pub fn paste(&mut self) {
        let Some(clip) = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return;
        };
        let (w, h) = (self.sprite.width, self.sprite.height);
        let at = self
            .selection
            .as_ref()
            .and_then(Mask::bounds)
            .map_or((0, 0), |b| (b[0], b[1]));
        self.selection = None;
        self.edit_cel("Paste", |px, w, h, _| {
            for y in 0..clip.h as i32 {
                for x in 0..clip.w as i32 {
                    let c = raster::get(&clip.pixels, clip.w, clip.h, x, y);
                    let (nx, ny) = (x + at.0, y + at.1);
                    if c[3] != 0 && nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                        let i = ((ny as u32 * w + nx as u32) * 4) as usize;
                        let mut d = [px[i], px[i + 1], px[i + 2], px[i + 3]];
                        crate::composite::blend_pixel(&mut d, c, crate::BlendMode::Normal, 1.0);
                        px[i..i + 4].copy_from_slice(&d);
                    }
                }
            }
        });
        self.selection = Some(Mask::rect(
            w,
            h,
            at,
            (at.0 + clip.w as i32 - 1, at.1 + clip.h as i32 - 1),
        ));
        self.touch();
    }

    // ── history ─────────────────────────────────────────────────────────────

    pub fn undo(&mut self) {
        self.stroke = None;
        if let Some(e) = self.undo_stack.pop() {
            e.edit.revert(&mut self.sprite);
            self.events.push(HistoryEvent::Undo(e.label.clone()));
            self.redo_stack.push(e);
        }
        self.after_history();
    }

    pub fn redo(&mut self) {
        self.stroke = None;
        if let Some(e) = self.redo_stack.pop() {
            e.edit.apply(&mut self.sprite);
            self.events.push(HistoryEvent::Redo(e.label.clone()));
            self.undo_stack.push(e);
        }
        self.after_history();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo_stack.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo_stack.last().map(|e| e.label.as_str())
    }

    /// What the history did since the last call.
    pub fn take_history_events(&mut self) -> Vec<HistoryEvent> {
        std::mem::take(&mut self.events)
    }

    /// The current state is the saved one.
    pub fn mark_saved(&mut self) {
        self.saved_at = Some(self.undo_stack.len());
        self.events.push(HistoryEvent::Saved);
        self.status = "Saved".into();
        self.touch();
    }

    /// The file differs from the sprite although the history is at its saved
    /// step: an edit was undone while a newer state was being written.
    pub fn mark_unsaved(&mut self) {
        self.saved_at = None;
        self.touch();
    }

    fn after_history(&mut self) {
        self.stroke = None;
        self.clamp_active();
        self.touch();
    }

    // ── shared editing ──────────────────────────────────────────────────────

    /// The labels of the undo steps, oldest first.
    pub fn undo_labels(&self) -> impl Iterator<Item = &str> {
        self.undo_stack.iter().map(|e| e.label.as_str())
    }

    /// Takes a sprite holding others' changes. It is not an undo step; the
    /// steps that would take their changes back are forgotten, and the
    /// document counts as unsaved. A stroke in progress carries on over the
    /// new pixels.
    pub fn apply_shared(&mut self, sprite: Sprite) {
        if sprite == self.sprite {
            return;
        }
        // Pixel steps name cels by position.
        let same_shape = (sprite.width, sprite.height) == (self.sprite.width, self.sprite.height)
            && sprite
                .layers
                .iter()
                .map(|l| l.id)
                .eq(self.sprite.layers.iter().map(|l| l.id))
            && sprite
                .frames
                .iter()
                .map(|f| f.id)
                .eq(self.sprite.frames.iter().map(|f| f.id));
        // The active layer and frame stay the same ones, wherever they moved.
        let layer = self.sprite.layers.get(self.layer).map(|l| l.id);
        let frame = self.sprite.frames.get(self.frame).map(|f| f.id);
        if !same_shape {
            self.stroke = None;
            self.lasso.clear();
            self.preview_slice = None;
        } else if let Some(s) = self.stroke.as_mut().filter(|s| !s.before.is_empty()) {
            let theirs = sprite.cel(s.layer, s.frame).map(|c| c.pixels.as_slice());
            let mine = self
                .sprite
                .cel(s.layer, s.frame)
                .map(|c| c.pixels.as_slice());
            for (i, before) in s.before.chunks_exact_mut(4).enumerate() {
                let at = i * 4..i * 4 + 4;
                let new = theirs.map_or(&[0u8; 4][..], |p| &p[at.clone()]);
                if new != mine.map_or(&[0u8; 4][..], |p| &p[at.clone()]) {
                    before.copy_from_slice(new);
                }
            }
        }
        self.sprite = sprite;
        if let Some(at) = self.sprite.layers.iter().position(|l| Some(l.id) == layer) {
            self.layer = at;
        }
        if let Some(at) = self.sprite.frames.iter().position(|f| Some(f.id) == frame) {
            self.frame = at;
        }
        let keep_from = if same_shape {
            self.undo_stack
                .iter()
                .rposition(|e| matches!(e.edit, Edit::Whole { .. }))
                .map_or(0, |i| i + 1)
        } else {
            self.undo_stack.len()
        };
        self.undo_stack.drain(..keep_from);
        self.redo_stack.clear();
        self.saved_at = None;
        self.clamp_active();
        self.touch();
    }

    // ── files ───────────────────────────────────────────────────────────────

    /// The sheet image the sprite saves beside itself: what a
    /// `SpriteComponent` draws from.
    pub fn sheet_path(path: &Path) -> PathBuf {
        path.with_extension("sheet.png")
    }
    /// The files a save of `sprite` to `path` writes: the sheet image and the
    /// `.sprite`, whose `text` is made when it is not at hand. It encodes every
    /// frame and cel: not for the UI thread.
    pub fn save_files(
        path: &Path,
        sprite: &Sprite,
        text: Option<String>,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
        // First, so that a sprite whose sheet is too large costs nothing.
        let (png, _) = io::export_sheet(sprite).map_err(|e| e.to_string())?;
        let bytes = match text {
            Some(text) => text.into_bytes(),
            None => io::to_bytes(sprite).map_err(|e| e.to_string())?,
        };
        Ok(vec![
            (Self::sheet_path(path), png),
            (path.to_path_buf(), bytes),
        ])
    }

    /// The exports that sit beside the sprite: `<name>.png` (this frame),
    /// `<name>.gif` (the tag, or all frames) and `<name>.atlas.json`.
    pub fn export_files(&self, tag: Option<usize>) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
        let path = self.path.clone().ok_or("this sprite has no file")?;
        let order: Vec<usize> = match tag.and_then(|i| self.sprite.tags.get(i)) {
            Some(t) => crate::playback::sequence(t.from, t.to, t.direction),
            None => (0..self.sprite.frames.len()).collect(),
        };
        let sheet_name = Self::sheet_path(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let atlas = io::export_atlas_json(&self.sprite, &sheet_name).map_err(|e| e.to_string())?;
        Ok(vec![
            (
                path.with_extension("png"),
                io::export_png(&self.sprite, self.frame).map_err(|e| e.to_string())?,
            ),
            (
                path.with_extension("gif"),
                io::export_gif(&self.sprite, &order).map_err(|e| e.to_string())?,
            ),
            (path.with_extension("atlas.json"), atlas.into_bytes()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let mut d = Document::new(Sprite::new(8, 8).unwrap());
        d.fg = [255, 0, 0, 255];
        d
    }

    fn px(d: &Document, x: i32, y: i32) -> Rgba {
        raster::get(&d.sprite.cel(0, 0).unwrap().pixels, 8, 8, x, y)
    }

    #[test]
    fn a_pencil_stroke_is_one_undo_step() {
        let mut d = doc();
        d.begin((1, 1), false);
        d.drag((4, 1));
        d.end();
        assert_eq!(px(&d, 3, 1), [255, 0, 0, 255]);
        d.undo();
        assert_eq!(px(&d, 3, 1)[3], 0);
        d.redo();
        assert_eq!(px(&d, 3, 1), [255, 0, 0, 255]);
    }

    #[test]
    fn a_new_layer_costs_no_pixel_memory() {
        let mut d = doc();
        d.sprite.cel_mut(0, 0).pixels[3] = 255;
        assert!(d.structural("New layer", |s| {
            s.add_layer(0, None);
            Ok(())
        }));
        assert_eq!(d.undo_stack[0].edit.bytes(), 0);
        let Edit::Whole { before, after } = &d.undo_stack[0].edit else {
            panic!("a structural step");
        };
        let pixels = |s: &Sprite| s.cel(0, 0).unwrap().pixels.clone();
        assert!(pixels(before).shares(&pixels(after)));
        assert!(pixels(after).shares(&pixels(&d.sprite)));
        // Drawing afterwards leaves what the step holds alone.
        d.begin((1, 1), false);
        d.end();
        assert_eq!(px(&d, 1, 1), [255, 0, 0, 255]);
        d.undo();
        d.undo();
        assert_eq!(d.sprite.layers.len(), 1);
        assert_eq!(px(&d, 1, 1)[3], 0);
        assert_eq!(px(&d, 0, 0)[3], 255);
    }

    #[test]
    fn the_history_stays_within_its_memory() {
        let mut d = doc();
        for at in 0..6 {
            // Every step rewrites the one 8x8 cel: 256 bytes on each side.
            assert!(d.structural("Paint", |s| {
                s.cel_mut(0, 0).pixels[at] = 7;
                Ok(())
            }));
        }
        d.take_history_events();
        d.saved_at = Some(4);
        // The first step made the cel, so the others hold both sides.
        d.fit_history(3 * 512 + 100);
        assert_eq!(d.undo_stack.len(), 3);
        assert_eq!(d.take_history_events(), [HistoryEvent::Forgot(3)]);
        assert_eq!(d.saved_at, Some(1));
        // The saved state goes with the steps that led to it.
        d.fit_history(0);
        assert_eq!(d.undo_stack.len(), 1);
        assert_eq!(d.saved_at, None);
    }

    #[test]
    fn shape_preview_follows_the_pointer() {
        let mut d = doc();
        d.tool = Tool::Rect;
        d.settings.shape_filled = true;
        d.begin((1, 1), false);
        d.drag((3, 3));
        d.drag((2, 2));
        d.end();
        assert_eq!(px(&d, 2, 2)[3], 255);
        assert_eq!(px(&d, 3, 3)[3], 0);
    }

    #[test]
    fn locked_layer_refuses_edits() {
        let mut d = doc();
        d.sprite.layers[0].locked = true;
        d.begin((1, 1), false);
        assert!(!d.is_stroking());
        assert!(d.sprite.cel(0, 0).is_none());
    }

    #[test]
    fn selection_limits_the_fill() {
        let mut d = doc();
        d.selection = Some(Mask::rect(8, 8, (0, 0), (3, 3)));
        d.tool = Tool::Fill;
        d.begin((1, 1), false);
        assert_eq!(px(&d, 3, 3)[3], 255);
        assert_eq!(px(&d, 4, 4)[3], 0);
    }

    #[test]
    fn move_tool_moves_the_selection_contents() {
        let mut d = doc();
        d.begin((1, 1), false);
        d.end();
        d.tool = Tool::Move;
        d.selection = Some(Mask::rect(8, 8, (0, 0), (2, 2)));
        d.begin((1, 1), false);
        d.drag((4, 3));
        d.end();
        assert_eq!(px(&d, 1, 1)[3], 0);
        assert_eq!(px(&d, 4, 3), [255, 0, 0, 255]);
        assert!(d.selection.as_ref().unwrap().contains(3, 2));
        d.undo();
        assert_eq!(px(&d, 1, 1), [255, 0, 0, 255]);
    }

    #[test]
    fn structural_edits_undo_whole() {
        let mut d = doc();
        assert!(d.structural("Add frame", |s| {
            s.add_frame(0);
            Ok(())
        }));
        assert_eq!(d.sprite.frames.len(), 2);
        d.undo();
        assert_eq!(d.sprite.frames.len(), 1);
        assert!(!d.structural("Nothing", |_| Ok(())));
        assert!(!d.structural("Fail", |s| s.remove_layer(0)));
        assert_eq!(d.sprite.layers.len(), 1);
    }

    #[test]
    fn dirty_follows_saves_and_undo() {
        let mut d = doc();
        assert!(!d.is_dirty());
        d.begin((0, 0), false);
        d.end();
        assert!(d.is_dirty());
        d.mark_saved();
        assert!(!d.is_dirty());
        d.undo();
        assert!(d.is_dirty());
    }

    #[test]
    fn eyedropper_picks_the_color() {
        let mut d = doc();
        d.begin((2, 2), false);
        d.end();
        d.fg = [0, 0, 0, 255];
        d.tool = Tool::Eyedropper;
        d.begin((2, 2), false);
        assert_eq!(d.fg, [255, 0, 0, 255]);
    }

    #[test]
    fn copy_paste_round_trips() {
        let mut d = doc();
        d.begin((0, 0), false);
        d.end();
        d.selection = Some(Mask::rect(8, 8, (0, 0), (0, 0)));
        d.copy();
        d.selection = Some(Mask::rect(8, 8, (5, 5), (5, 5)));
        d.paste();
        assert_eq!(px(&d, 5, 5), [255, 0, 0, 255]);
    }

    #[test]
    fn wand_selects_and_modes_combine() {
        let mut d = doc();
        d.tool = Tool::Wand;
        d.begin((0, 0), false);
        assert_eq!(d.selection.as_ref().unwrap().count(), 64);
        d.settings.select_mode = Combine::Subtract;
        d.tool = Tool::SelectRect;
        d.begin((0, 0), false);
        d.drag((1, 1));
        d.end();
        assert_eq!(d.selection.as_ref().unwrap().count(), 60);
    }

    #[test]
    fn an_untouched_click_leaves_no_cel() {
        let mut d = doc();
        d.tool = Tool::Eraser;
        d.begin((1, 1), false);
        d.end();
        assert!(d.sprite.cel(0, 0).is_none());
        assert!(!d.is_dirty());
    }
}
