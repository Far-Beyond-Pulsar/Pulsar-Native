//! The colour of a transparent picture as files keep it.
//!
//! A renderer blends premultiplied colour, in linear light. A PNG holds
//! straight colour: what the pixel would be if it covered everything.

/// Take the coverage out of the colour of tightly packed RGBA8 pixels whose
/// colour is sRGB encoded and was multiplied by alpha in linear light.
pub fn unmultiply(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha == 0 {
            pixel.fill(0);
        } else if alpha < 255 {
            let coverage = f32::from(alpha) / 255.0;
            for channel in &mut pixel[..3] {
                *channel = encode(decode(*channel) / coverage);
            }
        }
    }
}

/// `[r, g, b, a]` as a renderer blends it: linear light, multiplied by alpha.
pub fn multiplied([r, g, b, a]: [u8; 4]) -> [f32; 4] {
    let alpha = f32::from(a) / 255.0;
    let [r, g, b] = [r, g, b].map(|channel| decode(channel) * alpha);
    [r, g, b, alpha]
}

fn decode(value: u8) -> f32 {
    let value = f32::from(value) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let value = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (value * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_comes_back_from_under_its_coverage() {
        // White and a mid grey under half coverage, one covered and one clear pixel.
        let half = |c: u8| encode(decode(c) * 128.0 / 255.0);
        let mut pixels = [
            [half(255), half(255), half(255), 128],
            [half(120), half(60), 0, 128],
            [10, 20, 30, 255],
            [9, 9, 9, 0],
        ]
        .concat();
        unmultiply(&mut pixels);
        let near = |at: usize, wanted: [u8; 4]| {
            let got = &pixels[at * 4..at * 4 + 4];
            let off = got.iter().zip(wanted).any(|(a, b)| a.abs_diff(b) > 1);
            assert!(!off, "{got:?} is not {wanted:?}");
        };
        near(0, [255, 255, 255, 128]);
        near(1, [120, 60, 0, 128]);
        near(2, [10, 20, 30, 255]);
        near(3, [0, 0, 0, 0]);
    }
}
