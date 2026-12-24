//! The quick menu's picture: a disc cut into labelled slices, painted into a
//! texture with the editor's own font and shown as one overlay panel. A picture
//! is made once for each slice picked, and kept.

use std::collections::HashMap;

use gpui::{px, SharedString, TextRun, Window};
use pulsar_vr::radial::{slice_direction, slice_toward, DEAD_ZONE, RADIUS};
use ui::PixelsExt as _;

use crate::quick::QuickAction;

/// The picture's width and height, texels: about two a headset pixel at the
/// distance the menu opens.
const SIZE: u32 = 768;
const FONT_SIZE: f32 = 34.0;
const LINE_HEIGHT: f32 = 40.0;
/// How far out the labels sit, of the radius.
const LABEL_AT: f64 = 0.66;
/// The gap between slices and around the middle, texels.
const GAP: f64 = 3.0;

/// sRGB, straight alpha.
const SLICE: [u8; 4] = [28, 31, 38, 225];
const PICKED: [u8; 4] = [38, 128, 235, 245];
const MIDDLE: [u8; 4] = [16, 18, 23, 235];
const MIDDLE_PICKED: [u8; 4] = [70, 36, 40, 245];

/// The colour of each texel's disc, before text: `picked` highlighted, the
/// middle reddened while it is what letting go would choose (nothing).
fn disc(count: usize, picked: Option<usize>) -> Vec<u8> {
    let half = f64::from(SIZE) / 2.0;
    let middle = half * DEAD_ZONE / RADIUS;
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        let x = (index as u32 % SIZE) as f64 + 0.5 - half;
        let y = half - ((index as u32 / SIZE) as f64 + 0.5);
        let from_middle = x.hypot(y);
        // How much of the texel is inside: a smooth edge.
        let inside = |edge: f64| (edge - from_middle + 0.5).clamp(0.0, 1.0);
        let (color, cover) = if from_middle < middle {
            let color = match picked {
                Some(_) => MIDDLE,
                None => MIDDLE_PICKED,
            };
            (color, inside(middle - GAP))
        } else {
            let slice = slice_toward(glam::DVec2::new(x, y), count);
            // The distance across to the nearer edge between slices.
            let between = (0..2)
                .map(|side| {
                    let angle =
                        std::f64::consts::TAU * (slice as f64 + side as f64 - 0.5) / count as f64;
                    (x * angle.cos() - y * angle.sin()).abs()
                })
                .fold(f64::MAX, f64::min);
            let color = if picked == Some(slice) { PICKED } else { SLICE };
            let across = (between - GAP / 2.0 + 0.5).clamp(0.0, 1.0);
            let outer = (from_middle - middle + 0.5).clamp(0.0, 1.0);
            (color, inside(half - 1.0) * across * outer)
        };
        pixel.copy_from_slice(&color);
        pixel[3] = (f64::from(color[3]) * cover).round() as u8;
    }
    pixels
}

/// White over `pixel` as far as `coverage` says.
fn ink(pixel: &mut [u8], coverage: u8) {
    let a = u32::from(coverage);
    for channel in &mut pixel[..3] {
        *channel = ((u32::from(*channel) * (255 - a) + 255 * a) / 255) as u8;
    }
    pixel[3] = pixel[3].max(coverage);
}

