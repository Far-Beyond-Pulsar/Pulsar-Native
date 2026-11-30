//! Frames on disk and in linear light: a burst's PNGs, their mean, the
//! reduced image a reference is stored and compared at, and the 16-bit PNG
//! it is stored as.

use crate::Result;
use engine_fs::virtual_fs;
use std::path::{Path, PathBuf};

/// The longest side a stored reference keeps: a capture is box-reduced by
/// the smallest whole factor that brings its width to this or less (1920 and
/// 1600 by 6 and 5, 1280 and 1196 by 4). The box is the comparison's blur:
/// it averages the frames' remaining noise over factor^2 pixels, and keeps a
/// fault a few pixels across (a disc, a leak along a wall) as a tile's
/// difference.
pub const REDUCED_WIDTH: u32 = 320;

/// An 8-bit capture as written (sRGB-encoded).
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<[u8; 3]>,
}

/// An image in linear light.
#[derive(Clone)]
pub struct Linear {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<[f32; 3]>,
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// Rec. 709 luminance.
pub fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The files `pattern` names under `dir` (a `*` in its last component
/// matches any run of characters), sorted by name.
pub fn matching(dir: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let pattern_path = Path::new(pattern);
    let folder = match pattern_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => dir.join(parent),
        _ => dir.to_path_buf(),
    };
    let name = pattern_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("bad frame pattern {pattern}"))?;
    let (head, tail) = name.split_once('*').unwrap_or((name, ""));
    let Ok(entries) = virtual_fs::list_dir(&folder) else {
        return Ok(Vec::new());
    };
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .filter(|e| !e.is_dir)
        .filter(|e| {
            if name.contains('*') {
                e.name.len() >= head.len() + tail.len()
                    && e.name.starts_with(head)
                    && e.name.ends_with(tail)
            } else {
                e.name == name
            }
        })
        .map(|e| folder.join(e.name))
        .collect();
    files.sort();
    Ok(files)
}

pub fn load(path: &Path) -> Result<Frame> {
    let bytes = virtual_fs::read_file(path)?;
    let image = image::load_from_memory(&bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .to_rgb8();
    let (width, height) = image.dimensions();
    let rgb = image.pixels().map(|p| p.0).collect();
    Ok(Frame { width, height, rgb })
}

pub fn load_all(paths: &[PathBuf]) -> Result<Vec<Frame>> {
    let frames: Vec<Frame> = paths.iter().map(|p| load(p)).collect::<Result<_>>()?;
    if let Some(first) = frames.first() {
        if frames
            .iter()
            .any(|f| f.width != first.width || f.height != first.height)
        {
            return Err("a burst's frames differ in size".into());
        }
    }
    Ok(frames)
}

/// The frames' mean in linear light.
pub fn mean(frames: &[Frame]) -> Result<Linear> {
    let first = frames.first().ok_or("no frames")?;
    let lut: Vec<f32> = (0..256).map(|v| srgb_to_linear(v as f32 / 255.0)).collect();
    let mut rgb = vec![[0.0f32; 3]; first.rgb.len()];
    for frame in frames {
        for (sum, px) in rgb.iter_mut().zip(&frame.rgb) {
            for c in 0..3 {
                sum[c] += lut[px[c] as usize];
            }
        }
    }
    let n = frames.len() as f32;
    for px in &mut rgb {
        for c in px.iter_mut() {
            *c /= n;
        }
    }
    Ok(Linear {
        width: first.width,
        height: first.height,
        rgb,
    })
}

/// The reduction factor for an image `width` wide.
pub fn factor_for(width: u32) -> u32 {
    width.div_ceil(REDUCED_WIDTH).max(1)
}

/// Box-reduced by `factor` (the remainder rows and columns dropped).
pub fn reduce(image: &Linear, factor: u32) -> Linear {
    let (w, h) = (image.width / factor, image.height / factor);
    let mut rgb = vec![[0.0f32; 3]; (w * h) as usize];
    let inv = 1.0 / (factor * factor) as f32;
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0.0f32; 3];
            for dy in 0..factor {
                let row = ((y * factor + dy) * image.width) as usize;
                for dx in 0..factor {
                    let px = image.rgb[row + (x * factor + dx) as usize];
                    for c in 0..3 {
                        sum[c] += px[c];
                    }
                }
            }
            rgb[(y * w + x) as usize] = sum.map(|v| v * inv);
        }
    }
    Linear {
        width: w,
        height: h,
        rgb,
    }
}

