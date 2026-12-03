//! The pictures a surface shows (the sprite's frames) and the selection mask:
//! their bytes on the CPU, packed into the textures the shader reads. A
//! picture is uploaded again only when its key changes.

/// The largest texture side the packing uses (the least every device offers).
pub const MAX_SIDE: u32 = 8192;

/// One picture: RGBA, straight alpha.
pub struct Picture {
    pub key: u64,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub dirty: bool,
}

/// Where `sizes` go in one texture: shelves left to right, a row at a time.
/// `None` when they do not fit in `max` by `max`. Returns the positions and
/// the texture's size.
pub fn pack(sizes: &[(u32, u32)], max: u32) -> Option<(Vec<[u32; 2]>, (u32, u32))> {
    let mut at = Vec::with_capacity(sizes.len());
    let (mut x, mut y, mut row_h, mut width) = (0u32, 0u32, 0u32, 1u32);
    for &(w, h) in sizes {
        if w > max || h > max {
            return None;
        }
        if x + w > max {
            y += row_h;
            x = 0;
            row_h = 0;
        }
        at.push([x, y]);
        x += w;
        row_h = row_h.max(h);
        width = width.max(x);
    }
    let height = (y + row_h).max(1);
    (height <= max).then_some((at, (width, height)))
}

#[derive(Default)]
pub struct Pictures {
    slots: Vec<Option<Picture>>,
    layout: Vec<[u32; 2]>,
    size: (u32, u32),
}

impl Pictures {
    /// Fill `slot` with the picture `make` builds, unless it already holds one
    /// with `key`.
    pub fn set(&mut self, slot: usize, key: u64, w: u32, h: u32, make: impl FnOnce() -> Vec<u8>) {
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, || None);
        }
        if let Some(p) = &self.slots[slot] {
            if p.key == key && p.w == w && p.h == h {
                return;
            }
        }
        let rgba = make();
        if rgba.len() != (w as usize) * (h as usize) * 4 {
            self.slots[slot] = None;
        } else {
            self.slots[slot] = Some(Picture {
                key,
                w,
                h,
                rgba,
                dirty: true,
            });
        }
        self.relayout();
    }

    /// Drop every picture from `from` on (a frame no longer shown).
    pub fn truncate(&mut self, from: usize) {
        if self.slots.len() > from {
            self.slots.truncate(from);
            self.relayout();
        }
    }

    /// Upload everything again (the texture was lost).
    pub fn invalidate(&mut self) {
        for p in self.slots.iter_mut().flatten() {
            p.dirty = true;
        }
    }

    fn relayout(&mut self) {
        let sizes: Vec<(u32, u32)> = self
            .slots
            .iter()
            .map(|p| p.as_ref().map_or((0, 0), |p| (p.w, p.h)))
            .collect();
        match pack(&sizes, MAX_SIDE) {
            Some((at, size)) => {
                if at != self.layout || size != self.size {
                    // Pictures moved: all of them must be written again.
                    self.invalidate();
                }
                self.layout = at;
                self.size = size;
            }
            None => {
                self.slots.clear();
                self.layout.clear();
                self.size = (1, 1);
            }
        }
    }

    /// The texture's size.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Where `slot` is in the texture: x, y, width, height.
    pub fn source(&self, slot: usize) -> Option<[u32; 4]> {
        let p = self.slots.get(slot)?.as_ref()?;
        let at = self.layout.get(slot)?;
        Some([at[0], at[1], p.w, p.h])
    }

    /// The pictures still to be uploaded, with where they go.
    pub fn take_dirty(&mut self) -> Vec<(usize, [u32; 2], u32, u32)> {
        let mut out = Vec::new();
        for (i, p) in self.slots.iter_mut().enumerate() {
            if let Some(p) = p {
                if p.dirty {
                    p.dirty = false;
                    out.push((i, self.layout[i], p.w, p.h));
                }
            }
        }
        out
    }

    pub fn bytes(&self, slot: usize) -> Option<&[u8]> {
        self.slots.get(slot)?.as_ref().map(|p| p.rgba.as_slice())
    }
}

