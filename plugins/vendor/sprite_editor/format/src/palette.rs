//! Palettes: an ordered list of swatches, the shipped presets and extraction.

use crate::Rgba;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Palette {
    pub colors: Vec<Rgba>,
}

fn hex(list: &[u32]) -> Palette {
    Palette {
        colors: list
            .iter()
            .map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8, 255])
            .collect(),
    }
}

impl Palette {
    /// The shipped presets: name and palette.
    pub fn presets() -> Vec<(&'static str, Palette)> {
        vec![
            (
                "Pulsar 32",
                hex(&[
                    0x000000, 0x222034, 0x45283c, 0x663931, 0x8f563b, 0xdf7126, 0xd9a066, 0xeec39a,
                    0xfbf236, 0x99e550, 0x6abe30, 0x37946e, 0x4b692f, 0x524b24, 0x323c39, 0x3f3f74,
                    0x306082, 0x5b6ee1, 0x639bff, 0x5fcde4, 0xcbdbfc, 0xffffff, 0x9badb7, 0x847e87,
                    0x696a6a, 0x595652, 0x76428a, 0xac3232, 0xd95763, 0xd77bba, 0x8f974a, 0x8a6f30,
                ]),
            ),
            (
                "PICO-8",
                hex(&[
                    0x000000, 0x1d2b53, 0x7e2553, 0x008751, 0xab5236, 0x5f574f, 0xc2c3c7, 0xfff1e8,
                    0xff004d, 0xffa300, 0xffec27, 0x00e436, 0x29adff, 0x83769c, 0xff77a8, 0xffccaa,
                ]),
            ),
            (
                "Sweetie 16",
                hex(&[
                    0x1a1c2c, 0x5d275d, 0xb13e53, 0xef7d57, 0xffcd75, 0xa7f070, 0x38b764, 0x257179,
                    0x29366f, 0x3b5dc9, 0x41a6f6, 0x73eff7, 0xf4f4f4, 0x94b0c2, 0x566c86, 0x333c57,
                ]),
            ),
            ("Game Boy", hex(&[0x0f380f, 0x306230, 0x8bac0f, 0x9bbc0f])),
            (
                "Grayscale 8",
                hex(&[
                    0x000000, 0x242424, 0x494949, 0x6d6d6d, 0x929292, 0xb6b6b6, 0xdbdbdb, 0xffffff,
                ]),
            ),
        ]
    }

    /// Adds a color unless it is already present; its index.
    pub fn add(&mut self, c: Rgba) -> usize {
        if let Some(i) = self.colors.iter().position(|x| *x == c) {
            return i;
        }
        self.colors.push(c);
        self.colors.len() - 1
    }

    /// The nearest swatch to `c` by RGB distance.
    pub fn nearest(&self, c: Rgba) -> Option<Rgba> {
        self.colors.iter().copied().min_by_key(|p| dist2(*p, c))
    }

    /// The most used opaque colors of an RGBA buffer, most used first (at most `max`).
    pub fn extract(pixels: &[u8], max: usize) -> Palette {
        let mut counts: HashMap<[u8; 4], usize> = HashMap::new();
        for p in pixels.chunks_exact(4) {
            if p[3] > 0 {
                *counts.entry([p[0], p[1], p[2], 255]).or_default() += 1;
            }
        }
        let mut v: Vec<_> = counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Palette {
            colors: v.into_iter().take(max).map(|(c, _)| c).collect(),
        }
    }

    /// A ramp of `steps` colors between `a` and `b` (inclusive), in RGB.
    pub fn ramp(a: Rgba, b: Rgba, steps: usize) -> Vec<Rgba> {
        let n = steps.max(2);
        (0..n)
            .map(|i| {
                let t = i as f32 / (n - 1) as f32;
                let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
                [l(a[0], b[0]), l(a[1], b[1]), l(a[2], b[2]), l(a[3], b[3])]
            })
            .collect()
    }
}

fn dist2(a: Rgba, b: Rgba) -> i32 {
    (0..3).map(|i| (a[i] as i32 - b[i] as i32).pow(2)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_orders_by_use() {
        let px = [1, 1, 1, 255, 2, 2, 2, 255, 2, 2, 2, 255, 9, 9, 9, 0];
        let p = Palette::extract(&px, 8);
        assert_eq!(p.colors, vec![[2, 2, 2, 255], [1, 1, 1, 255]]);
    }

    #[test]
    fn add_dedups_and_nearest_finds() {
        let mut p = Palette::default();
        assert_eq!(p.add([0, 0, 0, 255]), 0);
        assert_eq!(p.add([255, 255, 255, 255]), 1);
        assert_eq!(p.add([0, 0, 0, 255]), 0);
        assert_eq!(p.nearest([250, 250, 250, 255]), Some([255, 255, 255, 255]));
    }

    #[test]
    fn presets_are_nonempty() {
        for (name, p) in Palette::presets() {
            assert!(!p.colors.is_empty(), "{name}");
        }
    }
}