/// The mean of images of one size.
pub fn average(images: &[&Linear]) -> Result<Linear> {
    let first = images.first().ok_or("no images")?;
    let mut out = (*first).clone();
    for image in &images[1..] {
        if image.width != out.width || image.height != out.height {
            return Err("images differ in size".into());
        }
        for (o, px) in out.rgb.iter_mut().zip(&image.rgb) {
            for c in 0..3 {
                o[c] += px[c];
            }
        }
    }
    let n = images.len() as f32;
    for px in &mut out.rgb {
        for c in px.iter_mut() {
            *c /= n;
        }
    }
    Ok(out)
}

fn encode(image: image::DynamicImage) -> Result<Vec<u8>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| format!("png: {e}"))?;
    Ok(bytes.into_inner())
}

/// Stored as a 16-bit sRGB-encoded PNG: the mean of many frames keeps more
/// than 8 bits, and 8 would put a rounding error above the noise floor.
pub fn save16(image: &Linear, path: &Path) -> Result<()> {
    let data: Vec<u16> = image
        .rgb
        .iter()
        .flat_map(|px| px.map(|v| (linear_to_srgb(v) * 65535.0).round() as u16))
        .collect();
    let buffer =
        image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_raw(image.width, image.height, data)
            .ok_or("image size")?;
    virtual_fs::write_file(path, &encode(image::DynamicImage::ImageRgb16(buffer))?)?;
    Ok(())
}

/// A stored reference (16 or 8 bits) in linear light.
pub fn load_linear(path: &Path) -> Result<Linear> {
    let bytes = virtual_fs::read_file(path)?;
    let image = image::load_from_memory(&bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .to_rgb16();
    let (width, height) = image.dimensions();
    let rgb = image
        .pixels()
        .map(|p| p.0.map(|v| srgb_to_linear(f32::from(v) / 65535.0)))
        .collect();
    Ok(Linear { width, height, rgb })
}

/// An 8-bit PNG of `image` (a run's mean, for a reader's eyes).
pub fn save8(image: &Linear, path: &Path) -> Result<()> {
    let data: Vec<u8> = image
        .rgb
        .iter()
        .flat_map(|px| px.map(|v| (linear_to_srgb(v) * 255.0).round() as u8))
        .collect();
    let buffer = image::RgbImage::from_raw(image.width, image.height, data).ok_or("image size")?;
    virtual_fs::write_file(path, &encode(image::DynamicImage::ImageRgb8(buffer))?)?;
    Ok(())
}

/// The difference of `a` and `b` (sRGB-encoded, largest channel) times 16,
/// grey: where a change is.
pub fn save_difference(a: &Linear, b: &Linear, path: &Path) -> Result<()> {
    let data: Vec<u8> = a
        .rgb
        .iter()
        .zip(&b.rgb)
        .map(|(x, y)| {
            let d = (0..3)
                .map(|c| (linear_to_srgb(x[c]) - linear_to_srgb(y[c])).abs())
                .fold(0.0f32, f32::max);
            (d * 16.0 * 255.0).min(255.0) as u8
        })
        .collect();
    let buffer = image::GrayImage::from_raw(a.width, a.height, data).ok_or("image size")?;
    virtual_fs::write_file(path, &encode(image::DynamicImage::ImageLuma8(buffer))?)?;
    Ok(())
}
