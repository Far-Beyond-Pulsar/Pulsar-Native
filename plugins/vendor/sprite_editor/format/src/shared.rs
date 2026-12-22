//! The sprite cut up for shared editing: layers, frames, tags and slices are
//! items known by their ids, and a cel is a set of tiles, so two people
//! painting different parts of one cel both keep their pixels.

use crate::{
    io::{decode_png, encode_png},
    Cel, Layer, Sprite, MAX_DIM,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// The side of a tile, in pixels. A tile stays far below the size a shared
/// field may have.
const TILE: u32 = 128;

/// Layer id, frame id, tile column and tile row.
type TileKey = (u64, u64, u32, u32);

/// Encoded tiles, so that only what changed is encoded or decoded again.
#[derive(Default)]
pub struct SharedCache {
    tiles: HashMap<TileKey, (Vec<u8>, String)>,
}

/// The byte ranges of a tile's rows inside a canvas buffer.
fn rows(w: u32, h: u32, x: u32, y: u32) -> impl Iterator<Item = std::ops::Range<usize>> {
    let (x0, y0) = (x * TILE, y * TILE);
    let len = (TILE.min(w - x0) * 4) as usize;
    (y0..h.min(y0 + TILE)).map(move |row| {
        let start = ((row * w + x0) * 4) as usize;
        start..start + len
    })
}

/// Tags name their frames by id here, so that they stay on them while others
/// add and remove frames.
fn tags(s: &Sprite) -> Option<Vec<Value>> {
    s.tags
        .iter()
        .map(|tag| {
            let mut value = serde_json::to_value(tag).ok()?;
            value["from"] = json!(s.frames.get(tag.from)?.id);
            value["to"] = json!(s.frames.get(tag.to)?.id);
            Some(value)
        })
        .collect()
}

/// The sprite as shared fields.
pub fn to_shared(s: &Sprite, cache: &mut SharedCache) -> Option<Value> {
    let (w, h) = (s.width, s.height);
    let mut old = std::mem::take(&mut cache.tiles);
    let mut layers = Vec::with_capacity(s.layers.len());
    for layer in &s.layers {
        let mut cels = Map::new();
        for (frame, cel) in s.frames.iter().zip(&layer.cels) {
            let Some(cel) = cel else { continue };
            let mut tiles = Map::new();
            for y in 0..h.div_ceil(TILE) {
                for x in 0..w.div_ceil(TILE) {
                    let raw: Vec<u8> = rows(w, h, x, y)
                        .flat_map(|r| cel.pixels[r].iter().copied())
                        .collect();
                    if raw.chunks_exact(4).all(|p| p[3] == 0) {
                        continue;
                    }
                    let key = (layer.id, frame.id, x, y);
                    let text = match old.remove(&key) {
                        Some((seen, text)) if seen == raw => text,
                        _ => {
                            let tw = TILE.min(w - x * TILE);
                            let th = TILE.min(h - y * TILE);
                            STANDARD.encode(encode_png(&raw, tw, th).ok()?)
                        }
                    };
                    tiles.insert(format!("{x}_{y}"), Value::String(text.clone()));
                    cache.tiles.insert(key, (raw, text));
                }
            }
            if !tiles.is_empty() {
                cels.insert(format!("f{}", frame.id), Value::Object(tiles));
            }
        }
        layers.push(json!({
            "id": layer.id,
            "name": layer.name,
            "visible": layer.visible,
            "locked": layer.locked,
            "opacity": layer.opacity,
            "blend": layer.blend,
            "reference": layer.reference,
            "cels": cels,
        }));
    }
    Some(json!({
        "width": w,
        "height": h,
        "layers": layers,
        "frames": s.frames,
        "tags": tags(s)?,
        "slices": s.slices,
        "palette": s.palette,
        "pivot": s.pivot,
        "pixels_per_unit": s.pixels_per_unit,
        "grid": s.grid,
        "background": s.background,
    }))
}

fn field<T: DeserializeOwned>(model: &Value, name: &str) -> Result<T, String> {
    let value = model.get(name).cloned().unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|e| format!("{name}: {e}"))
}

/// A list, which may be absent when it is empty.
fn list<T: DeserializeOwned>(model: &Value, name: &str) -> Result<Vec<T>, String> {
    Ok(field::<Option<Vec<T>>>(model, name)?.unwrap_or_default())
}

