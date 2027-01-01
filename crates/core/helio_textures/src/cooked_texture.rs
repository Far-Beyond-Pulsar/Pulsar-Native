//! Cooked textures: the form an image takes before it reaches the GPU.
//!
//! A source image is decoded, capped in size, given a full mip chain and, where
//! the device can sample it, block-compressed to BC7. All of that is expensive
//! and depends only on the source and a few settings, so the result is one
//! byte blob that SceneDB's derived-data cache stores on disk
//! ([`pulsar_scenedb::derive_cached`]) and its residency cache keeps in memory
//! ([`pulsar_scenedb::Residency`]).
//!
//! The sizes that follow for a 2048 x 2048 image:
//!
//! | form | bytes |
//! |---|---|
//! | RGBA8, one level (what we uploaded before) | 16.0 MiB |
//! | RGBA8 with mips | 21.3 MiB |
//! | BC7 with mips | 5.3 MiB |
//! | BC5 with mips (normal maps only) | 5.3 MiB |
//!
//! BC5 is the same size as BC7 (16 bytes per 4 x 4 block): it buys two
//! independent channels, not memory, and it loses alpha. A group opts in to it
//! with `normal_format` ([`NormalFormat`]); BC7 stays the default.
//!
//! # What a texture is for
//!
//! The same image can be sampled as a colour or as data, and the two are not
//! the same thing to the GPU. Colour is stored gamma-encoded (sRGB), so the
//! sampler decodes it to linear light on read, and its mips are averaged in
//! linear light. A roughness, occlusion or normal map holds numbers, not light:
//! decoding it as sRGB bends every value, and averaging it as light darkens it.
//! [`TextureUse`] names which one a texture is, and it picks the GPU format's
//! colour space and the mip filter ([`helio_core::texture_mips`]). A normal
//! map's mips keep the length of their mean normal in alpha, which shaders
//! turn into roughness (specular anti-aliasing).
//!
//! # Container
//!
//! `"PTX2"`, format code, use code, width, height, level count and each level's
//! byte length (all little-endian `u32`), then the levels, largest first. The
//! format code is 0 RGBA8, 1 BC7, 2 BC5 (a file written before BC5 only ever
//! holds 0 or 1, and a reader that predates BC5 refuses code 2). A level is
//! tightly packed rows of texels (RGBA8) or of 4 x 4 blocks (BC7, BC5);
//! levels smaller than a block round up to one. [`CookedTexture::from_bytes`]
//! checks every length against what the format and dimensions require, so a
//! damaged or outdated file is refused instead of uploaded.

use helio_core::texture_mips::{TexelKind, mip_chain};
#[cfg(not(target_arch = "wasm32"))]
use intel_tex_2::{RgSurface, RgbaSurface, bc5, bc7};
use pulsar_scenedb::SharedSlice;

const MAGIC: [u8; 4] = *b"PTX2";
const HEADER_LEN: usize = 24;

/// The version of what [`cook`] produces. Part of the derived-data key: bump
/// it when a change here alters the bytes for the same input.
pub const COOK_VERSION: u32 = 3;

/// How a cooked texture's texels are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CookFormat {
    /// Uncompressed RGBA8: works on every device.
    Rgba8,
    /// Block-compressed BC7: a quarter of the size, needs the
    /// `TEXTURE_COMPRESSION_BC` feature and a width and height divisible by 4.
    Bc7,
    /// Block-compressed BC5: two channels (red and green), 16 bytes per 4 x 4
    /// block like BC7. Only for [`TextureUse::Normal`]: a normal map's x and y,
    /// the shader rebuilds z. It has no alpha, so the mean-normal length a
    /// normal map's mips carry in alpha is not stored. Same device feature and
    /// size rule as BC7.
    Bc5,
}

impl CookFormat {
    pub const ALL: [CookFormat; 3] = [CookFormat::Rgba8, CookFormat::Bc7, CookFormat::Bc5];

    /// The code the container and the format tables store. Stable: it is in
    /// files on disk.
    pub fn code(self) -> u32 {
        match self {
            CookFormat::Rgba8 => 0,
            CookFormat::Bc7 => 1,
            CookFormat::Bc5 => 2,
        }
    }

    fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(CookFormat::Rgba8),
            1 => Some(CookFormat::Bc7),
            2 => Some(CookFormat::Bc5),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CookFormat::Rgba8 => "rgba8",
            CookFormat::Bc7 => "bc7",
            CookFormat::Bc5 => "bc5",
        }
    }

    /// Whether texels are stored in 4 x 4 blocks (the base level must be whole
    /// blocks, and the device needs `TEXTURE_COMPRESSION_BC`).
    pub fn is_block_compressed(self) -> bool {
        !matches!(self, CookFormat::Rgba8)
    }

    /// The best format `features` can sample for an image of this size, for a
    /// texture that is not a normal map (see [`Self::best_for_use`]).
    pub fn best_for(features: wgpu::Features, width: u32, height: u32) -> Self {
        // A web build has no block encoder: it cooks RGBA8.
        if cfg!(not(target_arch = "wasm32"))
            && features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
            && width.is_multiple_of(4)
            && height.is_multiple_of(4)
        {
            CookFormat::Bc7
        } else {
            CookFormat::Rgba8
        }
    }

    /// This format for a texture of `size`: a block-compressed one needs a
    /// width and height divisible by 4, so other sizes are uncompressed.
    pub fn for_size(self, (width, height): (u32, u32)) -> Self {
        if self.is_block_compressed() && !(width.is_multiple_of(4) && height.is_multiple_of(4)) {
            CookFormat::Rgba8
        } else {
            self
        }
    }

    /// The best format `features` can sample for an image of this size sampled
    /// as `usage`, where a normal map takes `normal` (its group's choice). A
    /// device or size that cannot hold BC5 falls back as [`Self::best_for`]
    /// does: BC7, else RGBA8 with the alpha a normal map's mips use.
    pub fn best_for_use(
        features: wgpu::Features,
        width: u32,
        height: u32,
        usage: TextureUse,
        normal: NormalFormat,
    ) -> Self {
        Self::best_for(features, width, height).for_use(usage, normal)
    }

    /// This format (a device's general choice, [`Self::best_for`] or the
    /// engine's preferred one) as a texture sampled as `usage` is cooked in it:
    /// BC7 becomes BC5 for a normal map whose group asked for it; everything
    /// else (RGBA8, which has no BC5 form, and every other use) is unchanged.
    pub fn for_use(self, usage: TextureUse, normal: NormalFormat) -> Self {
        match (usage, self) {
            (TextureUse::Normal, CookFormat::Bc7) if normal == NormalFormat::Bc5 => CookFormat::Bc5,
            (_, format) => format,
        }
    }
}

