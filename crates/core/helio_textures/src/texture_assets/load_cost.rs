//! What loading a texture takes, for the budget of the loads in flight
//! (`pulsar_scenedb::set_load_budget`).

use std::path::Path;

use super::*;

/// What a file whose header cannot be read costs at least. Its load fails early.
const UNREADABLE: u64 = 1 << 20;

/// The bytes loading tier `tier` of the image at `source` takes at its height:
/// the file, the decoded source and a mipped result for each use. An estimate
/// on the high side, from the file's header. Where every result is in the
/// derived-data cache, only those are read.
pub(super) fn load_cost(source: &str, tier: u8) -> u64 {
    let path = Path::new(source);
    let file = engine_fs::virtual_fs::metadata(path).map_or(0, |file| file.size);
    let values = texture_source_values(source);
    let header = image_dimensions(path)
        .and_then(|size| Ok((size, tier_cap(source, tier, values, || Ok(size))?.0)));
    let Ok(((width, height), cap)) = header else {
        return file.saturating_mul(4).max(UNREADABLE);
    };
    let capped = capped_dimensions(width, height, cap);
    let uses = loaded_uses(source);
    if let Some(cached) = cached_bytes(path, cap, values, &uses, capped) {
        return cached;
    }
    let decoded = texel_bytes(
        width,
        height,
        crate::image_files::bytes_per_texel(path).unwrap_or(4),
    );
    // Mips are made and compressed from RGBA8.
    let result = mipped(texel_bytes(capped.0, capped.1, 4)).saturating_mul(uses.len() as u64);
    file.saturating_add(decoded).saturating_add(result)
}

fn texel_bytes(width: u32, height: u32, per_texel: u64) -> u64 {
    (u64::from(width) * u64::from(height)).saturating_mul(per_texel)
}

/// `level` and the mips under it, which add a third.
fn mipped(level: u64) -> u64 {
    level.saturating_add(level / 3)
}

/// What is read when every use of the image is in the derived-data cache, so
/// that nothing is decoded; `None` otherwise.
fn cached_bytes(
    path: &Path,
    cap: u32,
    values: GroupValues,
    uses: &[TextureUse],
    (width, height): (u32, u32),
) -> Option<u64> {
    pulsar_scenedb::derived_cache_dir()?;
    uses.iter().try_fold(0u64, |total, &usage| {
        let format = preferred_cook_format().for_use(usage, values.normal_format);
        let format = format.for_size((width, height));
        let settings = crate::texture_groups::cook_settings(cap, format, usage);
        let request = pulsar_scenedb::DerivedRequest {
            kind: TEXTURE_ASSET_KIND,
            source: path,
            settings: &settings,
            version: cook_version(path, cap, usage),
        };
        // No ranges: only the entry's header is read.
        pulsar_scenedb::derived_ranges(&request, &[])?;
        let per_texel = if format.is_block_compressed() { 1 } else { 4 };
        Some(total.saturating_add(mipped(texel_bytes(width, height, per_texel))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(dir: &Path, name: &str, side: (u32, u32), colour: image::ColorType) -> String {
        let path = dir.join(name);
        let bytes = u32::from(colour.bytes_per_pixel()) * side.0 * side.1;
        image::save_buffer(&path, &vec![0; bytes as usize], side.0, side.1, colour).unwrap();
        texture_source_for_file(&path)
    }

    fn size_of(source: &str) -> u64 {
        std::fs::metadata(source).unwrap().len()
    }

    #[test]
    fn a_load_costs_what_its_header_says() {
        let dir = tempfile::tempdir().unwrap();
        let result = mipped(64 * 32 * 4);
        let rgb = png(dir.path(), "rgb.png", (64, 32), image::ColorType::Rgb8);
        assert_eq!(load_cost(&rgb, 0), size_of(&rgb) + 64 * 32 * 3 + result);
        let deep = png(dir.path(), "deep.png", (64, 32), image::ColorType::Rgb16);
        assert_eq!(load_cost(&deep, 0), size_of(&deep) + 64 * 32 * 6 + result);
    }

    #[test]
    fn the_first_tier_costs_less_than_the_full_one() {
        let dir = tempfile::tempdir().unwrap();
        let large = png(dir.path(), "large.png", (512, 512), image::ColorType::Rgb8);
        assert!(load_cost(&large, 0) < load_cost(&large, 1));
    }

    /// The cache folder is the process's: the other tests here miss in it, as their
    /// files are new.
    #[test]
    fn a_cached_texture_costs_what_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let image = png(dir.path(), "kept.png", (64, 32), image::ColorType::Rgb8);
        pulsar_scenedb::set_derived_cache_dir(Some(dir.path().join("cache")));
        let cold = load_cost(&image, 0);
        decode_image_file(Path::new(&image)).unwrap();
        let warm = load_cost(&image, 0);
        pulsar_scenedb::set_derived_cache_dir(None);
        let format = preferred_cook_format().for_size((64, 32));
        let per_texel = if format.is_block_compressed() { 1 } else { 4 };
        assert_eq!(warm, mipped(64 * 32 * per_texel));
        assert!(warm < cold);
    }

    #[test]
    fn a_broken_or_absurd_file_still_has_a_cost() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, b"not an image").unwrap();
        assert_eq!(load_cost(broken.to_str().unwrap(), 0), UNREADABLE);
        let missing = dir.path().join("missing.png");
        assert_eq!(load_cost(missing.to_str().unwrap(), 0), UNREADABLE);

        // A DDS header that claims the largest size there is.
        let absurd = dir.path().join("absurd.dds");
        let mut bytes = b"DDS ".to_vec();
        bytes.extend_from_slice(&124u32.to_le_bytes());
        bytes.extend_from_slice(&0x1007u32.to_le_bytes());
        bytes.extend_from_slice(&[0xFF; 8]);
        std::fs::write(&absurd, bytes).unwrap();
        assert_eq!(load_cost(absurd.to_str().unwrap(), 1), u64::MAX);
    }
}
