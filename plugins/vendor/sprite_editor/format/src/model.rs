//! The document: canvas, layers, frames, tags, slices, palette.

use crate::{composite::BlendMode, Palette, Result, Rgba, SpriteError, MAX_DIM};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A cel's bytes, shared between the copies of a sprite until one is written.
///
/// The undo history keeps whole sprites (a new layer, a renamed frame) and
/// shared editing compares them: with shared buffers a copy costs memory only
/// for the cels that differ, and equal ones compare without reading them.
/// Reading is through `Deref`; writing (`DerefMut`) takes a private copy first
/// when the buffer is shared.
#[derive(Clone, Debug, Default)]
pub struct Pixels(Arc<Vec<u8>>);

impl Pixels {
    /// Whether both are the same buffer in memory, not only equal bytes.
    pub fn shares(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl From<Vec<u8>> for Pixels {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Arc::new(bytes))
    }
}

impl std::ops::Deref for Pixels {
    type Target = Vec<u8>;

    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl std::ops::DerefMut for Pixels {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        Arc::make_mut(&mut self.0)
    }
}

impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        self.shares(other) || self.0 == other.0
    }
}

/// One layer on one frame: a canvas-sized straight-alpha RGBA buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct Cel {
    pub pixels: Pixels,
}

impl Cel {
    pub fn empty(w: u32, h: u32) -> Self {
        Self {
            pixels: vec![0; (w * h * 4) as usize].into(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pixels.chunks_exact(4).all(|p| p[3] == 0)
    }
}

/// An id for a new layer, frame, tag or slice: what keeps it the same item
/// while others add and remove around it. Ids read from files that had none are
/// small, so these start far above them.
pub fn new_id() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    hasher.write_u64(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    (hasher.finish() >> 2) | (1 << 62)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub opacity: f32,
    pub blend: BlendMode,
    /// A reference layer shows while editing and is left out of exports.
    pub reference: bool,
    /// One entry per frame; `None` is an empty cel.
    pub cels: Vec<Option<Cel>>,
}

impl Layer {
    pub fn new(name: impl Into<String>, frames: usize) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            visible: true,
            locked: false,
            opacity: 1.0,
            blend: BlendMode::Normal,
            reference: false,
            cels: vec![None; frames],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    #[serde(default)]
    pub id: u64,
    /// How long the frame shows, in milliseconds.
    pub duration_ms: u32,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            id: new_id(),
            duration_ms: 100,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    #[default]
    Forward,
    Reverse,
    PingPong,
    PingPongReverse,
}

impl Direction {
    pub const ALL: [Direction; 4] = [
        Direction::Forward,
        Direction::Reverse,
        Direction::PingPong,
        Direction::PingPongReverse,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Direction::Forward => "Forward",
            Direction::Reverse => "Reverse",
            Direction::PingPong => "Ping-pong",
            Direction::PingPongReverse => "Ping-pong reverse",
        }
    }
}

/// A named animation: a frame range and how it plays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    #[serde(default)]
    pub id: u64,
    pub name: String,
    pub from: usize,
    pub to: usize,
    pub direction: Direction,
    /// Plays this many times; 0 repeats forever.
    pub repeat: u32,
    pub color: [u8; 3],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SliceKind {
    /// A named region (an icon in an atlas, a UI part).
    #[default]
    Region,
    /// Where this sprite deals damage.
    Hitbox,
    /// Where this sprite takes damage.
    Hurtbox,
    /// An attachment point (a hand, a muzzle); the rectangle's centre.
    Socket,
}

impl SliceKind {
    pub const ALL: [SliceKind; 4] = [
        SliceKind::Region,
        SliceKind::Hitbox,
        SliceKind::Hurtbox,
        SliceKind::Socket,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SliceKind::Region => "Region",
            SliceKind::Hitbox => "Hitbox",
            SliceKind::Hurtbox => "Hurtbox",
            SliceKind::Socket => "Socket",
        }
    }
}