/// The compressed format a group's normal maps are cooked in when the device
/// can sample it: the group's `normal_format` setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NormalFormat {
    /// BC7 with the mean-normal length in alpha. Every project's choice until
    /// it opts in.
    #[default]
    Bc7,
    /// BC5: two channels, z rebuilt in the shader, no alpha.
    Bc5,
}

impl NormalFormat {
    pub const ALL: [NormalFormat; 2] = [NormalFormat::Bc7, NormalFormat::Bc5];

    /// The setting's value text.
    pub fn label(self) -> &'static str {
        match self {
            NormalFormat::Bc7 => "bc7",
            NormalFormat::Bc5 => "bc5",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.label() == text)
    }
}

/// What a texture is sampled as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TextureUse {
    /// A colour: base colour, emissive, a sprite. Stored as sRGB.
    Color,
    /// Numbers in the channels: roughness, metallic, occlusion, opacity.
    /// Stored linear, mips averaged as plain numbers.
    Data,
    /// A tangent-space normal map. Stored linear; each mip level's
    /// direction is made unit again, and its alpha holds the mean normal's
    /// length.
    Normal,
}

impl TextureUse {
    pub const ALL: [TextureUse; 3] = [TextureUse::Color, TextureUse::Data, TextureUse::Normal];

    fn code(self) -> u32 {
        match self {
            TextureUse::Color => 0,
            TextureUse::Data => 1,
            TextureUse::Normal => 2,
        }
    }

    fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(TextureUse::Color),
            1 => Some(TextureUse::Data),
            2 => Some(TextureUse::Normal),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextureUse::Color => "color",
            TextureUse::Data => "data",
            TextureUse::Normal => "normal",
        }
    }

    /// Whether the GPU should decode the texels as sRGB on read.
    pub fn is_srgb(self) -> bool {
        self.texels().is_srgb()
    }

    /// How this use's mips are filtered.
    pub fn texels(self) -> TexelKind {
        match self {
            TextureUse::Color => TexelKind::Colour,
            TextureUse::Data => TexelKind::Data,
            TextureUse::Normal => TexelKind::Normal,
        }
    }

    /// The use that wins when one texture feeds several: colour keeps the
    /// behaviour every texture had before uses existed.
    pub fn strongest(self, other: TextureUse) -> TextureUse {
        let rank = |u: TextureUse| match u {
            TextureUse::Color => 2,
            TextureUse::Normal => 1,
            TextureUse::Data => 0,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// The GPU format for a cooked texture of `format` used as `usage`.
pub fn wgpu_format(format: CookFormat, usage: TextureUse) -> wgpu::TextureFormat {
    match (format, usage.is_srgb()) {
        (CookFormat::Rgba8, true) => wgpu::TextureFormat::Rgba8UnormSrgb,
        (CookFormat::Rgba8, false) => wgpu::TextureFormat::Rgba8Unorm,
        (CookFormat::Bc7, true) => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
        (CookFormat::Bc7, false) => wgpu::TextureFormat::Bc7RgbaUnorm,
        // BC5 holds a normal map: linear, two channels, whatever the caller asked.
        (CookFormat::Bc5, _) => wgpu::TextureFormat::Bc5RgUnorm,
    }
}

pub use helio_core::texture_mips::mip_level_count;

/// Level `level`'s extent in texels.
fn level_extent(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

fn round_up_4(value: u32) -> u32 {
    value.div_ceil(4) * 4
}

/// Bytes of one level of `format` at `(width, height)` texels.
fn level_bytes(format: CookFormat, width: u32, height: u32) -> usize {
    match format {
        // A header can claim any size: what does not fit never matches a level's length.
        CookFormat::Rgba8 => (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4),
        CookFormat::Bc7 | CookFormat::Bc5 => (width.div_ceil(4) as usize)
            .saturating_mul(height.div_ceil(4) as usize)
            .saturating_mul(16),
    }
}

/// How many of the largest levels a texture of `format` and `width` by
/// `height` (whole chain) can leave off when asked for `drop`: at most all but
/// one, and for block-compressed ones only as many as keep the base level
/// whole blocks. Known before the texture is made, so a request can name the
/// level the texture will really start at.
pub fn levels_dropped_for(format: CookFormat, width: u32, height: u32, drop: u32) -> u32 {
    let mut drop = drop.min(mip_level_count(width, height).saturating_sub(1));
    if format.is_block_compressed() {
        // The largest level left must still be whole blocks.
        while drop > 0 && {
            let (width, height) = (width >> drop, height >> drop);
            width < 4 || height < 4 || width % 4 != 0 || height % 4 != 0
        } {
            drop -= 1;
        }
    }
    drop
}

/// A texture ready to upload: its format, use, size and every mip level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedTexture {
    pub format: CookFormat,
    pub usage: TextureUse,
    pub width: u32,
    pub height: u32,
    levels: Vec<std::ops::Range<usize>>,
    /// The derived-data file mapped, or a copy in memory where there is none.
    bytes: SharedSlice<u8>,
}

impl CookedTexture {
    pub fn mip_count(&self) -> u32 {
        self.levels.len() as u32
    }

    /// The GPU format to create this texture with.
    pub fn wgpu_format(&self) -> wgpu::TextureFormat {
        wgpu_format(self.format, self.usage)
    }

    /// Level `level`'s bytes, in the layout `TextureStore::register_mips`
    /// takes.
    pub fn mip(&self, level: u32) -> &[u8] {
        &self.bytes[self.levels[level as usize].clone()]
    }

    pub fn mips(&self) -> Vec<&[u8]> {
        (0..self.mip_count()).map(|level| self.mip(level)).collect()
    }

    /// Bytes of all levels: what the texture takes on the GPU.
    pub fn byte_size(&self) -> usize {
        self.bytes.len()
    }

    /// Bytes this holds in memory (what the residency budget counts): none
    /// when the levels are a mapped file.
    pub fn heap_bytes(&self) -> usize {
        self.bytes.heap_bytes()
    }

    /// Whether the levels are a mapped file, which another load maps again.
    pub fn is_mapped(&self) -> bool {
        self.bytes.is_mapped()
    }

    /// Reads the levels in, so that whoever uploads them does not wait for the
    /// disk. For a loader thread.
    pub fn touch(&self) {
        self.bytes.touch();
    }

    /// How many of the largest levels [`Self::without_top_mips`] leaves off
    /// when asked for `drop`: at most all but one, and for a block-compressed
    /// texture only as many as keep the base level whole blocks. A caller can
    /// tell that two requests give the same texture without making either.
    pub fn levels_dropped(&self, drop: u32) -> u32 {
        levels_dropped_for(self.format, self.width, self.height, drop)
    }

    /// This texture without its `drop` largest levels: the same image at a
    /// smaller size, the way a streaming system holds a texture it cannot
    /// afford in full. Dropping is limited so a texture always keeps at least
    /// one level, and a block-compressed one keeps a base level whose sides are
    /// whole blocks (4 texels), which the GPU requires.
    pub fn without_top_mips(&self, drop: u32) -> CookedTexture {
        let drop = self.levels_dropped(drop);
        if drop == 0 {
            return self.clone();
        }
        let (width, height) = level_extent(self.width, self.height, drop);
        // The levels lie one after another, the largest first.
        let start = self.levels[drop as usize].start;
        let levels = self.levels[drop as usize..]
            .iter()
            .map(|level| level.start - start..level.end - start)
            .collect();
        Self {
            format: self.format,
            usage: self.usage,
            width,
            height,
            levels,
            bytes: self
                .bytes
                .part(start..self.bytes.len())
                .expect("a level lies in the bytes"),
        }
    }

    /// Bytes this texture would take on the GPU after dropping `drop` levels.
    pub fn byte_size_without_top_mips(&self, drop: u32) -> usize {
        self.without_top_mips(drop).byte_size()
    }

    fn from_levels(
        format: CookFormat,
        usage: TextureUse,
        width: u32,
        height: u32,
        levels: Vec<Vec<u8>>,
    ) -> Self {
        let mut ranges = Vec::with_capacity(levels.len());
        let mut bytes = Vec::with_capacity(levels.iter().map(Vec::len).sum());
        for level in &levels {
            ranges.push(bytes.len()..bytes.len() + level.len());
            bytes.extend_from_slice(level);
        }
        Self {
            format,
            usage,
            width,
            height,
            levels: ranges,
            bytes: bytes.into(),
        }
    }

    /// The container (see the module docs).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + 4 * self.levels.len() + self.bytes.len());
        out.extend_from_slice(&MAGIC);
        for value in [
            self.format.code(),
            self.usage.code(),
            self.width,
            self.height,
            self.mip_count(),
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for level in &self.levels {
            out.extend_from_slice(&((level.end - level.start) as u32).to_le_bytes());
        }
        out.extend_from_slice(&self.bytes);
        out
    }

    /// [`Self::from_bytes`], and refuse a texture that is not the `format` and
    /// `usage` asked for: a cache entry holding another cook of the same source
    /// is a miss, not an upload (BC5 and BC7 blocks are the same size, so the
    /// lengths alone cannot tell them apart).
    pub fn from_bytes_expecting(
        bytes: impl Into<SharedSlice<u8>>,
        format: CookFormat,
        usage: TextureUse,
    ) -> Result<Self, String> {
        let cooked = Self::from_bytes(bytes)?;
        if (cooked.format, cooked.usage) != (format, usage) {
            return Err(format!(
                "cooked texture is {}/{}, not the {}/{} asked for",
                cooked.format.label(),
                cooked.usage.label(),
                format.label(),
                usage.label()
            ));
        }
        Ok(cooked)
    }

    /// Parse the container, refusing anything whose lengths do not match what
    /// its format and size require. A mapped container is shared, not copied.
    pub fn from_bytes(bytes: impl Into<SharedSlice<u8>>) -> Result<Self, String> {
        let bytes = bytes.into();
        let word = |at: usize| -> Result<u32, String> {
            bytes
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("four bytes")))
                .ok_or_else(|| "cooked texture is truncated".to_string())
        };
        if bytes.get(..4) != Some(&MAGIC) {
            return Err("not a cooked texture".into());
        }
        let format = CookFormat::from_code(word(4)?)
            .ok_or_else(|| "cooked texture has an unknown format".to_string())?;
        let usage = TextureUse::from_code(word(8)?)
            .ok_or_else(|| "cooked texture has an unknown use".to_string())?;
        if format == CookFormat::Bc5 && usage != TextureUse::Normal {
            // BC5 keeps two channels: only a normal map can be rebuilt from them.
            return Err("cooked texture is BC5 but not a normal map".into());
        }
        let (width, height, count) = (word(12)?, word(16)?, word(20)?);
        if width == 0 || height == 0 || count != mip_level_count(width, height) {
            return Err("cooked texture has an impossible size".into());
        }
        let data_start = HEADER_LEN + 4 * count as usize;
        let mut offset = data_start;
        let mut levels = Vec::with_capacity(count as usize);
        for level in 0..count {
            let length = word(HEADER_LEN + 4 * level as usize)? as usize;
            let (lw, lh) = level_extent(width, height, level);
            if length != level_bytes(format, lw, lh) {
                return Err(format!("cooked texture level {level} has the wrong length"));
            }
            levels.push(offset - data_start..offset - data_start + length);
            offset += length;
        }
        if bytes.len() != offset {
            return Err("cooked texture has the wrong total length".into());
        }
        Ok(Self {
            format,
            usage,
            width,
            height,
            levels,
            bytes: bytes
                .part(data_start..offset)
                .ok_or("cooked texture is truncated")?,
        })
    }
}