/// The sprite that shared fields describe.
pub fn from_shared(model: &Value, cache: &mut SharedCache) -> Result<Sprite, String> {
    let (w, h): (u32, u32) = (field(model, "width")?, field(model, "height")?);
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
        return Err(format!("canvas {w}x{h}"));
    }
    let frames: Vec<crate::Frame> = list(model, "frames")?;
    let items: Vec<Value> = list(model, "layers")?;
    if frames.is_empty() || items.is_empty() {
        return Err("a sprite needs a layer and a frame".into());
    }
    let mut layers = Vec::with_capacity(items.len());
    for item in &items {
        let mut layer = Layer::new(field::<String>(item, "name")?, frames.len());
        layer.id = field(item, "id")?;
        layer.visible = field(item, "visible")?;
        layer.locked = field(item, "locked")?;
        layer.opacity = field(item, "opacity")?;
        layer.blend = field(item, "blend")?;
        layer.reference = field(item, "reference")?;
        let id = layer.id;
        for (frame, cel) in frames.iter().zip(layer.cels.iter_mut()) {
            let tiles = item
                .get("cels")
                .and_then(|c| c.get(format!("f{}", frame.id)))
                .and_then(Value::as_object);
            let Some(tiles) = tiles else { continue };
            let mut canvas = Cel::empty(w, h);
            for (name, text) in tiles {
                let at = name
                    .split_once('_')
                    .and_then(|(x, y)| Some((x.parse::<u32>().ok()?, y.parse::<u32>().ok()?)));
                let (Some((x, y)), Some(text)) = (at, text.as_str()) else {
                    continue;
                };
                // A tile left over from a larger canvas.
                if x >= w.div_ceil(TILE) || y >= h.div_ceil(TILE) {
                    continue;
                }
                let key = (id, frame.id, x, y);
                let size = rows(w, h, x, y).map(|r| r.len()).sum::<usize>();
                let known = cache
                    .tiles
                    .get(&key)
                    .is_some_and(|(raw, seen)| seen == text && raw.len() == size);
                if !known {
                    let png = STANDARD.decode(text).map_err(|e| e.to_string())?;
                    let image = decode_png(&png).map_err(|e| e.to_string())?;
                    let raw = image.into_raw();
                    if raw.len() != size {
                        continue;
                    }
                    cache.tiles.insert(key, (raw, text.to_owned()));
                }
                let mut from = 0;
                for r in rows(w, h, x, y) {
                    let len = r.len();
                    canvas.pixels[r].copy_from_slice(&cache.tiles[&key].0[from..from + len]);
                    from += len;
                }
            }
            *cel = Some(canvas);
        }
        layers.push(layer);
    }
    let position = |id: &Value| {
        let id = id.as_u64()?;
        frames.iter().position(|frame| frame.id == id)
    };
    let mut tags = Vec::new();
    for mut item in list::<Value>(model, "tags")? {
        let (from, to) = (position(&item["from"]), position(&item["to"]));
        // A tag whose end frame someone removed keeps the other end.
        let from_at = from.or(to).unwrap_or(0);
        item["from"] = json!(from_at);
        item["to"] = json!(to.unwrap_or(from_at).max(from_at));
        tags.push(serde_json::from_value::<crate::Tag>(item).map_err(|e| format!("tags: {e}"))?);
    }
    Ok(Sprite {
        width: w,
        height: h,
        layers,
        frames,
        tags,
        slices: list(model, "slices")?,
        palette: field(model, "palette")?,
        pivot: field(model, "pivot")?,
        pixels_per_unit: field(model, "pixels_per_unit")?,
        grid: field(model, "grid")?,
        background: field(model, "background")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sprite_comes_back_from_its_shared_fields() {
        let mut s = Sprite::new(200, 8).unwrap();
        s.cel_mut(0, 0).pixels[190 * 4 + 3] = 255;
        s.add_frame(0);
        s.add_tag(0, 1);
        s.add_slice(crate::SliceKind::Hitbox, [1, 1, 3, 3]);
        let value = to_shared(&s, &mut SharedCache::default()).unwrap();
        assert!(value["layers"][0]["cels"]["f1"]["1_0"].is_string());
        assert!(value["layers"][0]["cels"]["f1"].get("0_0").is_none());
        let back = from_shared(&value, &mut SharedCache::default()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn tags_and_pixels_stay_with_their_frames_when_one_is_added_in_front() {
        let mut s = Sprite::new(8, 8).unwrap();
        s.add_frame(0);
        s.cel_mut(0, 1).pixels[3] = 255;
        s.add_tag(1, 1);
        let mut value = to_shared(&s, &mut SharedCache::default()).unwrap();
        let mut theirs = crate::Frame::default();
        theirs.duration_ms = 40;
        value["frames"]
            .as_array_mut()
            .unwrap()
            .insert(0, serde_json::to_value(theirs).unwrap());
        let back = from_shared(&value, &mut SharedCache::default()).unwrap();
        assert_eq!((back.tags[0].from, back.tags[0].to), (2, 2));
        assert_eq!(back.layers[0].cels[2], s.layers[0].cels[1]);
        assert!(back.layers[0].cels[0].is_none());
    }
}
