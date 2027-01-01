//! The file, and import and export.
//!
//! A `.sprite` file is JSON. Each cel is a base64 PNG (so a file diffs and
//! merges per cel, and stays small); everything else is plain fields.

use crate::{
    composite::{flatten, BlendMode},
    model::{Cel, Frame, GridSettings, Layer, Slice, Tag},
    Palette, Result, Rgba, Sprite, SpriteError, MAX_DIM,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::gif, ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

/// The file's schema version.
pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct LayerFile {
    #[serde(default)]
    id: u64,
    name: String,
    visible: bool,
    locked: bool,
    opacity: f32,
    blend: BlendMode,
    #[serde(default)]
    reference: bool,
    /// Base64 PNG per frame; `null` for an empty cel.
    cels: Vec<Option<String>>,
}

#[derive(Serialize, Deserialize)]
struct SpriteFile {
    version: u32,
    width: u32,
    height: u32,
    layers: Vec<LayerFile>,
    frames: Vec<Frame>,
    #[serde(default)]
    tags: Vec<Tag>,
    #[serde(default)]
    slices: Vec<Slice>,
    #[serde(default)]
    palette: Palette,
    pivot: [f32; 2],
    pixels_per_unit: f32,
    #[serde(default)]
    grid: GridSettings,
    #[serde(default)]
    background: Option<Rgba>,
}

pub(crate) fn encode_png(pixels: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(pixels, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| SpriteError::Image(e.to_string()))?;
    Ok(out)
}

pub(crate) fn decode_png(bytes: &[u8]) -> Result<RgbaImage> {
    image::load_from_memory(bytes)
        .map(|i| i.into_rgba8())
        .map_err(|e| SpriteError::Image(e.to_string()))
}

/// The `.sprite` file's bytes.
pub fn to_bytes(s: &Sprite) -> Result<Vec<u8>> {
    let mut layers = Vec::with_capacity(s.layers.len());
    for l in &s.layers {
        let mut cels = Vec::with_capacity(l.cels.len());
        for c in &l.cels {
            cels.push(match c {
                Some(c) if !c.is_empty() => {
                    Some(STANDARD.encode(encode_png(&c.pixels, s.width, s.height)?))
                }
                _ => None,
            });
        }
        layers.push(LayerFile {
            id: l.id,
            name: l.name.clone(),
            visible: l.visible,
            locked: l.locked,
            opacity: l.opacity,
            blend: l.blend,
            reference: l.reference,
            cels,
        });
    }
    let file = SpriteFile {
        version: VERSION,
        width: s.width,
        height: s.height,
        layers,
        frames: s.frames.clone(),
        tags: s.tags.clone(),
        slices: s.slices.clone(),
        palette: s.palette.clone(),
        pivot: s.pivot,
        pixels_per_unit: s.pixels_per_unit,
        grid: s.grid,
        background: s.background,
    };
    serde_json::to_vec_pretty(&file).map_err(|e| SpriteError::Format(e.to_string()))
}

/// A slice whose numbers the editor can add up.
fn bounded(mut slice: Slice) -> Slice {
    let most = MAX_DIM as i32;
    let clamp = |v: &mut i32| *v = (*v).clamp(-most, most);
    slice.rect.iter_mut().for_each(clamp);
    slice.nine.iter_mut().flatten().for_each(clamp);
    slice
}

/// Reads a `.sprite` file.
pub fn from_bytes(bytes: &[u8]) -> Result<Sprite> {
    let f: SpriteFile =
        serde_json::from_slice(bytes).map_err(|e| SpriteError::Format(e.to_string()))?;
    if f.version > VERSION {
        return Err(SpriteError::Format(format!(
            "version {} is newer than this editor ({VERSION})",
            f.version
        )));
    }
    if f.width == 0 || f.height == 0 || f.width > MAX_DIM || f.height > MAX_DIM {
        return Err(SpriteError::Format(format!(
            "canvas {}x{}",
            f.width, f.height
        )));
    }
    if f.frames.is_empty() || f.layers.is_empty() {
        return Err(SpriteError::Format(
            "a sprite needs a layer and a frame".into(),
        ));
    }
    // Blank pixels compress to almost nothing, so a small file can ask for any
    // number of full canvases.
    let canvas = u64::from(f.width) * u64::from(f.height);
    let cels = (f.layers.len() as u64).saturating_mul(f.frames.len() as u64);
    if canvas.saturating_mul(cels) > MOST_PIXELS {
        return Err(SpriteError::Format(format!(
            "{cels} cels of {}x{} are more pixels than can be held",
            f.width, f.height
        )));
    }
    let mut layers = Vec::new();
    for l in f.layers {
        if l.cels.len() != f.frames.len() {
            return Err(SpriteError::Format(format!(
                "layer '{}' has {} cels for {} frames",
                l.name,
                l.cels.len(),
                f.frames.len()
            )));
        }
        let mut cels = Vec::new();
        for c in l.cels {
            cels.push(match c {
                None => None,
                Some(b64) => {
                    let png = STANDARD
                        .decode(b64)
                        .map_err(|e| SpriteError::Format(e.to_string()))?;
                    let img = decode_png(&png)?;
                    if img.dimensions() != (f.width, f.height) {
                        return Err(SpriteError::Format(
                            "a cel does not match the canvas".into(),
                        ));
                    }
                    Some(Cel {
                        pixels: img.into_raw().into(),
                    })
                }
            });
        }
        layers.push(Layer {
            id: l.id,
            name: l.name,
            visible: l.visible,
            locked: l.locked,
            opacity: l.opacity,
            blend: l.blend,
            reference: l.reference,
            cels,
        });
    }
    let last = f.frames.len() - 1;
    let mut tags = f.tags;
    for t in &mut tags {
        t.from = t.from.min(last);
        t.to = t.to.min(last).max(t.from);
    }
    let mut sprite = Sprite {
        width: f.width,
        height: f.height,
        layers,
        frames: f.frames,
        tags,
        slices: f.slices.into_iter().map(bounded).collect(),
        palette: f.palette,
        pivot: f.pivot,
        pixels_per_unit: f.pixels_per_unit,
        grid: f.grid,
        background: f.background,
    };
    sprite.assign_ids();
    Ok(sprite)
}

/// The most pixels of all cels together, 2 GiB of them.
const MOST_PIXELS: u64 = 1 << 29;

/// One frame as a PNG.
pub fn export_png(s: &Sprite, frame: usize) -> Result<Vec<u8>> {
    encode_png(&flatten(s, frame), s.width, s.height)
}

/// Where each frame sits on the sheet: an equal grid, row by row from the top
/// left. The runtime derives the same layout from the frame count, so the
/// sheet needs no description file beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetLayout {
    pub columns: u32,
    pub rows: u32,
    pub frame_w: u32,
    pub frame_h: u32,
}