/// What a cooked container's header says, read without its texels: where each level's bytes are.
/// How a part of a large texture (a tile) is read from the derived-data cache without reading,
/// let alone decoding, the rest ([`pulsar_scenedb::derived_ranges`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedLayout {
    pub format: CookFormat,
    pub usage: TextureUse,
    pub width: u32,
    pub height: u32,
    /// Each level's byte range in the container (the header included in the offsets).
    pub levels: Vec<std::ops::Range<u64>>,
}

impl CookedLayout {
    /// Bytes of the container's fixed header (the magic, the format, the use, the size and the
    /// level count).
    pub const FIXED_LEN: usize = HEADER_LEN;

    /// The size a container's first [`Self::FIXED_LEN`] bytes name, to learn how long the whole
    /// header is ([`Self::header_len`]).
    pub fn parse_size(fixed: &[u8]) -> Result<(u32, u32), String> {
        let word = |at: usize| -> Result<u32, String> {
            fixed
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("four bytes")))
                .ok_or_else(|| "cooked texture header is truncated".to_string())
        };
        if fixed.get(..4) != Some(&MAGIC) {
            return Err("not a cooked texture".into());
        }
        let (width, height) = (word(12)?, word(16)?);
        if width == 0 || height == 0 {
            return Err("cooked texture has an impossible size".into());
        }
        Ok((width, height))
    }

    /// Bytes of the whole header, the per-level lengths included, of a texture of `width` by
    /// `height`: what [`Self::parse`] needs.
    pub fn header_len(width: u32, height: u32) -> usize {
        HEADER_LEN + 4 * mip_level_count(width, height) as usize
    }

    /// Reads the header: the first [`Self::FIXED_LEN`] bytes for the size, then up to
    /// [`Self::header_len`] for the levels. Refuses what [`CookedTexture::from_bytes`] refuses of a
    /// header, but cannot check the file's total length (the caller does, against the size on disk).
    pub fn parse(header: &[u8]) -> Result<Self, String> {
        let word = |at: usize| -> Result<u32, String> {
            header
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("four bytes")))
                .ok_or_else(|| "cooked texture header is truncated".to_string())
        };
        if header.get(..4) != Some(&MAGIC) {
            return Err("not a cooked texture".into());
        }
        let format = CookFormat::from_code(word(4)?)
            .ok_or_else(|| "cooked texture has an unknown format".to_string())?;
        let usage = TextureUse::from_code(word(8)?)
            .ok_or_else(|| "cooked texture has an unknown use".to_string())?;
        let (width, height, count) = (word(12)?, word(16)?, word(20)?);
        if width == 0 || height == 0 || count != mip_level_count(width, height) {
            return Err("cooked texture has an impossible size".into());
        }
        let mut offset = (HEADER_LEN + 4 * count as usize) as u64;
        let mut levels = Vec::with_capacity(count as usize);
        for level in 0..count {
            let length = word(HEADER_LEN + 4 * level as usize)? as usize;
            let (lw, lh) = level_extent(width, height, level);
            if length != level_bytes(format, lw, lh) {
                return Err(format!("cooked texture level {level} has the wrong length"));
            }
            levels.push(offset..offset + length as u64);
            offset += length as u64;
        }
        Ok(Self {
            format,
            usage,
            width,
            height,
            levels,
        })
    }

    /// Bytes the whole container takes.
    pub fn total_len(&self) -> u64 {
        self.levels.last().map_or(0, |level| level.end)
    }
}

impl CookedTexture {
    /// This texture's [`CookedLayout`] (what [`CookedLayout::parse`] gives of its container).
    pub fn layout(&self) -> CookedLayout {
        let data_start = (HEADER_LEN + 4 * self.levels.len()) as u64;
        CookedLayout {
            format: self.format,
            usage: self.usage,
            width: self.width,
            height: self.height,
            levels: self
                .levels
                .iter()
                .map(|range| data_start + range.start as u64..data_start + range.end as u64)
                .collect(),
        }
    }
}

/// `rgba` (`width` x `height`) padded to a multiple of 4 in both directions by
/// repeating its last row and column, so a partial block encodes cleanly.
#[cfg(not(target_arch = "wasm32"))]
fn pad_to_blocks(rgba: &[u8], width: u32, height: u32) -> (u32, u32, Vec<u8>) {
    let (padded_width, padded_height) = (round_up_4(width), round_up_4(height));
    if (padded_width, padded_height) == (width, height) {
        return (width, height, rgba.to_vec());
    }
    let mut out = Vec::with_capacity(padded_width as usize * padded_height as usize * 4);
    for y in 0..padded_height {
        let sy = y.min(height - 1) as usize;
        for x in 0..padded_width {
            let sx = x.min(width - 1) as usize;
            let at = (sy * width as usize + sx) * 4;
            out.extend_from_slice(&rgba[at..at + 4]);
        }
    }
    (padded_width, padded_height, out)
}

#[cfg(not(target_arch = "wasm32"))]
fn compress_bc7(rgba: &[u8], width: u32, height: u32, opaque: bool) -> Vec<u8> {
    let (padded_width, padded_height, padded) = pad_to_blocks(rgba, width, height);
    let surface = RgbaSurface {
        data: &padded,
        width: padded_width,
        height: padded_height,
        stride: padded_width * 4,
    };
    let settings = if opaque {
        bc7::opaque_fast_settings()
    } else {
        bc7::alpha_fast_settings()
    };
    bc7::compress_blocks(&settings, &surface)
}

/// BC5 of the red and green channels of `rgba`: a normal map's x and y. The
/// ISPC kernel reads two bytes per texel.
#[cfg(not(target_arch = "wasm32"))]
fn compress_bc5(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (padded_width, padded_height, padded) = pad_to_blocks(rgba, width, height);
    let rg: Vec<u8> = padded
        .chunks_exact(4)
        .flat_map(|texel| [texel[0], texel[1]])
        .collect();
    let surface = RgSurface {
        data: &rg,
        width: padded_width,
        height: padded_height,
        stride: padded_width * 2,
    };
    bc5::compress_blocks(&surface)
}

