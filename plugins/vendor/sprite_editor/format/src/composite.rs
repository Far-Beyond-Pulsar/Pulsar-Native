//! Blend modes and flattening a frame.

use crate::{Rgba, Sprite};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    Add,
    Subtract,
    Difference,
}

impl BlendMode {
    pub const ALL: [BlendMode; 9] = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::Add,
        BlendMode::Subtract,
        BlendMode::Difference,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BlendMode::Normal => "Normal",
            BlendMode::Multiply => "Multiply",
            BlendMode::Screen => "Screen",
            BlendMode::Overlay => "Overlay",
            BlendMode::Darken => "Darken",
            BlendMode::Lighten => "Lighten",
            BlendMode::Add => "Add",
            BlendMode::Subtract => "Subtract",
            BlendMode::Difference => "Difference",
        }
    }

    /// The blend function of one channel (backdrop `b`, source `s`, 0..=1).
    fn channel(self, b: f32, s: f32) -> f32 {
        match self {
            BlendMode::Normal => s,
            BlendMode::Multiply => b * s,
            BlendMode::Screen => b + s - b * s,
            BlendMode::Overlay => {
                if b <= 0.5 {
                    2.0 * b * s
                } else {
                    1.0 - 2.0 * (1.0 - b) * (1.0 - s)
                }
            }
            BlendMode::Darken => b.min(s),
            BlendMode::Lighten => b.max(s),
            BlendMode::Add => (b + s).min(1.0),
            BlendMode::Subtract => (b - s).max(0.0),
            BlendMode::Difference => (b - s).abs(),
        }
    }
}

/// Blends one source pixel over one backdrop pixel (straight alpha), in place.
pub fn blend_pixel(dst: &mut [u8], src: [u8; 4], mode: BlendMode, opacity: f32) {
    let sa = src[3] as f32 / 255.0 * opacity;
    if sa <= 0.0 {
        return;
    }
    let ba = dst[3] as f32 / 255.0;
    let ra = sa + ba * (1.0 - sa);
    if ra <= 0.0 {
        return;
    }
    for c in 0..3 {
        let cb = dst[c] as f32 / 255.0;
        let cs = src[c] as f32 / 255.0;
        // The part of the source that shows through the blend function only
        // where there is backdrop to blend with.
        let mixed = (1.0 - ba) * cs + ba * mode.channel(cb, cs);
        let out = (sa * mixed + (1.0 - sa) * ba * cb) / ra;
        dst[c] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    dst[3] = (ra.clamp(0.0, 1.0) * 255.0).round() as u8;
}

/// Blends a whole buffer over another of the same size.
pub fn blend_buffer(dst: &mut [u8], src: &[u8], mode: BlendMode, opacity: f32) {
    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        if s[3] != 0 {
            blend_pixel(d, [s[0], s[1], s[2], s[3]], mode, opacity);
        }
    }
}

/// What to leave in or out when flattening.
#[derive(Clone, Copy, Debug)]
pub struct FlattenOptions {
    pub include_hidden: bool,
    pub include_reference: bool,
}

impl Default for FlattenOptions {
    fn default() -> Self {
        Self {
            include_hidden: false,
            include_reference: false,
        }
    }
}

/// The frame as one RGBA image: layers bottom to top, hidden ones left out.
pub fn flatten(sprite: &Sprite, frame: usize) -> Vec<u8> {
    flatten_with(sprite, frame, FlattenOptions::default())
}

pub fn flatten_with(sprite: &Sprite, frame: usize, opts: FlattenOptions) -> Vec<u8> {
    let mut out = vec![0u8; sprite.pixel_count() * 4];
    for layer in &sprite.layers {
        if (!layer.visible && !opts.include_hidden) || (layer.reference && !opts.include_reference)
        {
            continue;
        }
        if let Some(Some(cel)) = layer.cels.get(frame) {
            blend_buffer(&mut out, &cel.pixels, layer.blend, layer.opacity);
        }
    }
    out
}

/// A checkerboard cell color for the transparent backdrop.
pub fn checker(x: u32, y: u32, size: u32) -> Rgba {
    if ((x / size) + (y / size)) % 2 == 0 {
        [204, 204, 204, 255]
    } else {
        [153, 153, 153, 255]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_over_transparent_is_source() {
        let mut d = [0, 0, 0, 0];
        blend_pixel(&mut d, [10, 20, 30, 255], BlendMode::Normal, 1.0);
        assert_eq!(d, [10, 20, 30, 255]);
    }

    #[test]
    fn half_alpha_over_opaque_mixes() {
        let mut d = [0, 0, 0, 255];
        blend_pixel(&mut d, [255, 255, 255, 255], BlendMode::Normal, 0.5);
        assert_eq!(d[3], 255);
        assert!((d[0] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn multiply_darkens() {
        let mut d = [200, 200, 200, 255];
        blend_pixel(&mut d, [128, 128, 128, 255], BlendMode::Multiply, 1.0);
        assert!(d[0] < 200 && d[0] > 90);
    }

    #[test]
    fn multiply_over_nothing_keeps_source() {
        let mut d = [0, 0, 0, 0];
        blend_pixel(&mut d, [90, 90, 90, 255], BlendMode::Multiply, 1.0);
        assert_eq!(d, [90, 90, 90, 255]);
    }

    #[test]
    fn flatten_skips_hidden_and_reference() {
        let mut s = Sprite::new(1, 1).unwrap();
        s.cel_mut(0, 0).pixels.copy_from_slice(&[1, 2, 3, 255]);
        s.add_layer(0, None);
        s.cel_mut(1, 0).pixels.copy_from_slice(&[9, 9, 9, 255]);
        s.layers[1].visible = false;
        assert_eq!(flatten(&s, 0), vec![1, 2, 3, 255]);
        s.layers[1].visible = true;
        s.layers[1].reference = true;
        assert_eq!(flatten(&s, 0), vec![1, 2, 3, 255]);
    }
}
