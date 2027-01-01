//! Textures a packaged game brings ready for the GPU.
//!
//! Decoding an image and compressing it ([`crate::cooked_texture`]) is the
//! slowest part of a game's first start. Packaging does it instead: it asks
//! [`plan`] what the game will want of each image it ships, and puts the
//! results in [`SHIPPED_TEXTURES_DIR`]. The game's loader looks there first
//! ([`find`], [`opacity`]) and cooks from the image only what it does not find,
//! so a missing or damaged file costs time and never a texture.
//!
//! A file is named by everything its content depends on: the image's path in
//! the package and its length, the size, the format, the use and
//! [`COOK_VERSION`]. There is no index to read or to keep in step.
//!
//! One file serves every smaller size that is one of its own mips, so the small
//! version a texture streams in as, and the lower quality presets, need a file
//! of their own only for images whose sides do not halve evenly.

use std::path::{Path, PathBuf};

use pulsar_scenedb::{AssetId, MappedFile, SharedSlice};

use crate::cooked_texture::{
    COOK_VERSION, CookFormat, CookedTexture, TextureUse, cook_as, levels_dropped_for,
};
use crate::texture_assets::{
    capped_dimensions, cook_from_source, decode_rgba, image_dimensions, opacity_of,
};
use crate::texture_groups::Overrides;

/// Where a package holds them, content-relative. Under `assets/`, which is what
/// a game unpacks for loaders that open files.
pub const SHIPPED_TEXTURES_DIR: &str = "assets/.textures";

/// The largest side a texture can have on any device.
const LARGEST_SIDE: u32 = 16_384;

/// What the files of one kind of asset sample their textures as, for packaging:
/// a normal map is cooked otherwise than a colour, and only the asset that
/// samples it says which it is.
pub struct TextureUseReader {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Stable within the plugin.
    pub id: &'static str,
    /// The images the asset at `asset` samples, as it names them (a path or an
    /// asset id), each with its use. Asked about every asset a package ships:
    /// nothing for a file this reader does not know.
    pub uses: fn(asset: &Path) -> Vec<(String, TextureUse)>,
}

impl pulsar_plugins::Contribution for TextureUseReader {
    const CATEGORY: &'static str = "asset.texture_use_reader";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }
}

pulsar_plugins::registration!(TextureUseReader);

/// An image as a package ships it.
#[derive(Clone, Debug)]
pub struct ShippedImage {
    /// Its path in the package (`assets/...`).
    pub id: String,
    /// Its length there, in bytes.
    pub len: u64,
}

impl ShippedImage {
    /// The image at `path` of the running game; `None` for one outside its
    /// content.
    fn of_game(path: &Path) -> Option<Self> {
        let root = engine_state::get_project_path()?;
        let relative = path.strip_prefix(&root).ok()?;
        Some(Self {
            id: relative.to_string_lossy().replace('\\', "/"),
            len: engine_fs::virtual_fs::metadata(path).ok()?.size,
        })
    }

    fn file(&self, what: &str) -> String {
        let key = format!("{}|{}|{what}", self.id, self.len);
        format!("{:032x}.ptx", AssetId::of("shipped_texture", &key).0)
    }

    fn cooked_file(&self, size: (u32, u32), format: CookFormat, usage: TextureUse) -> String {
        self.file(&format!(
            "{}x{}|{}|{}|{COOK_VERSION}",
            size.0,
            size.1,
            format.label(),
            usage.label()
        ))
    }

    fn opacity_file(&self) -> String {
        self.file("opacity|1")
    }
}

/// One file for [`SHIPPED_TEXTURES_DIR`], and how it is made.
#[derive(Clone, Debug)]
pub struct Prepared {
    /// Its name in the folder.
    pub name: String,
    source: PathBuf,
    what: Recipe,
}

/// What is made of an image, apart from which file it is: what a machine that
/// has only the image's bytes needs to make the same file ([`Recipe::make`]).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub enum Recipe {
    Cooked {
        cap: u32,
        format: CookFormat,
        usage: TextureUse,
    },
    Opacity,
}

impl Recipe {
    /// Make the file from the image at `image`, reading no cache: the same
    /// bytes as [`Prepared::bytes`] for the same image.
    pub fn make(&self, image: &Path) -> Result<Vec<u8>, String> {
        match *self {
            Recipe::Cooked { cap, format, usage } => {
                let (width, height, rgba) = decode_rgba(image, cap, usage)?;
                cook_as(&rgba, width, height, format, usage).map(|cooked| cooked.to_bytes())
            }
            Recipe::Opacity => {
                crate::image_files::is_opaque(image).map(|opaque| vec![u8::from(opaque)])
            }
        }
    }
}

impl Prepared {
    /// The image it is made from.
    pub fn source(&self) -> &Path {
        &self.source
    }

    pub fn recipe(&self) -> Recipe {
        self.what
    }

    /// The file's content: the same bytes every time. Read from the project's
    /// derived-data cache when the editor or an earlier package made it.
    /// Decodes and compresses the image otherwise, so it is for a worker.
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        match self.what {
            Recipe::Cooked { cap, format, usage } => {
                cook_from_source(&self.source, cap, format, usage).map(|cooked| cooked.to_bytes())
            }
            Recipe::Opacity => opacity_of(&self.source).map(|opaque| vec![u8::from(opaque)]),
        }
    }
}