#[cfg(target_arch = "wasm32")]
fn compress_bc7(_rgba: &[u8], _width: u32, _height: u32, _opaque: bool) -> Vec<u8> {
    unreachable!("a web build cooks RGBA8 only (`CookFormat::best_for`)")
}

#[cfg(target_arch = "wasm32")]
fn compress_bc5(_rgba: &[u8], _width: u32, _height: u32) -> Vec<u8> {
    unreachable!("a web build cooks RGBA8 only (`CookFormat::best_for`)")
}

/// One level of `rgba` (straight-alpha RGBA8, `width` x `height`) in
/// `format`'s blocks, as the container stores a level: for a caller that
/// builds its own mip chain (generated textures whose levels are filtered
/// their own way). RGBA8 is returned as it is; BC5 keeps red and green.
pub fn compress_level(rgba: &[u8], width: u32, height: u32, format: CookFormat) -> Vec<u8> {
    match format {
        CookFormat::Rgba8 => rgba.to_vec(),
        CookFormat::Bc7 => compress_bc7(rgba, width, height, false),
        CookFormat::Bc5 => compress_bc5(rgba, width, height),
    }
}

/// Cook a colour texture: [`cook_as`] with [`TextureUse::Color`].
pub fn cook(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: CookFormat,
) -> Result<CookedTexture, String> {
    cook_as(rgba, width, height, format, TextureUse::Color)
}

/// Cook `rgba` (straight-alpha RGBA8, `width` x `height`) into a full mip chain
/// in `format`, filtered as `usage` says. BC7 needs a width and height
/// divisible by 4; ask [`CookFormat::best_for`] when the caller is not sure.
pub fn cook_as(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: CookFormat,
    usage: TextureUse,
) -> Result<CookedTexture, String> {
    if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
        return Err("cook was given a buffer that does not match its size".into());
    }
    if format.is_block_compressed() && (!width.is_multiple_of(4) || !height.is_multiple_of(4)) {
        return Err(format!(
            "{} needs a width and height divisible by 4",
            format.label()
        ));
    }
    if cfg!(target_arch = "wasm32") && format.is_block_compressed() {
        return Err("a web build cannot encode block-compressed textures".into());
    }
    if format == CookFormat::Bc5 && usage != TextureUse::Normal {
        return Err("BC5 keeps two channels: only a normal map can be cooked as it".into());
    }
    let levels = mip_chain(rgba, width, height, usage.texels())
        .into_iter()
        .map(|level| match format {
            CookFormat::Rgba8 => level.texels,
            CookFormat::Bc5 => compress_bc5(&level.texels, level.width, level.height),
            CookFormat::Bc7 => {
                // A normal map's mips are opaque only where its normals agree.
                let opaque = level.texels.chunks_exact(4).all(|texel| texel[3] == 255);
                compress_bc7(&level.texels, level.width, level.height, opaque)
            }
        })
        .collect();
    Ok(CookedTexture::from_levels(
        format, usage, width, height, levels,
    ))
}

impl pulsar_scenedb::gpu::MipSource for CookedTexture {
    fn level_count(&self) -> u32 {
        self.mip_count()
    }

    fn level(&self, level: u32) -> &[u8] {
        self.mip(level)
    }
}

#[cfg(test)]
// Mip sizes are written width * height * bytes per texel, ones included.
#[expect(clippy::identity_op)]
mod tests {
    use super::*;

    #[test]
    fn damaged_copies_of_a_cooked_texture_are_refused_not_crashed_on() {
        for format in [CookFormat::Rgba8, CookFormat::Bc7, CookFormat::Bc5] {
            let usage = match format {
                CookFormat::Bc5 => TextureUse::Normal,
                _ => TextureUse::Color,
            };
            let valid = cook_as(&solid(16, 8, [9, 8, 7, 255]), 16, 8, format, usage)
                .unwrap()
                .to_bytes();
            assert!(CookedTexture::from_bytes(valid.clone()).is_ok());
            pulsar_fuzz::survives(&pulsar_fuzz::bytes(&valid, 300), |file| {
                let _ = CookedLayout::parse(file);
                if let Ok(texture) = CookedTexture::from_bytes(file.to_vec()) {
                    // What was accepted can be written again.
                    let _ = texture.to_bytes();
                }
            });
        }
    }

    fn solid(width: u32, height: u32, texel: [u8; 4]) -> Vec<u8> {
        (0..width * height).flat_map(|_| texel).collect()
    }

    #[test]
    fn the_largest_claimed_sizes_do_not_overflow() {
        for format in [CookFormat::Rgba8, CookFormat::Bc7, CookFormat::Bc5] {
            assert!(level_bytes(format, u32::MAX, u32::MAX) > u32::MAX as usize);
        }
    }

    #[test]
    fn mip_chains_run_down_to_one_texel() {
        assert_eq!(mip_level_count(1, 1), 1);
        assert_eq!(mip_level_count(8, 4), 4);
        assert_eq!(mip_level_count(2048, 2048), 12);
        assert_eq!(mip_level_count(5, 3), 3);
    }

    #[test]
    fn an_rgba8_chain_has_every_level_at_its_size() {
        let cooked = cook(&solid(8, 4, [10, 20, 30, 255]), 8, 4, CookFormat::Rgba8).unwrap();
        assert_eq!(cooked.mip_count(), 4);
        let sizes: Vec<usize> = (0..4).map(|l| cooked.mip(l).len()).collect();
        assert_eq!(sizes, [8 * 4 * 4, 4 * 2 * 4, 2 * 1 * 4, 1 * 1 * 4]);
        assert_eq!(cooked.mip(3), &[10, 20, 30, 255], "a flat image stays flat");
    }

    #[test]
    fn dropping_top_mips_keeps_the_lower_levels_unchanged() {
        let cooked = cook(&solid(16, 8, [10, 20, 30, 255]), 16, 8, CookFormat::Rgba8).unwrap();
        let smaller = cooked.without_top_mips(2);
        assert_eq!((smaller.width, smaller.height), (4, 2));
        assert_eq!(smaller.mip_count(), cooked.mip_count() - 2);
        for level in 0..smaller.mip_count() {
            assert_eq!(smaller.mip(level), cooked.mip(level + 2), "level {level}");
        }
        assert_eq!(
            cooked.without_top_mips(0),
            cooked,
            "dropping nothing changes nothing"
        );
    }

