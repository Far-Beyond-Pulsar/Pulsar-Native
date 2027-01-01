//! Decoding image files: the one place the engine turns a texture file's bytes
//! into texels.
//!
//! Everything the `image` crate reads, plus DDS. A DDS file is a source format
//! here like any other: its top level is decoded and then cooked (capped,
//! mipped, compressed) with every other texture. The `image` crate's own DDS
//! codec reads DXT1/3/5 only, so DDS goes through `image_dds`, which reads
//! every block format (BC1 to BC7, `ATI2` included).
//!
//! A two-channel (BC5) file is a tangent-space normal map that stores x and y
//! only; its blue channel is rebuilt as the unit normal's z, so it samples like
//! a three-channel map.

use std::io::Cursor;

use image::{DynamicImage, RgbaImage};
use image_dds::ddsfile::{Dds, DxgiFormat, FourCC};

const DDS_MAGIC: &[u8] = b"DDS ";
/// The magic and the 124-byte header up to the width.
const DDS_SIZE_END: usize = 20;

/// Whether `bytes` start a DDS file.
fn is_dds(bytes: &[u8]) -> bool {
    bytes.starts_with(DDS_MAGIC)
}

/// Decode the image file `bytes`.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    decode_for(bytes, 0).map(|decoded| decoded.image)
}

/// An image decoded for a size limit.
pub struct Decoded {
    /// At least as large as the limit asks for, and no larger than it has to
    /// be: the caller scales it down to size.
    pub image: DynamicImage,
    /// The size of the file's largest level.
    pub full_size: (u32, u32),
}

/// Decode the image file `bytes` for a use whose longer side is at most `cap`
/// texels (0: no limit). A file that stores mip levels is read at the smallest
/// one still that large, so a coarse load of a large texture neither decodes
/// nor holds its full size.
pub fn decode_for(bytes: &[u8], cap: u32) -> Result<Decoded, String> {
    if is_dds(bytes) {
        return decode_dds(bytes, cap);
    }
    // A TGA file has nothing at its start to be known by: what is no other
    // format is read as one, and keeps the first error when it is not.
    let image = image::load_from_memory(bytes)
        .or_else(|unknown| match image::guess_format(bytes) {
            Err(_) => image::load_from_memory_with_format(bytes, image::ImageFormat::Tga)
                .map_err(|_| unknown),
            Ok(_) => Err(unknown),
        })
        .map_err(|error| error.to_string())?;
    let full_size = (image.width(), image.height());
    Ok(Decoded { image, full_size })
}

/// Read and decode the image file at `path`.
pub fn open(path: &std::path::Path) -> Result<DynamicImage, String> {
    let bytes = engine_fs::virtual_fs::read_file(path).map_err(|error| error.to_string())?;
    decode(&bytes)
}

/// The size of the image file at `path`, read from its header.
pub fn dimensions(path: &std::path::Path) -> Result<(u32, u32), String> {
    if let Some(size) = dds_dimensions(path)? {
        return Ok(size);
    }
    image::ImageReader::open(path)
        .map_err(|error| error.to_string())?
        .with_guessed_format()
        .map_err(|error| error.to_string())?
        .into_dimensions()
        .map_err(|error| error.to_string())
}

/// The bytes a texel of the image file at `path` takes decoded, read from its header.
pub fn bytes_per_texel(path: &std::path::Path) -> Result<u64, String> {
    use image::ImageDecoder;
    // Every DDS file is decoded to RGBA8.
    if dds_dimensions(path)?.is_some() {
        return Ok(4);
    }
    let decoder = image::ImageReader::open(path)
        .map_err(|error| error.to_string())?
        .with_guessed_format()
        .map_err(|error| error.to_string())?
        .into_decoder()
        .map_err(|error| error.to_string())?;
    Ok(u64::from(decoder.color_type().bytes_per_pixel()))
}

/// A DDS file's size from its first bytes; `None` for any other file.
fn dds_dimensions(path: &std::path::Path) -> Result<Option<(u32, u32)>, String> {
    // Only the header is read.
    let header = engine_fs::virtual_fs::read_file_prefix(path, DDS_SIZE_END)
        .map_err(|error| error.to_string())?;
    if header.len() < DDS_SIZE_END || !is_dds(&header) {
        return Ok(None);
    }
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("four bytes"));
    Ok(Some((word(16), word(12))))
}