/// The files a game on a computer wants of the image at `source`, which ships
/// as `image` and is sampled as each of `uses`: at every size the project's
/// texture quality, or the game's `overrides` for it, can ask for,
/// block-compressed where its sides allow.
pub fn plan(
    source: &Path,
    image: &ShippedImage,
    uses: &[TextureUse],
    overrides: &Overrides,
) -> Result<Vec<Prepared>, String> {
    let (width, height) = image_dimensions(source)?;
    let prepared = |name, what| Prepared {
        name,
        source: source.to_path_buf(),
        what,
    };
    let mut files = Vec::new();
    for &usage in uses {
        let mut wanted: Vec<_> = crate::texture_groups::sizes_in_games(usage, overrides, &image.id)
            .into_iter()
            .map(|(cap, normal)| {
                let size = capped_dimensions(width, height, cap);
                let format = CookFormat::Bc7.for_use(usage, normal).for_size(size);
                (size, format, cap)
            })
            .collect();
        wanted.sort_by_key(|&((w, h), ..)| std::cmp::Reverse(u64::from(w) * u64::from(h)));
        let mut made: Vec<((u32, u32), CookFormat)> = Vec::new();
        for (size, format, cap) in wanted {
            if made
                .iter()
                .any(|&(larger, f)| f == format && level_of(larger, size, format).is_some())
            {
                continue;
            }
            made.push((size, format));
            let name = image.cooked_file(size, format, usage);
            files.push(prepared(name, Recipe::Cooked { cap, format, usage }));
        }
        // A material cut out by its colour's alpha asks whether it cuts anything.
        if usage == TextureUse::Color {
            files.push(prepared(image.opacity_file(), Recipe::Opacity));
        }
    }
    Ok(files)
}

/// Which level of a cooked texture of size `larger` is `size`, if one is and a
/// texture can start at it.
fn level_of(larger: (u32, u32), size: (u32, u32), format: CookFormat) -> Option<u32> {
    (0..=LARGEST_SIDE.ilog2()).find(|&level| {
        doubled(size, level) == Some(larger)
            && levels_dropped_for(format, larger.0, larger.1, level) == level
    })
}

/// `size` doubled `times` times, while a texture can be that large.
fn doubled(size: (u32, u32), times: u32) -> Option<(u32, u32)> {
    let side = |side: u32| {
        side.checked_mul(1 << times)
            .filter(|&side| side <= LARGEST_SIDE)
    };
    Some((side(size.0)?, side(size.1)?))
}

/// The folder in the running game's content, when it has one.
fn folder() -> Option<PathBuf> {
    let folder = Path::new(&engine_state::get_project_path()?).join(SHIPPED_TEXTURES_DIR);
    engine_fs::virtual_fs::is_dir(&folder).then_some(folder)
}

/// The image at `path` as the package brought it, `size` texels large (its size
/// after the cap), in `format` for `usage`; `None` when it did not. Reads
/// files: for a loader thread.
pub(crate) fn find(
    path: &Path,
    size: (u32, u32),
    format: CookFormat,
    usage: TextureUse,
) -> Option<CookedTexture> {
    let folder = folder()?;
    let image = ShippedImage::of_game(path)?;
    (0..=LARGEST_SIDE.ilog2())
        .map_while(|level| Some((level, doubled(size, level)?)))
        .find_map(|(level, larger)| {
            let file = folder.join(image.cooked_file(larger, format, usage));
            let cooked = match read(&file)? {
                Ok(cooked) if (cooked.width, cooked.height) == larger => cooked,
                Ok(_) => return None,
                Err(error) => {
                    tracing::warn!(
                        "the prepared texture of '{}' is unusable ({error}); it is made again",
                        path.display()
                    );
                    return None;
                }
            };
            let cooked = cooked.without_top_mips(level);
            ((cooked.width, cooked.height) == size
                && (cooked.format, cooked.usage) == (format, usage))
                .then_some(cooked)
        })
}

/// The container at `file`, mapped where files are; `None` when there is none.
fn read(file: &Path) -> Option<Result<CookedTexture, String>> {
    let disk = engine_fs::virtual_fs::open_disk_file(file)?;
    let bytes = MappedFile::map(&disk)
        .and_then(|map| map.bytes(0..map.len()))
        .or_else(|| {
            let read = engine_fs::virtual_fs::read_file(file).ok()?;
            Some(SharedSlice::from(read))
        })?;
    Some(CookedTexture::from_bytes(bytes))
}

/// Whether the image at `path` is opaque everywhere, as the package says;
/// `None` when it says nothing.
pub(crate) fn opacity(path: &Path) -> Option<bool> {
    let file = folder()?.join(ShippedImage::of_game(path)?.opacity_file());
    match engine_fs::virtual_fs::read_file(&file).ok()?.as_slice() {
        [answer] => Some(*answer == 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_a_level_only_when_the_larger_one_halves_down_to_it_evenly() {
        let bc7 = CookFormat::Bc7;
        assert_eq!(level_of((2048, 1024), (2048, 1024), bc7), Some(0));
        assert_eq!(level_of((2048, 1024), (128, 64), bc7), Some(4));
        // 1000 x 600 capped at 128 is 128 x 77: no level of it.
        assert_eq!(level_of((1000, 600), (128, 77), bc7), None);
        // A block-compressed texture cannot start at 2 x 2.
        assert_eq!(level_of((256, 256), (2, 2), bc7), None);
        assert_eq!(level_of((256, 256), (2, 2), CookFormat::Rgba8), Some(7));
    }
}