    #[test]
    fn levels_dropped_is_what_without_top_mips_drops() {
        let rgba = cook(&solid(8, 8, [1, 2, 3, 255]), 8, 8, CookFormat::Rgba8).unwrap();
        assert_eq!(rgba.levels_dropped(0), 0);
        assert_eq!(rgba.levels_dropped(2), 2);
        assert_eq!(rgba.levels_dropped(99), rgba.mip_count() - 1);
        let bc7 = cook(&solid(16, 16, [1, 2, 3, 255]), 16, 16, CookFormat::Bc7).unwrap();
        for drop in 0..8 {
            let dropped = bc7.levels_dropped(drop);
            assert_eq!(
                bc7.without_top_mips(drop).mip_count(),
                bc7.mip_count() - dropped
            );
        }
        assert_eq!(
            bc7.levels_dropped(99),
            2,
            "a 4x4 whole-block base is the smallest"
        );
    }

    #[test]
    fn dropping_never_removes_the_last_level_or_breaks_block_alignment() {
        let rgba = cook(&solid(8, 8, [1, 2, 3, 255]), 8, 8, CookFormat::Rgba8).unwrap();
        let one = rgba.without_top_mips(99);
        assert_eq!((one.width, one.height, one.mip_count()), (1, 1, 1));

        let bc7 = cook(&solid(16, 16, [1, 2, 3, 255]), 16, 16, CookFormat::Bc7).unwrap();
        let smallest = bc7.without_top_mips(99);
        assert_eq!(
            (smallest.width, smallest.height),
            (4, 4),
            "BC7 keeps a whole-block base"
        );
        assert_eq!(smallest.mip_count(), 3);
        assert!(bc7.byte_size_without_top_mips(1) < bc7.byte_size());
    }

    #[test]
    fn levels_are_the_shared_mip_chain_filtered_as_their_use() {
        // A normal map whose texels lean four ways: its mips carry the
        // spread in alpha, and colour, data and normal filter differently.
        let texels: Vec<u8> = (0..64)
            .flat_map(|i| [[230, 128, 230, 255], [25, 128, 230, 255]][i % 2])
            .collect();
        for usage in TextureUse::ALL {
            let cooked = cook_as(&texels, 8, 8, CookFormat::Rgba8, usage).unwrap();
            let chain = mip_chain(&texels, 8, 8, usage.texels());
            for level in 0..cooked.mip_count() {
                assert_eq!(
                    cooked.mip(level),
                    chain[level as usize].texels.as_slice(),
                    "{usage:?} level {level}"
                );
            }
        }
        let normal = cook_as(&texels, 8, 8, CookFormat::Rgba8, TextureUse::Normal).unwrap();
        assert!(
            normal.mip(1)[3] < 200,
            "spread kept in alpha: {}",
            normal.mip(1)[3]
        );
    }

    #[test]
    fn the_use_picks_the_gpu_colour_space() {
        assert_eq!(
            wgpu_format(CookFormat::Rgba8, TextureUse::Color),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            wgpu_format(CookFormat::Rgba8, TextureUse::Data),
            wgpu::TextureFormat::Rgba8Unorm
        );
        assert_eq!(
            wgpu_format(CookFormat::Bc7, TextureUse::Color),
            wgpu::TextureFormat::Bc7RgbaUnormSrgb
        );
        assert_eq!(
            wgpu_format(CookFormat::Bc7, TextureUse::Normal),
            wgpu::TextureFormat::Bc7RgbaUnorm
        );
    }

    #[test]
    fn colour_wins_when_one_texture_feeds_several_uses() {
        assert_eq!(
            TextureUse::Data.strongest(TextureUse::Color),
            TextureUse::Color
        );
        assert_eq!(
            TextureUse::Color.strongest(TextureUse::Data),
            TextureUse::Color
        );
        assert_eq!(
            TextureUse::Data.strongest(TextureUse::Normal),
            TextureUse::Normal
        );
        assert_eq!(
            TextureUse::Data.strongest(TextureUse::Data),
            TextureUse::Data
        );
    }

    #[test]
    fn odd_sizes_reuse_their_last_row_and_column() {
        let cooked = cook(&solid(5, 3, [200, 100, 50, 255]), 5, 3, CookFormat::Rgba8).unwrap();
        assert_eq!(cooked.mip_count(), 3);
        assert_eq!(cooked.mip(1).len(), 2 * 1 * 4);
        assert_eq!(&cooked.mip(2)[..4], &[200, 100, 50, 255]);
    }

    #[test]
    fn bc7_levels_are_whole_blocks_and_small_levels_round_up() {
        let cooked = cook(&solid(16, 16, [80, 160, 240, 255]), 16, 16, CookFormat::Bc7).unwrap();
        let sizes: Vec<usize> = (0..cooked.mip_count())
            .map(|l| cooked.mip(l).len())
            .collect();
        // 16x16 = 4x4 blocks, then 2x2, 1, and the 2x2, 1x1 tail each one padded block.
        assert_eq!(sizes, [16 * 16, 4 * 16, 16, 16, 16]);
        assert!(
            cooked.byte_size() < 16 * 16 * 4 * 2,
            "BC7 is a quarter of RGBA8, with mips"
        );
    }

    #[test]
    fn bc7_refuses_sizes_that_are_not_whole_blocks() {
        assert!(cook(&solid(6, 8, [1, 2, 3, 255]), 6, 8, CookFormat::Bc7).is_err());
        assert_eq!(
            CookFormat::best_for(wgpu::Features::TEXTURE_COMPRESSION_BC, 6, 8),
            CookFormat::Rgba8
        );
        assert_eq!(
            CookFormat::best_for(wgpu::Features::TEXTURE_COMPRESSION_BC, 8, 8),
            CookFormat::Bc7
        );
        assert_eq!(
            CookFormat::best_for(wgpu::Features::empty(), 8, 8),
            CookFormat::Rgba8
        );
    }

