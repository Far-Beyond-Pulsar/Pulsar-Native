//! Edits as reversible patches: what the editor's undo history stores.

use std::collections::HashSet;

use crate::{model::Pixels, Sprite};

/// A rectangle of one cel, before and after.
#[derive(Clone, Debug, PartialEq)]
pub struct CelPatch {
    pub layer: usize,
    pub frame: usize,
    /// x, y, w, h in canvas pixels.
    pub rect: [u32; 4],
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// Pixel changes: only the changed rectangles are kept.
    Pixels(Vec<CelPatch>),
    /// A structural change (layers, frames, canvas size, tags ...): the whole
    /// sprite before and after, sharing the cels the change left alone.
    Whole {
        before: Box<Sprite>,
        after: Box<Sprite>,
    },
}

fn read_rect(buf: &[u8], w: u32, r: [u32; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity((r[2] * r[3] * 4) as usize);
    for y in r[1]..r[1] + r[3] {
        let s = ((y * w + r[0]) * 4) as usize;
        out.extend_from_slice(&buf[s..s + (r[2] * 4) as usize]);
    }
    out
}

fn write_rect(buf: &mut [u8], w: u32, r: [u32; 4], data: &[u8]) {
    for (row, y) in (r[1]..r[1] + r[3]).enumerate() {
        let s = ((y * w + r[0]) * 4) as usize;
        let n = (r[2] * 4) as usize;
        buf[s..s + n].copy_from_slice(&data[row * n..row * n + n]);
    }
}

impl Edit {
    /// The patch between two states of a cel, or `None` when they are equal.
    pub fn diff_cel(
        layer: usize,
        frame: usize,
        old: &[u8],
        new: &[u8],
        w: u32,
        h: u32,
    ) -> Option<CelPatch> {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for y in 0..h {
            let row = (y * w * 4) as usize;
            let (a, b) = (
                &old[row..row + (w * 4) as usize],
                &new[row..row + (w * 4) as usize],
            );
            if a == b {
                continue;
            }
            for x in 0..w {
                let i = (x * 4) as usize;
                if a[i..i + 4] != b[i..i + 4] {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        if x0 == u32::MAX {
            return None;
        }
        let rect = [x0, y0, x1 - x0 + 1, y1 - y0 + 1];
        Some(CelPatch {
            layer,
            frame,
            rect,
            before: read_rect(old, w, rect),
            after: read_rect(new, w, rect),
        })
    }

    /// The pixel memory only this edit holds: its patches, or the cels the two
    /// sprites do not share.
    pub fn bytes(&self) -> usize {
        fn cels(s: &Sprite) -> impl Iterator<Item = &Pixels> {
            s.layers
                .iter()
                .flat_map(|l| l.cels.iter().flatten())
                .map(|cel| &cel.pixels)
        }
        // By address: the same buffer is the same cel whatever its place.
        fn unshared(one: &Sprite, other: &Sprite) -> usize {
            let held: HashSet<*const u8> = cels(other).map(|p| p.as_ptr()).collect();
            cels(one)
                .filter(|p| !held.contains(&p.as_ptr()))
                .map(|p| p.len())
                .sum()
        }
        match self {
            Edit::Pixels(patches) => patches.iter().map(|p| p.before.len() + p.after.len()).sum(),
            Edit::Whole { before, after } => unshared(before, after) + unshared(after, before),
        }
    }

    pub fn whole(before: &Sprite, after: &Sprite) -> Edit {
        Edit::Whole {
            before: Box::new(before.clone()),
            after: Box::new(after.clone()),
        }
    }

    pub fn apply(&self, s: &mut Sprite) {
        match self {
            Edit::Pixels(ps) => {
                let w = s.width;
                for p in ps {
                    write_rect(&mut s.cel_mut(p.layer, p.frame).pixels, w, p.rect, &p.after);
                }
            }
            Edit::Whole { after, .. } => *s = (**after).clone(),
        }
    }

    pub fn revert(&self, s: &mut Sprite) {
        match self {
            Edit::Pixels(ps) => {
                let w = s.width;
                for p in ps.iter().rev() {
                    write_rect(
                        &mut s.cel_mut(p.layer, p.frame).pixels,
                        w,
                        p.rect,
                        &p.before,
                    );
                }
            }
            Edit::Whole { before, .. } => *s = (**before).clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_cels_make_no_patch() {
        let a = vec![0u8; 16];
        assert!(Edit::diff_cel(0, 0, &a, &a, 2, 2).is_none());
    }

    #[test]
    fn pixel_patch_round_trips() {
        let mut s = Sprite::new(4, 4).unwrap();
        let old = s.cel_mut(0, 0).pixels.clone();
        let mut new = old.clone();
        new[(5 * 4)..(5 * 4 + 4)].copy_from_slice(&[1, 2, 3, 255]);
        new[(10 * 4)..(10 * 4 + 4)].copy_from_slice(&[4, 5, 6, 255]);
        let patch = Edit::diff_cel(0, 0, &old, &new, 4, 4).unwrap();
        assert_eq!(patch.rect, [1, 1, 2, 2]);
        let edit = Edit::Pixels(vec![patch]);
        edit.apply(&mut s);
        assert_eq!(s.cel(0, 0).unwrap().pixels, new);
        edit.revert(&mut s);
        assert_eq!(s.cel(0, 0).unwrap().pixels, old);
    }

    #[test]
    fn whole_edit_restores_structure() {
        let before = Sprite::new(4, 4).unwrap();
        let mut after = before.clone();
        after.add_frame(0);
        let e = Edit::whole(&before, &after);
        let mut s = before.clone();
        e.apply(&mut s);
        assert_eq!(s.frames.len(), 2);
        e.revert(&mut s);
        assert_eq!(s, before);
    }
}