/// A rectangle of the canvas with a meaning.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slice {
    #[serde(default)]
    pub id: u64,
    pub name: String,
    pub kind: SliceKind,
    /// x, y, width, height in canvas pixels.
    pub rect: [i32; 4],
    /// Nine-slice borders: left, top, right, bottom.
    pub nine: Option<[i32; 4]>,
    /// Pivot inside the slice, in canvas pixels.
    pub pivot: Option<[i32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GridSettings {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            w: 16,
            h: 16,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sprite {
    pub width: u32,
    pub height: u32,
    /// Bottom to top.
    pub layers: Vec<Layer>,
    pub frames: Vec<Frame>,
    pub tags: Vec<Tag>,
    pub slices: Vec<Slice>,
    pub palette: Palette,
    /// The origin the sprite is placed by, in canvas pixels.
    pub pivot: [f32; 2],
    pub pixels_per_unit: f32,
    pub grid: GridSettings,
    /// Background shown behind the canvas in the editor.
    pub background: Option<Rgba>,
}

impl Sprite {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
            return Err(SpriteError::Invalid(format!(
                "canvas {width}x{height} is outside 1..={MAX_DIM}"
            )));
        }
        // Fixed ids: two people opening the same blank file agree on them.
        let mut layer = Layer::new("Layer 1", 1);
        layer.id = 1;
        let frame = Frame {
            id: 1,
            ..Frame::default()
        };
        Ok(Self {
            width,
            height,
            layers: vec![layer],
            frames: vec![frame],
            tags: Vec::new(),
            slices: Vec::new(),
            palette: Palette::presets().remove(0).1,
            pivot: [width as f32 / 2.0, height as f32 / 2.0],
            pixels_per_unit: 16.0,
            grid: GridSettings {
                x: 0,
                y: 0,
                w: width.min(16),
                h: height.min(16),
            },
            background: None,
        })
    }

    pub fn pixel_count(&self) -> usize {
        (self.width * self.height) as usize
    }

    /// The cel's pixels, creating an empty cel if there is none.
    pub fn cel_mut(&mut self, layer: usize, frame: usize) -> &mut Cel {
        let (w, h) = (self.width, self.height);
        self.layers[layer].cels[frame].get_or_insert_with(|| Cel::empty(w, h))
    }

    pub fn cel(&self, layer: usize, frame: usize) -> Option<&Cel> {
        self.layers.get(layer)?.cels.get(frame)?.as_ref()
    }

    pub fn total_duration_ms(&self) -> u32 {
        self.frames
            .iter()
            .fold(0, |sum, f| sum.saturating_add(f.duration_ms))
    }

    pub fn tag(&self, name: &str) -> Option<&Tag> {
        self.tags.iter().find(|t| t.name == name)
    }

    /// Give every item without its own id one from its position, the same for
    /// everyone who reads the same file.
    pub fn assign_ids(&mut self) {
        fn assign<'a>(ids: impl Iterator<Item = &'a mut u64>) {
            let mut ids: Vec<&mut u64> = ids.collect();
            let mut used = std::collections::HashSet::new();
            let fresh: Vec<bool> = ids
                .iter()
                .map(|id| **id == 0 || !used.insert(**id))
                .collect();
            let mut next = 1;
            for (index, id) in ids.iter_mut().enumerate() {
                if fresh[index] {
                    next = next.max(index as u64 + 1);
                    while !used.insert(next) {
                        next += 1;
                    }
                    **id = next;
                }
            }
        }
        assign(self.layers.iter_mut().map(|l| &mut l.id));
        assign(self.frames.iter_mut().map(|f| &mut f.id));
        assign(self.tags.iter_mut().map(|t| &mut t.id));
        assign(self.slices.iter_mut().map(|s| &mut s.id));
    }

    // ── layers ──────────────────────────────────────────────────────────────

    pub fn add_layer(&mut self, above: usize, name: Option<String>) -> usize {
        let at = (above + 1).min(self.layers.len());
        let name = name.unwrap_or_else(|| format!("Layer {}", self.layers.len() + 1));
        self.layers.insert(at, Layer::new(name, self.frames.len()));
        at
    }

    pub fn remove_layer(&mut self, i: usize) -> Result<()> {
        if self.layers.len() <= 1 {
            return Err(SpriteError::Invalid(
                "a sprite keeps at least one layer".into(),
            ));
        }
        self.layers.remove(i);
        Ok(())
    }

    pub fn duplicate_layer(&mut self, i: usize) -> usize {
        let mut l = self.layers[i].clone();
        l.name = format!("{} copy", l.name);
        l.id = new_id();
        self.layers.insert(i + 1, l);
        i + 1
    }

    /// Moves a layer by `delta` positions (positive is up); its new index.
    pub fn move_layer(&mut self, i: usize, delta: isize) -> usize {
        let to = (i as isize + delta).clamp(0, self.layers.len() as isize - 1) as usize;
        let l = self.layers.remove(i);
        self.layers.insert(to, l);
        to
    }

    /// Merges layer `i` into the one below it (blend and opacity applied).
    pub fn merge_down(&mut self, i: usize) -> Result<()> {
        if i == 0 {
            return Err(SpriteError::Invalid("nothing below to merge into".into()));
        }
        let upper = self.layers.remove(i);
        for f in 0..self.frames.len() {
            if let Some(src) = &upper.cels[f] {
                let (w, h) = (self.width, self.height);
                let dst = self.layers[i - 1].cels[f].get_or_insert_with(|| Cel::empty(w, h));
                crate::composite::blend_buffer(
                    &mut dst.pixels,
                    &src.pixels,
                    upper.blend,
                    upper.opacity,
                );
            }
        }
        Ok(())
    }

    // ── frames ──────────────────────────────────────────────────────────────

    pub fn add_frame(&mut self, after: usize) -> usize {
        let at = (after + 1).min(self.frames.len());
        self.insert_frame(at, Frame::default(), None);
        at
    }

    /// Inserts a frame at `at`; with `copy_of` its cels start as copies of that frame's.
    fn insert_frame(&mut self, at: usize, frame: Frame, copy_of: Option<usize>) {
        self.frames.insert(at, frame);
        for l in &mut self.layers {
            let cel = copy_of.and_then(|f| l.cels[f].clone());
            l.cels.insert(at, cel);
        }
        for t in &mut self.tags {
            if t.from >= at {
                t.from += 1;
            }
            if t.to >= at {
                t.to += 1;
            }
        }
    }

    pub fn duplicate_frame(&mut self, i: usize) -> usize {
        let mut f = self.frames[i];
        f.id = new_id();
        self.insert_frame(i + 1, f, Some(i));
        i + 1
    }

    pub fn remove_frame(&mut self, i: usize) -> Result<()> {
        if self.frames.len() <= 1 {
            return Err(SpriteError::Invalid(
                "a sprite keeps at least one frame".into(),
            ));
        }
        self.frames.remove(i);
        for l in &mut self.layers {
            l.cels.remove(i);
        }
        let last = self.frames.len() - 1;
        self.tags.retain_mut(|t| {
            if t.from > i {
                t.from -= 1;
            }
            if t.to >= i && t.to > 0 {
                t.to -= 1;
            }
            t.from = t.from.min(last);
            t.to = t.to.min(last).max(t.from);
            true
        });
        Ok(())
    }

    /// Moves frame `i` to position `to`; tags keep their ranges (a re-tag is the author's).
    pub fn move_frame(&mut self, i: usize, to: usize) {
        let to = to.min(self.frames.len() - 1);
        let f = self.frames.remove(i);
        self.frames.insert(to, f);
        for l in &mut self.layers {
            let c = l.cels.remove(i);
            l.cels.insert(to, c);
        }
    }

    pub fn reverse_frames(&mut self, from: usize, to: usize) {
        self.frames[from..=to].reverse();
        for l in &mut self.layers {
            l.cels[from..=to].reverse();
        }
    }

    // ── tags and slices ─────────────────────────────────────────────────────

    pub fn add_tag(&mut self, from: usize, to: usize) -> usize {
        let n = self.tags.len();
        let hue = [
            [239, 83, 80],
            [102, 187, 106],
            [66, 165, 245],
            [255, 202, 40],
            [171, 71, 188],
        ];
        self.tags.push(Tag {
            id: new_id(),
            name: format!("tag{}", n + 1),
            from: from.min(to),
            to: from.max(to).min(self.frames.len() - 1),
            direction: Direction::Forward,
            repeat: 0,
            color: hue[n % hue.len()],
        });
        n
    }

    pub fn add_slice(&mut self, kind: SliceKind, rect: [i32; 4]) -> usize {
        let n = self.slices.len();
        self.slices.push(Slice {
            id: new_id(),
            name: format!("{}{}", kind.label().to_lowercase(), n + 1),
            kind,
            rect,
            nine: None,
            pivot: None,
        });
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sprite() -> Sprite {
        Sprite::new(4, 4).unwrap()
    }

    #[test]
    fn rejects_bad_canvas() {
        assert!(Sprite::new(0, 4).is_err());
        assert!(Sprite::new(MAX_DIM + 1, 4).is_err());
    }

    #[test]
    fn frames_and_tags_stay_consistent() {
        let mut s = sprite();
        s.add_frame(0);
        s.add_frame(1);
        s.add_tag(1, 2);
        s.add_frame(0); // inserted before the tag
        assert_eq!((s.tags[0].from, s.tags[0].to), (2, 3));
        s.remove_frame(0).unwrap();
        assert_eq!((s.tags[0].from, s.tags[0].to), (1, 2));
        assert!(s.layers.iter().all(|l| l.cels.len() == s.frames.len()));
    }

    #[test]
    fn duplicate_frame_copies_pixels() {
        let mut s = sprite();
        s.cel_mut(0, 0).pixels[3] = 255;
        let n = s.duplicate_frame(0);
        assert_eq!(s.cel(0, n).unwrap().pixels[3], 255);
    }

    #[test]
    fn last_layer_and_frame_stay() {
        let mut s = sprite();
        assert!(s.remove_layer(0).is_err());
        assert!(s.remove_frame(0).is_err());
    }

    #[test]
    fn merge_down_composites() {
        let mut s = sprite();
        s.add_layer(0, None);
        s.cel_mut(1, 0).pixels[..4].copy_from_slice(&[255, 0, 0, 255]);
        s.merge_down(1).unwrap();
        assert_eq!(s.layers.len(), 1);
        assert_eq!(&s.cel(0, 0).unwrap().pixels[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn move_layer_clamps() {
        let mut s = sprite();
        s.add_layer(0, Some("b".into()));
        assert_eq!(s.move_layer(0, 5), 1);
        assert_eq!(s.layers[1].name, "Layer 1");
    }
}