    #[test]
    fn the_container_round_trips_with_its_use_and_refuses_damage() {
        for format in CookFormat::ALL {
            for usage in TextureUse::ALL {
                if format == CookFormat::Bc5 && usage != TextureUse::Normal {
                    continue; // BC5 is for normal maps only
                }
                let cooked = cook_as(&solid(8, 8, [9, 8, 7, 255]), 8, 8, format, usage).unwrap();
                let bytes = cooked.to_bytes();
                let read = CookedTexture::from_bytes(&bytes[..]).unwrap();
                assert_eq!(read, cooked);
                assert_eq!(read.usage, usage);

                assert!(
                    CookedTexture::from_bytes(&bytes[..bytes.len() - 1]).is_err(),
                    "truncated"
                );
                let mut extra = bytes.clone();
                extra.push(0);
                assert!(
                    CookedTexture::from_bytes(&extra[..]).is_err(),
                    "trailing bytes"
                );
                let mut wrong_magic = bytes.clone();
                wrong_magic[0] = b'X';
                assert!(CookedTexture::from_bytes(&wrong_magic[..]).is_err());
                let mut wrong_length = bytes.clone();
                wrong_length[HEADER_LEN] ^= 1; // level 0's recorded length
                assert!(CookedTexture::from_bytes(&wrong_length[..]).is_err());
                let mut wrong_use = bytes.clone();
                wrong_use[8] = 9;
                assert!(
                    CookedTexture::from_bytes(&wrong_use[..]).is_err(),
                    "unknown use"
                );
            }
        }
    }