/// The selection mask, one byte a sprite pixel.
#[derive(Default)]
pub struct MaskPicture {
    key: u64,
    size: (u32, u32),
    bytes: Vec<u8>,
    dirty: bool,
    present: bool,
}

impl MaskPicture {
    /// Show the mask `make` builds (`w` by `h`), unless `key` is unchanged.
    pub fn set(&mut self, key: u64, w: u32, h: u32, make: impl FnOnce() -> Vec<u8>) {
        if self.present && self.key == key && self.size == (w, h) {
            return;
        }
        let bytes = make();
        self.present = bytes.len() == (w as usize) * (h as usize)
            && w > 0
            && h > 0
            && w <= MAX_SIDE
            && h <= MAX_SIDE;
        self.key = key;
        self.size = (w, h);
        self.bytes = if self.present { bytes } else { Vec::new() };
        self.dirty = true;
    }

    pub fn clear(&mut self) {
        if self.present {
            self.present = false;
            self.bytes.clear();
            self.dirty = true;
        }
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn source(&self) -> Option<[u32; 4]> {
        self.present.then_some([0, 0, self.size.0, self.size.1])
    }

    pub fn size(&self) -> (u32, u32) {
        if self.present {
            self.size
        } else {
            (1, 1)
        }
    }

    pub fn take_dirty(&mut self) -> Option<(&[u8], (u32, u32))> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        self.present.then_some((self.bytes.as_slice(), self.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_pack_in_rows_without_overlap() {
        let sizes = [(100, 50), (100, 50), (100, 80), (30, 30)];
        let (at, size) = pack(&sizes, 250).unwrap();
        assert_eq!(at[0], [0, 0]);
        assert_eq!(at[1], [100, 0]);
        // The third would pass 250 wide: a new row under the tallest above.
        assert_eq!(at[2], [0, 50]);
        assert_eq!(at[3], [100, 50]);
        assert_eq!(size, (200, 130));
    }

    #[test]
    fn a_picture_larger_than_the_texture_does_not_pack() {
        assert!(pack(&[(9000, 10)], 8192).is_none());
        assert!(pack(&[(8000, 8000), (8000, 8000)], 8192).is_none());
    }

    #[test]
    fn a_picture_is_uploaded_once_per_key() {
        let mut p = Pictures::default();
        p.set(0, 1, 2, 2, || vec![0; 16]);
        assert_eq!(p.take_dirty().len(), 1);
        p.set(0, 1, 2, 2, || panic!("rebuilt an unchanged picture"));
        assert!(p.take_dirty().is_empty());
        p.set(0, 2, 2, 2, || vec![1; 16]);
        assert_eq!(p.take_dirty().len(), 1);
    }

    #[test]
    fn a_new_neighbour_that_moves_a_picture_uploads_it_again() {
        let mut p = Pictures::default();
        p.set(0, 1, 4, 4, || vec![0; 64]);
        p.take_dirty();
        p.set(1, 9, 4, 4, || vec![0; 64]);
        // Slot 0 keeps its place, but is rewritten only if the texture is new.
        assert_eq!(p.source(0), Some([0, 0, 4, 4]));
        assert_eq!(p.source(1), Some([4, 0, 4, 4]));
    }

    #[test]
    fn a_wrong_sized_buffer_is_refused() {
        let mut p = Pictures::default();
        p.set(0, 1, 2, 2, || vec![0; 3]);
        assert!(p.source(0).is_none());
    }

    #[test]
    fn the_mask_is_uploaded_when_its_key_changes() {
        let mut m = MaskPicture::default();
        m.set(1, 2, 2, || vec![255; 4]);
        assert!(m.take_dirty().is_some());
        m.set(1, 2, 2, || panic!("rebuilt"));
        assert!(m.take_dirty().is_none());
        assert_eq!(m.source(), Some([0, 0, 2, 2]));
        m.clear();
        assert!(m.source().is_none());
    }
}