/// `content` in one line, centred on (`x`, `y`) in texels.
fn write(pixels: &mut [u8], content: &str, x: f32, y: f32, window: &Window) {
    let mut font = window.text_style().font();
    font.weight = gpui::FontWeight::SEMIBOLD;
    let text: SharedString = content.to_owned().into();
    let run = TextRun {
        len: text.len(),
        font,
        color: gpui::white().into(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let system = window.text_system();
    let line = system.shape_line(text, px(FONT_SIZE), &[run], None);
    let left = x - line.width.as_f32() / 2.0;
    let baseline = y + (line.ascent.as_f32() - line.descent.as_f32()) / 2.0;
    for run in &line.runs {
        for glyph in &run.glyphs {
            if glyph.is_emoji {
                continue;
            }
            let Ok(Some(mask)) =
                system.glyph_coverage(run.font_id, glyph.id, px(FONT_SIZE), 1.0, 0)
            else {
                continue;
            };
            let at_x = (left + glyph.position.x.as_f32()).round() as i32 + mask.offset.x.0;
            let at_y = (baseline + glyph.position.y.as_f32()).round() as i32 + mask.offset.y.0;
            let width = mask.size.width.0.max(0);
            for (index, &coverage) in mask.alpha.iter().enumerate() {
                let (column, row) = (index as i32 % width.max(1), index as i32 / width.max(1));
                let (tx, ty) = (at_x + column, at_y + row);
                if coverage == 0 || tx < 0 || ty < 0 || tx >= SIZE as i32 || ty >= SIZE as i32 {
                    continue;
                }
                let start = ((ty as u32 * SIZE + tx as u32) * 4) as usize;
                ink(&mut pixels[start..start + 4], coverage);
            }
        }
    }
}

fn paint(actions: &[QuickAction], picked: Option<usize>, window: &Window) -> Vec<u8> {
    let mut pixels = disc(actions.len(), picked);
    let half = SIZE as f32 / 2.0;
    for (index, action) in actions.iter().enumerate() {
        let direction = slice_direction(index, actions.len()) * LABEL_AT;
        let (x, y) = (
            half + half * direction.x as f32,
            half - half * direction.y as f32,
        );
        let lines: Vec<&str> = action.label.split('\n').collect();
        let first = y - LINE_HEIGHT * (lines.len() as f32 - 1.0) / 2.0;
        for (row, line) in lines.into_iter().enumerate() {
            write(
                &mut pixels,
                line,
                x,
                first + LINE_HEIGHT * row as f32,
                window,
            );
        }
    }
    write(&mut pixels, "Cancel", half, half, window);
    pixels
}

/// The pictures made so far, on the device they were made on.
#[derive(Default)]
pub(crate) struct Art {
    made_for: Option<(wgpu::Device, Vec<&'static str>)>,
    pictures: HashMap<Option<usize>, wgpu::TextureView>,
}

impl Art {
    /// The menu with `picked` highlighted, on the engine's device; `None`
    /// before there is one.
    pub fn picture(
        &mut self,
        actions: &[QuickAction],
        picked: Option<usize>,
        window: &Window,
    ) -> Option<wgpu::TextureView> {
        let (device, queue) = engine_backend::services::render_runtimes::global().device()?;
        let labels: Vec<&'static str> = actions.iter().map(|action| action.label).collect();
        if self
            .made_for
            .as_ref()
            .is_none_or(|(made_on, made)| *made_on != device || *made != labels)
        {
            self.pictures.clear();
            self.made_for = Some((device.clone(), labels));
        }
        if let Some(view) = self.pictures.get(&picked) {
            return Some(view.clone());
        }
        let size = wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        };
        // Stored as sRGB, sampled as linear, as the overlay asks.
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("VR quick menu"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            texture.as_image_copy(),
            &paint(actions, picked, window),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: Some(SIZE),
            },
            size,
        );
        let view = texture.create_view(&Default::default());
        self.pictures.insert(picked, view.clone());
        Some(view)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{disc, MIDDLE_PICKED, PICKED, SIZE, SLICE};

    fn at(pixels: &[u8], x: f64, y: f64) -> [u8; 4] {
        // (right, up) of the middle, of the radius.
        let half = f64::from(SIZE) / 2.0;
        let (column, row) = ((half + x * half) as u32, (half - y * half) as u32);
        let start = ((row.min(SIZE - 1) * SIZE + column.min(SIZE - 1)) * 4) as usize;
        pixels[start..start + 4].try_into().unwrap()
    }

    #[test]
    fn the_disc_is_round_with_the_picked_slice_lit() {
        let pixels = disc(8, Some(2));
        assert_eq!(at(&pixels, 0.7, 0.0), PICKED);
        assert_eq!(at(&pixels, -0.7, 0.0), SLICE);
        assert_eq!(at(&pixels, 0.0, 0.7), SLICE);
        assert_eq!(at(&pixels, 0.97, 0.97)[3], 0, "the corners are clear");
        // Between two slices there is a gap.
        let edge = std::f64::consts::PI / 8.0;
        assert!(at(&pixels, 0.7 * edge.sin(), 0.7 * edge.cos())[3] < 120);
        // With nothing picked the middle says letting go cancels.
        assert_eq!(at(&disc(8, None), 0.0, 0.1), MIDDLE_PICKED);
    }
}