    /// The red and green of every texel of one BC5 level, decoded the way the
    /// GPU does (two BC4 halves per block: 8-bit endpoints, 3-bit indices).
    fn decode_bc5(blocks: &[u8], width: u32, height: u32) -> Vec<[u8; 2]> {
        fn bc4_block(block: &[u8]) -> [u8; 16] {
            let (e0, e1) = (f32::from(block[0]), f32::from(block[1]));
            let palette: [f32; 8] = if block[0] > block[1] {
                std::array::from_fn(|i| match i {
                    0 => e0,
                    1 => e1,
                    _ => ((8 - i) as f32 * e0 + (i - 1) as f32 * e1) / 7.0,
                })
            } else {
                std::array::from_fn(|i| match i {
                    0 => e0,
                    1 => e1,
                    6 => 0.0,
                    7 => 255.0,
                    _ => ((6 - i) as f32 * e0 + (i - 1) as f32 * e1) / 5.0,
                })
            };
            let bits = block[2..8]
                .iter()
                .enumerate()
                .fold(0u64, |acc, (i, b)| acc | (u64::from(*b) << (8 * i)));
            std::array::from_fn(|t| palette[((bits >> (3 * t)) & 7) as usize].round() as u8)
        }
        let blocks_wide = width.div_ceil(4) as usize;
        let mut out = vec![[0u8; 2]; width as usize * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let at = ((y / 4) * blocks_wide + x / 4) * 16;
                let within = (y % 4) * 4 + x % 4;
                out[y * width as usize + x] = [
                    bc4_block(&blocks[at..at + 8])[within],
                    bc4_block(&blocks[at + 8..at + 16])[within],
                ];
            }
        }
        out
    }

    /// A smooth normal map: a dome with a gentle ripple, every texel a unit normal.
    fn dome_normals(size: u32) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..size {
            for x in 0..size {
                let (u, v) = (
                    x as f32 / size as f32 * 2.0 - 1.0,
                    y as f32 / size as f32 * 2.0 - 1.0,
                );
                let n = glam_free_normalize([
                    0.5 * u + 0.1 * (6.0 * v).sin(),
                    0.5 * v + 0.1 * (6.0 * u).cos(),
                    1.0,
                ]);
                out.extend_from_slice(&[
                    ((n[0] * 0.5 + 0.5) * 255.0).round() as u8,
                    ((n[1] * 0.5 + 0.5) * 255.0).round() as u8,
                    ((n[2] * 0.5 + 0.5) * 255.0).round() as u8,
                    255,
                ]);
            }
        }
        out
    }

    fn glam_free_normalize(v: [f32; 3]) -> [f32; 3] {
        let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        [v[0] / length, v[1] / length, v[2] / length]
    }

    #[test]
    fn a_bc5_cook_decodes_to_the_source_normals_within_the_encoder_error() {
        let size = 32;
        let source = dome_normals(size);
        let cooked = cook_as(&source, size, size, CookFormat::Bc5, TextureUse::Normal).unwrap();
        assert_eq!(cooked.format, CookFormat::Bc5);
        assert_eq!(cooked.wgpu_format(), wgpu::TextureFormat::Bc5RgUnorm);
        let decoded = decode_bc5(cooked.mip(0), size, size);
        let mut worst = 0u8;
        let mut worst_z = 0.0f32;
        for (texel, rg) in source.chunks_exact(4).zip(&decoded) {
            worst = worst
                .max(texel[0].abs_diff(rg[0]))
                .max(texel[1].abs_diff(rg[1]));
            // z rebuilt the way the sampler will: from x and y only.
            let (x, y) = (
                f32::from(rg[0]) / 127.5 - 1.0,
                f32::from(rg[1]) / 127.5 - 1.0,
            );
            let z = (1.0 - x * x - y * y).max(0.0).sqrt();
            let expected = f32::from(texel[2]) / 127.5 - 1.0;
            worst_z = worst_z.max((z - expected).abs());
        }
        // Measured on this map: worst RG error 2, worst rebuilt z error 0.0125; the bounds add a margin.
        assert!(worst <= 3, "worst RG error {worst} / 255");
        assert!(worst_z <= 0.02, "worst rebuilt z error {worst_z}");
    }

    #[test]
    fn a_bc5_chain_has_blocks_at_every_level_like_bc7() {
        let source = dome_normals(16);
        let bc5 = cook_as(&source, 16, 16, CookFormat::Bc5, TextureUse::Normal).unwrap();
        let bc7 = cook_as(&source, 16, 16, CookFormat::Bc7, TextureUse::Normal).unwrap();
        assert_eq!(bc5.mip_count(), 5);
        let sizes = |t: &CookedTexture| {
            (0..t.mip_count())
                .map(|l| t.mip(l).len())
                .collect::<Vec<_>>()
        };
        assert_eq!(sizes(&bc5), [16 * 16, 4 * 16, 16, 16, 16]);
        assert_eq!(
            sizes(&bc5),
            sizes(&bc7),
            "BC5 does not save memory over BC7"
        );
        // Block alignment: the same rule as BC7.
        assert_eq!(bc5.levels_dropped(99), 2);
        let smallest = bc5.without_top_mips(99);
        assert_eq!(
            (smallest.width, smallest.height, smallest.mip_count()),
            (4, 4, 3)
        );
        assert_eq!(smallest.format, CookFormat::Bc5);
    }

    #[test]
    fn bc5_is_for_normal_maps_on_whole_blocks_only() {
        let texel = [128, 128, 255, 255];
        for usage in [TextureUse::Color, TextureUse::Data] {
            assert!(cook_as(&solid(8, 8, texel), 8, 8, CookFormat::Bc5, usage).is_err());
        }
        assert!(
            cook_as(
                &solid(6, 8, texel),
                6,
                8,
                CookFormat::Bc5,
                TextureUse::Normal
            )
            .is_err()
        );
        assert!(
            cook_as(
                &solid(8, 8, texel),
                8,
                8,
                CookFormat::Bc5,
                TextureUse::Normal
            )
            .is_ok()
        );
    }

    #[test]
    fn a_normal_map_is_cooked_as_the_groups_format_the_device_and_size_allow() {
        let bc = wgpu::Features::TEXTURE_COMPRESSION_BC;
        let none = wgpu::Features::empty();
        let pick =
            |features, w, h, usage, normal| CookFormat::best_for_use(features, w, h, usage, normal);
        // The default group value is BC7, so nothing changes for a project that does not opt in.
        assert_eq!(NormalFormat::default(), NormalFormat::Bc7);
        assert_eq!(
            pick(bc, 8, 8, TextureUse::Normal, NormalFormat::Bc7),
            CookFormat::Bc7
        );
        assert_eq!(
            pick(bc, 8, 8, TextureUse::Normal, NormalFormat::Bc5),
            CookFormat::Bc5
        );
        // Only a normal map takes it.
        assert_eq!(
            pick(bc, 8, 8, TextureUse::Color, NormalFormat::Bc5),
            CookFormat::Bc7
        );
        assert_eq!(
            pick(bc, 8, 8, TextureUse::Data, NormalFormat::Bc5),
            CookFormat::Bc7
        );
        // No device feature, or a size that is not whole blocks: RGBA8 with alpha, as today.
        assert_eq!(
            pick(none, 8, 8, TextureUse::Normal, NormalFormat::Bc5),
            CookFormat::Rgba8
        );
        assert_eq!(
            pick(bc, 6, 8, TextureUse::Normal, NormalFormat::Bc5),
            CookFormat::Rgba8
        );
        for format in NormalFormat::ALL {
            assert_eq!(NormalFormat::parse(format.label()), Some(format));
        }
        assert_eq!(NormalFormat::parse("bc6"), None);
    }

    #[test]
    fn a_bc5_container_round_trips_and_is_never_read_as_another_format() {
        let cooked = cook_as(&dome_normals(8), 8, 8, CookFormat::Bc5, TextureUse::Normal).unwrap();
        let bytes = cooked.to_bytes();
        assert_eq!(&bytes[..4], b"PTX2");
        assert_eq!(bytes[4], 2, "format code");
        assert_eq!(CookedTexture::from_bytes(&bytes[..]).unwrap(), cooked);
        let (bc5, normal) = (CookFormat::Bc5, TextureUse::Normal);
        assert!(CookedTexture::from_bytes_expecting(&bytes[..], bc5, normal).is_ok());
        // A BC7 or RGBA8 request meeting a BC5 entry (the lengths of BC5 and BC7 agree) is a miss.
        assert!(CookedTexture::from_bytes_expecting(&bytes[..], CookFormat::Bc7, normal).is_err());
        assert!(
            CookedTexture::from_bytes_expecting(&bytes[..], CookFormat::Rgba8, normal).is_err()
        );
        // And the other way round.
        let bc7 = cook_as(&dome_normals(8), 8, 8, CookFormat::Bc7, normal)
            .unwrap()
            .to_bytes();
        assert!(CookedTexture::from_bytes_expecting(&bc7[..], bc5, normal).is_err());
        assert!(
            CookedTexture::from_bytes_expecting(&bc7[..], CookFormat::Bc7, TextureUse::Color)
                .is_err()
        );
        // BC5 claiming to be a colour or data is damage.
        for usage_code in [0u8, 1] {
            let mut damaged = bytes.clone();
            damaged[8] = usage_code;
            assert!(
                CookedTexture::from_bytes(&damaged[..]).is_err(),
                "use {usage_code}"
            );
        }
        // A code from the future is refused, as it always was.
        let mut future = bytes.clone();
        future[4] = 3;
        assert!(CookedTexture::from_bytes(&future[..]).is_err());
    }

    #[test]
    fn a_2048_normal_map_in_each_form() {
        let chain: Vec<(u32, u32)> = (0..mip_level_count(2048, 2048))
            .map(|level| level_extent(2048, 2048, level))
            .collect();
        let mib = |format| {
            chain
                .iter()
                .map(|&(w, h)| level_bytes(format, w, h))
                .sum::<usize>() as f64
                / 1_048_576.0
        };
        assert!((mib(CookFormat::Rgba8) - 21.33).abs() < 0.01);
        assert!((mib(CookFormat::Bc7) - 5.33).abs() < 0.01);
        assert_eq!(mib(CookFormat::Bc5), mib(CookFormat::Bc7));
    }

    #[test]
    fn a_container_from_before_uses_existed_is_refused() {
        // Version 1 had the magic "PTX1" and no use field.
        let mut old = vec![b'P', b'T', b'X', b'1'];
        old.extend_from_slice(&[0; 20]);
        assert!(CookedTexture::from_bytes(&old[..]).is_err());
    }
}