/// Whether every texel of the image file at `path` is fully opaque, so nothing
/// that cuts out by its alpha would cut anything. A format with no alpha channel
/// is answered from the header; any other file is decoded and looked through.
pub fn is_opaque(path: &std::path::Path) -> Result<bool, String> {
    use image::ImageDecoder;
    let bytes = engine_fs::virtual_fs::read_file(path).map_err(|error| error.to_string())?;
    if !is_dds(&bytes) {
        let has_alpha = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|error| error.to_string())?
            .into_decoder()
            .map_err(|error| error.to_string())?
            .color_type()
            .has_alpha();
        if !has_alpha {
            return Ok(true);
        }
    }
    let texels = decode(&bytes)?.into_rgba8();
    Ok(texels
        .as_raw()
        .iter()
        .skip(3)
        .step_by(4)
        .all(|alpha| *alpha == u8::MAX))
}

/// The mean colour of the image file at `path`, in linear light: what its last
/// mip shows as a colour texture. Its alpha is not weighed. Decodes the file:
/// for a loader or a job ([`crate::texture_assets::mean_colour`] keeps the
/// answer).
pub fn mean_colour(path: &std::path::Path) -> Result<[f32; 3], String> {
    let bytes = engine_fs::virtual_fs::read_file(path).map_err(|error| error.to_string())?;
    let texels = decode(&bytes)?.into_rgba8();
    let count = u64::from(texels.width()) * u64::from(texels.height());
    if count == 0 {
        return Err("the image has no texels".into());
    }
    // How many texels hold each value of each channel: exact, and one power
    // a value rather than a texel.
    let mut counts = [[0u64; 256]; 3];
    for texel in texels.as_raw().chunks_exact(4) {
        for (channel, counts) in counts.iter_mut().enumerate() {
            counts[texel[channel] as usize] += 1;
        }
    }
    let linear = |value: usize| {
        let c = value as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Ok(counts.map(|counts| {
        let sum: f64 = counts
            .iter()
            .enumerate()
            .map(|(value, held)| linear(value) * *held as f64)
            .sum();
        (sum / count as f64) as f32
    }))
}

fn is_two_channel(dds: &Dds) -> bool {
    const ATI2: u32 = u32::from_le_bytes(*b"ATI2");
    const BC5U: u32 = u32::from_le_bytes(*b"BC5U");
    matches!(
        dds.get_dxgi_format(),
        Some(DxgiFormat::BC5_UNorm | DxgiFormat::BC5_Typeless)
    ) || matches!(dds.header.spf.fourcc, Some(FourCC(code)) if code == ATI2 || code == BC5U)
}

/// The smallest of `levels` mips of a `width` x `height` image whose longer
/// side is still at least `cap`; the largest when `cap` is 0 or none is.
fn level_for(width: u32, height: u32, levels: u32, cap: u32) -> u32 {
    if cap == 0 {
        return 0;
    }
    (1..levels)
        .take_while(|level| (width.max(height) >> level) >= cap)
        .last()
        .unwrap_or(0)
}

fn decode_dds(bytes: &[u8], cap: u32) -> Result<Decoded, String> {
    let dds = Dds::read(Cursor::new(bytes)).map_err(|error| format!("DDS: {error}"))?;
    let full_size = (dds.get_width(), dds.get_height());
    let level = level_for(full_size.0, full_size.1, dds.get_num_mipmap_levels(), cap);
    let mut image =
        image_dds::image_from_dds(&dds, level).map_err(|error| format!("DDS: {error}"))?;
    if is_two_channel(&dds) {
        rebuild_normal_z(&mut image);
    }
    Ok(Decoded {
        image: DynamicImage::ImageRgba8(image),
        full_size,
    })
}

/// Fill the blue channel with the z of the unit normal whose x and y are in
/// red and green.
fn rebuild_normal_z(image: &mut RgbaImage) {
    for pixel in image.pixels_mut() {
        let axis = |value: u8| f32::from(value) / 255.0 * 2.0 - 1.0;
        let (x, y) = (axis(pixel[0]), axis(pixel[1]));
        let z = (1.0 - x * x - y * y).max(0.0).sqrt();
        pixel[2] = ((z * 0.5 + 0.5) * 255.0).round() as u8;
        pixel[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_raster_format_a_texture_can_be_is_read() {
        use image::ImageFormat as Format;
        let drawn = DynamicImage::ImageRgba8(RgbaImage::from_pixel(4, 4, [9, 8, 7, 255].into()));
        for format in [
            Format::Png,
            Format::Jpeg,
            Format::Bmp,
            Format::Tga,
            Format::Gif,
            Format::WebP,
            Format::Tiff,
        ] {
            let mut file = Cursor::new(Vec::new());
            // JPEG has no alpha.
            let drawn = match format {
                Format::Jpeg => DynamicImage::ImageRgb8(drawn.to_rgb8()),
                _ => drawn.clone(),
            };
            drawn.write_to(&mut file, format).expect("written");
            let bytes = file.into_inner();
            let read = decode(&bytes).unwrap_or_else(|error| panic!("{format:?}: {error}"));
            assert_eq!((read.width(), read.height()), (4, 4), "{format:?}");
        }
    }

    /// A DDS file holding one 4 x 4 block of the legacy format `fourcc`.
    fn dds(fourcc: &[u8; 4], block: &[u8]) -> Vec<u8> {
        let mut header = [0u32; 31];
        header[0] = 124;
        header[1] = 0x1007; // caps, height, width, pixel format
        header[2] = 4;
        header[3] = 4;
        header[18] = 32; // pixel format size
        header[19] = 0x4; // four-character code
        header[20] = u32::from_le_bytes(*fourcc);
        header[26] = 0x1000; // texture
        let mut bytes = DDS_MAGIC.to_vec();
        for word in header {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(block);
        bytes
    }

    #[test]
    fn a_dxt1_block_decodes_to_its_colour() {
        // Both end points red (RGB565 0xF800), every texel the first.
        let bytes = dds(b"DXT1", &[0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0]);
        let image = decode(&bytes).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (4, 4));
        assert_eq!(image.get_pixel(2, 1).0, [255, 0, 0, 255]);
    }

    #[test]
    fn an_ati2_normal_map_gets_its_z_back() {
        // Two BC4 blocks, red 128 and green 128 everywhere: the flat normal.
        let block = [128, 128, 0, 0, 0, 0, 0, 0];
        let bytes = dds(b"ATI2", &[block, block].concat());
        let image = decode(&bytes).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [128, 128, 255, 255]);
    }

    #[test]
    fn one_clear_texel_makes_an_image_not_opaque() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, texels: &[u8], colour: image::ColorType| {
            let path = dir.path().join(name);
            image::save_buffer(&path, texels, 2, 1, colour).unwrap();
            path
        };
        let solid = write(
            "solid.png",
            &[1, 2, 3, 255, 4, 5, 6, 255],
            image::ColorType::Rgba8,
        );
        let cut = write(
            "cut.png",
            &[1, 2, 3, 255, 4, 5, 6, 254],
            image::ColorType::Rgba8,
        );
        let rgb = write("rgb.png", &[1, 2, 3, 4, 5, 6], image::ColorType::Rgb8);
        assert_eq!(is_opaque(&solid), Ok(true));
        assert_eq!(is_opaque(&cut), Ok(false));
        assert_eq!(is_opaque(&rgb), Ok(true));
        assert!(is_opaque(&dir.path().join("missing.png")).is_err());

        // DXT1 with its first end point not above its second has a clear index (3).
        let dds_file = |name: &str, indices: u8| {
            let path = dir.path().join(name);
            std::fs::write(&path, dds(b"DXT1", &[0, 0, 0, 0xF8, indices, 0, 0, 0])).unwrap();
            path
        };
        assert_eq!(is_opaque(&dds_file("solid.dds", 0)), Ok(true));
        assert_eq!(is_opaque(&dds_file("cut.dds", 3)), Ok(false));
    }

    #[test]
    fn a_mean_colour_is_taken_in_linear_light() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.png");
        // Half the texels white, half black, whatever their alpha: half the
        // light (188 as an sRGB byte, not 128).
        let texels = [255, 255, 0, 255, 0, 0, 0, 7];
        image::save_buffer(&path, &texels, 2, 1, image::ColorType::Rgba8).unwrap();
        let [r, g, b] = mean_colour(&path).unwrap();
        assert!((r - 0.5).abs() < 1e-6 && (g - 0.5).abs() < 1e-6 && b == 0.0);
        assert!(mean_colour(&dir.path().join("missing.png")).is_err());
    }

    #[test]
    fn a_capped_decode_reads_the_smallest_level_still_large_enough() {
        // An 11-level 2048 chain: 128 is level 4, and a cap between two
        // levels takes the larger.
        assert_eq!(level_for(2048, 1024, 11, 128), 4);
        assert_eq!(level_for(2048, 1024, 11, 200), 3);
        assert_eq!(level_for(2048, 1024, 11, 0), 0);
        assert_eq!(level_for(2048, 1024, 11, 4096), 0);
        // No stored levels: the full image, whatever the cap.
        assert_eq!(level_for(2048, 2048, 1, 128), 0);
    }

    #[test]
    fn the_size_is_read_from_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.dds");
        std::fs::write(&path, dds(b"DXT1", &[0; 8])).unwrap();
        assert_eq!(dimensions(&path).unwrap(), (4, 4));
    }
}
