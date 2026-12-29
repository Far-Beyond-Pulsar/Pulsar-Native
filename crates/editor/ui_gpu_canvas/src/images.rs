//! Pictures drawn on the canvas, each copied once into a cell of one texture.

use std::collections::HashMap;

use gpui::{DevicePixels, ImageId, RenderImage};

/// The largest picture the canvas takes.
pub const CELL: (u32, u32) = (320, 180);
const COLUMNS: u32 = 6;
const ROWS: u32 = 11;
pub(crate) const SIZE: (u32, u32) = (CELL.0 * COLUMNS, CELL.1 * ROWS);

/// A picture still to be copied to the texture.
pub(crate) struct Upload {
    pub texel: (u32, u32),
    pub size: (u32, u32),
    /// BGRA, as `RenderImage` holds it.
    pub bytes: Vec<u8>,
}

struct Cell {
    index: u32,
    size: (u32, u32),
    used: u64,
}

#[derive(Default)]
pub(crate) struct ImageCache {
    cells: HashMap<ImageId, Cell>,
    frame: u64,
    pub uploads: Vec<Upload>,
}

impl ImageCache {
    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// Forget what the texture holds.
    pub fn clear(&mut self) {
        self.cells.clear();
        self.uploads.clear();
    }

    /// Where `image` sits in the texture, as `[u0, v0, u1, v1]`. The least
    /// recently drawn picture makes room; `None` when all are in this frame.
    pub fn uv(&mut self, image: &RenderImage) -> Option<[f32; 4]> {
        let size = image.size(0);
        let size = (pixels(size.width), pixels(size.height));
        if size.0 > CELL.0 || size.1 > CELL.1 {
            return None;
        }
        if !self.cells.contains_key(&image.id) {
            let index = if (self.cells.len() as u32) < COLUMNS * ROWS {
                self.cells.len() as u32
            } else {
                let (&oldest, cell) = self.cells.iter().min_by_key(|(_, c)| c.used)?;
                if cell.used == self.frame {
                    return None;
                }
                let index = cell.index;
                self.cells.remove(&oldest);
                index
            };
            let bytes = image.as_bytes(0)?.to_vec();
            if bytes.len() != size.0 as usize * size.1 as usize * 4 {
                return None;
            }
            self.uploads.push(Upload {
                texel: origin(index),
                size,
                bytes,
            });
            self.cells.insert(
                image.id,
                Cell {
                    index,
                    size,
                    used: self.frame,
                },
            );
        }
        let cell = self.cells.get_mut(&image.id)?;
        cell.used = self.frame;
        Some(uv(cell.index, cell.size))
    }
}

fn pixels(length: DevicePixels) -> u32 {
    length.0.max(0) as u32
}

fn origin(index: u32) -> (u32, u32) {
    ((index % COLUMNS) * CELL.0, (index / COLUMNS) * CELL.1)
}

/// Half a texel inside the picture, so sampling never reaches its neighbour.
fn uv(index: u32, size: (u32, u32)) -> [f32; 4] {
    let (x, y) = origin(index);
    [
        (x as f32 + 0.5) / SIZE.0 as f32,
        (y as f32 + 0.5) / SIZE.1 as f32,
        (x + size.0) as f32 / SIZE.0 as f32 - 0.5 / SIZE.0 as f32,
        (y + size.1) as f32 / SIZE.1 as f32 - 0.5 / SIZE.1 as f32,
    ]
}