impl SheetLayout {
    pub fn for_sprite(s: &Sprite) -> Self {
        let n = s.frames.len() as u32;
        let columns = (n as f32).sqrt().ceil().max(1.0) as u32;
        Self {
            columns,
            rows: n.div_ceil(columns),
            frame_w: s.width,
            frame_h: s.height,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (
            self.columns.saturating_mul(self.frame_w),
            self.rows.saturating_mul(self.frame_h),
        )
    }

    pub fn origin(&self, frame: usize) -> (u32, u32) {
        let f = frame as u32;
        (
            (f % self.columns) * self.frame_w,
            (f / self.columns) * self.frame_h,
        )
    }
}

/// Every frame on one image; the layout it uses.
pub fn export_sheet(s: &Sprite) -> Result<(Vec<u8>, SheetLayout)> {
    let layout = SheetLayout::for_sprite(s);
    let (sw, sh) = layout.size();
    // Empty frames cost a file nothing, and each is a cell of the sheet.
    if u64::from(sw) * u64::from(sh) > MOST_PIXELS {
        return Err(SpriteError::Image(format!(
            "a sheet of {sw}x{sh} is too large"
        )));
    }
    let mut sheet = RgbaImage::new(sw, sh);
    for f in 0..s.frames.len() {
        let img = RgbaImage::from_raw(s.width, s.height, flatten(s, f))
            .ok_or_else(|| SpriteError::Image("frame buffer".into()))?;
        let (ox, oy) = layout.origin(f);
        image::imageops::replace(&mut sheet, &img, ox as i64, oy as i64);
    }
    Ok((encode_png(sheet.as_raw(), sw, sh)?, layout))
}

/// The sheet's description for tools outside the engine (Aseprite-style
/// atlas JSON: frames with their rectangles and durations, tags, slices).
pub fn export_atlas_json(s: &Sprite, image_name: &str) -> Result<String> {
    let layout = SheetLayout::for_sprite(s);
    let frames: Vec<_> = (0..s.frames.len())
        .map(|f| {
            let (x, y) = layout.origin(f);
            serde_json::json!({
                "index": f,
                "frame": {"x": x, "y": y, "w": s.width, "h": s.height},
                "duration": s.frames[f].duration_ms,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "meta": {
            "image": image_name,
            "size": {"w": layout.size().0, "h": layout.size().1},
            "frame_size": {"w": s.width, "h": s.height},
            "columns": layout.columns,
            "rows": layout.rows,
            "pivot": s.pivot,
            "pixels_per_unit": s.pixels_per_unit,
            "tags": s.tags,
            "slices": s.slices,
        },
        "frames": frames,
    });
    serde_json::to_string_pretty(&doc).map_err(|e| SpriteError::Format(e.to_string()))
}

/// An animated GIF of the frames `from..=to`, in the order the tag plays.
pub fn export_gif(s: &Sprite, order: &[usize]) -> Result<Vec<u8>> {
    if s.width > u16::MAX as u32 || s.height > u16::MAX as u32 {
        return Err(SpriteError::Invalid("canvas too large for a GIF".into()));
    }
    let mut out = Vec::new();
    {
        let mut enc = gif::GifEncoder::new(&mut out);
        enc.set_repeat(gif::Repeat::Infinite)
            .map_err(|e| SpriteError::Image(e.to_string()))?;
        for &f in order {
            let img = RgbaImage::from_raw(s.width, s.height, flatten(s, f))
                .ok_or_else(|| SpriteError::Image("frame buffer".into()))?;
            let delay = image::Delay::from_numer_denom_ms(s.frames[f].duration_ms.max(10), 1);
            enc.encode_frame(image::Frame::from_parts(img, 0, 0, delay))
                .map_err(|e| SpriteError::Image(e.to_string()))?;
        }
    }
    Ok(out)
}

/// A sprite from one image.
pub fn import_image(bytes: &[u8]) -> Result<Sprite> {
    let img = decode_png(bytes)?;
    let (w, h) = img.dimensions();
    let mut s = Sprite::new(w, h)?;
    s.palette = Palette::extract(img.as_raw(), 64);
    s.layers[0].cels[0] = Some(Cel {
        pixels: img.into_raw().into(),
    });
    Ok(s)
}

/// A sprite from a sheet of equal cells, one frame per cell (row by row);
/// cells that are fully transparent at the end are dropped.
pub fn import_sheet(bytes: &[u8], cell_w: u32, cell_h: u32) -> Result<Sprite> {
    if cell_w == 0 || cell_h == 0 {
        return Err(SpriteError::Invalid("cell size".into()));
    }
    let img = decode_png(bytes)?;
    let (cols, rows) = (img.width() / cell_w, img.height() / cell_h);
    if cols == 0 || rows == 0 {
        return Err(SpriteError::Invalid(
            "the cell is larger than the image".into(),
        ));
    }
    let mut s = Sprite::new(cell_w, cell_h)?;
    s.palette = Palette::extract(img.as_raw(), 64);
    let mut cels = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let sub =
                image::imageops::crop_imm(&img, c * cell_w, r * cell_h, cell_w, cell_h).to_image();
            cels.push(Cel {
                pixels: sub.into_raw().into(),
            });
        }
    }
    while cels.len() > 1 && cels.last().is_some_and(Cel::is_empty) {
        cels.pop();
    }
    s.frames = cels.iter().map(|_| Frame::default()).collect();
    s.layers[0].cels = cels.into_iter().map(Some).collect();
    s.grid = GridSettings {
        x: 0,
        y: 0,
        w: cell_w,
        h: cell_h,
    };
    Ok(s)
}

/// A sprite from an animated GIF, one frame per GIF frame with its delay.
pub fn import_gif(bytes: &[u8]) -> Result<Sprite> {
    use image::{AnimationDecoder, ImageDecoder};
    let image_error = |e: image::ImageError| SpriteError::Image(e.to_string());
    let dec = gif::GifDecoder::new(Cursor::new(bytes)).map_err(image_error)?;
    // The canvas is checked before a frame is decoded: each one takes the
    // whole canvas in memory, whatever the file's length.
    let (w, h) = dec.dimensions();
    let mut s = Sprite::new(w, h)?;
    s.frames.clear();
    s.layers[0].cels.clear();
    let mut pixels = 0u64;
    for f in dec.into_frames() {
        let f = f.map_err(image_error)?;
        pixels += u64::from(w) * u64::from(h);
        if pixels > MOST_PIXELS {
            return Err(SpriteError::Invalid("too many frames".into()));
        }
        let (n, d) = f.delay().numer_denom_ms();
        s.frames.push(Frame {
            id: crate::model::new_id(),
            duration_ms: (n / d.max(1)).max(10),
        });
        s.layers[0].cels.push(Some(Cel {
            pixels: f.into_buffer().into_raw().into(),
        }));
    }
    if s.frames.is_empty() {
        return Err(SpriteError::Image("no frames".into()));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster;

    fn drawn() -> Sprite {
        let mut s = Sprite::new(8, 6).unwrap();
        raster::put(&mut s.cel_mut(0, 0).pixels, 8, 6, 2, 3, [9, 8, 7, 255]);
        s.add_frame(0);
        s.add_layer(0, Some("top".into()));
        s.layers[1].blend = BlendMode::Multiply;
        s.layers[1].opacity = 0.5;
        s.add_tag(0, 1);
        s.add_slice(crate::SliceKind::Hitbox, [1, 1, 3, 3]);
        s
    }

    #[test]
    fn file_round_trips() {
        let s = drawn();
        let back = from_bytes(&to_bytes(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn rejects_garbage_and_newer_versions() {
        assert!(from_bytes(b"nope").is_err());
        let mut v: serde_json::Value =
            serde_json::from_slice(&to_bytes(&drawn()).unwrap()).unwrap();
        v["version"] = 99.into();
        assert!(from_bytes(&serde_json::to_vec(&v).unwrap()).is_err());
    }

    #[test]
    fn more_cels_than_memory_holds_are_refused() {
        let mut v: serde_json::Value =
            serde_json::from_slice(&to_bytes(&drawn()).unwrap()).unwrap();
        v["width"] = MAX_DIM.into();
        v["height"] = MAX_DIM.into();
        let frame = v["frames"][0].clone();
        v["frames"] = vec![frame; 100].into();
        for layer in v["layers"].as_array_mut().unwrap() {
            layer["cels"] = vec![serde_json::Value::Null; 100].into();
        }
        let why = from_bytes(&serde_json::to_vec(&v).unwrap()).unwrap_err();
        assert!(why.to_string().contains("more pixels"), "{why}");
    }

    #[test]
    fn a_sheet_of_empty_frames_too_large_to_hold_is_refused() {
        let mut s = Sprite::new(MAX_DIM, MAX_DIM).unwrap();
        s.frames = vec![s.frames[0].clone(); 1000];
        assert!(export_sheet(&s).is_err());
    }

    #[test]
    fn sheet_layout_matches_atlas_grid() {
        let mut s = Sprite::new(4, 4).unwrap();
        for _ in 0..4 {
            s.add_frame(s.frames.len() - 1);
        }
        let l = SheetLayout::for_sprite(&s);
        assert_eq!((l.columns, l.rows), (3, 2));
        assert_eq!(l.origin(4), (4, 4));
        let (png, l2) = export_sheet(&s).unwrap();
        assert_eq!(l, l2);
        let img = decode_png(&png).unwrap();
        assert_eq!(img.dimensions(), (12, 8));
    }

    #[test]
    fn sheet_import_splits_cells_and_drops_empty_tail() {
        let mut s = drawn();
        raster::put(&mut s.cel_mut(0, 1).pixels, 8, 6, 0, 0, [5, 5, 5, 255]);
        let (png, _) = export_sheet(&s).unwrap();
        let back = import_sheet(&png, 8, 6).unwrap();
        // Two frames laid out on a 2x1 sheet: nothing trails.
        assert_eq!(back.frames.len(), 2);
        assert_eq!(*back.cel(0, 0).unwrap().pixels, flatten(&s, 0));
    }

    #[test]
    fn gif_round_trip_keeps_frame_count() {
        let s = drawn();
        let bytes = export_gif(&s, &[0, 1]).unwrap();
        let back = import_gif(&bytes).unwrap();
        assert_eq!(back.frames.len(), 2);
        assert_eq!((back.width, back.height), (8, 6));
    }

    #[test]
    fn image_import_extracts_palette() {
        let s = drawn();
        let png = export_png(&s, 0).unwrap();
        let back = import_image(&png).unwrap();
        assert!(back.palette.colors.contains(&[9, 8, 7, 255]));
    }

    #[test]
    fn atlas_json_lists_frames_and_tags() {
        let doc: serde_json::Value =
            serde_json::from_str(&export_atlas_json(&drawn(), "a.png").unwrap()).unwrap();
        assert_eq!(doc["frames"].as_array().unwrap().len(), 2);
        assert_eq!(doc["meta"]["tags"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_file_without_ids_gets_the_same_ones_every_time() {
        let mut s = drawn();
        s.add_tag(0, 1);
        let mut file: serde_json::Value = serde_json::from_slice(&to_bytes(&s).unwrap()).unwrap();
        for list in ["layers", "frames", "tags", "slices"] {
            for item in file[list].as_array_mut().into_iter().flatten() {
                item.as_object_mut().unwrap().remove("id");
            }
        }
        let old = serde_json::to_vec(&file).unwrap();
        let (a, b) = (from_bytes(&old).unwrap(), from_bytes(&old).unwrap());
        assert_eq!(a, b);
        assert_eq!(
            a.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            a.frames.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(a.tags[0].id, 1);
    }
}

#[cfg(test)]
mod damaged_files {
    use super::*;

    #[test]
    fn damaged_copies_of_a_sprite_are_refused_not_crashed_on() {
        let mut sprite = Sprite::new(4, 4).unwrap();
        sprite.layers[0].cels[0] = Some(crate::model::Cel {
            pixels: vec![255; 4 * 4 * 4].into(),
        });
        let valid = to_bytes(&sprite).unwrap();
        assert!(from_bytes(&valid).is_ok());
        let mut damaged = pulsar_fuzz::json(&valid);
        damaged.extend(pulsar_fuzz::bytes(&valid, 200));
        pulsar_fuzz::survives(&damaged, |file| {
            if let Ok(sprite) = from_bytes(file) {
                // What was accepted can be saved again.
                let _ = to_bytes(&sprite);
            }
        });
    }

    /// A few bytes can claim a canvas of gigabytes.
    #[test]
    fn a_gif_with_a_canvas_over_the_limit_is_refused() {
        let mut gif = b"GIF89a".to_vec();
        gif.extend(30_000u16.to_le_bytes());
        gif.extend(30_000u16.to_le_bytes());
        gif.extend([0, 0, 0]);
        // One 1x1 frame, then the end.
        gif.extend([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0x80, 0, 0, 0, 255, 255, 255]);
        gif.extend([2, 2, 0x44, 1, 0, 0x3b]);
        assert!(matches!(import_gif(&gif), Err(SpriteError::Invalid(_))));
    }
}
