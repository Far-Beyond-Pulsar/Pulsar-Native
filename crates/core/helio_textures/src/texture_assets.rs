//! Image files as SceneDB assets (SceneDB#84): what a sprite's `texture` and
//! a decal's `albedo_texture` name.
//!
//! A component names its image by path and nothing loads it on the caller's
//! side. Its handle-ledger collector turns the path into an [`AssetId`] of
//! [`TEXTURE_ASSET_KIND`], so the world counts the reference however the
//! value got there (a typed insert, a decoded level, a reflected write, a
//! script), loads the file on a worker thread and binds the decoded image
//! into the component's [`BoundTexture`]. The GPU mirror registers that
//! image in the scene's texture store when it derives the component's row;
//! it never reads the file.
//!
//! Reload is the world's: [`texture_source_for_file`] maps a changed file to
//! the source its asset was declared under, for
//! `World::asset_source_changed`, which rebinds every component showing it.

use pulsar_scenedb::gpu::shared_textures::{
    self, SharedTextureError, TextureImage, TextureRequest, TextureUpload, TrimOutcome,
};
use pulsar_scenedb::{AssetId, AssetView, TierLoad};
use std::sync::Arc;

use crate::cooked_texture::{
    COOK_VERSION, CookFormat, CookedTexture, NormalFormat, TextureUse, cook_as, levels_dropped_for,
    mip_level_count,
};
use crate::texture_demand::{DemandEntry, DemandReport};
use crate::texture_groups::GroupValues;
use crate::texture_options::TextureOptions;
use pulsar_settings::project::StreamingPolicy;
use pulsar_settings::project::streaming::DemandPrediction;

mod arrival;
mod load_cost;

/// The SceneDB asset kind of image files. A texture asset's source is the
/// file's absolute path, normalized lexically ([`texture_source`]).
pub const TEXTURE_ASSET_KIND: &str = "texture";
/// The derived-data kind of [`LoadedTexture::is_opaque`]'s answer (one byte).
const OPACITY_KIND: &str = "texture_opacity";
const OPACITY_VERSION: u32 = 1;
/// The derived-data kind of [`mean_colour`]'s answer (three little-endian `f32`).
const MEAN_COLOUR_KIND: &str = "texture_mean_colour";
const MEAN_COLOUR_VERSION: u32 = 1;

/// The mean colour of the image file at `source` in linear light
/// ([`crate::image_files::mean_colour`]), for what shows an image without
/// sampling it (bounced light, a distant surface). Kept in SceneDB's
/// derived-data cache, so an unchanged file is decoded for it once. Reads
/// files: for a loader thread or a job.
pub fn mean_colour(source: &std::path::Path) -> Result<[f32; 3], String> {
    let request = pulsar_scenedb::DerivedRequest {
        kind: MEAN_COLOUR_KIND,
        source,
        settings: "",
        version: MEAN_COLOUR_VERSION,
    };
    let bytes = pulsar_scenedb::derive_cached(&request, || {
        crate::image_files::mean_colour(source)
            .map(|mean| mean.iter().flat_map(|c| c.to_le_bytes()).collect())
    })?;
    let bytes: [u8; 12] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| "an image's kept mean colour is not three numbers".to_owned())?;
    Ok(std::array::from_fn(|c| {
        f32::from_le_bytes(std::array::from_fn(|b| bytes[c * 4 + b]))
    }))
}

/// A decoded and cooked image: what every component showing the file is bound
/// to.
///
/// What reaches the GPU is the image's *cooked* form (see
/// [`crate::cooked_texture`]): capped in size, with a full mip chain, and
/// block-compressed where the device can sample it. That form is rebuildable
/// data, not owned data. It sits in SceneDB's budgeted residency cache
/// ([`pulsar_scenedb::Residency`]), so what stays in memory is bounded by the
/// cache budget rather than by how many images components reference, and the
/// cooked bytes are also kept on disk by SceneDB's derived-data cache
/// ([`pulsar_scenedb::derive_cached`]), so rebuilding one costs a file read,
/// not a decode and an encode.
///
/// Cloning gives another handle to the same image and the same cooked forms
/// (the registry of bound textures, [`reconcile_detail`], holds one weakly).
#[derive(Clone)]
pub struct LoadedTexture {
    /// Dimensions after the [`max_texture_size`] cap.
    pub width: u32,
    pub height: u32,
    held: Arc<Held>,
}

/// What every handle to one [`LoadedTexture`] shares.
struct Held {
    source: std::path::PathBuf,
    /// The largest side this texture was cooked at: the cook key
    /// ([`crate::texture_groups::cook_settings`]). The coarse first version
    /// has the coarse size here, not the group's `max_size`.
    cap: u32,
    /// The texture's group values when it was loaded
    /// ([`crate::texture_groups`]): the floor and bias its bound entries use.
    values: GroupValues,
    /// One residency per (cook format, use), made the first time that pair is
    /// asked for. A device wants one format; a second device may want the
    /// other; and the same image can be a colour in one material and data in
    /// another, which are different bytes on the GPU.
    cooked: [[std::sync::OnceLock<pulsar_scenedb::Residency<CookedTexture>>; 3]; 3],
    /// The cooked form the loader made, held until the frame thread has
    /// uploaded it ([`Self::unpin`]): the residency cache is a budgeted
    /// LRU and a bind that waits behind many others would find it evicted and
    /// read it back from disk on the frame thread.
    pinned: std::sync::Mutex<Vec<(CookFormat, TextureUse, Arc<CookedTexture>)>>,
}

impl LoadedTexture {
    /// The image file this is loaded from.
    pub fn source(&self) -> &std::path::Path {
        &self.held.source
    }

    /// Load the image file at `path`: read its size, and cook it now in the
    /// engine's preferred format as a colour (see
    /// [`set_preferred_cook_format`]). A file that cannot be decoded is an
    /// error here.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        decode_image_file(path)
    }

    /// Whether every texel of the image is fully opaque, so a material that cuts
    /// out by this texture's alpha cuts nothing
    /// ([`crate::image_files::is_opaque`]). Kept in SceneDB's derived-data cache
    /// beside the cooked forms, so an unchanged file is looked through once. An
    /// image that cannot be read is not known to be opaque. Reads files: for a
    /// loader thread.
    pub fn is_opaque(&self) -> bool {
        crate::shipped_textures::opacity(&self.held.source)
            .unwrap_or_else(|| opacity_of(&self.held.source).unwrap_or(false))
    }

    /// The alpha of the finest level the GPU may hold, before compression: a
    /// byte a texel, [`Self::width`] by [`Self::height`]. For what decides by
    /// a texture's alpha ahead of sampling it. Decodes the file: for a loader
    /// thread.
    pub fn alpha(&self) -> Result<Vec<u8>, String> {
        let (width, height, rgba) =
            decode_rgba(&self.held.source, self.held.cap, TextureUse::Color)?;
        if (width, height) != (self.width, self.height) {
            return Err(format!(
                "'{}' is not the size it was loaded at",
                self.held.source.display()
            ));
        }
        Ok(rgba.chunks_exact(4).map(|texel| texel[3]).collect())
    }

    /// The format to cook for a request of `format`: BC7 needs a width and
    /// height divisible by 4, so other sizes are cooked uncompressed.
    fn effective_format(&self, format: CookFormat) -> CookFormat {
        format.for_size((self.width, self.height))
    }

    fn residency(
        &self,
        format: CookFormat,
        usage: TextureUse,
    ) -> &pulsar_scenedb::Residency<CookedTexture> {
        let format = self.effective_format(format);
        let row = format.code() as usize;
        let column = Self::usage_column(usage);
        self.held.cooked[row][column].get_or_init(|| {
            let (path, cap) = (self.held.source.clone(), self.held.cap);
            let size = (self.width, self.height);
            pulsar_scenedb::Residency::lazy(CookedTexture::heap_bytes, move || {
                if let Some(shipped) = crate::shipped_textures::find(&path, size, format, usage) {
                    // Read in here, on the loader thread, not by the upload.
                    shipped.touch();
                    return Ok(shipped);
                }
                cook_from_source(&path, cap, format, usage)
            })
        })
    }

    /// Hold `cooked` (made on a loader thread) for the upload.
    fn pin(&self, format: CookFormat, usage: TextureUse, cooked: Arc<CookedTexture>) {
        let format = self.effective_format(format);
        if let Ok(mut pinned) = self.held.pinned.lock() {
            pinned.retain(|(f, u, _)| (*f, *u) != (format, usage));
            pinned.push((format, usage, cooked));
        }
    }

    /// Make the form `usage` uploads in the engine's preferred format, and
    /// hold it for the upload: for whoever is on a loader thread and knows the
    /// frame thread will bind it. Nothing is done when it is already held.
    pub fn prepare(&self, usage: TextureUse) -> Result<(), String> {
        let format = self.preferred_format_for(usage);
        if self.pinned_for(format, usage).is_none() {
            let cooked = self.cooked_for(format, usage)?;
            self.pin(format, usage, cooked);
        }
        Ok(())
    }

    /// The pinned cooked form when it is the one asked for (`format` as
    /// [`Self::cooked_for`] takes it), else `None`. Leaves it pinned: see
    /// [`Self::unpin`].
    pub fn pinned_for(&self, format: CookFormat, usage: TextureUse) -> Option<Arc<CookedTexture>> {
        let format = self.effective_format(format);
        let pinned = self.held.pinned.lock().ok()?;
        pinned
            .iter()
            .find(|(f, u, _)| *f == format && *u == usage)
            .map(|(_, _, cooked)| Arc::clone(cooked))
    }

    /// Let go of what is held for `usage` (the GPU holds the texture now); the
    /// residency cache and the derived-data cache still serve a rebuild.
    ///
    /// A mapped form leaves the residency cache too: it counts for nothing
    /// there, and the system may take its pages back at any time. A later need
    /// maps and reads it again on a loader thread instead of waiting for the
    /// disk on the frame's.
    pub fn unpin(&self, usage: TextureUse) {
        if let Ok(mut pinned) = self.held.pinned.lock() {
            pinned.retain(|(_, u, _)| *u != usage);
        }
        let column = Self::usage_column(usage);
        for residency in self.held.cooked.iter().filter_map(|row| row[column].get()) {
            if residency
                .resident_value()
                .is_some_and(|cooked| cooked.is_mapped())
            {
                residency.release();
            }
        }
    }

    /// What the tiles of this image are read from when it is held tiled
    /// ([`crate::texture_tiles`]): its cooked form in `format` (BC7, or RGBA8 where the device has
    /// no BC) as `usage`, read by byte range from the derived-data cache without loading the
    /// chain, or, with no cache folder, from memory. One the game's package brought is read
    /// where it lies.
    pub(crate) fn tile_source(
        &self,
        format: CookFormat,
        usage: TextureUse,
    ) -> Result<Arc<dyn crate::texture_tiles::TileSource>, String> {
        let format = self.effective_format(format);
        let size = (self.width, self.height);
        if let Some(shipped) = crate::shipped_textures::find(&self.held.source, size, format, usage)
        {
            let shipped = Arc::new(shipped);
            return Ok(Arc::new(crate::texture_tiles::MemorySource::new(shipped)));
        }
        if pulsar_scenedb::derived_cache_dir().is_none() {
            let cooked = self.cooked_for(format, usage)?;
            return Ok(Arc::new(crate::texture_tiles::MemorySource::new(cooked)));
        }
        let this = self.clone();
        let source = crate::texture_tiles::DerivedSource::open(
            TEXTURE_ASSET_KIND,
            self.held.source.clone(),
            crate::texture_groups::cook_settings(self.held.cap, format, usage),
            cook_version(&self.held.source, self.held.cap, usage),
            Box::new(move || this.cooked_for(format, usage).map(|_| ())),
        )?;
        Ok(Arc::new(source))
    }

    /// The cooked colour texture in `format` (or the closest this size
    /// allows): [`Self::cooked_for`] with [`TextureUse::Color`].
    pub fn cooked(&self, format: CookFormat) -> Result<Arc<CookedTexture>, String> {
        self.cooked_for(format, TextureUse::Color)
    }

    /// The cooked texture in `format` for `usage`, read from the derived-data
    /// cache or cooked again if the residency cache dropped it. Hold the result
    /// only while using it: the cache can drop its own reference, but not
    /// yours.
    pub fn cooked_for(
        &self,
        format: CookFormat,
        usage: TextureUse,
    ) -> Result<Arc<CookedTexture>, String> {
        self.residency(format, usage).get()
    }

    /// Start producing the cooked colour texture on the asset loader threads:
    /// [`Self::prefetch_for`] with [`TextureUse::Color`].
    pub fn prefetch(&self, format: CookFormat) -> pulsar_scenedb::Prefetch<CookedTexture> {
        self.prefetch_for(format, TextureUse::Color)
    }

    /// Start producing the cooked texture on the asset loader threads, so a
    /// caller about to need several can have them cooked in parallel. A later
    /// [`Self::cooked_for`] joins the work in flight.
    pub fn prefetch_for(
        &self,
        format: CookFormat,
        usage: TextureUse,
    ) -> pulsar_scenedb::Prefetch<CookedTexture> {
        self.residency(format, usage).prefetch()
    }

    /// The cooked form for `usage` in `format` when it is in memory right now
    /// (held for an upload, or in the residency cache), else `None`: nothing is
    /// read, decoded or cooked. For a caller that must not wait.
    pub fn resident_cooked(
        &self,
        format: CookFormat,
        usage: TextureUse,
    ) -> Option<Arc<CookedTexture>> {
        self.pinned_for(format, usage)
            .or_else(|| self.residency(format, usage).resident_value())
    }

    /// Whether the cooked colour texture in `format` is in memory right now.
    pub fn is_resident_in(&self, format: CookFormat) -> bool {
        self.residency(format, TextureUse::Color).is_resident()
    }

    /// Ask for every form of this texture that has been used and that the
    /// residency cache since dropped, in the engine's preferred format, to be
    /// brought back on the loader threads now, so the read is under way before
    /// a scene needs to upload it. Forms nobody has asked for are left alone,
    /// and so are forms already in memory.
    pub fn warm(&self) {
        for usage in TextureUse::ALL {
            let row = self
                .effective_format(self.preferred_format_for(usage))
                .code() as usize;
            let column = Self::usage_column(usage);
            if let Some(residency) = self.held.cooked[row][column].get()
                && !residency.is_resident()
            {
                drop(residency.prefetch());
            }
        }
    }

    /// The format the engine's preferred one becomes for `usage` under this
    /// texture's group values: a normal map of a group that asked for BC5 is
    /// cooked as BC5 where the device takes BC7 ([`CookFormat::for_use`]).
    fn preferred_format_for(&self, usage: TextureUse) -> CookFormat {
        preferred_cook_format().for_use(usage, self.held.values.normal_format)
    }

    fn usage_column(usage: TextureUse) -> usize {
        match usage {
            TextureUse::Color => 0,
            TextureUse::Data => 1,
            TextureUse::Normal => 2,
        }
    }

    /// Whether any cooked form is in memory right now.
    pub fn is_resident(&self) -> bool {
        self.held
            .cooked
            .iter()
            .flatten()
            .filter_map(std::sync::OnceLock::get)
            .any(pulsar_scenedb::Residency::is_resident)
    }
}

// Static atomic: read on every texture cook, from loader threads that cannot reach
// an `EngineContext` (the standalone game sets none before it loads textures).
static PREFERRED_FORMAT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The format a texture is cooked in as it loads, before any device has asked
/// for one: the engine sets it from its device's features. A device that wants
/// the other format still gets it, cooked on first use.
pub fn set_preferred_cook_format(format: CookFormat) {
    let code = format.code() as u8;
    PREFERRED_FORMAT.store(code, std::sync::atomic::Ordering::Relaxed);
}

pub fn preferred_cook_format() -> CookFormat {
    match PREFERRED_FORMAT.load(std::sync::atomic::Ordering::Relaxed) {
        1 => CookFormat::Bc7,
        2 => CookFormat::Bc5,
        _ => CookFormat::Rgba8,
    }
}

/// The largest side, in texels, an image is decoded at when nothing says
/// otherwise; larger images are scaled down (aspect kept) as they load. The
/// project setting is `streaming.max_texture_size` (0 disables the cap): it caps
/// `max_size` under every texture quality preset, and is the Custom preset's
/// fallback for the built-in groups ([`crate::texture_groups`]).
pub const DEFAULT_MAX_TEXTURE_SIZE: u32 = 2048;

/// The largest side a colour texture is decoded at now: the `color` group's
/// `max_size` under the project's preset (0 for no limit). A texture's own
/// size is [`texture_source_values`].
pub fn max_texture_size() -> u32 {
    crate::texture_groups::group_values("color").max_size
}

/// `(width, height)` after fitting the larger side to `cap` (0 = no cap).
pub(crate) fn capped_dimensions(width: u32, height: u32, cap: u32) -> (u32, u32) {
    let longest = width.max(height);
    if cap == 0 || longest <= cap {
        return (width, height);
    }
    let scale = f64::from(cap) / f64::from(longest);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

/// The image a component is bound to, as the world loaded it: the asset it
/// came from and that asset's content version, so the GPU copy is replaced
/// when the file is reloaded. Empty until the world has loaded the image, or
/// when it failed to load. Never authored or saved.
#[derive(Clone, Default)]
pub struct BoundTexture(Option<BoundImage>);

#[derive(Clone)]
struct BoundImage {
    id: AssetId,
    version: u64,
    image: Arc<LoadedTexture>,
}

impl BoundTexture {
    /// The bound image, if it is the asset `expected` (a component whose
    /// path changed shows nothing until the new image is bound).
    pub fn image_for(&self, expected: AssetId) -> Option<&Arc<LoadedTexture>> {
        self.0
            .as_ref()
            .filter(|bound| !expected.is_zero() && bound.id == expected)
            .map(|bound| &bound.image)
    }
}

impl std::fmt::Debug for BoundTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(bound) => write!(
                f,
                "BoundTexture({:032x} v{}, {}x{})",
                bound.id.0, bound.version, bound.image.width, bound.image.height
            ),
            None => f.write_str("BoundTexture(none)"),
        }
    }
}

/// How a plugin's component that shows an image (a sprite, a decal) takes
/// in a loaded texture asset: `register` calls `pulsar_scenedb::register_binding`
/// for the component with [`TEXTURE_ASSET_KIND`]. Submitted by the plugin's
/// component crate; run by [`register_texture_assets`].
pub struct TextureBindingRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"sprites.textures"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    pub register: fn(),
}

impl pulsar_plugins::Contribution for TextureBindingRegistration {
    const CATEGORY: &'static str = "asset.texture_binding";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(TextureBindingRegistration);

/// Registers the texture asset kind with SceneDB: its loader and payload
/// size, and how the registered components take in a loaded image
/// ([`TextureBindingRegistration`]). Idempotent, and incremental: each
/// binding runs once, also one a plugin library brings after an earlier call
/// (`pulsar_plugins::Handled`). Done on each [`texture_asset_id`].
pub fn register_texture_assets() {
    static LOADER: std::sync::Once = std::sync::Once::new();
    static HANDLED: pulsar_plugins::Handled = pulsar_plugins::Handled::new();
    // The loader and size are this crate's own and need no registration
    // from anywhere else: once per copy is right (SceneDB replaces).
    LOADER.call_once(|| {
        pulsar_scenedb::register_tiered_loader(TEXTURE_ASSET_KIND, load_texture_tier);
        pulsar_scenedb::register_load_cost(TEXTURE_ASSET_KIND, load_cost::load_cost);
        pulsar_scenedb::register_payload_size(TEXTURE_ASSET_KIND, |payload| {
            // The texels are budgeted by SceneDB's residency cache; the
            // payload itself is a handle.
            payload
                .downcast_ref::<LoadedTexture>()
                .map_or(0, |_| std::mem::size_of::<LoadedTexture>())
        });
    });
    for registration in HANDLED.take_new::<TextureBindingRegistration>() {
        (registration.register)();
    }
}

/// The source string of the image at `path` (project-relative, or
/// absolute): the absolute path, with `.` and `..` resolved lexically. It
/// does not touch the file system, so the same path always gives the same
/// source whether or not the file exists. `None` for an empty path.
pub fn texture_source(path: &str) -> Option<String> {
    let path = path.trim();
    // A live texture is no file: nothing loads it (`crate::live_textures`).
    if path.is_empty() || crate::live_textures::name_of(path).is_some() {
        return None;
    }
    let mut full = std::path::PathBuf::from(path);
    if full.is_relative()
        && let Some(root) = engine_state::get_project_path()
    {
        full = std::path::Path::new(&root).join(full);
    }
    Some(texture_source_for_file(&full))
}

/// The source string of the image file at `abs` (see [`texture_source`]).
pub fn texture_source_for_file(abs: &std::path::Path) -> String {
    use std::path::Component;
    let mut normal = std::path::PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    normal.push(component);
                }
            }
            other => normal.push(other),
        }
    }
    normal.to_string_lossy().into_owned()
}

// A changed image reloads its texture asset.
inventory::submit! {
    helio_component::asset_component::AssetReloadRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "textures",
        kind: ui_types_common::AssetKind::Texture,
        sources_for_file: |path| vec![texture_source_for_file(path)],
    }
}

/// The asset id of the image `path` names, without declaring it.
/// [`AssetId::ZERO`] for an empty path.
pub fn texture_asset_id_of(path: &str) -> AssetId {
    texture_source(path).map_or(AssetId::ZERO, |source| {
        AssetId::of(TEXTURE_ASSET_KIND, &source)
    })
}

/// The asset id of the image `path` names, declared so the world can load
/// it. [`AssetId::ZERO`] for an empty path.
pub fn texture_asset_id(path: &str) -> AssetId {
    let Some(source) = texture_source(path) else {
        return AssetId::ZERO;
    };
    register_texture_assets();
    let id = AssetId::of(TEXTURE_ASSET_KIND, &source);
    // Collectors run on every write: take the sources' write lock only for
    // a source no one declared yet.
    if id.source().is_none() {
        AssetId::declare(TEXTURE_ASSET_KIND, &source);
    }
    id
}

/// The largest side, in texels, of the first tier of a texture that loads
/// coarse first when nothing says otherwise (the project setting is
/// `streaming.coarse_texture_size`, which the Custom texture quality preset
/// takes for its built-in groups). An image no larger than this loads in one
/// step; `0` turns progressive loading off.
pub const DEFAULT_COARSE_TEXTURE_SIZE: u32 = 128;

/// The first-version size of a colour texture now: the `color` group's
/// `coarse_size` under the project's preset.
pub fn coarse_texture_size() -> u32 {
    crate::texture_groups::group_values("color").coarse_size
}

/// The group values of the texture at `source` (a [`texture_source`]): how it
/// is sampled (every use noted for it, a colour when none), the groups its
/// components claimed ([`needed_texture_in_group`]), the project's preset and
/// `.pulsar/texture_groups.json`.
///
/// The one resolution every caller uses (the loader, the cook cap, a bound
/// texture's floor and bias): a function of the source, the uses and claims
/// noted for it, the preset and the overrides file.
pub fn texture_source_values(source: &str) -> GroupValues {
    source_values_with(source, None)
}

/// [`texture_source_values`] counting `extra` among the ways the texture is
/// sampled (a caller that decodes it for a use nothing has noted yet).
fn source_values_with(source: &str, extra: Option<TextureUse>) -> GroupValues {
    source_resolved_with(source, extra).values
}

/// The sampler class of the texture at `source`: the anisotropy its groups ask for
/// ([`crate::texture_groups::Resolved::sampler_class`]).
pub fn texture_source_sampler_class(source: &str) -> u32 {
    source_resolved_with(source, None).sampler_class
}

/// Whether the groups of the texture at `source` ask for it tiled ([`crate::texture_groups::Resolved::tiled`]).
pub fn texture_source_tiled(source: &str) -> bool {
    source_resolved_with(source, None).tiled
}

fn source_resolved_with(
    source: &str,
    extra: Option<TextureUse>,
) -> crate::texture_groups::Resolved {
    let mut uses = wanted_uses()
        .lock()
        .ok()
        .and_then(|wanted| wanted.get(source).cloned())
        .unwrap_or_default();
    if let Some(extra) = extra
        && !uses.contains(&extra)
    {
        uses.push(extra);
    }
    let claimed: Vec<String> = claimed_groups()
        .lock()
        .ok()
        .and_then(|claimed| {
            claimed
                .get(source)
                .map(|claims| claims.iter().map(|claim| claim.group.clone()).collect())
        })
        .unwrap_or_default();
    crate::texture_groups::resolved_for(source, &uses, &claimed)
}

/// The texture kind's loader, a tiered one: tier 0 is a small cooked image
/// (cheap to decode, upload and hold, so the level is textured within moments
/// of its first load), tier 1 the full-size one the world then upgrades to,
/// nearest first. An image already within the coarse size, or with progressive
/// loading off, is complete at tier 0.
pub(crate) fn load_texture_tier(source: &str, tier: u8) -> Result<TierLoad, String> {
    let loaded = read_texture_tier(source, tier);
    // A file that cannot be read is a Problems entry until it loads.
    crate::texture_failures::note_load(source, &loaded);
    loaded
}

fn read_texture_tier(source: &str, tier: u8) -> Result<TierLoad, String> {
    let path = std::path::Path::new(source);
    let values = texture_source_values(source);
    let (cap, last) = tier_cap(source, tier, values, || image_dimensions(path))?;
    Ok(TierLoad {
        payload: Arc::new(decode_for_wanted_uses(source, path, values, cap)?),
        last,
    })
}

/// The largest side tier `tier` of `source` is loaded at, and whether it is the
/// last tier. `dimensions` is asked only when that depends on the source size.
fn tier_cap(
    source: &str,
    tier: u8,
    values: GroupValues,
    dimensions: impl FnOnce() -> Result<(u32, u32), String>,
) -> Result<(u32, bool), String> {
    let (full_cap, coarse) = (values.max_size, values.coarse_size);
    // A texture loaded again for a new size is already on screen: it goes
    // straight to the full size instead of dropping to the coarse version first.
    let resized = tier == 0 && is_resizing(source);
    // A tiled texture has its own coarse tail, resident before anything else: no first version.
    let tiled = tier == 0 && coarse > 0 && source_resolved_with(source, None).tiled;
    if tier == 0 && coarse > 0 && !resized && !tiled {
        let (width, height) = dimensions()?;
        let (full_w, full_h) = capped_dimensions(width, height, full_cap);
        if full_w.max(full_h) > coarse {
            return Ok((coarse, false));
        }
    }
    Ok((full_cap, true))
}

/// Sources whose bound texture is being loaded again at another size.
fn resizing() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    // Static: noted by the registry, read by loader threads.
    static RESIZING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    RESIZING.get_or_init(Default::default)
}

/// Whether `source` is marked for a resize (every world that reloads it skips
/// the coarse version; the mark goes when the groups agree with the loaded
/// size again).
fn is_resizing(source: &str) -> bool {
    resizing()
        .lock()
        .map(|set| set.contains(source))
        .unwrap_or(false)
}

/// The uses each source has been asked for, so the loader prepares those and
/// no others: a map that is only a normal map is not also encoded as a
/// colour. A use missing here costs nothing but time: whoever binds it
/// prepares it ([`LoadedTexture::prepare`]).
fn wanted_uses() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<TextureUse>>> {
    // Static: noted from loader threads and writers with no context, and read
    // by loaders.
    static WANTED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<TextureUse>>>,
    > = std::sync::OnceLock::new();
    WANTED.get_or_init(Default::default)
}

/// One group claimed for a source, and who holds the claim.
struct GroupClaim {
    group: String,
    /// The owners (components) holding it; [`PERMANENT_CLAIM`] is never released.
    owners: Vec<u64>,
}

/// The owner of a claim made with [`needed_texture_in_group`], which names none:
/// it lives for the process.
pub const PERMANENT_CLAIM: u64 = 0;

/// The groups components claimed for each source ([`claim_texture_group`]).
fn claimed_groups() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<GroupClaim>>>
{
    // Static: noted from loader threads and writers with no context, and read
    // by loaders.
    static CLAIMED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<GroupClaim>>>,
    > = std::sync::OnceLock::new();
    CLAIMED.get_or_init(Default::default)
}

/// Note that the texture at `source` will be sampled for `usage`.
fn want_use(source: &str, usage: TextureUse) {
    if let Ok(mut wanted) = wanted_uses().lock() {
        match wanted.get_mut(source) {
            Some(uses) if uses.contains(&usage) => {}
            Some(uses) => uses.push(usage),
            None => {
                wanted.insert(source.to_string(), vec![usage]);
            }
        }
    }
}

/// The uses the loader prepares for `source`: a colour when nothing has said.
fn loaded_uses(source: &str) -> Vec<TextureUse> {
    wanted_uses()
        .lock()
        .ok()
        .and_then(|wanted| wanted.get(source).cloned())
        .unwrap_or_else(|| vec![TextureUse::Color])
}

/// Decode the image at `path` capped at `cap` (its group's `values` say what
/// the rest of it is held as) and prepare the uses `source` is wanted for; a
/// colour when nothing has said.
fn decode_for_wanted_uses(
    source: &str,
    path: &std::path::Path,
    values: GroupValues,
    cap: u32,
) -> Result<LoadedTexture, String> {
    let uses = loaded_uses(source);
    let image = decode_image_file_at(path, values, cap, uses[0])?;
    for &usage in &uses[1..] {
        image.prepare(usage)?;
    }
    Ok(image)
}

/// The texture asset of the file at `source` (a [`texture_source`]), declared
/// so a world can load it, for an asset that needs it sampled as `usage`.
pub fn needed_texture(source: &str, usage: TextureUse) -> AssetId {
    register_texture_assets();
    want_use(source, usage);
    AssetId::declare(TEXTURE_ASSET_KIND, source)
}

/// [`needed_texture`] for a component that wants its texture held as texture
/// group `group` (a [`crate::texture_groups::TextureGroupRegistration`] id):
/// where two components want one image in different groups it is one texture,
/// at the larger size, unless `.pulsar/texture_groups.json` says otherwise.
///
/// The claim names no owner and lives for the process; a component that goes
/// away uses [`claim_texture_group`] and [`release_texture_claim`] instead.
pub fn needed_texture_in_group(source: &str, usage: TextureUse, group: &str) -> AssetId {
    claim_texture_group(PERMANENT_CLAIM, source, usage, group)
}

/// [`needed_texture_in_group`] for the component `owner` (any number that is
/// the component's own, such as its entity's bits; not [`PERMANENT_CLAIM`]).
/// Claiming again is free, so a collector may call it on every write.
/// [`release_texture_claim`] gives the claim back when the component goes: the
/// texture's size falls back to what the groups still held ask for, and the
/// loaded texture shrinks at the next reload (`StaleCursor`).
pub fn claim_texture_group(owner: u64, source: &str, usage: TextureUse, group: &str) -> AssetId {
    if let Ok(mut claimed) = claimed_groups().lock() {
        let claims = claimed.entry(source.to_string()).or_default();
        match claims.iter_mut().find(|claim| claim.group == group) {
            Some(claim) if claim.owners.contains(&owner) => {}
            Some(claim) => {
                // A group already claimed changes nothing a texture is held as.
                claim.owners.push(owner);
            }
            None => {
                claims.push(GroupClaim {
                    group: group.to_string(),
                    owners: vec![owner],
                });
                // A new group can change what the texture is held as.
                crate::texture_groups::note_claims_changed();
            }
        }
    }
    needed_texture(source, usage)
}

/// Give back the claim `owner` made of `group` for the texture at `source`. When
/// no owner holds the group any more it no longer counts, and the texture is
/// held as the groups still claimed say. Free when `owner` holds no such claim.
pub fn release_texture_claim(owner: u64, source: &str, group: &str) {
    let Ok(mut claimed) = claimed_groups().lock() else {
        return;
    };
    let Some(claims) = claimed.get_mut(source) else {
        return;
    };
    let before = claims.len();
    for claim in claims.iter_mut().filter(|claim| claim.group == group) {
        claim.owners.retain(|held| *held != owner);
    }
    claims.retain(|claim| !claim.owners.is_empty());
    let emptied = claims.is_empty();
    let changed = claims.len() != before;
    if emptied {
        claimed.remove(source);
    }
    drop(claimed);
    if changed {
        crate::texture_groups::note_claims_changed();
    }
}

/// Give back every claim `owner` holds (the component was released). One
/// pass over the sources that have claims, so it suits a component's removal,
/// not a frame loop.
pub fn release_texture_claims(owner: u64) {
    let Ok(mut claimed) = claimed_groups().lock() else {
        return;
    };
    let mut changed = false;
    claimed.retain(|_, claims| {
        for claim in claims.iter_mut() {
            claim.owners.retain(|held| *held != owner);
        }
        let before = claims.len();
        claims.retain(|claim| !claim.owners.is_empty());
        changed |= claims.len() != before;
        !claims.is_empty()
    });
    drop(claimed);
    if changed {
        crate::texture_groups::note_claims_changed();
    }
}
/// Load the image file at `path`: read its size, and cook it now, on this
/// loader thread, in the format the engine prefers. A file that cannot be
/// decoded fails the load here, and the derived-data cache is warm before any
/// scene asks for the texture.
pub fn decode_image_file(path: &std::path::Path) -> Result<LoadedTexture, String> {
    decode_image_file_for(path, TextureUse::Color)
}

/// [`decode_image_file`] cooked for `usage`: a roughness or normal map is
/// cooked as data, not as colour, and is cooked that way here, on the loader
/// thread, so the draw that binds it finds the cooked form ready instead of
/// cooking it on the frame thread.
pub fn decode_image_file_for(
    path: &std::path::Path,
    usage: TextureUse,
) -> Result<LoadedTexture, String> {
    let source = texture_source_for_file(path);
    let values = source_values_with(&source, Some(usage));
    decode_image_file_at(path, values, values.max_size, usage)
}

/// The source size of the image at `path`, read from its header.
pub(crate) fn image_dimensions(path: &std::path::Path) -> Result<(u32, u32), String> {
    let shown = path.display();
    let (width, height) = crate::image_files::dimensions(path)
        .map_err(|error| format!("could not decode '{shown}': {error}"))?;
    if width == 0 || height == 0 {
        return Err(format!("'{shown}' has empty dimensions"));
    }
    Ok((width, height))
}

/// [`decode_image_file`] with the larger side capped at `cap` (0 = no cap), held
/// as the group `values` say.
fn decode_image_file_at(
    path: &std::path::Path,
    values: GroupValues,
    cap: u32,
    usage: TextureUse,
) -> Result<LoadedTexture, String> {
    let (source_width, source_height) = image_dimensions(path)?;
    let (width, height) = capped_dimensions(source_width, source_height, cap);
    let texture = LoadedTexture {
        width,
        height,
        held: Arc::new(Held {
            source: path.to_path_buf(),
            cap,
            values,
            cooked: Default::default(),
            pinned: Default::default(),
        }),
    };
    texture.prepare(usage)?;
    Ok(texture)
}

/// The cooked texture for `path` at `cap`: read from SceneDB's derived-data
/// cache when the file and settings are unchanged, cooked and stored when
/// not. A cache entry that fails its own checks is forgotten and rebuilt.
pub(crate) fn cook_from_source(
    path: &std::path::Path,
    cap: u32,
    format: CookFormat,
    usage: TextureUse,
) -> Result<CookedTexture, String> {
    profiling::profile_scope!("Texture::cook_from_source");
    // Only the size is in the key: a group's floor, bias and first-version size
    // are decided when the texture is uploaded.
    let settings = crate::texture_groups::cook_settings(cap, format, usage);
    let request = pulsar_scenedb::DerivedRequest {
        kind: TEXTURE_ASSET_KIND,
        source: path,
        settings: &settings,
        version: cook_version(path, cap, usage),
    };
    let cook_now = || -> Result<CookedTexture, String> {
        let (width, height, rgba) = {
            profiling::profile_scope!("Texture::decode");
            decode_rgba(path, cap, usage)?
        };
        profiling::profile_scope!("Texture::cook (mips and compression)");
        cook_as(&rgba, width, height, format, usage)
    };
    let bytes =
        pulsar_scenedb::derive_mapped(&request, || cook_now().map(|cooked| cooked.to_bytes()))?;
    let cooked = match CookedTexture::from_bytes_expecting(bytes, format, usage) {
        Ok(cooked) => Ok(cooked),
        Err(error) => {
            tracing::warn!(
                "derived texture for '{}' is unusable ({error}); cooking it again",
                path.display()
            );
            // Replace the entry through the cache, so the repair is stored and
            // the next load is a read.
            pulsar_scenedb::forget_derived(&request);
            let bytes = pulsar_scenedb::derive_mapped(&request, || {
                cook_now().map(|cooked| cooked.to_bytes())
            })?;
            CookedTexture::from_bytes_expecting(bytes, format, usage)
        }
    }?;
    // Read in here, on the loader thread, not by the upload.
    cooked.touch();
    Ok(cooked)
}

/// Whether every texel of the image file at `path` is opaque, kept in the
/// derived-data cache.
pub(crate) fn opacity_of(path: &std::path::Path) -> Result<bool, String> {
    let request = pulsar_scenedb::DerivedRequest {
        kind: OPACITY_KIND,
        source: path,
        settings: "",
        version: OPACITY_VERSION,
    };
    pulsar_scenedb::derive_cached(&request, || {
        crate::image_files::is_opaque(path).map(|opaque| vec![u8::from(opaque)])
    })
    .map(|answer| answer == [1])
}

/// Decode `path` to RGBA8 with its larger side at most `cap` (0 = no cap).
/// The scale-down happens before the RGBA conversion so a 4K RGB source never
/// becomes a 64 MiB RGBA buffer on the way to a 16 MiB one.
pub(crate) fn decode_rgba(
    path: &std::path::Path,
    cap: u32,
    usage: TextureUse,
) -> Result<(u32, u32, Vec<u8>), String> {
    let shown = path.display();
    let bytes = engine_fs::virtual_fs::read_file(path)
        .map_err(|error| format!("could not read '{shown}': {error}"))?;
    let crate::image_files::Decoded {
        image: mut decoded,
        full_size: (width, height),
    } = crate::image_files::decode_for(&bytes, cap)
        .map_err(|error| format!("could not decode '{shown}': {error}"))?;
    drop(bytes);
    if width == 0 || height == 0 {
        return Err(format!("'{shown}' has empty dimensions"));
    }
    // The size the file's full image scales to, whichever level was decoded.
    let (scaled_width, scaled_height) = capped_dimensions(width, height, cap);
    if (scaled_width, scaled_height) != (decoded.width(), decoded.height()) {
        if usage.is_srgb() {
            // A colour is averaged in linear light, as its mips are: a
            // one-texel checker of two colours scales to their mean, not to
            // the mean of their encoded bytes (which reads far too dark).
            decoded = resize_in_linear_light(&decoded, scaled_width, scaled_height);
        } else {
            decoded = decoded.resize_exact(
                scaled_width,
                scaled_height,
                image::imageops::FilterType::Triangle,
            );
        }
    }
    let rgba = decoded.into_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// `image` scaled down to `width` x `height`, each output texel the mean of
/// the source area it covers, with the sRGB colour averaged in linear light
/// (alpha is linear already). Besides the source and the result it holds one
/// row of floats, so loader threads can cook large textures side by side.
fn resize_in_linear_light(
    image: &image::DynamicImage,
    width: u32,
    height: u32,
) -> image::DynamicImage {
    let converted;
    let (texels, channels): (&[u8], usize) = if let Some(rgb) = image.as_rgb8() {
        (rgb.as_raw(), 3)
    } else if let Some(rgba) = image.as_rgba8() {
        (rgba.as_raw(), 4)
    } else {
        converted = image.to_rgba8();
        (converted.as_raw(), 4)
    };
    let (source_width, source_height) = (image.width() as usize, image.height() as usize);
    let mut decode = [0.0f32; 256];
    for (byte, value) in decode.iter_mut().enumerate() {
        let c = byte as f32 / 255.0;
        *value = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    let encode = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        let e = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (e * 255.0 + 0.5) as u8
    };
    // The source texels output texel `at` of an axis covers, with how much of
    // each it covers.
    let covered = |at: u32, source: usize, target: u32| {
        let scale = source as f64 / f64::from(target);
        let (from, to) = (f64::from(at) * scale, f64::from(at + 1) * scale);
        (from as usize..(to.ceil() as usize).min(source))
            .map(move |i| (i, (to.min(i as f64 + 1.0) - from.max(i as f64)) as f32))
    };
    let mut out = image::RgbaImage::new(width, height);
    let mut row = vec![[0.0f32; 4]; width as usize];
    for (y, line) in out.chunks_exact_mut(width as usize * 4).enumerate() {
        row.fill([0.0; 4]);
        let mut rows = 0.0;
        for (source_y, weight_y) in covered(y as u32, source_height, height) {
            rows += weight_y;
            let start = source_y * source_width * channels;
            let source = &texels[start..start + source_width * channels];
            for (x, sum) in row.iter_mut().enumerate() {
                for (source_x, weight_x) in covered(x as u32, source_width, width) {
                    let texel = &source[source_x * channels..][..channels];
                    let weight = weight_x * weight_y;
                    for c in 0..3 {
                        sum[c] += decode[texel[c] as usize] * weight;
                    }
                    let alpha = texel.get(3).map_or(1.0, |&a| f32::from(a) / 255.0);
                    sum[3] += alpha * weight;
                }
            }
        }
        let area = rows * (source_width as f32 / width as f32);
        for (to, sum) in line.chunks_exact_mut(4).zip(&row) {
            for c in 0..3 {
                to[c] = encode(sum[c] / area);
            }
            to[3] = ((sum[3] / area).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
    image::DynamicImage::ImageRgba8(out)
}

/// The derived-data version of `path` cooked at `cap`. A colour image the cap
/// scales down was once scaled on its encoded bytes: only those have a newer
/// version, so every other cooked texture stays valid.
fn cook_version(path: &std::path::Path, cap: u32, usage: TextureUse) -> u32 {
    let scaled = usage.is_srgb()
        && cap > 0
        && image_dimensions(path).is_ok_and(|(width, height)| width.max(height) > cap);
    COOK_VERSION + u32::from(scaled)
}

/// Bind the asset `view` into `bound` when it is the image `path` names: the
/// decoded image when it loaded, nothing when it failed (`what` names the
/// component in the warning).
pub fn bind_texture(bound: &mut BoundTexture, path: &str, view: &AssetView, what: &str) {
    if view.id.is_zero() || view.id != texture_asset_id_of(path) {
        return;
    }
    match view.payload::<LoadedTexture>() {
        Some(image) => {
            // An image the residency cache dropped starts coming back now, ahead
            // of the scene that will upload it.
            image.warm();
            bound.0 = Some(BoundImage {
                id: view.id,
                version: view.version,
                image,
            });
        }
        None => {
            // A failed load is reported once by the loader, not per component.
            tracing::debug!("{what} texture '{path}' is unavailable ({:?})", view.state);
            bound.0 = None;
        }
    }
}

/// The handle-ledger reference of the image `path` names: exactly one entry,
/// [`AssetId::ZERO`] for none (the ledger diffs a value's handles by
/// position, as it does a derived collector's fields).
pub fn collect_texture(path: &str, out: &mut Vec<pulsar_scenedb::handle_ledger::HandleId>) {
    // A component shows its image as a colour.
    collect_texture_for(path, TextureUse::Color, out);
}

/// [`collect_texture`] for an image a component reads as numbers (a decal's
/// roughness), not as a colour.
pub fn collect_data_texture(path: &str, out: &mut Vec<pulsar_scenedb::handle_ledger::HandleId>) {
    collect_texture_for(path, TextureUse::Data, out);
}

fn collect_texture_for(
    path: &str,
    usage: TextureUse,
    out: &mut Vec<pulsar_scenedb::handle_ledger::HandleId>,
) {
    if let Some(source) = texture_source(path) {
        want_use(&source, usage);
    }
    out.push(texture_asset_id(path).handle());
}

/// The scene texture store slot of `bound`'s image when it is the one
/// `path` names, uploading it on first use and again after a reload;
/// `u32::MAX` for none (the tint alone). The GPU copy is made as `options`,
/// the component's own choice, asks.
pub fn texture_slot(
    bound: &BoundTexture,
    path: &str,
    options: TextureOptions,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    what: &str,
) -> u32 {
    texture_slot_for(bound, path, TextureUse::Color, options, mirror, what)
}

/// [`texture_slot`] for an image read as numbers (stored linear, mips averaged
/// as plain numbers).
pub fn data_texture_slot(
    bound: &BoundTexture,
    path: &str,
    options: TextureOptions,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    what: &str,
) -> u32 {
    texture_slot_for(bound, path, TextureUse::Data, options, mirror, what)
}

fn texture_slot_for(
    bound: &BoundTexture,
    path: &str,
    usage: TextureUse,
    options: TextureOptions,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    what: &str,
) -> u32 {
    let Some(image) = bound.image_for(texture_asset_id_of(path)) else {
        return u32::MAX;
    };
    let current = bound.0.as_ref().expect("image_for found it");
    match resident_slot_with(
        current.id,
        current.version,
        image,
        usage,
        options,
        mirror,
        TextureUpload::Whole,
    ) {
        Ok(slot) => slot,
        // A full table is counted and logged once when it becomes full
        // ([`crate::texture_slots`]), not on every attempt.
        Err(error) if error.exhausted => u32::MAX,
        Err(error) => {
            tracing::warn!("{what} texture '{path}': {}", error.message);
            u32::MAX
        }
    }
}

/// Why a texture got no slot: the message, and whether it is that the scene's
/// texture table is full (counted by [`crate::texture_slots`], which logs it
/// once, so a caller need not log each attempt).
#[derive(Debug)]
struct SlotError {
    message: String,
    exhausted: bool,
}

impl From<String> for SlotError {
    fn from(message: String) -> Self {
        Self {
            message,
            exhausted: false,
        }
    }
}

/// The slot `image` (content `version` of the texture `id`) holds in
/// `mirror`'s texture store, uploading it when the store does not hold that
/// version yet. A device that already holds that version for another scene
/// shares it: no decode, no second upload, no second GPU allocation.
///
/// Where textures live and who shares them is SceneDB's
/// ([`shared_textures`]); what their texels are is this module's.
pub fn resident_slot(
    id: AssetId,
    version: u64,
    image: &LoadedTexture,
    usage: TextureUse,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
) -> Result<u32, String> {
    let options = TextureOptions::default();
    resident_slot_with(
        id,
        version,
        image,
        usage,
        options,
        mirror,
        TextureUpload::Whole,
    )
    .map_err(|error| error.message)
}

/// [`resident_slot`] for a frame thread: the GPU copy is staged and written a
/// few block rows a frame under the world's upload budget
/// (`World::advance_texture_uploads`), not in this call. The slot is returned at
/// once; it shows nothing (a material's fallback) until its first upload is
/// whole, and keeps showing its earlier quality (the coarse tier) until the
/// finer texture is whole, which then replaces it in one step. While the upload
/// queue is full it arrives coarse and grows later ([`arrival`]).
pub fn resident_slot_staged(
    id: AssetId,
    version: u64,
    image: &LoadedTexture,
    usage: TextureUse,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
) -> Result<u32, String> {
    let options = TextureOptions::default();
    resident_slot_with(
        id,
        version,
        image,
        usage,
        options,
        mirror,
        TextureUpload::Staged,
    )
    .map_err(|error| error.message)
}

/// What SceneDB keys the GPU copy by: the image's content `version`, and its
/// *variant*: what makes two cooks different texels on the GPU, and nothing
/// else.
///
/// - the use (an image sampled as a colour and as data are different texels);
/// - the format actually chosen (`Bc7` where the device can sample it and the
///   size allows, else `Rgba8`), so a component that asks for compression the
///   device cannot give shares the slot of one that asks for none;
/// - how many levels the component's own size limit leaves off. That is the
///   limit's effect, not the limit: 1024 and 4096 on a 512 image are the same
///   variant (the number is 0), and 512 and 600 on a 1024 image are too.
///
/// The detail bias and a demand are not part of it: they are the request's
/// range (`first_level`, already made a level the texture really can start at
/// by [`levels_dropped_for`]), which SceneDB keeps as the texture's own.
fn texture_request(
    id: AssetId,
    version: u64,
    usage: TextureUse,
    options: TextureOptions,
    (width, height): (u32, u32),
    format: CookFormat,
    want_first_level: u32,
) -> TextureRequest {
    TextureRequest {
        asset: id,
        variant: pack_variant(usage, format, options.levels_to_drop(width, height)),
        revision: version,
        first_level: levels_dropped_for(format, width, height, want_first_level),
        total_levels: mip_level_count(width, height),
    }
}

/// The bits of [`TextureRequest::variant`], in one place (the texture report
/// decodes them with [`decode_variant`]):
///
/// ```text
/// bits 0..2   use (0 colour, 1 data, 2 normal)
/// bit  2      BC7
/// bits 3..32  levels the component's size limit leaves off
/// bit  32     BC5
/// ```
///
/// RGBA8 sets neither format bit. BC7 and RGBA8 variants are the numbers they
/// always were (a size drop of more than 29 bits cannot happen: a chain has at
/// most 32 levels), so no key a running process or a cache holds moved; BC5 has
/// its own bit above the size drop instead of sharing the one the drop starts at.
const VARIANT_USE_MASK: u64 = 0b11;
const VARIANT_BC7_BIT: u64 = 1 << 2;
const VARIANT_SIZE_DROP_SHIFT: u32 = 3;
const VARIANT_SIZE_DROP_BITS: u32 = 29;
const VARIANT_BC5_BIT: u64 = 1 << 32;

/// The variant number of a texture sampled as `usage`, cooked as `format`, with
/// `size_drop` levels left off by its component's size limit.
pub(crate) fn pack_variant(usage: TextureUse, format: CookFormat, size_drop: u32) -> u64 {
    let usage = match usage {
        TextureUse::Color => 0,
        TextureUse::Data => 1,
        TextureUse::Normal => 2,
    };
    let format = match format {
        CookFormat::Rgba8 => 0,
        CookFormat::Bc7 => VARIANT_BC7_BIT,
        CookFormat::Bc5 => VARIANT_BC5_BIT,
    };
    let drop = u64::from(size_drop).min((1 << VARIANT_SIZE_DROP_BITS) - 1);
    usage | format | (drop << VARIANT_SIZE_DROP_SHIFT)
}

/// What [`pack_variant`] put in a variant number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VariantFields {
    /// The use bits: 0 colour, 1 data, 2 normal, 3 none of them (not made here).
    pub(crate) usage_code: u8,
    pub(crate) format: CookFormat,
    pub(crate) size_drop: u32,
}

/// Decode a variant number built by [`pack_variant`].
pub(crate) fn decode_variant(variant: u64) -> VariantFields {
    let format = if variant & VARIANT_BC5_BIT != 0 {
        CookFormat::Bc5
    } else if variant & VARIANT_BC7_BIT != 0 {
        CookFormat::Bc7
    } else {
        CookFormat::Rgba8
    };
    VariantFields {
        usage_code: (variant & VARIANT_USE_MASK) as u8,
        format,
        size_drop: ((variant >> VARIANT_SIZE_DROP_SHIFT) & ((1 << VARIANT_SIZE_DROP_BITS) - 1))
            as u32,
    }
}

/// The format a texture of `width` by `height`, sampled as `usage`, is
/// uploaded in on a device with `features`. `normal` is its group's choice for
/// a normal map ([`NormalFormat`]); it changes only a normal map that BC7
/// would otherwise hold.
fn upload_format(
    features: wgpu::Features,
    (width, height): (u32, u32),
    options: TextureOptions,
    usage: TextureUse,
    normal: NormalFormat,
) -> CookFormat {
    if options.compressed {
        CookFormat::best_for_use(features, width, height, usage, normal)
    } else {
        CookFormat::Rgba8
    }
}

/// Tell the texture store how the texture behind `handle` is read: a BC5
/// normal map is read from two channels (`TEXTURE_MODE_NORMAL_RG` in the
/// entry, the one shared read rebuilds the third), every other texture plain.
/// Written by the owner when it binds, from the format it chose: the entry
/// keeps it through evictions and revives, a released handle clears it. Nothing
/// is written (and no write lock taken) when the entry already says it.
/// Tell the texture store which sampler class the texture behind `handle` reads with (the
/// anisotropy its group asks for; 0 the project's own): written when the texture binds and
/// when its group changes, and only on a difference, so a project that never sets a group
/// anisotropy writes nothing at all. The shared read follows it only under the sampler
/// methods that read the class (`texture_sampling.anisotropy_method`).
fn note_entry_sampler(
    store: &std::sync::RwLock<pulsar_scenedb::gpu::TextureStore>,
    handle: u32,
    class: u32,
) {
    use pulsar_scenedb::gpu::texture_entry::handle_id;
    let current = store
        .read()
        .ok()
        .and_then(|store| store.entry(handle_id(handle)).map(|entry| entry.sampler));
    if current.is_none_or(|current| current == class) {
        return;
    }
    if let Ok(mut store) = store.write()
        && let Err(error) = store.set_sampler(handle, class)
    {
        tracing::warn!("could not set a texture's sampler class: {error:?}");
    }
}

fn note_entry_mode(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle, handle: u32, format: CookFormat) {
    use pulsar_scenedb::gpu::texture_entry::{MODE_NORMAL_RG, MODE_PLAIN, handle_id};
    let mode = if format == CookFormat::Bc5 {
        MODE_NORMAL_RG
    } else {
        MODE_PLAIN
    };
    let Some(store) = mirror.texture_store() else {
        return;
    };
    let current = store
        .read()
        .ok()
        .and_then(|store| store.entry(handle_id(handle)).map(|entry| entry.mode));
    if current == Some(mode) {
        return;
    }
    if let Ok(mut store) = store.write()
        && let Err(error) = store.set_mode(handle, mode)
    {
        tracing::warn!("could not set a texture's read mode: {error:?}");
    }
}

/// [`resident_slot_at`] at the finest level the budget and the component allow
/// (or the level a demand holds it at).
fn resident_slot_with(
    id: AssetId,
    version: u64,
    image: &LoadedTexture,
    usage: TextureUse,
    options: TextureOptions,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    upload: TextureUpload,
) -> Result<u32, SlotError> {
    resident_slot_at(id, version, image, usage, options, mirror, upload, None)
}

/// The slot `image` holds, with the levels from `first_level` (or, `None`, from
/// the finest the detail bias, the component's size limit and the texture's
/// demand allow) in its texture.
#[expect(clippy::too_many_arguments)]
fn resident_slot_at(
    id: AssetId,
    version: u64,
    image: &LoadedTexture,
    usage: TextureUse,
    options: TextureOptions,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    upload: TextureUpload,
    first_level: Option<u32>,
) -> Result<u32, SlotError> {
    profiling::profile_scope!("Texture::resident_slot");
    let features = mirror.store().device_arc().features();
    let started_generation = crate::texture_detail::bias_generation();
    let dimensions = (image.width, image.height);
    if crate::texture_tiles::can_be_tiled(dimensions.0, dimensions.1) {
        let policy = crate::texture_policy::current();
        let requested = texture_source_tiled(&image.held.source.to_string_lossy());
        if crate::texture_tiles::takes_tiled_path(
            features,
            requested,
            dimensions,
            policy.tiled_min_size,
        ) {
            match tiled_slot(id, version, image, usage, mirror, features) {
                Ok(handle) => return Ok(handle),
                // A device that binds arrays can still hold the texture whole; one that cannot has nothing else.
                Err(error) if helio_core::texture_table_uses_binding_arrays(features) => {
                    tracing::warn!(
                        "texture '{}' could not be held tiled, so it is held whole: {error}",
                        image.held.source.display()
                    );
                }
                Err(error) => return Err(SlotError::from(error)),
            }
        }
    }
    let format = upload_format(
        features,
        dimensions,
        options,
        usage,
        image.held.values.normal_format,
    );
    // The variant's key is what the registry files the texture under.
    let variant = texture_request(id, version, usage, options, dimensions, format, 0).variant;
    let want = first_level.unwrap_or_else(|| {
        let allowed = crate::texture_detail::detail_bias()
            .saturating_add(image.held.values.mip_bias)
            .saturating_add(options.levels_to_drop(image.width, image.height));
        match demand_target(mirror, id, variant) {
            Some(target) => allowed.max(target),
            None => allowed,
        }
    });
    let request_from =
        |level| texture_request(id, version, usage, options, dimensions, format, level);
    let held_back = (first_level.is_none() && upload == TextureUpload::Staged)
        .then(|| arrival::held_back_level(mirror, request_from(want), image, format))
        .flatten();
    let request = request_from(held_back.unwrap_or(want));
    let mut made = false;
    let slot = shared_textures::acquire(mirror, request, upload, |_device| {
        made = true;
        // A texture whose cook is not resident or in the derived cache is
        // cooked here, on the caller's thread: this scope is that cost.
        profiling::profile_scope!("Texture::cooked_for (cook, read or join)");
        let cooked = match image.pinned_for(format, usage) {
            Some(cooked) => cooked,
            None => image.cooked_for(format, usage)?,
        };
        let native_bytes = cooked.byte_size() as u64;
        // The texels over the requested range: level `first_level` of the
        // full chain is the texture's level 0.
        let cooked = if request.first_level == 0 {
            cooked
        } else {
            Arc::new(cooked.without_top_mips(request.first_level))
        };
        Ok(TextureImage {
            descriptor: cooked_descriptor(&cooked),
            texels: cooked,
            native_bytes,
            // Fit the detail of what scenes show to the video memory budget,
            // from what the textures would take in full: not from what they
            // hold, so a demand that holds less cannot move the budget.
            published: Some(Box::new(|native_total, _resident_total| {
                crate::texture_detail::rebalance(native_total);
            })),
        })
    })
    .map_err(|error| {
        let what = match (made, upload) {
            (false, _) => "could not share a texture",
            (true, TextureUpload::Whole) => "could not register texture in SceneDB",
            (true, TextureUpload::Staged) => "could not stage a texture in SceneDB",
        };
        let mut exhausted = false;
        if let SharedTextureError::Store {
            error:
                pulsar_scenedb::gpu::TextureError::PhysicalSlotsExhausted
                | pulsar_scenedb::gpu::TextureError::SlotsExhausted,
            ..
        } = &error
        {
            exhausted = true;
            if let Some(store) = mirror.texture_store() {
                // Remembered while anything holds the image: once its object or
                // asset is gone there is nothing to report.
                let held = Arc::downgrade(&image.held);
                crate::texture_slots::note_exhausted(
                    &store,
                    &image.held.source.to_string_lossy(),
                    Box::new(move || held.strong_count() > 0),
                );
            }
        }
        SlotError {
            message: texture_error(error, what),
            exhausted,
        }
    })?;
    image.unpin(usage);
    note_entry_mode(mirror, slot, format);
    if let Some(store) = mirror.texture_store() {
        note_entry_sampler(
            &store,
            slot,
            texture_source_sampler_class(&image.held.source.to_string_lossy()),
        );
    }
    note_bound(
        mirror,
        request,
        image,
        usage,
        options,
        slot,
        started_generation,
    );
    if held_back.is_some() {
        arrival::queue_to_grow(mirror, request);
    }
    Ok(slot)
}

/// The handle `image` has as a tiled texture in `mirror`'s store: registered with the device's
/// pool on first use and the same handle after, with its coarse tail requested and the rest
/// left to [`crate::texture_tiles::TileDevice::request_tiles`]. A tiled texture is not in the
/// whole-level registry: nothing here trims, grows or evicts it.
fn tiled_slot(
    id: AssetId,
    version: u64,
    image: &LoadedTexture,
    usage: TextureUse,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    features: wgpu::Features,
) -> Result<u32, String> {
    profiling::profile_scope!("Texture::tiled_slot");
    let store = mirror
        .texture_store()
        .ok_or("the scene has no texture store")?;
    let device = crate::texture_tiles::device_for(mirror)?;
    let format = crate::texture_tiles::pool_format(features);
    let key = crate::texture_tiles::TiledKey {
        asset: id,
        variant: pack_variant(usage, format, 0),
    };
    {
        let device = device
            .lock()
            .map_err(|_| "the tile device is poisoned".to_string())?;
        if let Some(handle) = device.handle_of(&store, key, version) {
            return Ok(handle);
        }
    }
    // Made outside the device's lock: it reads the cooked file's header.
    let source = image.tile_source(format, usage)?;
    let mut device = device
        .lock()
        .map_err(|_| "the tile device is poisoned".to_string())?;
    let (handle, _) = device.register(
        &store,
        key,
        version,
        source,
        crate::texture_tiles::clock_ms(),
    )?;
    Ok(handle)
}

// ---------------------------------------------------------------------------
// Textures already bound: the detail bias and demand reach them
// ---------------------------------------------------------------------------

/// Where a bound texture is found again: the texture store holding it (its
/// address), the asset, and the GPU form ([`TextureRequest::variant`]). The
/// same key SceneDB's shared-texture table files the store's slot under.
type BoundKey = (usize, AssetId, u64);

/// A texture on a device: the device's address, the asset and the variant.
/// What every store that shows the texture shares, and so what a demand is
/// merged over.
type DeviceKey = (usize, AssetId, u64);

/// Binds between sweeps of the registry for what the scenes let go of: the
/// sweep is one pass over the registry and the table, so a bind pays 1/1024th.
const PRUNE_EVERY: u32 = 1024;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};

fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<crate::clock::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(crate::clock::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// What [`reconcile_detail`] can read about a texture store with no lock of the
/// registry: one per store, shared by the registry and a table of its own, so a
/// store nobody pumps (a preview that is never drawn) cannot keep another
/// store's calls from being free.
struct StoreFlags {
    /// The bias generation this store was last found fully reconciled at, or
    /// `u64::MAX`.
    idle_generation: AtomicU64,
    /// The store has a texture to change.
    work_pending: AtomicBool,
    /// Some demand has textures in this store: its timers are polled.
    demanded: AtomicBool,
    /// When the next poll of the demand timers is due, in [`clock_ms`].
    next_scan_ms: AtomicU64,
}

impl StoreFlags {
    fn new() -> Self {
        Self {
            idle_generation: AtomicU64::new(u64::MAX),
            work_pending: AtomicBool::new(false),
            demanded: AtomicBool::new(false),
            next_scan_ms: AtomicU64::new(0),
        }
    }

    /// Nothing to do in this store: the bias is the one it was brought to, no
    /// texture waits for a change, and no demand timer is due.
    fn is_idle(&self) -> bool {
        self.idle_generation.load(AtomicOrdering::Acquire)
            == crate::texture_detail::bias_generation()
            && !self.work_pending.load(AtomicOrdering::Acquire)
            && (!self.demanded.load(AtomicOrdering::Relaxed)
                || clock_ms() < self.next_scan_ms.load(AtomicOrdering::Relaxed))
    }

    fn wake(&self) {
        self.idle_generation
            .store(u64::MAX, AtomicOrdering::Release);
        self.work_pending.store(true, AtomicOrdering::Release);
    }
}

/// The flags of every store that has bound a texture, by store address. Read
/// by every [`reconcile_detail`] call (a read lock, shared by all readers and
/// never held with the registry's), written when a store first binds or goes.
fn flags_table() -> &'static std::sync::RwLock<std::collections::HashMap<usize, Arc<StoreFlags>>> {
    static FLAGS: std::sync::OnceLock<
        std::sync::RwLock<std::collections::HashMap<usize, Arc<StoreFlags>>>,
    > = std::sync::OnceLock::new();
    FLAGS.get_or_init(Default::default)
}

/// Whether `address`'s store has nothing to do. A store that has bound no
/// texture has none.
fn store_is_idle(address: usize) -> bool {
    flags_table()
        .read()
        .ok()
        .and_then(|table| table.get(&address).map(|flags| flags.is_idle()))
        .unwrap_or(true)
}

/// Whether textures bound to `mirror`'s scene wait to change range: a read on
/// the loader threads, an upload, or their turn in the frame's budget. Only a
/// later [`reconcile_detail`] takes them on, so a still view must keep drawing.
pub fn detail_pending(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle) -> bool {
    let Some(store) = mirror.texture_store() else {
        return false;
    };
    let address = store_address(&store);
    if store_is_idle(address) {
        return false;
    }
    bound_registry().lock().is_ok_and(|registry| {
        registry
            .stores
            .get(&address)
            .is_some_and(|state| !state.work.is_empty())
    })
}

/// Lets go of the read held for `key` of `address`'s store, once its texture
/// wants no finer level: it would fill the read-ahead for good.
fn drop_read(address: usize, key: &BoundKey) {
    if let Ok(mut registry) = bound_registry().lock()
        && let Some(state) = registry.stores.get_mut(&address)
    {
        state.reading.remove(key);
    }
}

/// Samples of a texture's measured level a [`Trend`] keeps.
const TREND_SAMPLES: usize = 4;
/// The least feedback time between two samples of a [`Trend`]: requests that
/// arrive closer (several scenes showing the texture, several frames) merge,
/// the finest winning, so the ring spans about `TREND_SAMPLES * TREND_GAP_MS`.
const TREND_GAP_MS: u64 = 200;
/// Samples older than this, in feedback ms, are not part of a trend.
const TREND_WINDOW_MS: u64 = 2_000;

/// The numbers a trend prediction is made with (`streaming.texture_demand_predict_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Predict {
    /// How far ahead the trend is extrapolated, and how long a prediction lives.
    lead_ms: u64,
    /// The most levels finer than measured it asks for.
    max_levels: u32,
    /// The extrapolated drop, in hundredths of a level, below which nothing is asked.
    hysteresis_pct: u32,
}

/// One sample of a texture's measured level: when (feedback ms, wrapping) and
/// which first level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TrendSample {
    at: u32,
    level: u8,
}

/// A fixed ring (no allocation, 20 bytes) of the last few levels a texture was
/// measured at, oldest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Trend {
    samples: [TrendSample; TREND_SAMPLES],
    len: u8,
}

impl Trend {
    fn age(at: u32, now: u64) -> u64 {
        u64::from((now as u32).wrapping_sub(at))
    }

    /// Note that the texture was measured at first level `level` at `now`.
    fn push(&mut self, level: u32, now: u64) {
        let level = level.min(u32::from(u8::MAX)) as u8;
        let len = usize::from(self.len);
        if len > 0 && Self::age(self.samples[len - 1].at, now) < TREND_GAP_MS {
            let newest = &mut self.samples[len - 1];
            newest.level = newest.level.min(level);
            return;
        }
        if len == TREND_SAMPLES {
            self.samples.copy_within(1.., 0);
            self.len -= 1;
        }
        self.samples[usize::from(self.len)] = TrendSample {
            at: now as u32,
            level,
        };
        self.len += 1;
    }

    /// How many levels finer than measured to ask for, `lead_ms` ahead. The
    /// recent samples must fall (never rise: a level that flickers between two
    /// predicts nothing), at least three of them, within the window; the drop
    /// is extrapolated over the horizon and must reach the hysteresis.
    fn extra(&self, now: u64, predict: &Predict) -> u32 {
        let samples = &self.samples[..usize::from(self.len)];
        let first = samples
            .iter()
            .position(|sample| Self::age(sample.at, now) <= TREND_WINDOW_MS)
            .unwrap_or(samples.len());
        let samples = &samples[first..];
        if samples.len() < 3 || predict.max_levels == 0 {
            return 0;
        }
        if samples.windows(2).any(|pair| pair[1].level > pair[0].level) {
            return 0;
        }
        let (oldest, newest) = (samples[0], samples[samples.len() - 1]);
        let drop = u64::from(oldest.level - newest.level);
        let span = u64::from(newest.at.wrapping_sub(oldest.at));
        if drop == 0 || span == 0 {
            return 0;
        }
        let ahead = drop * predict.lead_ms;
        // Hundredths of a level the trend reaches within the horizon.
        if ahead * 100 / span < u64::from(predict.hysteresis_pct).max(1) {
            return 0;
        }
        (ahead.div_ceil(span) as u32).min(predict.max_levels)
    }
}

/// A finer level than measured that is asked for in advance, and until when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ahead {
    level: u32,
    /// Feedback ms after which the prediction lapses unless something renews it.
    until: u64,
}

/// What the views asked of one device texture, and when, on the device's
/// feedback clock. The level is the *demand* part of what the texture holds:
/// the budget's floor ([`wanted_level`]) is applied on top. One record serves
/// every scene that shows the texture: a scene that needs it finer keeps it
/// finer for the others.
///
/// `target` is the level the measurements hold the texture at; [`Self::level`]
/// is what the policy asks for, which is finer while a prediction (`ahead`) is
/// alive. With prediction off `ahead` is never set and the two are one number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Demand {
    /// The first level the measured demand wants the texture to hold.
    target: u32,
    /// The finest of the coarser levels asked for since a request last met
    /// `target`.
    coarser: Option<u32>,
    /// The last time (feedback ms) a request wanted `target` or a finer level.
    last_met: u64,
    /// The last time (feedback ms) any request named the texture.
    last_seen: u64,
    /// The recent measured levels (filled only while a mode predicts).
    trend: Trend,
    /// A predicted finer level, while it lives.
    ahead: Option<Ahead>,
}

impl Demand {
    /// A texture holding `held` that has just been asked about.
    fn new(held: u32, now: u64) -> Self {
        Self {
            target: held,
            coarser: None,
            last_met: now,
            last_seen: now,
            trend: Trend::default(),
            ahead: None,
        }
    }

    /// The first level the policy asks for: the measured one, or the finer one
    /// a live prediction asks for.
    fn level(&self) -> u32 {
        self.ahead
            .map_or(self.target, |ahead| ahead.level.min(self.target))
    }

    /// The level is finer than measured because of a prediction.
    fn is_predicted(&self) -> bool {
        self.ahead.is_some_and(|ahead| ahead.level < self.target)
    }

    /// A request for first level `want` (already clamped): finer than held
    /// grows at once, the same refreshes the timer, coarser only notes what is
    /// asked for (the finest such, over every scene).
    fn observe(&mut self, want: u32, now: u64) {
        self.last_seen = now;
        if want <= self.target {
            self.target = want;
            self.coarser = None;
            self.last_met = now;
        } else {
            self.coarser = Some(self.coarser.map_or(want, |level| level.min(want)));
        }
    }

    /// [`Self::observe`], and the trend of what is measured: ask `extra` levels
    /// finer for `predict.lead_ms` when the recent samples fall.
    fn observe_trending(&mut self, want: u32, now: u64, predict: &Predict, ttl_ms: u64) {
        self.observe(want, now);
        self.trend.push(want, now);
        let extra = self.trend.extra(now, predict);
        if extra > 0 {
            self.note_ahead(want.saturating_sub(extra), now, ttl_ms);
        }
    }

    /// Ask for `level` in advance for `ttl_ms` more feedback ms (the finest of
    /// the predictions still alive wins). Neither refreshes `last_seen`
    /// (a prediction is not a sighting: it must not keep a texture from being
    /// found unseen) nor `last_met` (it must not keep the measured level alive).
    fn note_ahead(&mut self, level: u32, now: u64, ttl_ms: u64) {
        let level = match self.ahead {
            Some(ahead) if now < ahead.until => ahead.level.min(level),
            _ => level,
        };
        self.ahead = Some(Ahead {
            level,
            until: now.saturating_add(ttl_ms),
        });
    }

    /// Forget a prediction that lapsed, or (`keep` false: the mode is off) any.
    /// True when [`Self::level`] changed.
    fn expire_ahead(&mut self, now: u64, keep: bool) -> bool {
        let before = self.level();
        if self.ahead.is_some_and(|ahead| !keep || now >= ahead.until) {
            self.ahead = None;
        }
        self.level() != before
    }

    /// Drop to a coarser level when no request has met the held one for
    /// `delay` ms: to the finest level the requests ask for, or to the coarse
    /// tier `coarse` when none has named the texture for `delay`. True when the
    /// target moved.
    fn expire(&mut self, coarse: u32, now: u64, delay: u64) -> bool {
        if now.saturating_sub(self.last_met) < delay {
            return false;
        }
        let next = if now.saturating_sub(self.last_seen) >= delay {
            coarse
        } else {
            self.coarser.unwrap_or(self.target)
        };
        if next > self.target {
            self.target = next;
            self.coarser = None;
            self.last_met = now;
            true
        } else {
            false
        }
    }
}

/// The demand for one device texture, and the stores' entries it covers.
struct DeviceDemand {
    demand: Demand,
    members: Vec<BoundKey>,
}

/// Time as the feedback of one device counts it: it advances by the wall time
/// between deliveries (at most `streaming.texture_feedback_max_step_ms`, 500 ms,
/// each), so a stream that stopped (a hidden or minimised viewport, a stalled
/// readback) stops it instead of letting every texture look unrequested.
#[derive(Default)]
struct FeedbackClock {
    ms: u64,
    last: Option<crate::clock::Instant>,
}

impl FeedbackClock {
    fn tick(&mut self, now: crate::clock::Instant, max_step_ms: u64) -> u64 {
        if let Some(last) = self.last {
            let step = now.duration_since(last).as_millis() as u64;
            self.ms += step.min(max_step_ms);
        }
        self.last = Some(now);
        self.ms
    }
}

/// A texture as `resident_slot_at` last put it in a scene's texture store:
/// what [`reconcile_detail`] needs to change its range. `level` is a belief
/// that says *whether to look*; what the slot holds is read from SceneDB
/// before anything is changed.
#[derive(Clone)]
struct BoundEntry {
    /// The image the component shows, when something still holds it.
    image: std::sync::Weak<Held>,
    /// Where it comes from, to make a handle again when `image` is gone while
    /// the store still shows the texture (its cooked forms are in SceneDB's
    /// derived-data cache).
    source: std::path::PathBuf,
    cap: u32,
    /// Its group's values: the floor and bias, refreshed when the groups change.
    values: GroupValues,
    width: u32,
    height: u32,
    id: AssetId,
    version: u64,
    usage: TextureUse,
    options: TextureOptions,
    /// The first level the texture was last known to hold (a real level of
    /// the texture: [`levels_dropped_for`] already applied).
    level: u32,
    /// The texture's handle in its store (SceneDB `texture_entry`): what rows hold. Its
    /// id names the texture to a demand, and its generation tells it from another
    /// texture the id may name later.
    handle: u32,
    /// Errors since it last changed.
    failures: u8,
    /// It is in its store's work queue.
    queued: bool,
    /// Whether its video memory was given back because no view has named it
    /// for a long time while the table was filling ([`VACANT`]); a view naming
    /// it again makes it [`REVIVE`] and it is bound again in the same slot.
    vacancy: u8,
}

/// [`BoundEntry::vacancy`]: the texture is in video memory (or on its way).
const RESIDENT: u8 = 0;
/// Its texture was dropped and its slot kept: material rows read the fallback.
const VACANT: u8 = 1;
/// A view named it again: it is brought back at the level demand holds.
const REVIVE: u8 = 2;

impl BoundEntry {
    fn handle(&self) -> LoadedTexture {
        let held = self.image.upgrade().unwrap_or_else(|| {
            Arc::new(Held {
                source: self.source.clone(),
                cap: self.cap,
                values: self.values,
                cooked: Default::default(),
                pinned: Default::default(),
            })
        });
        LoadedTexture {
            width: self.width,
            height: self.height,
            held,
        }
    }
}

/// The first level `entry` should hold now: the finest the detail bias and the
/// component's size limit allow, or what the demand for its device texture
/// (`demand`, over every scene) holds it at when that is coarser, made a level
/// the texture can start at. Demand only ever lowers it below what the budget
/// allows.
fn wanted_level(
    entry: &BoundEntry,
    bias: u32,
    features: wgpu::Features,
    demand: Option<u32>,
) -> u32 {
    let dimensions = (entry.width, entry.height);
    let format = upload_format(
        features,
        dimensions,
        entry.options,
        entry.usage,
        entry.values.normal_format,
    );
    let allowed = bias
        .saturating_add(entry.values.mip_bias)
        .saturating_add(entry.options.levels_to_drop(entry.width, entry.height));
    let want = demand.map_or(allowed, |target| allowed.max(target));
    levels_dropped_for(format, entry.width, entry.height, want)
}

/// The coarsest first level a demand may hold a texture at: the level whose
/// longest side is `coarse` texels (`streaming.coarse_texture_size`), so a
/// texture that was seen never falls below a recognisable picture. A `coarse`
/// of 0 means no floor of that kind: all but the last level.
fn coarse_level(width: u32, height: u32, coarse: u32) -> u32 {
    if coarse == 0 {
        return mip_level_count(width, height).saturating_sub(1);
    }
    let longest = width.max(height);
    let mut level = 0;
    while (longest >> (level + 1)) >= coarse {
        level += 1;
    }
    level
}

/// One texture store's share of the registry.
struct StoreState {
    store: std::sync::Weak<std::sync::RwLock<pulsar_scenedb::gpu::TextureStore>>,
    flags: Arc<StoreFlags>,
    /// The device the store is on (its address).
    device: usize,
    /// The bias generation the store was last brought to (`u64::MAX`: look again).
    generation: u64,
    /// Textures to change, in the order they were found.
    work: std::collections::VecDeque<BoundKey>,
    /// Reads of cooked forms started on the loader threads. A read holds its
    /// result until the texture takes it, so a small residency budget cannot
    /// evict it first.
    reading: std::collections::HashMap<BoundKey, pulsar_scenedb::Prefetch<CookedTexture>>,
    /// The texture each virtual id of the store names: where a demand, which arrives
    /// by id, finds its texture.
    ids: std::collections::HashMap<u32, BoundKey>,
}

#[derive(Default)]
struct BoundRegistry {
    entries: std::collections::HashMap<BoundKey, BoundEntry>,
    stores: std::collections::HashMap<usize, StoreState>,
    /// The demand for each device texture, merged over the stores showing it.
    demands: std::collections::HashMap<DeviceKey, DeviceDemand>,
    /// The feedback clock of each device.
    clocks: std::collections::HashMap<usize, FeedbackClock>,
    /// The devices an extrapolated feedback view has submitted for
    /// ([`submit_predicted`]): there the view modes use it, not the trend.
    view_feeds: std::collections::HashSet<usize>,
    binds: u32,
}

impl BoundRegistry {
    fn device_key(&self, key: &BoundKey) -> Option<DeviceKey> {
        Some((self.stores.get(&key.0)?.device, key.1, key.2))
    }

    /// The first level the demand for `key`'s device texture holds it at.
    fn demand_target_of(&self, key: &BoundKey) -> Option<u32> {
        let device_key = self.device_key(key)?;
        self.demands.get(&device_key).map(|d| d.demand.level())
    }

    /// Recompute which stores have a demand's textures: their timers are polled.
    fn refresh_demanded(&self) {
        for (address, state) in &self.stores {
            let demanded = self
                .demands
                .values()
                .any(|d| d.members.iter().any(|key| key.0 == *address));
            state
                .flags
                .demanded
                .store(demanded, AtomicOrdering::Relaxed);
        }
    }

    fn drop_store_flags(address: usize) {
        if let Ok(mut table) = flags_table().write() {
            table.remove(&address);
        }
    }

    /// Forget a store that is gone and every texture it held.
    fn forget_store(&mut self, address: usize) {
        self.stores.remove(&address);
        Self::drop_store_flags(address);
        self.entries.retain(|key, _| key.0 != address);
        for demand in self.demands.values_mut() {
            demand.members.retain(|key| key.0 != address);
        }
        self.demands.retain(|_, demand| !demand.members.is_empty());
        self.refresh_demanded();
    }

    fn forget_dead_stores(&mut self) {
        let dead: Vec<usize> = self
            .stores
            .iter()
            .filter(|(_, state)| state.store.strong_count() == 0)
            .map(|(address, _)| *address)
            .collect();
        for address in dead {
            self.forget_store(address);
        }
    }

    fn forget(&mut self, key: BoundKey) {
        let device_key = self.device_key(&key);
        if let Some(entry) = self.entries.remove(&key) {
            if let Some(device_key) = device_key {
                if let Some(demand) = self.demands.get_mut(&device_key) {
                    demand.members.retain(|member| *member != key);
                    if demand.members.is_empty() {
                        self.demands.remove(&device_key);
                    }
                }
                self.refresh_demanded();
            }
            if let Some(state) = self.stores.get_mut(&key.0) {
                state.reading.remove(&key);
                let id = pulsar_scenedb::gpu::texture_entry::handle_id(entry.handle);
                if state.ids.get(&id) == Some(&key) {
                    state.ids.remove(&id);
                }
            }
        }
    }

    /// Queue `key` for a change of range.
    fn push_work(&mut self, key: BoundKey) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if entry.queued {
            return;
        }
        entry.queued = true;
        if let Some(state) = self.stores.get_mut(&key.0) {
            state.work.push_back(key);
            state.flags.wake();
        }
    }

    /// Queue every store's entry for the device texture of `device_key`.
    fn push_members(&mut self, device_key: DeviceKey) {
        let members = self
            .demands
            .get(&device_key)
            .map(|demand| demand.members.clone())
            .unwrap_or_default();
        for key in members {
            self.push_work(key);
        }
    }

    /// Drop what the scenes let go of: stores that are gone, and textures
    /// whose store no longer holds a slot for them (released with their
    /// asset). One pass over the registry and the table.
    fn prune(&mut self) {
        self.forget_dead_stores();
        let Ok(table) = shared_textures::table() else {
            return;
        };
        self.entries.retain(|key, _| table.slots.contains_key(key));
        drop(table);
        let entries = &self.entries;
        for state in self.stores.values_mut() {
            state.work.retain(|key| entries.contains_key(key));
            state.reading.retain(|key, _| entries.contains_key(key));
            state.ids.retain(|id, key| {
                entries.get(key).is_some_and(|entry| {
                    pulsar_scenedb::gpu::texture_entry::handle_id(entry.handle) == *id
                })
            });
        }
        for demand in self.demands.values_mut() {
            demand.members.retain(|key| entries.contains_key(key));
        }
        self.demands.retain(|_, demand| !demand.members.is_empty());
        self.refresh_demanded();
    }

    /// Whether `address`'s store has been looked at for `generation` and has
    /// nothing left to do.
    fn quiescent(&self, address: usize, generation: u64) -> bool {
        self.stores.get(&address).is_none_or(|state| {
            state.generation == generation && state.work.is_empty() && state.reading.is_empty()
        })
    }

    /// Mark `address`'s store idle at `generation` when it is quiescent.
    fn settle(&self, address: usize, generation: u64) {
        if let Some(state) = self.stores.get(&address)
            && self.quiescent(address, generation)
        {
            state
                .flags
                .idle_generation
                .store(generation, AtomicOrdering::Release);
            state
                .flags
                .work_pending
                .store(false, AtomicOrdering::Release);
        }
    }
}

/// The textures bound to scenes. Static: bound from component derives, which
/// have no engine context, and read by the frame thread's [`reconcile_detail`].
fn bound_registry() -> &'static std::sync::Mutex<BoundRegistry> {
    static BOUND: std::sync::OnceLock<std::sync::Mutex<BoundRegistry>> = std::sync::OnceLock::new();
    BOUND.get_or_init(Default::default)
}

/// The image a texture handle names now ([`bound_image`]).
pub struct BoundTextureImage {
    pub image: LoadedTexture,
    pub asset: AssetId,
    /// Changes with the image's texels: another version of the file, or the
    /// full size after the coarse first one.
    pub version: u64,
    /// Whether this is the texture at its full size, not the coarse version
    /// shown while that loads ([`coarse_texture_size`]).
    pub full: bool,
}

/// The image `handle` (a texture handle a material row holds) shows in
/// `mirror`'s texture store. `None` for a handle nothing holds any more and
/// for a texture held tiled.
pub fn bound_image(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    handle: u32,
) -> Option<BoundTextureImage> {
    let address = store_address(&mirror.texture_store()?);
    let registry = bound_registry().lock().ok()?;
    let id = pulsar_scenedb::gpu::texture_entry::handle_id(handle);
    let key = registry.stores.get(&address)?.ids.get(&id)?;
    let entry = registry.entries.get(key).filter(|e| e.handle == handle)?;
    Some(BoundTextureImage {
        image: entry.handle(),
        asset: entry.id,
        version: entry.version,
        full: entry.cap == entry.values.max_size,
    })
}

/// Counts the images bound since the process started: while it stands still,
/// [`bound_image`] answers as before.
pub fn images_bound() -> u32 {
    bound_registry().lock().map_or(0, |registry| registry.binds)
}

fn store_address(store: &Arc<std::sync::RwLock<pulsar_scenedb::gpu::TextureStore>>) -> usize {
    Arc::as_ptr(store) as *const () as usize
}

fn device_address(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle) -> usize {
    Arc::as_ptr(&mirror.store().device_arc()) as *const () as usize
}

/// The first level the demand for `(id, variant)` holds the texture at on
/// `mirror`'s device, when any view has asked.
fn demand_target(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    id: AssetId,
    variant: u64,
) -> Option<u32> {
    let device = device_address(mirror);
    let registry = bound_registry().lock().ok()?;
    registry
        .demands
        .get(&(device, id, variant))
        .map(|demand| demand.demand.level())
}

/// Record that `image` holds `slot` in `mirror`'s texture store, requested as
/// `request`; `started_generation` is the bias generation the request was made
/// under. One lock and one map write: a bind pays no more, and every
/// [`PRUNE_EVERY`]th bind sweeps the registry.
fn note_bound(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    request: TextureRequest,
    image: &LoadedTexture,
    usage: TextureUse,
    options: TextureOptions,
    handle: u32,
    started_generation: u64,
) {
    use pulsar_scenedb::gpu::texture_entry::handle_id;
    use std::collections::hash_map::Entry;
    let Some(store) = mirror.texture_store() else {
        return;
    };
    let address = store_address(&store);
    let Ok(mut guard) = bound_registry().lock() else {
        return;
    };
    let registry = &mut *guard;
    // An address a dropped store had can be handed to a new one: what the old
    // one held is not the new one's.
    if registry
        .stores
        .get(&address)
        .is_some_and(|state| state.store.strong_count() == 0)
    {
        registry.forget_store(address);
    }
    let device = device_address(mirror);
    let state = registry.stores.entry(address).or_insert_with(|| {
        let flags = Arc::new(StoreFlags::new());
        if let Ok(mut table) = flags_table().write() {
            table.insert(address, flags.clone());
        }
        let gpu = mirror.store().device_arc();
        crate::texture_slots::note_store(&store);
        // The settings watch exists from the first bind on, so a change of one is seen by the idle check.
        let _ = crate::texture_policy::current();
        crate::texture_groups::note_device(gpu.features(), &gpu.limits());
        StoreState {
            store: Arc::downgrade(&store),
            flags,
            device,
            generation: crate::texture_detail::bias_generation(),
            work: Default::default(),
            reading: Default::default(),
            ids: Default::default(),
        }
    });
    if crate::texture_detail::bias_generation() != started_generation {
        // Requested under a bias that has moved since: look at this store again.
        state.generation = u64::MAX;
        state.flags.wake();
    }
    let key = (address, request.asset, request.variant);
    let mut is_new = false;
    match registry.entries.entry(key) {
        Entry::Occupied(mut occupied) => {
            let entry = occupied.get_mut();
            if entry.handle != handle {
                // SceneDB keeps a variant's handle for as long as the store holds
                // it, through trim, grow, eviction and revival; if it ever differs, the
                // texture was released and made again, and the old id is another
                // texture's to the demand.
                tracing::warn!(
                    "texture {:032x} changed handle from {:#x} to {:#x}",
                    request.asset.0,
                    entry.handle,
                    handle
                );
                state.ids.remove(&handle_id(entry.handle));
                entry.handle = handle;
                state.ids.insert(handle_id(handle), key);
            }
            entry.image = Arc::downgrade(&image.held);
            // What the image now bound is (a coarse first version replaced by
            // the full one changes its cap and size together).
            entry.source = image.held.source.clone();
            entry.cap = image.held.cap;
            entry.values = image.held.values;
            entry.width = image.width;
            entry.height = image.height;
            let same_revision = entry.version == request.revision;
            entry.version = request.revision;
            entry.usage = usage;
            entry.options = options;
            // What the texture holds: a request for a coarser level than it
            // has is a hit and changes nothing, so the level held is the finer
            // of the two, unless the texels are another revision's (then it is
            // what was just made).
            entry.level = if same_revision && entry.vacancy == RESIDENT {
                entry.level.min(request.first_level)
            } else {
                request.first_level
            };
            // Bound again: it has a texture (or an upload for one) in its slot.
            entry.vacancy = RESIDENT;
            entry.failures = 0;
        }
        Entry::Vacant(vacant) => {
            is_new = true;
            state.ids.insert(handle_id(handle), key);
            vacant.insert(BoundEntry {
                image: Arc::downgrade(&image.held),
                source: image.held.source.clone(),
                cap: image.held.cap,
                values: image.held.values,
                width: image.width,
                height: image.height,
                id: request.asset,
                version: request.revision,
                usage,
                options,
                level: request.first_level,
                handle,
                failures: 0,
                queued: false,
                vacancy: RESIDENT,
            });
        }
    }
    crate::texture_slots::note_bound(address, &image.held.source.to_string_lossy());
    if is_new {
        // A new store showing a device texture some view already asked about:
        // it is covered by that demand.
        let device_key = (device, request.asset, request.variant);
        if let Some(demand) = registry.demands.get_mut(&device_key) {
            if !demand.members.contains(&key) {
                demand.members.push(key);
            }
            registry.refresh_demanded();
        }
    }
    registry.binds = registry.binds.wrapping_add(1);
    if registry.binds % PRUNE_EVERY == 0 {
        registry.prune();
    }
}

/// What one [`reconcile_detail_within`] call may spend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailBudget {
    /// Most textures changed or waited on in one call (0 = no limit). A
    /// texture that needs nothing (released, already as wanted, or waiting for
    /// its upload) costs no budget. It is also how many cooked-form reads may be
    /// in flight; with no limit that is `streaming.texture_read_ahead`.
    pub textures: usize,
    /// Wall time after which no further texture starts.
    pub time: Option<std::time::Duration>,
}

/// What a [`reconcile_detail_within`] call did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetailReport {
    /// Textures that got a finer range than they held: a new texture over the
    /// wider range takes the same slot when its upload is whole.
    pub grown: usize,
    /// Textures that dropped their finest levels.
    pub trimmed: usize,
    /// Textures whose cooked form is not in memory: its read runs (or started)
    /// on the loader threads and the texture is looked at again on a later call.
    pub waiting: usize,
    /// Textures that could not change yet because an upload for them is in
    /// flight; they are looked at again on a later call, behind the others.
    pub busy: usize,
    /// Textures still to change in this store.
    pub remaining: usize,
}

/// The policy generation the detail bias was last balanced at.
static BUDGET_APPLIED: AtomicU64 = AtomicU64::new(0);

/// A change of the streaming settings moves the detail bias at once: the budget
/// (`texture_vram_budget_mb`), its dead band and its ceiling take effect within a
/// frame, not at the next texture that is published. The bias follows what the
/// textures would take in full ([`crate::texture_detail`]). Nothing runs when the
/// settings are as they were.
fn apply_budget_change() {
    let generation = crate::texture_policy::generation();
    if BUDGET_APPLIED.swap(generation, AtomicOrdering::AcqRel) != generation {
        crate::texture_detail::rebalance(crate::texture_detail::live_native_bytes());
    }
}

/// Set the detail bias by hand, in a test. A settings change nobody has applied
/// yet (another test's, or one restored when it ended) is applied first: left to
/// the next reconcile, it would put the bias back where the budget wants it. A
/// budget the test itself set afterwards is applied as it is in use. Textures an
/// earlier test released do not count as a release either.
#[cfg(test)]
pub(crate) fn pin_detail_bias(bias: u32) {
    let _ = crate::texture_policy::current();
    apply_budget_change();
    crate::texture_detail::note_balanced();
    crate::texture_detail::set_detail_bias(bias);
}

/// The frame's asset-binding budget from `policy`: `streaming.asset_bind_max_per_frame`
/// textures and `streaming.asset_bind_budget_ms`, each 0 for no limit.
fn frame_budget(policy: &StreamingPolicy) -> DetailBudget {
    DetailBudget {
        textures: policy.asset_bind_max_per_frame as usize,
        time: (policy.asset_bind_budget_ms > 0)
            .then(|| std::time::Duration::from_millis(policy.asset_bind_budget_ms)),
    }
}

/// Whether `address`'s store has nothing to do. A change of the texture streaming
/// settings is looked at first (one atomic load when nothing changed): one that
/// alters a value moves the detail generation, so the store is not idle.
fn store_is_idle_now(address: usize) -> bool {
    if crate::texture_policy::changed() {
        let _ = crate::texture_policy::current();
    }
    store_is_idle(address)
}

/// [`reconcile_detail_within`] with the frame's asset-binding budget:
/// `streaming.asset_bind_max_per_frame` textures and
/// `streaming.asset_bind_budget_ms`, each 0 for no limit. Call it on the frame
/// thread, with the scene's mirror, from the asset pump.
///
/// Cost when nothing changed, which is nearly always: one read lock on a table
/// of per-store flags and a few atomic loads, with no registry lock and no
/// setting read. A change of the detail bias, a texture of this store waiting
/// for a change, or a due demand timer (while a demand has textures in this
/// store, every [`crate::texture_demand::SCAN_INTERVAL`]) makes a call do more.
/// A store nothing pumps does not make another's calls cost more. While the budget
/// has levels dropped, the totals are also read a few times a second, so detail
/// comes back when textures are released or another scene closes
/// (`texture_detail::rebalance_after_release`).
///
/// The budget is per call. A caller that pumps one scene once per viewport
/// spends it once per viewport; the upload backlog limit (see
/// [`reconcile_detail_within`]) keeps the total in step with the upload budget.
pub fn reconcile_detail(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle) -> DetailReport {
    // The tiles views asked for, whatever the whole-level textures are doing (free without any).
    crate::texture_tiles::advance(mirror);
    crate::texture_detail::rebalance_after_release(clock_ms());
    let Some(store) = mirror.texture_store() else {
        return DetailReport::default();
    };
    if store_is_idle_now(store_address(&store)) {
        return DetailReport::default();
    }
    reconcile_detail_within(mirror, frame_budget(&crate::texture_policy::current()))
}

/// Bring the textures bound to `mirror`'s scene to the range they should hold:
/// the finest the detail bias ([`crate::texture_detail`]) and the component's
/// size limit allow, or what the views' demand
/// ([`crate::texture_demand`]), merged over every scene showing the texture,
/// holds them at when that is coarser.
///
/// What a slot holds is read from SceneDB before anything is changed; the
/// registry's own record of it only says where to look.
///
/// - A **trim** (the bias rose, or a demand expired) is SceneDB's `trim`: a
///   texture over the smaller range made by copying on the GPU, no cooked form
///   needed. It is device-wide: every scene's slot gets the smaller texture.
/// - A **grow** (the bias fell, or a view needs more) is an `acquire` over the
///   wider range, staged: the levels already resident are copied on the GPU,
///   the new ones uploaded under the frame's upload budgets
///   (`World::advance_texture_uploads`). The slot never changes; the old copy
///   stays bound until the new one is whole.
///
/// The frame thread never waits here, and no step scans more than it spends:
/// - a grow whose cooked form is not in memory starts a read on the loader
///   threads (at most `budget.textures` at once, each holding its result until
///   the texture takes it, so a small residency budget cannot evict them in a
///   loop) and is taken up on a later call;
/// - at most `budget.textures` textures are changed or waited on, and no more
///   are started past `budget.time`;
/// - a texture whose upload is in flight is left alone until it is whole
///   ([`DetailReport::busy`]); it costs no budget and goes to the back of the
///   queue;
/// - a texture the scene no longer holds is a hash lookup and is forgotten;
/// - no more are queued while the upload queue holds more than one frame of
///   `streaming.texture_upload_budget_kb` (0 lifts that), so the work stays a
///   frame ahead of the uploader and transient video memory stays bounded;
/// - an error is tried again on later calls up to `streaming.texture_load_retries`
///   (3) times, then
///   logged, and the texture stays as it is until its component binds it again.
pub fn reconcile_detail_within(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    budget: DetailBudget,
) -> DetailReport {
    let mut report = DetailReport::default();
    let Some(store) = mirror.texture_store() else {
        return report;
    };
    let address = store_address(&store);
    if store_is_idle_now(address) {
        return report;
    }
    let policy = crate::texture_policy::current();
    apply_budget_change();
    // A change of the texture groups reaches the entries first, with no registry
    // lock held while the settings are read.
    refresh_group_values();
    let generation = crate::texture_detail::bias_generation();
    let bias = crate::texture_detail::detail_bias();
    let features = mirror.store().device_arc().features();

    // What is to change: found again when the bias changed, and when a demand
    // timer expires.
    let unseen: Vec<BoundKey>;
    {
        let Ok(mut guard) = bound_registry().lock() else {
            return report;
        };
        let registry = &mut *guard;
        registry.forget_dead_stores();
        let seen = registry.stores.get(&address).map(|state| state.generation);
        if seen.is_some_and(|seen| seen != generation) {
            registry.prune();
            // Demand streaming switched off (`streaming.texture_demand_enabled`):
            // what demand holds goes, and so does the memory eviction gave back, so
            // every texture is at the level the budget allows. Nothing submits a
            // demand while it is off, so none comes back until it is on again.
            let mut revive: Vec<BoundKey> = Vec::new();
            if !policy.demand_enabled {
                if !registry.demands.is_empty() {
                    registry.demands.clear();
                    registry.refresh_demanded();
                }
                for (key, entry) in registry.entries.iter_mut() {
                    if key.0 == address && entry.vacancy == VACANT {
                        entry.vacancy = REVIVE;
                        revive.push(*key);
                    }
                }
            }
            #[expect(
                clippy::needless_collect,
                reason = "the loop changes the registry the filter reads"
            )]
            let stale: Vec<BoundKey> = registry
                .entries
                .iter()
                .filter(|(key, entry)| {
                    key.0 == address
                        && entry.vacancy == RESIDENT
                        && wanted_level(entry, bias, features, registry.demand_target_of(key))
                            != entry.level
                })
                .map(|(key, _)| *key)
                .collect();
            if let Some(state) = registry.stores.get_mut(&address) {
                state.generation = generation;
            }
            for key in stale.into_iter().chain(revive) {
                registry.push_work(key);
            }
        }
        unseen = scan_demand(registry, address, &policy);
        let busy = registry
            .stores
            .get(&address)
            .is_some_and(|state| !state.work.is_empty() || !state.reading.is_empty());
        if !busy && unseen.is_empty() {
            registry.settle(address, generation);
            return report;
        }
    }
    // Textures no view has named for a long time give their video memory back
    // while the video memory budget is under pressure. SceneDB is called with
    // no registry lock held.
    if !unseen.is_empty() {
        evict_unseen(mirror, &unseen, &policy);
        if let Ok(registry) = bound_registry().lock() {
            let idle = registry
                .stores
                .get(&address)
                .is_none_or(|state| state.work.is_empty() && state.reading.is_empty());
            if idle {
                registry.settle(address, generation);
                return report;
            }
        }
    }

    profiling::profile_scope!("Texture::reconcile_detail");
    let started = crate::clock::Instant::now();
    let ahead = if budget.textures == 0 {
        policy.read_ahead
    } else {
        budget.textures
    };
    let attempts = bound_registry()
        .lock()
        .ok()
        .and_then(|registry| registry.stores.get(&address).map(|state| state.work.len()))
        .unwrap_or(0);
    let mut spent = 0usize;

    // Look at this texture again on a later call.
    let requeue = |key: BoundKey| {
        if let Ok(mut registry) = bound_registry().lock() {
            registry.push_work(key);
        }
    };
    // An error: try again later, or give up on this texture.
    let retries = policy.load_retries;
    let fail = |key: BoundKey, error: &str| {
        let Ok(mut registry) = bound_registry().lock() else {
            return;
        };
        let Some(entry) = registry.entries.get_mut(&key) else {
            return;
        };
        entry.failures = entry.failures.saturating_add(1);
        if u32::from(entry.failures) < retries {
            registry.push_work(key);
        } else {
            tracing::warn!(
                "texture {:032x} stays as it is after {retries} tries: {error}",
                key.1.0
            );
            registry.forget(key);
        }
    };
    let set_level = |key: BoundKey, level: u32| {
        if let Ok(mut registry) = bound_registry().lock()
            && let Some(entry) = registry.entries.get_mut(&key)
        {
            entry.level = level;
            entry.failures = 0;
        }
    };

    for _ in 0..attempts {
        if (budget.textures != 0 && spent >= budget.textures)
            || budget.time.is_some_and(|limit| started.elapsed() >= limit)
        {
            break;
        }
        if arrival::upload_queue_full(&store, &policy) {
            break;
        }
        // The next texture to change; no lock is held while it is worked on.
        let popped = {
            let Ok(mut guard) = bound_registry().lock() else {
                break;
            };
            let registry = &mut *guard;
            let Some(key) = registry
                .stores
                .get_mut(&address)
                .and_then(|state| state.work.pop_front())
            else {
                break;
            };
            let demand = registry.demand_target_of(&key);
            registry.entries.get_mut(&key).map(|entry| {
                entry.queued = false;
                (key, entry.clone(), demand)
            })
        };
        let Some((key, bound, demand)) = popped else {
            continue;
        };
        let wanted = wanted_level(&bound, bias, features, demand);

        // What the slot holds, from SceneDB: the registry's level only said to
        // look. Nothing held (the scene let go of it, released with its asset)
        // is forgotten; a vacated texture has nothing to change.
        let Some(held) = shared_textures::residency(mirror, bound.id, key.2) else {
            if let Ok(mut registry) = bound_registry().lock() {
                registry.forget(key);
            }
            continue;
        };
        // An upload for the slot in flight is left to finish, whichever way the
        // texture is going. For a grow, SceneDB would cancel it only for a
        // request two levels finer, and the work done so far is not thrown away
        // for a level. For a trim, the texture that is resident now is not the
        // one that is about to take the slot: it would be found already coarse
        // enough and the finer one would land afterwards.
        if held.pending_first_level.is_some() {
            report.busy += 1;
            requeue(key);
            continue;
        }
        // A texture whose memory was given back has nothing to change until a
        // view names it again; then it is a grow from nothing.
        let resident = match held.first_level {
            Some(level) => level,
            None if bound.vacancy == REVIVE => u32::MAX,
            None => {
                drop_read(address, &key);
                // Recorded as looked at: a level left differing from the one
                // wanted is queued again by every feedback, and queued work
                // keeps a still view drawing.
                set_level(key, wanted);
                continue;
            }
        };
        if resident == wanted {
            set_level(key, resident);
            drop_read(address, &key);
            continue;
        }

        if wanted > resident {
            // Trim: nothing is made, the finest levels are dropped, in every
            // scene's slot.
            drop_read(address, &key);
            spent += 1;
            match shared_textures::trim(mirror, bound.id, key.2, wanted) {
                Ok(TrimOutcome::Busy) => {
                    report.busy += 1;
                    requeue(key);
                }
                Ok(TrimOutcome::Trimmed { .. }) => {
                    report.trimmed += 1;
                    set_level(key, wanted);
                }
                // Already as coarse, or nothing resident: what the slot holds
                // is what it holds, whatever was asked.
                Ok(
                    TrimOutcome::Unchanged
                    | TrimOutcome::NotResident
                    | TrimOutcome::NotBlockAligned,
                ) => set_level(key, resident),
                Err(error) => fail(key, &format!("{error:?}")),
            }
            continue;
        }

        // Grow.
        let image = bound.handle();
        let format = upload_format(
            features,
            (bound.width, bound.height),
            bound.options,
            bound.usage,
            bound.values.normal_format,
        );
        let mut cooked = image.resident_cooked(format, bound.usage);
        if cooked.is_some() {
            // In memory after all (or again): a read still held for it is spent,
            // and must not fill the read-ahead for good.
            if let Ok(mut registry) = bound_registry().lock()
                && let Some(state) = registry.stores.get_mut(&address)
            {
                state.reading.remove(&key);
            }
        } else {
            // A read started earlier, finished: its result is held by it.
            let read = {
                let Ok(mut registry) = bound_registry().lock() else {
                    break;
                };
                let Some(state) = registry.stores.get_mut(&address) else {
                    break;
                };
                match state.reading.get(&key).map(|read| read.is_ready()) {
                    Some(true) => Some(state.reading.remove(&key)),
                    Some(false) => None,
                    None => {
                        if state.reading.len() < ahead {
                            state
                                .reading
                                .insert(key, image.prefetch_for(format, bound.usage));
                        }
                        None
                    }
                }
            };
            if let Some(Some(read)) = read {
                // Ready: this returns at once.
                match read.wait() {
                    Ok(done) => cooked = Some(done),
                    Err(error) => {
                        spent += 1;
                        fail(key, &error);
                        continue;
                    }
                }
            }
        }
        spent += 1;
        let Some(cooked) = cooked else {
            report.waiting += 1;
            requeue(key);
            continue;
        };
        // Hold the cooked form for the upload, so nothing evicts it between
        // here and the read in the producer.
        image.pin(format, bound.usage, cooked);
        match resident_slot_at(
            bound.id,
            bound.version,
            &image,
            bound.usage,
            bound.options,
            mirror,
            TextureUpload::Staged,
            Some(wanted),
        ) {
            Ok(_) => report.grown += 1,
            Err(error) => {
                image.unpin(bound.usage);
                fail(key, &error.message);
            }
        }
    }
    if let Ok(registry) = bound_registry().lock() {
        report.remaining = registry
            .stores
            .get(&address)
            .map_or(0, |state| state.work.len());
        registry.settle(address, crate::texture_detail::bias_generation());
    }
    report
}

/// The demand timers: how long a held level goes unrequested before it is
/// trimmed (`streaming.texture_demand_shrink_delay_ms`), how often they are
/// polled (`texture_demand_scan_interval_ms`) and how long a texture no view
/// names goes before it counts as unseen (`texture_evict_unseen_seconds`), all
/// in ms; shortened in tests that would otherwise wait seconds.
struct DemandTiming {
    delay: u64,
    interval: u64,
    unseen: u64,
}

fn demand_timing(policy: &StreamingPolicy) -> DemandTiming {
    #[cfg(test)]
    {
        let ms = TEST_TIMING_MS.load(AtomicOrdering::Relaxed);
        if ms != 0 {
            return DemandTiming {
                delay: ms,
                interval: (ms / 4).max(1),
                unseen: ms * 15,
            };
        }
    }
    DemandTiming {
        delay: policy.demand_shrink_delay_ms,
        interval: policy.demand_scan_interval_ms,
        unseen: policy.evict_unseen_seconds.saturating_mul(1000),
    }
}

/// A test's shortened [`SHRINK_DELAY`] in milliseconds (0: the real one).
#[cfg(test)]
static TEST_TIMING_MS: AtomicU64 = AtomicU64::new(0);

/// Poll the demand timers of the device textures `address`'s store shows when
/// they are due, and queue every scene's entry for those whose held level no
/// request has met for `streaming.texture_demand_shrink_delay_ms` of feedback time. A device whose
/// feedback stopped does not advance, so nothing of it expires.
///
/// Returns the textures of this store that no request has named for
/// `streaming.texture_evict_unseen_seconds` (one key per asset and variant, still
/// resident): the candidates of [`evict_unseen`]. A texture some view once
/// named and none has since is *unseen*; one no view ever named is not known
/// to be (the feedback may not be running) and is never a candidate.
fn scan_demand(
    registry: &mut BoundRegistry,
    address: usize,
    policy: &StreamingPolicy,
) -> Vec<BoundKey> {
    let Some(state) = registry.stores.get(&address) else {
        return Vec::new();
    };
    if !state.flags.demanded.load(AtomicOrdering::Relaxed) {
        return Vec::new();
    }
    let timing = demand_timing(policy);
    let (delay, interval) = (timing.delay, timing.interval);
    let now_ms = clock_ms();
    if state.flags.next_scan_ms.load(AtomicOrdering::Relaxed) > now_ms {
        return Vec::new();
    }
    state
        .flags
        .next_scan_ms
        .store(now_ms + interval, AtomicOrdering::Relaxed);
    let device = state.device;
    let feedback_ms = registry.clocks.get(&device).map_or(0, |clock| clock.ms);
    let mut changed = Vec::new();
    // (feedback time a request last named it, key): the coldest are given back first.
    let mut unseen: Vec<(u64, BoundKey)> = Vec::new();
    for (device_key, demand) in registry.demands.iter_mut() {
        if device_key.0 != device || !demand.members.iter().any(|key| key.0 == address) {
            continue;
        }
        if policy.evict_unseen
            && feedback_ms.saturating_sub(demand.demand.last_seen) >= timing.unseen
        {
            unseen.extend(
                demand
                    .members
                    .iter()
                    .filter(|key| {
                        key.0 == address
                            && registry
                                .entries
                                .get(key)
                                .is_some_and(|entry| entry.vacancy == RESIDENT)
                    })
                    .map(|key| (demand.demand.last_seen, *key)),
            );
        }
        let Some(entry) = demand
            .members
            .first()
            .and_then(|key| registry.entries.get(key))
        else {
            continue;
        };
        let level = coarse_level(
            entry.width,
            entry.height,
            entry.values.min_resident_mip_size,
        );
        // A prediction lapses on its own (sooner than a measured level does),
        // or at once when the mode was turned off.
        let lapsed = demand.demand.expire_ahead(
            feedback_ms,
            policy.demand_prediction != DemandPrediction::Off,
        );
        if demand.demand.expire(level, feedback_ms, delay) || lapsed {
            changed.push(*device_key);
        }
    }
    for device_key in changed {
        registry.push_members(device_key);
    }
    unseen.sort_by_key(|(last_seen, _)| *last_seen);
    unseen.into_iter().map(|(_, key)| key).collect()
}

/// What the views have asked of every texture that has a demand: the finest
/// level any device's demand holds it at and the feedback time since a request
/// last named it, by (asset, variant). One registry lock, taken and released
/// before the caller does anything else (never with SceneDB's table held).
pub(crate) fn demands() -> std::collections::HashMap<(AssetId, u64), crate::texture_report::Demanded>
{
    let mut out: std::collections::HashMap<(AssetId, u64), crate::texture_report::Demanded> =
        std::collections::HashMap::new();
    let Ok(registry) = bound_registry().lock() else {
        return out;
    };
    for ((device, asset, variant), record) in &registry.demands {
        let now = registry.clocks.get(device).map_or(0, |clock| clock.ms);
        let seen = crate::texture_report::Demanded {
            level: record.demand.level(),
            age_ms: now.saturating_sub(record.demand.last_seen),
            predicted: record.demand.is_predicted(),
        };
        out.entry((*asset, *variant))
            .and_modify(|known| {
                // The finest level wins; it is a prediction only while no
                // device holds that level through a measurement.
                known.predicted = match seen.level.cmp(&known.level) {
                    std::cmp::Ordering::Less => seen.predicted,
                    std::cmp::Ordering::Equal => known.predicted && seen.predicted,
                    std::cmp::Ordering::Greater => known.predicted,
                };
                known.level = known.level.min(seen.level);
                known.age_ms = known.age_ms.min(seen.age_ms);
            })
            .or_insert(seen);
    }
    out
}

/// The first level a measurement of `needed_mip` asks a texture to hold:
/// `margin` levels finer than measured (`streaming.texture_demand_margin_levels`,
/// 1), so the camera moving does not catch it short, no coarser than its floor.
fn demand_want(needed_mip: u8, margin: u32, floor: u32) -> u32 {
    u32::from(needed_mip).saturating_sub(margin).min(floor)
}

/// Whether textures that would take `native` bytes in full against `budget`
/// bytes are under pressure: at least `percent` of it (`0`: any use of a budget).
/// No budget is no pressure.
fn under_pressure(native: u64, budget: u64, percent: u32) -> bool {
    budget != 0 && u128::from(native) * 100 >= u128::from(budget) * u128::from(percent)
}

/// Give the video memory of the unseen variants `candidates` (coldest first) back,
/// one variant at a time (`evict_variant`: the same image sampled as another use is
/// judged on its own). A vacated texture frees its **physical slot** at once, for
/// another texture to take, and keeps its virtual id: rows holding its handle read the
/// fallback until a view names it again, which revives it (a physical slot is taken
/// then, maybe another) with no row touched. A texture is marked vacant only when
/// SceneDB actually vacated one.
///
/// Two pressures call for it, either one enough:
///
/// - video memory: textures that would take `streaming.texture_evict_budget_percent`
///   (75) of `streaming.texture_vram_budget_mb` in full (no budget, no such pressure);
/// - the physical table: it is `streaming.texture_slots_warn_percent` full
///   ([`physical_pressure`]). Ids are not scarce, bound textures are, and eviction is
///   what gives a slot back, so it runs whether or not video memory is short; it stops
///   once the table is below the warning line again.
fn evict_unseen(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    candidates: &[BoundKey],
    policy: &StreamingPolicy,
) {
    if !policy.evict_unseen {
        return;
    }
    let budget = policy.texture_vram_budget_mb * 1024 * 1024;
    // What the textures would take in full (the number the detail bias follows):
    // demand already holds the far ones coarse, so resident bytes say little.
    let memory_pressure = budget != 0
        && under_pressure(
            shared_textures::totals().native_bytes,
            budget,
            policy.evict_budget_percent,
        );
    if !memory_pressure && !physical_pressure(mirror, policy.slots_warn_percent) {
        return;
    }
    for key in candidates {
        if shared_textures::evict_variant(mirror, key.1, key.2) == 0 {
            continue;
        }
        tracing::debug!(
            "texture {:032x} unseen for a long time: its video memory and physical slot are given back",
            key.1.0
        );
        if let Ok(mut registry) = bound_registry().lock()
            && let Some(entry) = registry.entries.get_mut(key)
        {
            entry.vacancy = VACANT;
        }
        if !memory_pressure && !physical_pressure(mirror, policy.slots_warn_percent) {
            break;
        }
    }
}

/// Whether `mirror`'s store has `warn_percent` or more of its physical slots taken
/// (a slot held for an upload in flight counts, a vacated texture's does not). A
/// store being written right now (the frame thread holds it) reads as no pressure:
/// the next frame asks again.
fn physical_pressure(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle, warn_percent: u32) -> bool {
    let Some(store) = mirror.texture_store() else {
        return false;
    };
    let Ok(store) = store.try_read() else {
        return false;
    };
    let capacity = u64::from(store.slot_capacity());
    capacity > 0 && u64::from(store.slots_in_use()) * 100 >= capacity * u64::from(warn_percent)
}

/// The texture groups' generation the bound entries' values were read at.
static GROUPS_APPLIED: AtomicU64 = AtomicU64::new(0);

/// A change of the texture groups (the preset, a group's keys, the overrides
/// file, a component's claim) reaches textures already bound: their floor and
/// bias are read again, only for entries whose resolved values changed. The
/// settings are read with no registry lock held. A texture's size is what it
/// was loaded at: when the groups now ask for another, the source is reported
/// stale ([`crate::texture_groups::StaleCursor`]) for the host to reload.
fn refresh_group_values() {
    let generation = crate::texture_groups::generation();
    if GROUPS_APPLIED.swap(generation, AtomicOrdering::AcqRel) == generation {
        return;
    }
    let sources: Vec<(BoundKey, String)> = match bound_registry().lock() {
        Ok(registry) => registry
            .entries
            .iter()
            .map(|(key, entry)| (*key, entry.source.to_string_lossy().into_owned()))
            .collect(),
        Err(_) => return,
    };
    let mut resolved: std::collections::HashMap<&str, crate::texture_groups::Resolved> =
        std::collections::HashMap::new();
    for (_, source) in &sources {
        resolved
            .entry(source.as_str())
            .or_insert_with(|| source_resolved_with(source, None));
    }
    let Ok(mut guard) = bound_registry().lock() else {
        return;
    };
    let registry = &mut *guard;
    // The sampler classes to write once the registry is released (a store's lock is never
    // taken under it).
    let mut classes = Vec::new();
    for (key, source) in &sources {
        let Some(entry) = registry.entries.get_mut(key) else {
            continue;
        };
        let (now, class) = {
            let resolved = resolved[source.as_str()];
            (resolved.values, resolved.sampler_class)
        };
        if let Some(state) = registry.stores.get(&key.0) {
            classes.push((state.store.clone(), entry.handle, class));
        }
        // Like its size, a texture's normal format is what it was loaded in: the
        // variant (so the handle) and the cook follow it. A group that now asks
        // for another reports the source stale, and the host loads it again.
        if now.max_size != entry.values.max_size || now.normal_format != entry.values.normal_format
        {
            crate::texture_groups::note_stale_source(source);
            if let Ok(mut set) = resizing().lock() {
                set.insert(source.clone());
            }
        } else if let Ok(mut set) = resizing().lock()
            && !set.is_empty()
        {
            set.remove(source);
        }
        let next = GroupValues {
            max_size: entry.values.max_size,
            normal_format: entry.values.normal_format,
            ..now
        };
        if next != entry.values {
            entry.values = next;
        }
    }
    drop(guard);
    for (store, handle, class) in classes {
        if let Some(store) = store.upgrade() {
            note_entry_sampler(&store, handle, class);
        }
    }
}

/// [`crate::texture_demand::delivered`]: a frame of feedback arrived on
/// `mirror`'s device, whether or not it named any texture. Advances the
/// device's feedback clock.
pub(crate) fn feedback_delivered(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle) {
    let policy = crate::texture_policy::current();
    if !policy.demand_enabled {
        return;
    }
    let device = device_address(mirror);
    if let Ok(mut registry) = bound_registry().lock() {
        registry
            .clocks
            .entry(device)
            .or_default()
            .tick(crate::clock::Instant::now(), policy.feedback_max_step_ms);
    }
}

/// The trend predictor's numbers for a device, or `None` when no trend is
/// asked for there: prediction off, a boost of 0 levels, or `camera_view` on a
/// device an extrapolated view feeds (the view replaces the trend). The view
/// modes behave as `mip_trend` until the view exists.
fn trend_params(policy: &StreamingPolicy, view_feed: bool) -> Option<Predict> {
    let on = match policy.demand_prediction {
        DemandPrediction::Off => false,
        DemandPrediction::MipTrend | DemandPrediction::MipTrendAndView => true,
        DemandPrediction::CameraView => !view_feed,
    };
    (on && policy.predict_max_levels > 0).then_some(Predict {
        lead_ms: policy.predict_lead_ms,
        max_levels: policy.predict_max_levels,
        hysteresis_pct: policy.predict_hysteresis_pct,
    })
}

/// [`crate::texture_demand::submit`].
pub(crate) fn submit_demand(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    entries: &[DemandEntry],
) -> DemandReport {
    submit_entries(mirror, entries, false)
}

/// [`crate::texture_demand::submit_predicted`]: levels an extrapolated view
/// needs. Taken only by the modes that use such a view.
pub(crate) fn submit_predicted(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    entries: &[DemandEntry],
) -> DemandReport {
    submit_entries(mirror, entries, true)
}

/// [`crate::texture_demand::held`].
pub(crate) fn held_texture(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    id: u32,
) -> Option<crate::texture_demand::HeldTexture> {
    let address = store_address(&mirror.texture_store()?);
    let features = mirror.store().device_arc().features();
    let (key, entry) = {
        let registry = bound_registry().lock().ok()?;
        let key = *registry.stores.get(&address)?.ids.get(&id)?;
        (key, registry.entries.get(&key)?.clone())
    };
    let residency = shared_textures::residency(mirror, entry.id, key.2)?;
    Some(crate::texture_demand::HeldTexture {
        first_level: residency.first_level,
        finest: wanted_level(&entry, 0, features, None),
        allowed: wanted_level(&entry, crate::texture_detail::detail_bias(), features, None),
    })
}

/// Set once the first time a view mode is on and no view has fed a device, so
/// the log says that part of the mode is missing once, not per frame.
static VIEW_MISSING_NOTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn submit_entries(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    entries: &[DemandEntry],
    predicted: bool,
) -> DemandReport {
    let mut report = DemandReport::default();
    let policy = crate::texture_policy::current();
    if !policy.demand_enabled {
        // Demand streaming is off: nothing is measured into a level, only the
        // budget's bias decides (`streaming.texture_demand_enabled`).
        return report;
    }
    if predicted && !policy.demand_prediction.takes_view() {
        // No mode asks for an extrapolated view: its entries are not taken.
        return report;
    }
    let Some(store) = mirror.texture_store() else {
        report.ignored_stale = entries.len();
        return report;
    };
    let address = store_address(&store);
    let device = device_address(mirror);
    let features = mirror.store().device_arc().features();
    let bias = crate::texture_detail::detail_bias();
    // A prediction lives for the horizon, but never longer than a measured
    // level does: predicted demand expires faster.
    let ttl_ms = policy.predict_lead_ms.min(demand_timing(&policy).delay);
    {
        let Ok(mut guard) = bound_registry().lock() else {
            report.ignored_stale = entries.len();
            return report;
        };
        let registry = &mut *guard;
        if predicted {
            registry.view_feeds.insert(device);
        } else if policy.demand_prediction.takes_view()
            && !registry.view_feeds.contains(&device)
            && !VIEW_MISSING_NOTED.swap(true, AtomicOrdering::Relaxed)
        {
            tracing::info!(
                "texture demand prediction '{}': no extrapolated feedback view feeds this device yet, \
                 so it predicts from the trend of the measured levels only (as 'mip_trend')",
                policy.demand_prediction.key()
            );
        }
        let predict = trend_params(&policy, registry.view_feeds.contains(&device));
        let predicting = policy.demand_prediction != DemandPrediction::Off;
        // A measured submit is a frame of feedback; a predicted one rides on
        // the measured clock (a stream that stopped freezes both).
        let clock = registry.clocks.entry(device).or_default();
        let now = if predicted {
            clock.ms
        } else {
            clock.tick(crate::clock::Instant::now(), policy.feedback_max_step_ms)
        };
        let mut changed_devices: Vec<DeviceKey> = Vec::new();
        let mut changed_entries: Vec<BoundKey> = Vec::new();
        let mut revived: Vec<BoundKey> = Vec::new();
        for demand in entries {
            // The id names the store's texture: an id nobody holds (released, or
            // never allocated) is stale. A reused id is not told apart here: SceneDB
            // keeps a released id out of use for longer than a measurement is in
            // flight (`TextureStore::set_id_quarantine`, which the feedback's owner
            // raises over its ring), and a read of a stale handle records nothing.
            let live = registry
                .stores
                .get(&address)
                .and_then(|state| state.ids.get(&demand.id).copied());
            let Some((key, entry)) =
                live.and_then(|key| registry.entries.get(&key).map(|entry| (key, entry.clone())))
            else {
                report.ignored_stale += 1;
                continue;
            };
            let device_key: DeviceKey = (device, key.1, key.2);
            let want = demand_want(
                demand.needed_mip,
                policy.demand_margin_levels,
                coarse_level(
                    entry.width,
                    entry.height,
                    entry.values.min_resident_mip_size,
                ),
            );
            if !registry.demands.contains_key(&device_key) {
                // The first request for this device texture: it covers the
                // entry of every store that shows it.
                let members: Vec<BoundKey> = registry
                    .stores
                    .iter()
                    .filter(|(_, state)| state.device == device)
                    .map(|(address, _)| (*address, key.1, key.2))
                    .filter(|member| registry.entries.contains_key(member))
                    .collect();
                registry.demands.insert(
                    device_key,
                    DeviceDemand {
                        demand: Demand::new(entry.level, now),
                        members,
                    },
                );
                registry.refresh_demanded();
            }
            let record = registry.demands.get_mut(&device_key).expect("made above");
            let before = record.demand.level();
            if predicted {
                // A level the extrapolated view needs: ahead of the measured
                // one, never a sighting.
                record.demand.note_ahead(want, now, ttl_ms);
            } else {
                // A lapsed prediction (or any, with the mode off) goes first,
                // so a texture is never asked finer than its mode allows.
                record.demand.expire_ahead(now, predicting);
                match &predict {
                    Some(predict) => record.demand.observe_trending(want, now, predict, ttl_ms),
                    None => record.demand.observe(want, now),
                }
            }
            let moved = record.demand.level() != before;
            report.applied += 1;
            let wanted = wanted_level(&entry, bias, features, Some(record.demand.level()));
            match wanted.cmp(&entry.level) {
                std::cmp::Ordering::Less => report.queued_grow += 1,
                std::cmp::Ordering::Greater => report.queued_trim += 1,
                std::cmp::Ordering::Equal => {}
            }
            if entry.vacancy == VACANT {
                // A view names a texture whose memory was given back: bring it
                // back, at the level the demand holds.
                revived.push(key);
            }
            if moved {
                // The demand for the device texture moved: every scene's entry
                // looks at what its slot holds.
                changed_devices.push(device_key);
            } else if wanted != entry.level {
                changed_entries.push(key);
            }
        }
        for key in revived {
            if let Some(entry) = registry.entries.get_mut(&key) {
                entry.vacancy = REVIVE;
            }
            registry.push_work(key);
        }
        for key in changed_entries {
            registry.push_work(key);
        }
        for device_key in changed_devices {
            registry.push_members(device_key);
        }
    }
    // Start what the demand asked for, within the frame's budget.
    report.busy = reconcile_detail(mirror).busy;
    report
}

/// What a texture that got no slot means to whoever shows it. A full store
/// is the scene's texture table at its capacity (the device's,
/// [`helio_core::texture_table_capacity`], in the editor): the texture gets
/// no slot and the caller draws without it (a material its fallback
/// surface), so the message says so plainly.
fn texture_error(error: SharedTextureError, what: &str) -> String {
    use pulsar_scenedb::gpu::TextureError;
    match error {
        SharedTextureError::NoTextureStore => "SceneDB has no texture store".to_string(),
        SharedTextureError::Poisoned => "SceneDB texture lock poisoned".to_string(),
        SharedTextureError::Produce(error) => error,
        SharedTextureError::Store {
            error: TextureError::PhysicalSlotsExhausted,
            slots,
        } => format!(
            "{what}: the scene's texture table is full (all {slots} physical slots are in use)"
        ),
        SharedTextureError::Store {
            error: TextureError::SlotsExhausted,
            ..
        } => format!("{what}: the scene's texture store has no id left to give"),
        SharedTextureError::Store { error, .. } => format!("{what}: {error:?}"),
    }
}

/// The GPU texture a cooked texture is uploaded as.
fn cooked_descriptor(cooked: &CookedTexture) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("Scene Texture"),
        size: wgpu::Extent3d {
            width: cooked.width,
            height: cooked.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: cooked.mip_count(),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: cooked.wgpu_format(),
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }
}

/// Start cooking, on the asset loader threads, every texture in `images` (with
/// its content version) that `mirror`'s store would have to upload, so the cooks run in
/// parallel instead of one after another on the thread that is about to need
/// them. A texture the store already holds, or that another scene on the same
/// device has uploaded, is left alone: nothing about it would be used. The
/// `resident_slot` calls that follow join the work in flight.
pub fn prefetch_missing<'a>(
    images: impl IntoIterator<Item = (AssetId, u64, TextureUse, &'a LoadedTexture)>,
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
) {
    profiling::profile_scope!("Texture::prefetch_missing");
    if mirror.texture_store().is_none() {
        return;
    }
    let features = mirror.store().device_arc().features();
    let bias = crate::texture_detail::detail_bias();
    for (id, version, usage, image) in images {
        let options = TextureOptions::default();
        let dimensions = (image.width, image.height);
        let format = upload_format(
            features,
            dimensions,
            options,
            usage,
            image.held.values.normal_format,
        );
        let want = bias
            .saturating_add(image.held.values.mip_bias)
            .saturating_add(options.levels_to_drop(image.width, image.height));
        let request = texture_request(id, version, usage, options, dimensions, format, want);
        if !shared_textures::holds(mirror, request) {
            drop(image.prefetch_for(format, usage));
        }
    }
}

#[cfg(test)]
mod residency_tests {
    use super::*;

    fn write_png(dir: &std::path::Path, name: &str, width: u32, height: u32) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut image = image::RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = image::Rgb([(x % 251) as u8, (y % 241) as u8, 7]);
        }
        image.save(&path).unwrap();
        path
    }

    #[test]
    fn a_large_image_loads_coarse_first_and_a_small_one_in_one_step() {
        // The residency budget is process-wide and one test sets it: take turns.
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let big = write_png(dir.path(), "big.png", 512, 256);
        let small = write_png(dir.path(), "small.png", 64, 64);
        let (big, small) = (big.to_str().unwrap(), small.to_str().unwrap());
        let coarse = coarse_texture_size();
        assert!(coarse > 0 && coarse < 512, "the default is progressive");

        let first = load_texture_tier(big, 0).unwrap();
        assert!(!first.last, "a finer tier follows");
        let first = first.payload.downcast::<LoadedTexture>().unwrap();
        assert_eq!(first.width.max(first.height), coarse);
        assert_eq!(
            (first.width, first.height),
            (coarse, coarse / 2),
            "aspect kept"
        );
        // The coarse tier is cooked with its full mip chain, at its own size.
        assert_eq!(first.cooked(CookFormat::Rgba8).unwrap().width, coarse);

        let second = load_texture_tier(big, 1).unwrap();
        assert!(second.last);
        let second = second.payload.downcast::<LoadedTexture>().unwrap();
        assert_eq!((second.width, second.height), (512, 256));

        let only = load_texture_tier(small, 0).unwrap();
        assert!(only.last, "within the coarse size: nothing to upgrade");
        let only = only.payload.downcast::<LoadedTexture>().unwrap();
        assert_eq!((only.width, only.height), (64, 64));
    }
    /// A loader thread cooks the texture for the use that will bind it and
    /// pins the result, so the frame thread that uploads it neither cooks nor
    /// reads it back from disk; unpinning lets it go.
    #[test]
    fn a_loaded_texture_is_pinned_for_its_use_until_it_is_uploaded() {
        // The residency budget is process-wide and one test sets it: take turns.
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = write_png(dir.path(), "normal.png", 64, 64);
        let image = decode_image_file_for(&path, TextureUse::Normal).unwrap();
        let format = preferred_cook_format();
        assert!(image.pinned_for(format, TextureUse::Normal).is_some());
        assert!(
            image.pinned_for(format, TextureUse::Color).is_none(),
            "another use is a different cook"
        );
        image.unpin(TextureUse::Normal);
        assert!(image.pinned_for(format, TextureUse::Normal).is_none());
        // Unpinned, the form is still served (the residency cache or a rebuild).
        assert!(image.cooked_for(format, TextureUse::Normal).is_ok());
    }

    #[test]
    fn dimensions_fit_the_cap_and_keep_their_aspect() {
        // The residency budget is process-wide and one test sets it: take turns.
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert_eq!(capped_dimensions(4096, 4096, 2048), (2048, 2048));
        assert_eq!(capped_dimensions(8192, 4096, 2048), (2048, 1024));
        assert_eq!(
            capped_dimensions(1000, 500, 2048),
            (1000, 500),
            "small images are untouched"
        );
        assert_eq!(
            capped_dimensions(4096, 4096, 0),
            (4096, 4096),
            "0 disables the cap"
        );
        assert_eq!(
            capped_dimensions(4096, 1, 64),
            (64, 1),
            "never collapses to zero"
        );
    }

    #[test]
    fn decoding_applies_the_cap_before_the_rgba_conversion() {
        // The residency budget is process-wide and one test sets it: take turns.
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = write_png(dir.path(), "big.png", 300, 150);
        let (width, height, rgba) = decode_rgba(&path, 100, TextureUse::Color).unwrap();
        assert_eq!((width, height), (100, 50));
        assert_eq!(rgba.len(), 100 * 50 * 4);
        let (width, height, rgba) = decode_rgba(&path, 0, TextureUse::Color).unwrap();
        assert_eq!((width, height, rgba.len()), (300, 150, 300 * 150 * 4));
    }

    /// A one-texel checker of white and black capped to half its size is the
    /// mean of the two in linear light (0.5, byte 188), not the mean of their
    /// encoded bytes (byte 128, which reads 0.216 and darkens every scene).
    #[test]
    fn a_colour_texture_scaled_by_the_cap_keeps_its_linear_mean() {
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checker.png");
        let mut image = image::RgbImage::new(64, 64);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            *pixel = image::Rgb([v, v, v]);
        }
        image.save(&path).unwrap();
        let (width, height, rgba) = decode_rgba(&path, 16, TextureUse::Color).unwrap();
        assert_eq!((width, height), (16, 16));
        let linear = |byte: u8| {
            let c = f32::from(byte) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let mean = rgba.chunks(4).map(|p| linear(p[0])).sum::<f32>() / (16.0 * 16.0);
        assert!((mean - 0.5).abs() < 0.02, "linear mean {mean}");
        // A ratio that is not whole keeps a flat colour (and alpha) exactly.
        let flat = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            50,
            30,
            image::Rgba([188, 40, 7, 100]),
        ));
        let scaled = resize_in_linear_light(&flat, 17, 11).into_rgba8();
        assert!(scaled.pixels().all(|p| p.0 == [188, 40, 7, 100]));
        // Only a colour image the cap scales down gets a new cooked version.
        assert_eq!(cook_version(&path, 16, TextureUse::Color), COOK_VERSION + 1);
        assert_eq!(cook_version(&path, 16, TextureUse::Data), COOK_VERSION);
        assert_eq!(cook_version(&path, 64, TextureUse::Color), COOK_VERSION);
        assert_eq!(cook_version(&path, 0, TextureUse::Color), COOK_VERSION);
        let (_, _, data) = decode_rgba(&path, 16, TextureUse::Data).unwrap();
        let mean = data.chunks(4).map(|p| f32::from(p[0]) / 255.0).sum::<f32>() / 256.0;
        assert!((mean - 0.5).abs() < 0.02, "data mean {mean}");
    }

    #[test]
    fn dropped_texels_are_decoded_again_identically() {
        // The residency budget is process-wide and one test sets it: take turns.
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let first = decode_image_file(&write_png(dir.path(), "a.png", 64, 64)).unwrap();
        let before = first.cooked(CookFormat::Rgba8).unwrap();
        assert!(first.is_resident());

        // A budget below one image makes every newer image evict the older.
        let budget_guard = BudgetGuard::set(1024);
        let second = decode_image_file(&write_png(dir.path(), "b.png", 64, 64)).unwrap();
        assert!(second.is_resident());
        assert!(!first.is_resident(), "the older image was dropped for room");

        let again = first.cooked(CookFormat::Rgba8).unwrap();
        assert_eq!(*again, *before, "the rebuilt texels match the originals");
        assert!(first.is_resident());
        drop(budget_guard);
    }

    /// The variant number as it was packed before BC5 (`use | format << 2 | drop << 3`,
    /// format 0 RGBA8, 1 BC7): every BC7 and RGBA8 variant is byte-identical to it, so
    /// no key a running process holds moved; BC5 collides with nothing.
    #[test]
    fn bc7_and_rgba8_variants_keep_their_numbers_and_bc5_has_its_own() {
        let old = |usage: u64, format: u64, drop: u64| usage | (format << 2) | (drop << 3);
        let uses = [
            (TextureUse::Color, 0),
            (TextureUse::Data, 1),
            (TextureUse::Normal, 2),
        ];
        let mut seen = std::collections::HashSet::new();
        for (usage, code) in uses {
            for drop in 0..16u32 {
                for (format, format_code) in [(CookFormat::Rgba8, 0), (CookFormat::Bc7, 1)] {
                    let packed = pack_variant(usage, format, drop);
                    assert_eq!(
                        packed,
                        old(code, format_code, u64::from(drop)),
                        "{usage:?} {format:?} {drop}"
                    );
                    assert!(seen.insert(packed));
                }
                let bc5 = pack_variant(usage, CookFormat::Bc5, drop);
                assert!(
                    seen.insert(bc5),
                    "BC5 {usage:?} {drop} collides with another variant"
                );
                let fields = decode_variant(bc5);
                assert_eq!(
                    (
                        fields.format,
                        fields.size_drop,
                        u64::from(fields.usage_code)
                    ),
                    (CookFormat::Bc5, drop, code)
                );
            }
        }
        // The derived-cache keys of BC7 and RGBA8 are the strings they always were.
        use crate::texture_groups::cook_settings;
        assert_eq!(
            cook_settings(2048, CookFormat::Bc7, TextureUse::Normal),
            "cap=2048;format=bc7;use=normal"
        );
        assert_eq!(
            cook_settings(0, CookFormat::Rgba8, TextureUse::Color),
            "cap=0;format=rgba8;use=color"
        );
        assert_eq!(
            cook_settings(512, CookFormat::Bc7, TextureUse::Data),
            "cap=512;format=bc7;use=data"
        );
    }

    #[test]
    fn a_normal_maps_upload_format_follows_its_group_only_where_bc_can_hold_it() {
        let bc = wgpu::Features::TEXTURE_COMPRESSION_BC;
        let on = TextureOptions::default();
        let pick = |features, size, usage, normal| upload_format(features, size, on, usage, normal);
        assert_eq!(
            pick(bc, (64, 64), TextureUse::Normal, NormalFormat::Bc7),
            CookFormat::Bc7
        );
        assert_eq!(
            pick(bc, (64, 64), TextureUse::Normal, NormalFormat::Bc5),
            CookFormat::Bc5
        );
        assert_eq!(
            pick(bc, (64, 64), TextureUse::Color, NormalFormat::Bc5),
            CookFormat::Bc7
        );
        assert_eq!(
            pick(bc, (6, 8), TextureUse::Normal, NormalFormat::Bc5),
            CookFormat::Rgba8
        );
        assert_eq!(
            pick(
                wgpu::Features::empty(),
                (64, 64),
                TextureUse::Normal,
                NormalFormat::Bc5
            ),
            CookFormat::Rgba8
        );
        let off = TextureOptions {
            compressed: false,
            ..on
        };
        assert_eq!(
            upload_format(bc, (64, 64), off, TextureUse::Normal, NormalFormat::Bc5),
            CookFormat::Rgba8
        );
    }
}

#[cfg(test)]
mod shared_upload_tests {
    mod updates;

    use super::*;
    use pulsar_scenedb::gpu::{
        EngineGpuContext, GpuMirrorHandle, SceneGpuConfig, SceneGpuStore, TextureStore,
    };
    use std::sync::RwLock;

    pub(super) fn context() -> Option<EngineGpuContext> {
        let found = try_context();
        static RAN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static SKIPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if found.is_some() {
            let ran = RAN.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            eprintln!(
                "gpu-test: ran {ran}, skipped {}",
                SKIPPED.load(AtomicOrdering::Relaxed)
            );
        } else {
            SKIPPED.fetch_add(1, AtomicOrdering::Relaxed);
            // With `PULSAR_REQUIRE_GPU=1` a missing adapter fails the test instead of
            // skipping it, so a machine that must run these cannot pass by skipping.
            assert!(
                std::env::var("PULSAR_REQUIRE_GPU").map_or(true, |value| value != "1"),
                "no GPU adapter and PULSAR_REQUIRE_GPU=1"
            );
            eprintln!("no GPU adapter; skipping");
        }
        found
    }

    fn try_context() -> Option<EngineGpuContext> {
        try_context_with(true)
    }

    /// A device as the editor makes one (block compression, and arrays of textures where the adapter
    /// has them), or one without arrays of textures: the device on which every texture that can be
    /// tiled is.
    fn try_context_with(binding_arrays: bool) -> Option<EngineGpuContext> {
        // Creating devices from many tests at once stalls some drivers; take turns.
        static DEVICE_CREATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _device_creation = DEVICE_CREATION.lock().unwrap_or_else(|p| p.into_inner());
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Ask for block compression where the adapter has it, as the editor does.
        let mut required_features = adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_BC;
        if binding_arrays {
            required_features |= adapter.features() & helio_core::TEXTURE_BINDING_ARRAYS;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features,
            ..Default::default()
        }))
        .ok()?;
        Some(EngineGpuContext::new(Arc::new(device), Arc::new(queue)))
    }

    /// A scene's mirror on `ctx`'s device, with a texture store of its own.
    pub(super) fn scene(ctx: &EngineGpuContext) -> (GpuMirrorHandle, Arc<RwLock<TextureStore>>) {
        scene_with(ctx, 16)
    }

    /// A scene's mirror whose texture store binds `slots` textures: its physical table
    /// has one more slot, because slot 0 is the white fallback and is never given out.
    fn scene_with(
        ctx: &EngineGpuContext,
        slots: u32,
    ) -> (GpuMirrorHandle, Arc<RwLock<TextureStore>>) {
        let store = Arc::new(SceneGpuStore::new(
            ctx,
            SceneGpuConfig {
                classes: vec![],
                tombstone_headroom: 0,
                max_cells_metadata: 0,
            },
        ));
        let textures = Arc::new(RwLock::new(TextureStore::new(slots + 1)));
        let handle = GpuMirrorHandle::new(store, Arc::clone(ctx.queue()))
            .with_texture_store(Arc::clone(&textures))
            .expect("a texture store on the mirror's device");
        (handle, textures)
    }

    #[test]
    fn the_same_image_used_as_colour_and_as_data_is_two_gpu_textures_in_two_formats() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("both.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([10, 20, 30]))
            .save(&path)
            .unwrap();
        let image = decode_image_file(&path).unwrap();
        let id = AssetId::of(TEXTURE_ASSET_KIND, "colour-and-data-test");
        let (scene, textures) = scene(&ctx);

        let as_colour = resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap();
        let as_data = resident_slot(id, 1, &image, TextureUse::Data, &scene).unwrap();
        assert_ne!(as_colour, as_data, "two uses, two slots");

        let store = textures.read().unwrap();
        let (colour, data) = (
            store.texture(as_colour).unwrap(),
            store.texture(as_data).unwrap(),
        );
        assert_ne!(colour, data, "two uses, two GPU textures");
        assert!(
            colour.format().has_srgb_suffix(),
            "colour is decoded as sRGB: {:?}",
            colour.format()
        );
        assert!(
            !data.format().has_srgb_suffix(),
            "data is not: {:?}",
            data.format()
        );
        assert_eq!(store.upload_count(), 2);
        drop(store);

        // Each use is found again, not uploaded again.
        assert_eq!(
            resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap(),
            as_colour
        );
        assert_eq!(
            resident_slot(id, 1, &image, TextureUse::Data, &scene).unwrap(),
            as_data
        );
        assert_eq!(textures.read().unwrap().upload_count(), 2);
    }

    #[test]
    fn scenes_on_one_device_share_one_upload_and_a_new_version_breaks_the_share() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([10, 20, 30]))
            .save(&path)
            .unwrap();
        let image = decode_image_file(&path).unwrap();
        let id = AssetId::of(TEXTURE_ASSET_KIND, "shared-upload-test");

        let (scene_a, textures_a) = scene(&ctx);
        let (scene_b, textures_b) = scene(&ctx);
        let slot_a = resident_slot(id, 1, &image, TextureUse::Color, &scene_a).unwrap();

        // Drop the CPU copy: if the second scene needed the texels it would
        // have to decode again.
        let budget_guard = BudgetGuard::set(1);
        let filler = decode_image_file(&path).unwrap();
        assert!(!image.is_resident() && filler.is_resident());

        let slot_b = resident_slot(id, 1, &image, TextureUse::Color, &scene_b).unwrap();
        assert!(
            !image.is_resident(),
            "the second scene shared the upload and never needed the texels"
        );
        let (a, b) = (textures_a.read().unwrap(), textures_b.read().unwrap());
        assert_eq!(a.texture(slot_a), b.texture(slot_b), "one GPU texture");
        // What reached the GPU is the cooked form: BC7 where the device can
        // sample it, uncompressed otherwise, and either way the full chain.
        let expected = if ctx
            .device()
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
        {
            wgpu::TextureFormat::Bc7RgbaUnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8UnormSrgb
        };
        let uploaded = a.texture(slot_a).unwrap();
        assert_eq!(uploaded.format(), expected);
        assert_eq!(
            uploaded.mip_level_count(),
            4,
            "an 8x8 image has four levels"
        );
        assert_eq!(a.upload_count(), 1);
        assert_eq!(b.upload_count(), 0, "the second store uploaded nothing");
        drop((a, b));

        // A new content version is a new upload, not a stale share.
        drop(budget_guard);
        let slot_b2 = resident_slot(id, 2, &image, TextureUse::Color, &scene_b).unwrap();
        let b = textures_b.read().unwrap();
        assert_eq!(b.upload_count(), 1, "version 2 uploaded afresh");
        assert_ne!(
            textures_a.read().unwrap().texture(slot_a),
            b.texture(slot_b2),
            "the scenes no longer show the same texture"
        );
    }

    /// A normal map of a group that chose BC5 is uploaded as BC5 and says so in its
    /// entry; with the default group (BC7) the same image is uploaded exactly as before,
    /// the bytes the BC7 cook gives and a plain entry; a size BC cannot hold stays RGBA8.
    #[test]
    fn a_normal_map_uploads_as_bc5_only_where_its_group_chose_it() {
        use crate::cooked_texture::NormalFormat;
        use pulsar_scenedb::gpu::texture_entry::{MODE_NORMAL_RG, MODE_PLAIN, handle_id};
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let has_bc = ctx
            .device()
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("normal_n.png");
        let mut png = image::RgbImage::new(16, 16);
        for (x, y, pixel) in png.enumerate_pixels_mut() {
            *pixel = image::Rgb([(120 + x * 3) as u8, (120 + y * 3) as u8, 230]);
        }
        png.save(&path).unwrap();
        let odd = dir.path().join("odd_n.png");
        image::RgbImage::from_pixel(6, 8, image::Rgb([128, 128, 255]))
            .save(&odd)
            .unwrap();

        let source = texture_source_for_file(&path);
        let default_values = texture_source_values(&source);
        assert_eq!(
            default_values.normal_format,
            NormalFormat::Bc7,
            "BC7 is the default"
        );
        let load = |path: &std::path::Path, normal_format| {
            let values = GroupValues {
                normal_format,
                ..default_values
            };
            decode_image_file_at(path, values, values.max_size, TextureUse::Normal).unwrap()
        };
        let (scene, textures) = scene(&ctx);
        let bind = |name: &str, image: &LoadedTexture| {
            let id = AssetId::of(TEXTURE_ASSET_KIND, name);
            let handle = resident_slot(id, 1, image, TextureUse::Normal, &scene).unwrap();
            let store = textures.read().unwrap();
            let format = store.texture(handle).unwrap().format();
            let mode = store.entry(handle_id(handle)).unwrap().mode;
            (format, mode)
        };

        let bc7 = load(&path, NormalFormat::Bc7);
        let bc5 = load(&path, NormalFormat::Bc5);
        let (bc7_format, bc7_mode) = bind("bc5-upload-default", &bc7);
        let (bc5_format, bc5_mode) = bind("bc5-upload-chosen", &bc5);
        let (odd_format, odd_mode) = bind("bc5-upload-odd", &load(&odd, NormalFormat::Bc5));
        if has_bc {
            assert_eq!(
                (bc7_format, bc7_mode),
                (wgpu::TextureFormat::Bc7RgbaUnorm, MODE_PLAIN)
            );
            assert_eq!(
                (bc5_format, bc5_mode),
                (wgpu::TextureFormat::Bc5RgUnorm, MODE_NORMAL_RG)
            );
            // The default project's upload is byte for byte the BC7 cook of before.
            let (width, height, rgba) = decode_rgba(&path, 0, TextureUse::Color).unwrap();
            let before =
                cook_as(&rgba, width, height, CookFormat::Bc7, TextureUse::Normal).unwrap();
            let uploaded = bc7.cooked_for(CookFormat::Bc7, TextureUse::Normal).unwrap();
            assert_eq!(
                *uploaded, before,
                "the default group's normal map is the BC7 cook"
            );
            assert_eq!(uploaded.to_bytes(), before.to_bytes());
            let two = bc5.cooked_for(CookFormat::Bc5, TextureUse::Normal).unwrap();
            assert_eq!(two.format, CookFormat::Bc5);
        } else {
            assert_eq!(
                (bc7_format, bc7_mode),
                (wgpu::TextureFormat::Rgba8Unorm, MODE_PLAIN)
            );
            assert_eq!(
                (bc5_format, bc5_mode),
                (wgpu::TextureFormat::Rgba8Unorm, MODE_PLAIN)
            );
        }
        assert_eq!(
            (odd_format, odd_mode),
            (wgpu::TextureFormat::Rgba8Unorm, MODE_PLAIN),
            "a size that is not whole blocks stays RGBA8, read plain"
        );
    }

    /// A group's anisotropy reaches the entry of the texture bound in it: when it binds, and when the
    /// setting changes (no texture loads again), written only on a difference. A project that sets
    /// nothing keeps class 0.
    #[test]
    fn a_groups_anisotropy_reaches_the_entry_when_it_binds_and_when_it_changes() {
        use engine_state::settings::{NS_PROJECT, global_config};
        use pulsar_scenedb::gpu::texture_entry::handle_id;
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _ = streaming_settings();
        static GROUPS: std::sync::OnceLock<engine_state::settings::OwnerHandle> =
            std::sync::OnceLock::new();
        let groups = GROUPS.get_or_init(|| {
            crate::texture_groups::register_settings(global_config());
            global_config()
                .owner_handle(NS_PROJECT, crate::texture_groups::OWNER)
                .expect("registered above")
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aniso.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([90, 120, 200]))
            .save(&path)
            .unwrap();
        let (scene, textures) = scene(&ctx);
        let device = scene.store().device_arc();
        let _ = crate::texture_policy::current();
        crate::texture_groups::note_device(device.features(), &device.limits());
        let _ = crate::texture_groups::quality();
        let class_of = |handle: u32| {
            textures
                .read()
                .unwrap()
                .entry(handle_id(handle))
                .unwrap()
                .sampler
        };
        let source = texture_source_for_file(&path);
        let load = || {
            let values = texture_source_values(&source);
            decode_image_file_at(&path, values, values.max_size, TextureUse::Color).unwrap()
        };
        // Nothing set: the project's own sampler.
        groups.set("color_anisotropy", -1).unwrap();
        let _ = crate::texture_groups::quality();
        let image = load();
        let handle = resident_slot(
            AssetId::of(TEXTURE_ASSET_KIND, "aniso-default"),
            1,
            &image,
            TextureUse::Color,
            &scene,
        )
        .unwrap();
        assert_eq!(class_of(handle), 0);
        // The group asks 4x: the bound texture follows with no load; 2x, 16x, then inherit again.
        for (value, class) in [(4, 3), (2, 2), (16, 5), (-1, 0)] {
            groups.set("color_anisotropy", value).unwrap();
            let _ = crate::texture_groups::quality();
            refresh_group_values();
            assert_eq!(class_of(handle), class, "color_anisotropy {value}");
        }
        // A texture that binds while the group says 8x starts there.
        groups.set("color_anisotropy", 8).unwrap();
        let _ = crate::texture_groups::quality();
        let image = load();
        let other = resident_slot(
            AssetId::of(TEXTURE_ASSET_KIND, "aniso-bound-late"),
            1,
            &image,
            TextureUse::Color,
            &scene,
        )
        .unwrap();
        assert_eq!(class_of(other), 4);
        groups.set("color_anisotropy", -1).unwrap();
        let _ = crate::texture_groups::quality();
    }

    /// A group that opts in with `<group>_residency = tiled` holds its textures as tiles: the entry is
    /// marked tiled, owns no physical slot, and a requested tile becomes resident on the next frame;
    /// every other texture (the default, and a group set back to whole) is the whole-level upload it
    /// always was.
    #[test]
    fn a_group_that_opts_in_holds_its_textures_tiled_and_every_other_texture_is_unchanged() {
        use engine_state::settings::{NS_PROJECT, global_config};
        use pulsar_scenedb::gpu::texture_entry::{MODE_PLAIN, MODE_TILED, handle_id};
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _ = streaming_settings();
        static GROUPS: std::sync::OnceLock<engine_state::settings::OwnerHandle> =
            std::sync::OnceLock::new();
        let groups = GROUPS.get_or_init(|| {
            crate::texture_groups::register_settings(global_config());
            global_config()
                .owner_handle(NS_PROJECT, crate::texture_groups::OWNER)
                .expect("registered above")
        });
        let _ = global_config().owner_handle(NS_PROJECT, "streaming");
        // The settings are the process's: put them back also when this test fails, or
        // every later test's textures are tiled.
        struct Restore(&'static engine_state::settings::OwnerHandle);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = self.0.set("color_residency", "whole");
                let _ = streaming_settings().set("texture_upload_budget_ms", 1_i64);
                let _ = crate::texture_groups::quality();
            }
        }
        let _restore = Restore(groups);
        // One frame must take all three tiles below, however loaded the machine is.
        streaming_settings()
            .set("texture_upload_budget_ms", 0_i64)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiled.png");
        let mut png = image::RgbImage::new(512, 512);
        for (x, y, pixel) in png.enumerate_pixels_mut() {
            *pixel = image::Rgb([(x / 2) as u8, (y / 2) as u8, ((x ^ y) / 2) as u8]);
        }
        png.save(&path).unwrap();
        let small = dir.path().join("small.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([200, 100, 50]))
            .save(&small)
            .unwrap();
        let odd = dir.path().join("odd.png");
        image::RgbImage::from_pixel(300, 200, image::Rgb([20, 100, 50]))
            .save(&odd)
            .unwrap();
        let (scene, textures) = scene(&ctx);
        let device = scene.store().device_arc();
        let _ = crate::texture_policy::current();
        crate::texture_groups::note_device(device.features(), &device.limits());
        let _ = crate::texture_groups::quality();
        let source = texture_source_for_file(&path);
        let load = |path: &std::path::Path| {
            let values = texture_source_values(&texture_source_for_file(path));
            decode_image_file_at(path, values, values.max_size, TextureUse::Color).unwrap()
        };
        let bind = |name: &str, image: &LoadedTexture| {
            let handle = resident_slot(
                AssetId::of(TEXTURE_ASSET_KIND, name),
                1,
                image,
                TextureUse::Color,
                &scene,
            )
            .unwrap();
            let store = textures.read().unwrap();
            let entry = store.entry(handle_id(handle)).unwrap();
            (handle, entry.mode, store.has_physical(handle))
        };
        assert!(!texture_source_tiled(&source), "no key: whole");
        let (_, mode, physical) = bind("tiled-none", &load(&path));
        assert_eq!(
            (mode, physical),
            (MODE_PLAIN, true),
            "a project with no key is the whole-level upload"
        );

        groups.set("color_residency", "tiled").unwrap();
        let _ = crate::texture_groups::quality();
        assert!(texture_source_tiled(&source));
        let policy = crate::texture_policy::current();
        let features = device.features();
        let tiles = |image: &LoadedTexture| {
            crate::texture_tiles::takes_tiled_path(
                features,
                true,
                (image.width, image.height),
                policy.tiled_min_size,
            )
        };
        let big = load(&path);
        assert!(tiles(&big));
        let (handle, mode, physical) = bind("tiled-big", &big);
        assert_eq!(
            (mode, physical),
            (MODE_TILED, false),
            "an opted-in texture is tiled and owns no physical slot"
        );
        // The same texture again is the same handle.
        assert_eq!(bind("tiled-big", &big).0, handle);
        // Under the minimum size, and a size with no tiled layout, stay whole whatever the group says.
        let (_, mode, physical) = bind("tiled-small", &load(&small));
        assert_eq!(
            (mode, physical),
            (MODE_PLAIN, true),
            "a 64 texel texture stays whole (below the minimum size)"
        );
        let (_, mode, physical) = bind("tiled-odd", &load(&odd));
        assert_eq!(
            (mode, physical),
            (MODE_PLAIN, true),
            "300 by 200 has no tiled layout"
        );

        // A requested tile arrives on the next frame.
        let tile_device = crate::texture_tiles::device_for(&scene).unwrap();
        let id = crate::texture_tiles::TiledId(
            pulsar_scenedb::gpu::texture_entry::unpack_tiled_word(
                textures.read().unwrap().entries()[handle_id(handle) as usize][1],
            )
            .1,
        );
        {
            let mut device = tile_device.lock().unwrap();
            assert_eq!(device.texture_count(), 1);
            // On the tile clock, which other tests may have started long ago:
            // `advance` drops a request that nobody renewed for a few holds.
            let report = device.request_tiles(
                id,
                &[(0, 0), (0, 3), (1, 0)],
                crate::texture_tiles::clock_ms(),
            );
            assert_eq!(report.wanted, 3);
        }
        {
            // The loader thread reads them; wait for it, then write them.
            let mut device = tile_device.lock().unwrap();
            device.advance_and_wait(
                scene.queue(),
                pulsar_scenedb::gpu::UploadBudget {
                    bytes: usize::MAX,
                    time: None,
                },
                crate::texture_tiles::clock_ms(),
            );
            assert!(
                device.is_resident(id, 0, 0)
                    && device.is_resident(id, 0, 3)
                    && device.is_resident(id, 1, 0)
            );
            assert!(!device.is_resident(id, 0, 1));
        }

        groups.set("color_residency", "whole").unwrap();
        let _ = crate::texture_groups::quality();
        let (_, mode, physical) = bind("tiled-after", &load(&path));
        assert_eq!((mode, physical), (MODE_PLAIN, true), "set back to whole");
    }

    /// On a device that cannot bind an array of textures every texture that can be tiled is, with no
    /// key at all; one that cannot (a side that is not a power of two) is held whole; the project's
    /// key changes nothing there.
    #[test]
    fn a_device_without_binding_arrays_tiles_every_texture_that_can_be() {
        use pulsar_scenedb::gpu::texture_entry::{MODE_PLAIN, MODE_TILED, handle_id};
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = try_context_with(false) else {
            assert!(
                std::env::var("PULSAR_REQUIRE_GPU").map_or(true, |value| value != "1"),
                "no GPU adapter and PULSAR_REQUIRE_GPU=1"
            );
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert!(!helio_core::texture_table_uses_binding_arrays(
            ctx.device().features()
        ));
        let _ = streaming_settings();
        let dir = tempfile::tempdir().unwrap();
        let (big, small, odd) = (
            dir.path().join("big.png"),
            dir.path().join("small.png"),
            dir.path().join("odd.png"),
        );
        image::RgbImage::from_pixel(256, 256, image::Rgb([10, 200, 90]))
            .save(&big)
            .unwrap();
        image::RgbImage::from_pixel(16, 16, image::Rgb([200, 20, 90]))
            .save(&small)
            .unwrap();
        image::RgbImage::from_pixel(300, 200, image::Rgb([20, 20, 190]))
            .save(&odd)
            .unwrap();
        let (scene, textures) = scene(&ctx);
        let device = scene.store().device_arc();
        let _ = crate::texture_policy::current();
        crate::texture_groups::note_device(device.features(), &device.limits());
        let bind = |name: &str, path: &std::path::Path| {
            let values = texture_source_values(&texture_source_for_file(path));
            let image =
                decode_image_file_at(path, values, values.max_size, TextureUse::Color).unwrap();
            let handle = resident_slot(
                AssetId::of(TEXTURE_ASSET_KIND, name),
                1,
                &image,
                TextureUse::Color,
                &scene,
            )
            .unwrap();
            let store = textures.read().unwrap();
            (
                store.entry(handle_id(handle)).unwrap().mode,
                store.has_physical(handle),
            )
        };
        assert_eq!(bind("forced-big", &big), (MODE_TILED, false));
        assert_eq!(
            bind("forced-small", &small),
            (MODE_TILED, false),
            "no minimum size where the device has no other way"
        );
        assert_eq!(
            bind("forced-odd", &odd),
            (MODE_PLAIN, true),
            "a size with no tiled layout is held whole"
        );
        // Sixty more textures cost no slot: the pool and its table are the two the store holds.
        for index in 0..60 {
            assert_eq!(bind(&format!("forced-many-{index}"), &big).0, MODE_TILED);
        }
        assert_eq!(
            textures.read().unwrap().slots_in_use(),
            3,
            "the pool, its table and the one whole texture"
        );
    }

    #[test]
    fn a_bias_is_not_a_request_it_trims_in_place_and_a_finer_request_grows_in_place() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("detail.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([10, 20, 30]))
            .save(&path)
            .unwrap();
        let image = decode_image_file(&path).unwrap();
        let id = AssetId::of(TEXTURE_ASSET_KIND, "detail-bias-test");
        let (scene, textures) = scene(&ctx);

        pin_detail_bias(0);
        let full = resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap();
        let (width, levels) = {
            let store = textures.read().unwrap();
            let texture = store.texture(full).unwrap();
            (texture.width(), texture.mip_level_count())
        };
        assert_eq!((width, levels), (16, 5));

        // The same bias finds the texture where it is.
        assert_eq!(
            resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap(),
            full
        );
        assert_eq!(textures.read().unwrap().upload_count(), 1);

        // Over budget: a bind asks for less detail, which a texture that has more
        // already satisfies. Dropping detail is the owner's decision, made by
        // `reconcile_detail`, never a side effect of a request.
        pin_detail_bias(1);
        assert_eq!(
            resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap(),
            full
        );
        {
            let store = textures.read().unwrap();
            assert_eq!(store.texture(full).unwrap().width(), 16);
            assert_eq!(
                store.upload_count(),
                1,
                "the same bytes, not uploaded again"
            );
        }
        let trimmed = reconcile_detail_within(&scene, UNLIMITED);
        assert_eq!((trimmed.trimmed, trimmed.remaining), (1, 0), "{trimmed:?}");
        {
            let store = textures.read().unwrap();
            let texture = store.texture(full).unwrap();
            assert_eq!(
                (texture.width(), texture.mip_level_count()),
                (8, 4),
                "the same slot, one level less"
            );
        }

        // Room again: the next bind asks for the full detail and the texture
        // grows in the same slot.
        pin_detail_bias(0);
        let restored = resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap();
        assert_eq!(restored, full);
        let store = textures.read().unwrap();
        let texture = store.texture(restored).unwrap();
        assert_eq!((texture.width(), texture.mip_level_count()), (16, 5));
    }

    #[test]
    fn a_full_texture_table_is_an_error_that_says_so() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("full.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(&path)
            .unwrap();
        let image = decode_image_file(&path).unwrap();
        let (scene, textures) = scene(&ctx);
        for index in 0..16 {
            let id = AssetId::of(TEXTURE_ASSET_KIND, &format!("full-table-{index}"));
            resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap();
        }

        // A seventeenth texture has no slot: uploaded or shared, the error
        // names the full table rather than a store enum.
        let id = AssetId::of(TEXTURE_ASSET_KIND, "full-table-overflow");
        let error = resident_slot(id, 1, &image, TextureUse::Color, &scene).unwrap_err();
        assert!(
            error.contains("the scene's texture table is full (all 16 physical slots are in use)"),
            "{error}"
        );
        let (other_scene, _) = scene_with(&ctx, 0);
        let shared = AssetId::of(TEXTURE_ASSET_KIND, "full-table-0");
        let error = resident_slot(shared, 1, &image, TextureUse::Color, &other_scene).unwrap_err();
        assert!(
            error.contains("could not share a texture: the scene's texture table is full"),
            "{error}"
        );
        // The refused attempts took nothing: sixteen physical slots in use of sixteen, and
        // sixteen ids (a texture the table has no room for is not given an id either, so
        // ids do not leak while the table is full).
        let store = textures.read().unwrap();
        assert_eq!((store.slots_in_use(), store.slot_capacity()), (16, 16));
        assert_eq!(store.physical_free(), 0);
        assert_eq!(store.ids_in_use(), 16);
        assert_eq!(store.id_count(), 17, "id 0 is the fallback");
    }

    // --- Textures already bound follow the detail bias ---------------------

    /// The process-wide `streaming` settings, registered with the engine's own
    /// schema once in this test binary (the engine does it at startup). A test
    /// that changes one puts it back.
    pub(super) fn streaming_settings() -> &'static engine_state::settings::OwnerHandle {
        use engine_state::settings::{NS_PROJECT, global_config};
        static HANDLE: std::sync::OnceLock<engine_state::settings::OwnerHandle> =
            std::sync::OnceLock::new();
        HANDLE.get_or_init(|| {
            pulsar_settings::project::streaming::register(global_config());
            global_config()
                .owner_handle(NS_PROJECT, "streaming")
                .expect("registered above")
        })
    }

    /// Set `streaming.texture_vram_budget_mb`, which the detail bias follows
    /// each time a texture is published.
    pub(super) fn set_budget_mb(megabytes: i64) {
        streaming_settings()
            .set("texture_vram_budget_mb", megabytes)
            .unwrap();
        // With no budget the test sets the bias itself, so the change is taken
        // now: left to the next reconcile, it would put the bias back. In a
        // process of its own (nextest) that reconcile is the first to see the
        // settings at all. A real budget is left to be applied as it is in use.
        if megabytes == 0 {
            let _ = crate::texture_policy::current();
            super::apply_budget_change();
        }
    }

    /// Bytes `texture` takes on the GPU: every level, in blocks.
    fn gpu_bytes(texture: &wgpu::Texture) -> u64 {
        let format = texture.format();
        let (block_width, block_height) = format.block_dimensions();
        let block_bytes = u64::from(format.block_copy_size(None).unwrap());
        (0..texture.mip_level_count())
            .map(|level| {
                let width = (texture.width() >> level).max(1);
                let height = (texture.height() >> level).max(1);
                u64::from(width.div_ceil(block_width))
                    * u64::from(height.div_ceil(block_height))
                    * block_bytes
            })
            .sum()
    }

    /// Write every staged upload, as the world's per-frame advance does over
    /// several frames.
    pub(super) fn finish_uploads(ctx: &EngineGpuContext, textures: &Arc<RwLock<TextureStore>>) {
        loop {
            let (staged, finished) = {
                let store = textures.read().unwrap();
                (store.staged_backlog().0 > 0, store.has_completed_uploads())
            };
            if !staged && !finished {
                break;
            }
            let completed = {
                let mut store = textures.write().unwrap();
                store.advance_uploads(
                    ctx.queue(),
                    pulsar_scenedb::gpu::UploadBudget {
                        bytes: usize::MAX,
                        time: None,
                    },
                    None,
                );
                store.take_completed()
            };
            // The completions (which publish the texture on its device) run
            // with no lock held, as `World::advance_texture_uploads` does.
            for upload in completed {
                upload.run();
            }
        }
    }

    pub(super) fn resident_bytes(textures: &Arc<RwLock<TextureStore>>, slots: &[u32]) -> u64 {
        let store = textures.read().unwrap();
        slots
            .iter()
            .map(|&slot| gpu_bytes(store.texture(slot).unwrap()))
            .sum()
    }

    /// `count` square images of `size` texels, loaded and ready, with their asset ids.
    pub(super) fn images(
        dir: &std::path::Path,
        tag: &str,
        count: usize,
        size: u32,
    ) -> Vec<(AssetId, LoadedTexture)> {
        (0..count)
            .map(|index| {
                let path = dir.join(format!("{tag}-{index}.png"));
                image::RgbImage::from_fn(size, size, |x, y| {
                    image::Rgb([(x * 3 + index as u32) as u8, (y * 5) as u8, 30])
                })
                .save(&path)
                .unwrap();
                (
                    AssetId::of(TEXTURE_ASSET_KIND, &format!("{tag}-{index}")),
                    decode_image_file(&path).unwrap(),
                )
            })
            .collect()
    }

    pub(super) const UNLIMITED: DetailBudget = DetailBudget {
        textures: 0,
        time: None,
    };

    /// The claim of phase 1: the textures are bound at full size, a later bind
    /// takes the total over the budget, and the bound textures shrink in their
    /// own slots with nobody rebinding them, a couple a frame.
    #[test]
    fn textures_already_bound_shrink_in_their_own_slots_when_the_budget_is_passed() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "rebias", 5, 512);
        let (scene, textures) = scene(&ctx);

        // Four fit: the budget is not passed yet.
        set_budget_mb(0);
        pin_detail_bias(0);
        let mut slots: Vec<u32> = bound[..4]
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        assert_eq!(crate::texture_detail::detail_bias(), 0);
        let full = resident_bytes(&textures, &slots);
        assert_eq!(
            reconcile_detail_within(&scene, UNLIMITED),
            DetailReport::default(),
            "bound at the current bias: nothing to do"
        );

        // The project's budget is 1 MiB and one more texture binds: the total
        // of full sizes passes it and the bias moves (as `published` does).
        set_budget_mb(1);
        let (id, image) = &bound[4];
        slots.push(resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap());
        finish_uploads(&ctx, &textures);
        let bias = crate::texture_detail::detail_bias();
        assert!(bias >= 1, "five 512x512 textures pass a 1 MiB budget");
        assert_eq!(
            textures.read().unwrap().texture(slots[0]).unwrap().width(),
            512,
            "nothing has touched the first four yet"
        );

        // The frame thread brings them down two at a time.
        let two = DetailBudget {
            textures: 2,
            time: None,
        };
        let first = reconcile_detail_within(&scene, two);
        assert_eq!(first.trimmed, 2, "{first:?}");
        assert!(first.remaining >= 2, "{first:?}");
        assert!(detail_pending(&scene), "textures wait for their turn");
        finish_uploads(&ctx, &textures);
        let mut calls = 1;
        loop {
            let report = reconcile_detail_within(&scene, two);
            finish_uploads(&ctx, &textures);
            calls += 1;
            if report.remaining == 0 {
                break;
            }
            assert!(calls < 10, "it does not converge: {report:?}");
        }
        assert_eq!(calls, 3, "five textures, two a frame");
        assert!(!detail_pending(&scene), "nothing left to take on");
        assert_eq!(
            crate::texture_detail::detail_bias(),
            bias,
            "no flapping: the total of full sizes did not change"
        );

        {
            let store = textures.read().unwrap();
            for &slot in &slots {
                assert_eq!(
                    store.texture(slot).unwrap().width(),
                    512 >> bias,
                    "slot {slot} keeps its number and shows the smaller texture"
                );
            }
        }
        let shrunk = resident_bytes(&textures, &slots[..4]);
        assert!(
            shrunk * 3 < full,
            "a level less is a quarter of the bytes: {full} -> {shrunk}"
        );
        assert_eq!(
            reconcile_detail_within(&scene, UNLIMITED),
            DetailReport::default(),
            "all at the current bias: nothing more"
        );

        // Room again (no limit): the detail comes back, also without a rebind.
        set_budget_mb(0);
        pin_detail_bias(0);
        let back = reconcile_detail_within(&scene, UNLIMITED);
        assert_eq!((back.grown, back.remaining), (5, 0), "{back:?}");
        finish_uploads(&ctx, &textures);
        assert_eq!(resident_bytes(&textures, &slots[..4]), full);
    }

    #[test]
    fn a_texture_whose_cooked_form_is_gone_is_read_back_off_the_frame_thread() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "waiting", 1, 1024);
        let (id, image) = &bound[0];
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slot = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap();
        finish_uploads(&ctx, &textures);

        // The budget (1 MiB) is passed by this texture alone: the bias moves and
        // the texture is trimmed, which needs no cooked form.
        set_budget_mb(1);
        pin_detail_bias(1);
        let trimmed = reconcile_detail_within(&scene, UNLIMITED);
        assert_eq!(
            (trimmed.trimmed, trimmed.waiting, trimmed.remaining),
            (1, 0, 0),
            "{trimmed:?}"
        );
        finish_uploads(&ctx, &textures);
        assert_eq!(textures.read().unwrap().texture(slot).unwrap().width(), 512);

        // The residency cache lets go of the cooked form (a budget under one
        // image and a newer image).
        let budget_guard = BudgetGuard::set(1);
        let filler = images(dir.path(), "filler", 1, 64);
        assert!(filler[0].1.is_resident() && !image.is_resident());

        // Room again: growing needs the cooked form, whose read starts on a
        // loader thread, and nothing is waited for.
        set_budget_mb(0);
        pin_detail_bias(0);
        let report = reconcile_detail_within(&scene, UNLIMITED);
        assert_eq!(
            (report.grown, report.waiting, report.remaining),
            (0, 1, 1),
            "{report:?}"
        );
        finish_uploads(&ctx, &textures);
        assert_eq!(textures.read().unwrap().texture(slot).unwrap().width(), 512);

        // The read finishes on a loader thread; a later frame takes it up.
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(30);
        let mut grown = 0;
        while grown == 0 && crate::clock::Instant::now() < deadline {
            grown = reconcile_detail_within(&scene, UNLIMITED).grown;
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(budget_guard);
        assert_eq!(grown, 1, "the texture was taken up once its form was back");
        finish_uploads(&ctx, &textures);
        assert_eq!(
            textures.read().unwrap().texture(slot).unwrap().width(),
            1024
        );
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    /// Run [`reconcile_detail_within`] with `budget` and write the staged uploads
    /// each time, until nothing is left, and return the sum of what it did.
    fn reconcile_to_the_end(
        ctx: &EngineGpuContext,
        scene: &GpuMirrorHandle,
        textures: &Arc<RwLock<TextureStore>>,
        budget: DetailBudget,
    ) -> (DetailReport, usize) {
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(60);
        let mut total = DetailReport::default();
        let mut calls = 0;
        loop {
            let report = reconcile_detail_within(scene, budget);
            calls += 1;
            if budget.textures != 0 {
                assert!(
                    report.grown + report.trimmed + report.waiting + report.busy <= budget.textures,
                    "one call looks at no more than its budget: {report:?}"
                );
            }
            total.grown += report.grown;
            total.trimmed += report.trimmed;
            total.waiting += report.waiting;
            finish_uploads(ctx, textures);
            if report.remaining == 0 {
                total.remaining = 0;
                return (total, calls);
            }
            assert!(
                crate::clock::Instant::now() < deadline,
                "it does not converge: {report:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn a_released_texture_is_not_brought_back_and_one_whose_image_is_gone_is_rebuilt() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        // 256 texels: the colour group's floor is 128, and a texture already at or below the floor loses nothing.
        let mut bound = images(dir.path(), "gone", 2, 256);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);

        // One is released by the scene (its image is still held); the other's
        // image is dropped while the scene still shows the texture.
        let released_id = bound[0].0;
        assert_eq!(shared_textures::release(&scene, released_id), 1);
        let dropped = bound.pop().unwrap();
        drop(dropped);

        pin_detail_bias(1);
        let (done, _) = reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(
            done.trimmed, 1,
            "only the one the scene still shows: {done:?}"
        );
        assert!(!shared_textures::holds_asset(&scene, released_id));
        assert_eq!(
            textures.read().unwrap().texture(slots[1]).unwrap().width(),
            128,
            "trimmed in its own slot, with nothing holding its image"
        );

        // Growing it back needs its texels: made again from its source.
        pin_detail_bias(0);
        let (done, _) = reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(done.grown, 1, "{done:?}");
        assert_eq!(
            textures.read().unwrap().texture(slots[1]).unwrap().width(),
            256,
            "rebuilt from its source, in its own slot"
        );
        drop(bound);
        pin_detail_bias(0);
    }

    #[test]
    fn many_waiting_textures_under_a_tiny_residency_budget_all_get_taken_up() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "livelock", 7, 512);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);

        // The budget (1 MiB) is passed: every texture is trimmed, no cooked
        // form needed.
        set_budget_mb(1);
        pin_detail_bias(1);
        let (shrunk, _) = reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(shrunk.trimmed, 7, "{shrunk:?}");

        // A residency budget below one image: every read evicts the one before.
        let budget_guard = BudgetGuard::set(1);
        let filler = images(dir.path(), "livelock-filler", 1, 64);
        assert!(filler[0].1.is_resident());
        assert!(
            bound
                .iter()
                .filter(|(_, image)| image.is_resident())
                .count()
                <= 1,
            "at most the newest is still resident"
        );

        // Room again: all seven grow, and each needs a read.
        set_budget_mb(0);
        pin_detail_bias(0);
        let two = DetailBudget {
            textures: 2,
            time: None,
        };
        let (done, calls) = reconcile_to_the_end(&ctx, &scene, &textures, two);
        drop(budget_guard);
        assert_eq!(done.grown, 7, "{done:?} after {calls} calls");
        let store = textures.read().unwrap();
        for &slot in &slots {
            assert_eq!(store.texture(slot).unwrap().width(), 512);
        }
        drop(store);
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    #[test]
    fn nothing_is_locked_or_read_once_every_store_is_at_the_current_bias() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "idle", 2, 64);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        for (id, image) in &bound {
            resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap();
        }
        finish_uploads(&ctx, &textures);
        // One pass finds nothing to do and marks every store clean.
        assert_eq!(
            reconcile_detail_within(&scene, UNLIMITED),
            DetailReport::default()
        );
        assert!(store_is_idle(store_address(&textures)));

        // With the registry locked by someone else, an idle call still answers.
        let guard = bound_registry().lock().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mirror = scene.clone();
        let worker = std::thread::spawn(move || {
            sender
                .send((
                    reconcile_detail(&mirror),
                    reconcile_detail_within(&mirror, UNLIMITED),
                ))
                .unwrap();
        });
        let answered = receiver.recv_timeout(std::time::Duration::from_secs(5));
        drop(guard);
        worker.join().unwrap();
        assert_eq!(
            answered.expect("an idle call took the registry lock"),
            (DetailReport::default(), DetailReport::default())
        );

        // A change of the bias ends the idle state; reconciling restores it.
        pin_detail_bias(1);
        assert!(!store_is_idle(store_address(&textures)));
        let (done, _) = reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(done.trimmed, 2);
        assert!(store_is_idle(store_address(&textures)));
        pin_detail_bias(0);
    }

    #[test]
    fn the_registry_forgets_released_assets_and_dropped_stores() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "prune", 3, 64);
        let count = |address: usize| {
            bound_registry()
                .lock()
                .unwrap()
                .entries
                .keys()
                .filter(|key| key.0 == address)
                .count()
        };
        set_budget_mb(0);
        pin_detail_bias(0);

        let (scene, textures) = scene(&ctx);
        let address = store_address(&textures);
        for (id, image) in &bound {
            resident_slot(*id, 1, image, TextureUse::Color, &scene).unwrap();
        }
        assert_eq!(count(address), 3);
        assert_eq!(shared_textures::release(&scene, bound[0].0), 1);
        assert_eq!(count(address), 3, "released, not yet swept");
        bound_registry().lock().unwrap().prune();
        assert_eq!(
            count(address),
            2,
            "the sweep drops what the store let go of"
        );

        // The sweep runs by itself every PRUNE_EVERY binds.
        assert_eq!(shared_textures::release(&scene, bound[1].0), 1);
        for _ in 0..PRUNE_EVERY {
            resident_slot(bound[2].0, 1, &bound[2].1, TextureUse::Color, &scene).unwrap();
        }
        assert_eq!(count(address), 1, "swept by the binds");

        // A store that is gone takes its entries with it.
        drop((scene, textures));
        bound_registry().lock().unwrap().prune();
        assert_eq!(count(address), 0);
    }

    #[test]
    fn two_scenes_on_one_device_keep_their_slots_when_the_bias_changes() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "twoscenes", 4, 512);
        let (scene_a, textures_a) = scene(&ctx);
        let (scene_b, textures_b) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let mut slots_a = Vec::new();
        let mut slots_b = Vec::new();
        for (id, image) in &bound {
            slots_a.push(resident_slot_staged(*id, 1, image, TextureUse::Color, &scene_a).unwrap());
        }
        finish_uploads(&ctx, &textures_a);
        // B shows something of its own first, so its slot numbers do not line up with A's.
        let filler = images(dir.path(), "twoscenes-filler", 1, 64);
        resident_slot(filler[0].0, 1, &filler[0].1, TextureUse::Color, &scene_b).unwrap();
        for (id, image) in &bound {
            slots_b.push(resident_slot_staged(*id, 1, image, TextureUse::Color, &scene_b).unwrap());
        }
        finish_uploads(&ctx, &textures_b);

        // The budget (1 MiB) is passed by four 512x512 textures once something binds.
        set_budget_mb(1);
        pin_detail_bias(1);
        let a = reconcile_detail_within(&scene_a, UNLIMITED);
        finish_uploads(&ctx, &textures_a);
        let bias = crate::texture_detail::detail_bias();
        assert!(bias >= 1);
        // The device now holds the smaller copies: B takes them, in its own slots.
        let b = reconcile_detail_within(&scene_b, UNLIMITED);
        finish_uploads(&ctx, &textures_b);
        assert_eq!((a.trimmed, a.remaining), (4, 0), "{a:?}");
        // The four are the device's trimmed texture already (nothing to do for B's slots
        // but to find that out); only B's own filler is a texture of its own.
        assert_eq!((b.trimmed, b.remaining), (1, 0), "{b:?}");
        let (store_a, store_b) = (textures_a.read().unwrap(), textures_b.read().unwrap());
        for index in 0..bound.len() {
            let (texture_a, texture_b) = (
                store_a.texture(slots_a[index]).unwrap(),
                store_b.texture(slots_b[index]).unwrap(),
            );
            assert_eq!(texture_a.width(), 512 >> bias);
            assert_eq!(
                texture_a, texture_b,
                "still one GPU texture for both scenes"
            );
        }
        drop((store_a, store_b));
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    // --- Per-texture demand --------------------------------------------------

    /// Shortens the demand timers for a test and puts them back when dropped.
    struct FastTimers;

    impl FastTimers {
        fn new(ms: u64) -> Self {
            TEST_TIMING_MS.store(ms, AtomicOrdering::Relaxed);
            Self
        }
    }

    impl Drop for FastTimers {
        fn drop(&mut self) {
            TEST_TIMING_MS.store(0, AtomicOrdering::Relaxed);
        }
    }

    /// The demand a view's measurement of the texture `handle` names makes: the id the
    /// shader's word is indexed by, and the level in the texture's whole chain.
    fn demand_for(handle: u32, needed_mip: u8) -> DemandEntry {
        DemandEntry {
            id: pulsar_scenedb::gpu::texture_entry::handle_id(handle),
            needed_mip,
        }
    }

    /// The first level of the full chain the texture of `handle` holds, as its entry
    /// says (what the shader adds to a level counted from the bound view).
    fn first_level_of(textures: &Arc<RwLock<TextureStore>>, handle: u32) -> Option<u32> {
        let store = textures.read().unwrap();
        store
            .entry(pulsar_scenedb::gpu::texture_entry::handle_id(handle))
            .filter(|entry| entry.physical != 0)
            .map(|entry| entry.first_level)
    }

    /// The first level the residency last asked the texture of `handle` to hold, from
    /// what it knows of it (not from the texture, which an evicted one has not).
    fn bound_level(textures: &Arc<RwLock<TextureStore>>, handle: u32) -> Option<u32> {
        let address = store_address(textures);
        let registry = bound_registry().lock().unwrap();
        registry
            .entries
            .iter()
            .find(|(key, entry)| key.0 == address && entry.handle == handle)
            .map(|(_, entry)| entry.level)
    }

    fn width_at(textures: &Arc<RwLock<TextureStore>>, slot: u32) -> u32 {
        textures.read().unwrap().texture(slot).unwrap().width()
    }

    #[test]
    fn far_textures_hold_fewer_levels_than_near_ones_and_resident_bytes_follow_demand() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _timers = FastTimers::new(120);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "demand-far", 3, 512);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        let all_full = resident_bytes(&textures, &slots);
        let (near, far, unseen) = (slots[0], slots[1], slots[2]);

        // A view needs level 0 of the near texture and level 6 of the far one.
        // Nothing drops at once: a level goes only after the delay.
        let entries = |_scene: &GpuMirrorHandle| [demand_for(near, 0), demand_for(far, 6)];
        let first = crate::texture_demand::submit(&scene, &entries(&scene));
        assert_eq!(
            (
                first.applied,
                first.ignored_stale,
                first.queued_grow,
                first.queued_trim
            ),
            (2, 0, 0, 0),
            "{first:?}"
        );
        assert_eq!(width_at(&textures, far), 512);

        // The views keep asking; the far texture's held level goes unrequested
        // for the delay and is trimmed to the level its requests ask for (the
        // coarse tier: 128 texels, level 2 of 512), never below.
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while width_at(&textures, far) == 512 && crate::clock::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(15));
            crate::texture_demand::submit(&scene, &entries(&scene));
            finish_uploads(&ctx, &textures);
        }
        assert_eq!(width_at(&textures, far), 128, "level 2, the coarse tier");
        assert_eq!(
            [near, far, 14].map(|handle| first_level_of(&textures, handle)),
            [Some(0), Some(2), None],
            "the level each texture holds, counted from the full chain, as its entry says"
        );
        assert_eq!(
            width_at(&textures, near),
            512,
            "the near texture keeps its detail"
        );
        assert_eq!(
            width_at(&textures, unseen),
            512,
            "a texture no demand named is left at what the budget allows"
        );
        let followed = resident_bytes(&textures, &slots);
        assert!(
            followed < all_full - all_full / 4,
            "resident bytes dropped with the far texture: {all_full} -> {followed}"
        );

        // The far texture comes close: it grows at once, in the same slot.
        let generation = textures
            .read()
            .unwrap()
            .entry(pulsar_scenedb::gpu::texture_entry::handle_id(far))
            .unwrap()
            .generation;
        let rising =
            crate::texture_demand::submit(&scene, &[demand_for(far, 0), demand_for(near, 0)]);
        assert_eq!((rising.applied, rising.queued_grow), (2, 1), "{rising:?}");
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        finish_uploads(&ctx, &textures);
        assert_eq!(width_at(&textures, far), 512, "grown in its own slot");
        let store = textures.read().unwrap();
        assert!(store.is_live(far));
        assert_eq!(
            store
                .entry(pulsar_scenedb::gpu::texture_entry::handle_id(far))
                .unwrap()
                .generation,
            generation,
            "the same texture keeps its id and its generation"
        );
        drop(store);
        assert_eq!(resident_bytes(&textures, &slots), all_full);
    }

    #[test]
    fn a_demand_that_flickers_does_not_thrash_the_texture() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _timers = FastTimers::new(200);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "demand-flicker", 1, 512);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let (id, image) = &bound[0];
        let slot = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap();
        finish_uploads(&ctx, &textures);

        // The measurement alternates between level 1 and level 2 every 10 ms
        // for three delays: the level held (0, one finer than measured 1) is
        // met every other time, so it is never let go.
        let mut changes = 0;
        let end = crate::clock::Instant::now() + std::time::Duration::from_millis(600);
        let mut needed = 1;
        while crate::clock::Instant::now() < end {
            let report = crate::texture_demand::submit(&scene, &[demand_for(slot, needed)]);
            changes += report.queued_grow + report.queued_trim;
            finish_uploads(&ctx, &textures);
            assert_eq!(width_at(&textures, slot), 512, "never let go");
            needed = if needed == 1 { 2 } else { 1 };
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(changes, 0, "no grow and no trim");

        // Steady at level 2 (wants level 1): after the delay it drops once,
        // to level 1, and stays.
        let mut widths = vec![width_at(&textures, slot)];
        let end = crate::clock::Instant::now() + std::time::Duration::from_millis(900);
        while crate::clock::Instant::now() < end {
            crate::texture_demand::submit(&scene, &[demand_for(slot, 2)]);
            finish_uploads(&ctx, &textures);
            let width = width_at(&textures, slot);
            if widths.last() != Some(&width) {
                widths.push(width);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(widths, [512, 256], "one trim, to the level asked for");
    }

    #[test]
    fn a_demand_never_holds_more_than_the_budget_allows_and_stale_generations_are_ignored() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "demand-budget", 4, 512);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(1);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        let bias = crate::texture_detail::detail_bias();
        assert!(bias >= 1, "four 512x512 textures pass a 1 MiB budget");
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(width_at(&textures, slots[0]), 512 >> bias);

        // The view needs the finest level, but the budget's floor holds.
        let report = crate::texture_demand::submit(&scene, &[demand_for(slots[0], 0)]);
        assert_eq!(
            (report.applied, report.queued_grow, report.busy),
            (1, 0, 0),
            "{report:?}"
        );
        finish_uploads(&ctx, &textures);
        assert_eq!(
            width_at(&textures, slots[0]),
            512 >> bias,
            "demand never raises a texture above what the budget allows"
        );

        // A measurement of an id nobody holds: one never allocated, and the one no
        // handle names.
        let stale = crate::texture_demand::submit(
            &scene,
            &[
                DemandEntry {
                    id: 15,
                    needed_mip: 0,
                },
                DemandEntry {
                    id: pulsar_scenedb::gpu::texture_entry::handle_id(
                        pulsar_scenedb::gpu::texture_entry::NONE_HANDLE,
                    ),
                    needed_mip: 0,
                },
            ],
        );
        assert_eq!((stale.applied, stale.ignored_stale), (0, 2), "{stale:?}");

        // An id released with its asset names nothing, and is not given to another
        // texture while a measurement of it may still be in flight (the store's
        // quarantine): a late word of the old texture is never read as the new one's.
        let released = pulsar_scenedb::gpu::texture_entry::handle_id(slots[3]);
        assert_eq!(shared_textures::release(&scene, bound[3].0), 1);
        bound_registry().lock().unwrap().prune();
        assert!(
            !textures.read().unwrap().is_live(slots[3]),
            "the handle is stale now"
        );
        assert!(textures.read().unwrap().texture(slots[3]).is_none());
        let other = images(dir.path(), "demand-other", 1, 512);
        let (id, image) = &other[0];
        let again = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap();
        assert_ne!(
            pulsar_scenedb::gpu::texture_entry::handle_id(again),
            released,
            "the released id waits out its quarantine"
        );
        let late = crate::texture_demand::submit(
            &scene,
            &[DemandEntry {
                id: released,
                needed_mip: 0,
            }],
        );
        assert_eq!((late.applied, late.ignored_stale), (0, 1), "{late:?}");
        set_budget_mb(0);
        pin_detail_bias(0);
        finish_uploads(&ctx, &textures);
    }

    #[test]
    fn a_change_waits_while_the_textures_upload_is_in_flight() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "demand-busy", 1, 1024);
        let (scene, textures) = scene(&ctx);
        // A 1 MiB budget, which this one texture passes: the bias settles at
        // the same level each time the texture is published.
        set_budget_mb(1);
        pin_detail_bias(0);
        let (id, image) = &bound[0];
        let slot = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap();
        finish_uploads(&ctx, &textures);
        let bias = crate::texture_detail::detail_bias();
        assert!(bias >= 1);
        assert_eq!(reconcile_detail_within(&scene, UNLIMITED).trimmed, 1);
        assert_eq!(width_at(&textures, slot), 1024 >> bias);

        // Room again: the grow is staged and not written yet.
        set_budget_mb(0);
        pin_detail_bias(0);
        assert_eq!(reconcile_detail_within(&scene, UNLIMITED).grown, 1);
        assert!(textures.read().unwrap().staged_backlog().0 > 0);

        // The budget is passed again while the upload is in flight: the trim waits.
        set_budget_mb(1);
        pin_detail_bias(bias);
        let waiting = reconcile_detail_within(&scene, UNLIMITED);
        assert_eq!(
            (waiting.busy, waiting.trimmed, waiting.remaining),
            (1, 0, 1),
            "{waiting:?}"
        );
        finish_uploads(&ctx, &textures);
        assert_eq!(width_at(&textures, slot), 1024, "the grow completed first");
        let done = reconcile_detail_within(&scene, UNLIMITED);
        assert_eq!((done.trimmed, done.remaining), (1, 0), "{done:?}");
        assert_eq!(width_at(&textures, slot), 1024 >> bias);
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    #[test]
    fn identical_cooks_share_one_slot_whatever_the_size_limit_that_removes_no_level() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "variants", 1, 64);
        let (id, image) = &bound[0];
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let with = |options| {
            resident_slot_with(
                *id,
                1,
                image,
                TextureUse::Color,
                options,
                &scene,
                TextureUpload::Whole,
            )
            .unwrap()
        };
        let default = with(TextureOptions::new(true, 0));
        assert_eq!(
            with(TextureOptions::new(true, 4096)),
            default,
            "a limit above the image removes no level: the same texture"
        );
        assert_eq!(
            with(TextureOptions::new(true, 64)),
            default,
            "a limit at the image's size too"
        );
        assert_eq!(textures.read().unwrap().upload_count(), 1);
        let smaller = with(TextureOptions::new(true, 16));
        assert_ne!(
            smaller, default,
            "a limit that drops levels is another texture"
        );
        assert_eq!(textures.read().unwrap().upload_count(), 2);
        assert_eq!(
            with(TextureOptions::new(true, 20)),
            smaller,
            "16 and 20 both leave off two levels"
        );
        assert_eq!(textures.read().unwrap().upload_count(), 2);

        // Compression the device cannot give is no different from none.
        let features = ctx.device().features();
        let uncompressed = with(TextureOptions::new(false, 0));
        assert_eq!(
            uncompressed == default,
            !features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            "the same slot exactly when both cook to the same format"
        );
    }

    #[test]
    fn a_demand_expires_to_what_the_requests_ask_for_and_never_flaps_between_two_levels() {
        let delay = 4_000;
        let mut demand = Demand::new(0, 0);
        // Asked for something coarser: noted, not acted on.
        demand.observe(3, 1_000);
        assert_eq!(demand.target, 0);
        assert!(!demand.expire(5, 2_000, delay));
        // A request that meets the held level renews it.
        demand.observe(0, 3_000);
        demand.observe(3, 6_000);
        assert!(!demand.expire(5, 6_000, delay), "met at 3 s, only 3 s ago");
        // Nothing met it for the delay: down to what is asked for.
        demand.observe(3, 8_000);
        assert!(demand.expire(5, 8_000, delay));
        assert_eq!(demand.target, 3);
        // Finer is at once, and renews.
        demand.observe(1, 9_000);
        assert_eq!(demand.target, 1);
        // No request names it for the delay: the coarse tier.
        assert!(demand.expire(5, 14_000, delay));
        assert_eq!(demand.target, 5);
    }

    #[test]
    fn scenes_that_ask_for_different_levels_hold_the_finest_and_drop_to_the_finest_that_remains() {
        let delay = 4_000;
        let mut demand = Demand::new(0, 0);
        // Scene A needs level 0, scenes B and C need 3 and 2, every 100 ms.
        for now in (0..6_000).step_by(100) {
            demand.observe(0, now);
            demand.observe(3, now);
            demand.observe(2, now);
            assert!(!demand.expire(5, now, delay), "A keeps it at 0 ({now} ms)");
        }
        // A stops: after the delay the finest that remains (2), not the last asked (2 or 3).
        let mut dropped = None;
        for now in (6_000..12_000).step_by(100) {
            demand.observe(3, now);
            demand.observe(2, now);
            demand.observe(3, now + 1);
            if demand.expire(5, now, delay) {
                dropped = Some(now);
                break;
            }
        }
        assert!(dropped.is_some());
        assert_eq!(demand.target, 2);
    }

    fn predict(lead_ms: u64, max_levels: u32, hysteresis_pct: u32) -> Predict {
        Predict {
            lead_ms,
            max_levels,
            hysteresis_pct,
        }
    }

    /// Measure `levels` one per `step_ms`, from `from`, as the trend predictor sees them.
    fn measure(demand: &mut Demand, levels: &[u32], from: u64, step_ms: u64, p: &Predict) -> u64 {
        let mut now = from;
        for level in levels {
            demand.observe_trending(*level, now, p, p.lead_ms);
            now += step_ms;
        }
        now - step_ms
    }

    #[test]
    fn a_level_that_falls_a_level_a_second_predicts_two_finer_with_a_two_second_horizon() {
        let p = predict(2_000, 4, 50);
        let mut demand = Demand::new(6, 0);
        let now = measure(&mut demand, &[6, 5, 4, 3], 0, 1_000, &p);
        assert_eq!(demand.target, 3, "measured");
        assert_eq!(demand.level(), 1, "3 asked 2 levels ahead");
        assert!(demand.is_predicted());
        let _ = now;
    }

    #[test]
    fn a_rising_or_flat_level_and_a_flicker_predict_nothing() {
        let p = predict(2_000, 4, 50);
        for levels in [[2, 3, 4, 5], [3, 3, 3, 3], [3, 2, 3, 2], [4, 3, 4, 3]] {
            let mut demand = Demand::new(6, 0);
            measure(&mut demand, &levels, 0, 300, &p);
            assert!(!demand.is_predicted(), "{levels:?}");
            assert_eq!(demand.level(), demand.target, "{levels:?}");
        }
        // Fewer than three samples is no trend.
        let mut demand = Demand::new(6, 0);
        measure(&mut demand, &[5, 2], 0, 300, &p);
        assert!(!demand.is_predicted());
    }

    #[test]
    fn the_boost_is_clamped_and_the_hysteresis_holds_back_a_slow_trend() {
        // 3 levels in 600 ms: 5 a second; 500 ms ahead is 2.5 levels: 3, clamped to 2.
        let mut demand = Demand::new(9, 0);
        measure(&mut demand, &[8, 7, 6, 5], 0, 200, &predict(500, 2, 50));
        assert_eq!(demand.target, 5);
        assert_eq!(demand.level(), 3, "at most 2 finer");
        // Max 0 levels: never.
        let mut demand = Demand::new(9, 0);
        measure(&mut demand, &[8, 7, 6, 5], 0, 200, &predict(500, 0, 50));
        assert!(!demand.is_predicted());
        // One level over 2 s, 500 ms ahead: a quarter of a level, under 50 percent.
        let mut demand = Demand::new(9, 0);
        measure(&mut demand, &[6, 6, 5], 0, 1_000, &predict(500, 4, 50));
        assert!(
            !demand.is_predicted(),
            "a quarter level is under the hysteresis"
        );
        // The same trend with no hysteresis predicts.
        let mut demand = Demand::new(9, 0);
        measure(&mut demand, &[6, 6, 5], 0, 1_000, &predict(500, 4, 0));
        assert_eq!(demand.level(), 4);
        // The floor holds: a measured 1 predicts 0 and no lower.
        let mut demand = Demand::new(9, 0);
        measure(&mut demand, &[3, 2, 1, 1], 0, 200, &predict(2_000, 4, 0));
        assert_eq!(demand.level(), 0);
    }

    #[test]
    fn a_prediction_lapses_on_its_own_timer_and_never_renews_the_measured_level() {
        let p = predict(500, 2, 50);
        let mut demand = Demand::new(9, 0);
        let now = measure(&mut demand, &[8, 7, 6, 5], 0, 200, &p);
        assert!(demand.is_predicted());
        let (last_met, last_seen) = (demand.last_met, demand.last_seen);
        assert_eq!(
            (last_met, last_seen),
            (now, now),
            "the measurement renewed them"
        );
        // Half a second later it has lapsed: the measured level is what remains.
        assert!(!demand.expire_ahead(now + 499, true));
        assert!(demand.expire_ahead(now + 500, true), "level moved coarser");
        assert!(!demand.is_predicted());
        assert_eq!(demand.level(), 5);
        // A view's entry is ahead of the measured level and is not a sighting.
        demand.note_ahead(2, now + 600, 500);
        assert_eq!(demand.level(), 2);
        assert_eq!((demand.last_met, demand.last_seen), (now, now));
        // The finest live prediction wins; turning the mode off drops them at once.
        demand.note_ahead(4, now + 700, 500);
        assert_eq!(demand.level(), 2);
        assert!(demand.expire_ahead(now + 700, false));
        assert_eq!(demand.level(), 5);
    }

    #[test]
    fn with_prediction_off_the_demand_is_exactly_the_measured_one() {
        // The same requests with and without the trend path: only the
        // prediction's fields differ, and with the mode off they are never set.
        let mut plain = Demand::new(0, 0);
        let mut off = Demand::new(0, 0);
        for (now, want) in [(0, 4), (150, 3), (400, 2), (900, 1), (1_300, 0), (5_000, 3)] {
            plain.observe(want, now);
            off.expire_ahead(now, false);
            off.observe(want, now);
            assert_eq!(plain, off);
            assert_eq!(off.level(), off.target);
        }
        assert_eq!(off.trend, Trend::default(), "off keeps no history");
    }

    #[test]
    fn requests_of_one_moment_merge_into_one_sample_the_finest_winning() {
        let mut trend = Trend::default();
        trend.push(5, 0);
        trend.push(3, 50);
        trend.push(4, 100);
        assert_eq!((trend.len, trend.samples[0].level), (1, 3));
        for step in 1..10 {
            trend.push(2, step * 300);
        }
        assert_eq!(
            usize::from(trend.len),
            TREND_SAMPLES,
            "a fixed ring, never more"
        );
    }

    #[test]
    fn the_policy_asks_for_the_trend_in_the_modes_that_use_it() {
        let mut policy = StreamingPolicy::default();
        assert_eq!(trend_params(&policy, false), None, "off by default");
        assert_eq!(trend_params(&policy, true), None);
        policy.demand_prediction = DemandPrediction::MipTrend;
        assert_eq!(trend_params(&policy, false), Some(predict(500, 2, 50)));
        policy.demand_prediction = DemandPrediction::MipTrendAndView;
        assert!(trend_params(&policy, false).is_some() && trend_params(&policy, true).is_some());
        policy.demand_prediction = DemandPrediction::CameraView;
        assert!(
            trend_params(&policy, false).is_some(),
            "no view yet: as mip_trend"
        );
        assert_eq!(
            trend_params(&policy, true),
            None,
            "a view feeds the device: no trend"
        );
        policy.predict_max_levels = 0;
        policy.demand_prediction = DemandPrediction::MipTrend;
        assert_eq!(trend_params(&policy, false), None);
    }

    #[test]
    fn the_feedback_clock_stops_with_the_stream() {
        let start = crate::clock::Instant::now();
        let mut clock = FeedbackClock::default();
        let step = pulsar_settings::project::streaming::defaults::FEEDBACK_MAX_STEP_MS;
        assert_eq!(step, 500);
        assert_eq!(clock.tick(start, step), 0);
        assert_eq!(
            clock.tick(start + std::time::Duration::from_millis(16), step),
            16
        );
        // Ten minutes without a delivery is half a second of feedback time.
        assert_eq!(
            clock.tick(start + std::time::Duration::from_secs(600), step),
            16 + step
        );
        // The limit is the setting's: a longer one lets a pause count for more.
        assert_eq!(
            clock.tick(start + std::time::Duration::from_secs(1200), 2_000),
            16 + step + 2_000
        );
        assert_eq!(
            clock.tick(start + std::time::Duration::from_secs(1800), 100),
            16 + step + 2_000 + 100
        );
    }

    #[test]
    fn the_coarse_tier_is_the_level_whose_longest_side_is_the_coarse_size() {
        assert_eq!(coarse_level(512, 512, 128), 2);
        assert_eq!(coarse_level(1024, 256, 128), 3);
        assert_eq!(
            coarse_level(100, 100, 128),
            0,
            "smaller than the coarse tier: whole"
        );
        assert_eq!(
            coarse_level(512, 512, 0),
            9,
            "no floor: all but the last level"
        );
    }

    // --- Demand merged over scenes, a stalled stream, idle gating --------------

    #[test]
    fn two_scenes_on_one_device_hold_the_texture_at_the_finest_either_needs() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let _timers = FastTimers::new(120);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "merged", 1, 512);
        let (id, image) = &bound[0];
        let (scene_a, textures_a) = scene(&ctx);
        let (scene_b, textures_b) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slot_a = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene_a).unwrap();
        finish_uploads(&ctx, &textures_a);
        let slot_b = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene_b).unwrap();
        finish_uploads(&ctx, &textures_b);

        // The editor viewport needs level 0, a preview on the same device needs
        // level 6 (the coarse tier). Both keep asking for 400 ms (three delays).
        let end = crate::clock::Instant::now() + std::time::Duration::from_millis(400);
        while crate::clock::Instant::now() < end {
            crate::texture_demand::submit(&scene_a, &[demand_for(slot_a, 0)]);
            crate::texture_demand::submit(&scene_b, &[demand_for(slot_b, 6)]);
            finish_uploads(&ctx, &textures_a);
            finish_uploads(&ctx, &textures_b);
            assert_eq!(
                (width_at(&textures_a, slot_a), width_at(&textures_b, slot_b)),
                (512, 512),
                "the preview cannot take the editor's detail away"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        // The editor stops asking: after the delay the texture is trimmed once,
        // to what the preview needs, in both scenes' slots.
        let mut widths = vec![width_at(&textures_b, slot_b)];
        let end = crate::clock::Instant::now() + std::time::Duration::from_millis(900);
        while crate::clock::Instant::now() < end {
            crate::texture_demand::submit(&scene_b, &[demand_for(slot_b, 6)]);
            reconcile_detail_within(&scene_a, UNLIMITED);
            finish_uploads(&ctx, &textures_a);
            finish_uploads(&ctx, &textures_b);
            let width = width_at(&textures_b, slot_b);
            if widths.last() != Some(&width) {
                widths.push(width);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(widths, [512, 128], "one trim");
        assert_eq!(
            width_at(&textures_a, slot_a),
            128,
            "the editor's slot shows it too"
        );

        // The editor comes back needing level 0: the texture grows, in both slots.
        crate::texture_demand::submit(&scene_a, &[demand_for(slot_a, 0)]);
        for _ in 0..3 {
            crate::texture_demand::submit(&scene_b, &[demand_for(slot_b, 6)]);
            reconcile_detail_within(&scene_a, UNLIMITED);
            finish_uploads(&ctx, &textures_a);
            finish_uploads(&ctx, &textures_b);
        }
        assert_eq!(width_at(&textures_a, slot_a), 512);
        assert_eq!(
            width_at(&textures_b, slot_b),
            512,
            "the preview takes the finer texture"
        );
    }

    #[test]
    fn a_stream_that_stopped_freezes_demand_instead_of_expiring_it() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let _timers = FastTimers::new(100);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "stalled", 1, 512);
        let (id, image) = &bound[0];
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slot = resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap();
        finish_uploads(&ctx, &textures);

        // One measurement says level 6 is enough; then the stream stops (a
        // hidden viewport): nothing is submitted, though frames keep running.
        crate::texture_demand::submit(&scene, &[demand_for(slot, 6)]);
        let end = crate::clock::Instant::now() + std::time::Duration::from_millis(800);
        while crate::clock::Instant::now() < end {
            reconcile_detail(&scene);
            reconcile_detail_within(&scene, UNLIMITED);
            finish_uploads(&ctx, &textures);
            assert_eq!(
                width_at(&textures, slot),
                512,
                "eight delays of wall time with no feedback shrink nothing"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // Feedback resumes (frames delivered, naming nothing): time runs again
        // and the unnamed texture falls to the coarse tier.
        let end = crate::clock::Instant::now() + std::time::Duration::from_secs(5);
        while width_at(&textures, slot) == 512 && crate::clock::Instant::now() < end {
            crate::texture_demand::delivered(&scene);
            reconcile_detail_within(&scene, UNLIMITED);
            finish_uploads(&ctx, &textures);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(width_at(&textures, slot), 128);
    }

    #[test]
    fn a_store_nobody_pumps_does_not_keep_another_stores_calls_busy() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "unpumped", 2, 64);
        let (pumped, pumped_textures) = scene(&ctx);
        let (never, never_textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        for (id, image) in &bound {
            resident_slot_staged(*id, 1, image, TextureUse::Color, &pumped).unwrap();
            resident_slot_staged(*id, 1, image, TextureUse::Color, &never).unwrap();
        }
        finish_uploads(&ctx, &pumped_textures);
        finish_uploads(&ctx, &never_textures);

        // The bias moves; one scene is pumped, the other is a preview that never is.
        pin_detail_bias(1);
        let (done, _) = reconcile_to_the_end(&ctx, &pumped, &pumped_textures, UNLIMITED);
        assert_eq!(done.trimmed, 2);
        assert!(
            store_is_idle(store_address(&pumped_textures)),
            "the pumped store is idle"
        );
        assert!(
            !store_is_idle(store_address(&never_textures)),
            "the store nobody pumps still has its work, which costs the others nothing"
        );
        pin_detail_bias(0);
    }

    #[test]
    fn busy_textures_at_the_head_do_not_use_up_the_budget() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "busyhead", 3, 512);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        let one = DetailBudget {
            textures: 1,
            time: None,
        };

        // The budget (1 MiB) is passed by the three together: the bias settles
        // wherever the budget puts it (a completed upload publishes the texture and
        // sets it from the budget, so the test sets the budget too).
        set_budget_mb(1);
        crate::texture_detail::rebalance(shared_textures::totals().native_bytes);
        let bias = crate::texture_detail::detail_bias();
        assert!(bias >= 1);

        // One texture is trimmed and grown again, its upload left in flight.
        assert_eq!(reconcile_detail_within(&scene, one).trimmed, 1);
        set_budget_mb(0);
        pin_detail_bias(0);
        assert_eq!(reconcile_detail_within(&scene, one).grown, 1);
        assert!(textures.read().unwrap().staged_backlog().0 >= 1);

        // The budget is passed again: that one is busy, the other two want a trim.
        // With a budget of one a call, two calls trim both whatever order the busy
        // one is met in, because a busy texture costs no budget.
        set_budget_mb(1);
        pin_detail_bias(bias);
        let (first, second) = (
            reconcile_detail_within(&scene, one),
            reconcile_detail_within(&scene, one),
        );
        assert_eq!(first.trimmed + second.trimmed, 2, "{first:?} {second:?}");
        finish_uploads(&ctx, &textures);
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        for &slot in &slots {
            assert_eq!(width_at(&textures, slot), 512 >> bias);
        }
        set_budget_mb(0);
        pin_detail_bias(0);
        pin_detail_bias(0);
    }

    #[test]
    fn the_report_shows_the_demanded_level_of_a_texture_with_demand_and_none_for_one_without() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "report-demand", 2, 256);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        crate::texture_demand::submit(&scene, &[demand_for(slots[0], 1)]);
        let snapshot = crate::texture_report::snapshot();
        let of = |id: AssetId| {
            snapshot
                .rows
                .iter()
                .find(|row| row.asset == id)
                .expect("a row for the texture")
                .demand
        };
        assert_eq!(
            of(bound[0].0).map(|d| d.level),
            Some(0),
            "one finer than measured"
        );
        assert_eq!(of(bound[1].0), None, "no view named it");
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    // --- Slot use, exhaustion and giving back the memory of the unseen ------

    /// What this scene's table looks like now.
    fn slot_use_of(textures: &Arc<RwLock<TextureStore>>) -> crate::texture_slots::SlotUse {
        let address = store_address(textures);
        crate::texture_slots::slot_use()
            .into_iter()
            .find(|use_| use_.store == address)
            .expect("the scene's table is known")
    }

    #[test]
    fn a_full_table_is_counted_once_per_image_and_is_one_finding_each() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let fill = images(dir.path(), "slots-fill", 16, 8);
        let over = images(dir.path(), "slots-over", 2, 8);
        let (scene, textures) = scene(&ctx);
        for (index, (id, image)) in fill.iter().enumerate() {
            // Handles count from id 1 (id 0 is the fallback) at generation 0.
            assert_eq!(
                resident_slot(*id, 1, image, TextureUse::Color, &scene),
                Ok(pulsar_scenedb::gpu::texture_entry::pack_handle(
                    index as u32 + 1,
                    0
                ))
            );
        }
        let use_ = slot_use_of(&textures);
        assert_eq!((use_.in_use, use_.unbound), (16, 0));
        // Full, with nothing refused yet: the table is nearly full, a warning.
        let findings =
            crate::texture_slots::findings_for(&[use_], crate::texture_slots::WARN_PERCENT);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].severity, pulsar_findings::Severity::Warning);

        // Three attempts for one image and one for another: no more slots.
        for _ in 0..3 {
            assert!(resident_slot(over[0].0, 1, &over[0].1, TextureUse::Color, &scene).is_err());
        }
        assert!(resident_slot(over[1].0, 1, &over[1].1, TextureUse::Color, &scene).is_err());

        let use_ = slot_use_of(&textures);
        assert_eq!((use_.in_use, use_.capacity, use_.unbound), (16, 16, 2));
        let counts: Vec<u64> = use_.recent.iter().map(|(_, attempts)| *attempts).collect();
        assert_eq!(counts, [3, 1], "oldest first, each with its own attempts");
        let findings = crate::texture_slots::findings_for(
            std::slice::from_ref(&use_),
            crate::texture_slots::WARN_PERCENT,
        );
        assert_eq!(findings.len(), 2, "one finding per image with no slot");
        assert!(
            findings
                .iter()
                .all(|f| f.severity == pulsar_findings::Severity::Error)
        );
        assert!(
            findings.iter().any(|f| f.detail.contains("(3 attempts)")),
            "{findings:?}"
        );
        assert!(
            findings
                .iter()
                .all(|f| f.metric.as_deref() == Some("16 / 16 slots"))
        );
        assert!(
            findings
                .iter()
                .all(|f| f.detail.contains("16 texture ids are held"))
        );

        // A slot comes back (an asset is unloaded) and the image binds: it is
        // no longer one that went without.
        assert_eq!(shared_textures::release(&scene, fill[0].0), 1);
        assert!(resident_slot(over[0].0, 1, &over[0].1, TextureUse::Color, &scene).is_ok());
        let use_ = slot_use_of(&textures);
        assert_eq!(use_.unbound, 1);
        assert_eq!(
            crate::texture_slots::findings_for(&[use_], crate::texture_slots::WARN_PERCENT).len(),
            1
        );
    }

    // --- The settings the policy reads ---------------------------------------

    #[test]
    fn the_demand_numbers_are_the_settings_and_default_to_the_old_constants() {
        let policy = StreamingPolicy::default();
        // The numbers the code had before they were settings.
        assert_eq!(
            crate::texture_demand::SHRINK_DELAY,
            std::time::Duration::from_secs(4)
        );
        assert_eq!(
            crate::texture_demand::SCAN_INTERVAL,
            std::time::Duration::from_millis(500)
        );
        assert_eq!(
            crate::texture_demand::MAX_FEEDBACK_STEP,
            std::time::Duration::from_millis(500)
        );
        let timing = demand_timing(&policy);
        assert_eq!(
            (timing.delay, timing.interval, timing.unseen),
            (4_000, 500, 15 * 4_000)
        );

        // The wanted level: one finer than measured, no coarser than the floor.
        for needed in 0..=u8::MAX {
            for floor in 0..=12 {
                assert_eq!(
                    demand_want(needed, policy.demand_margin_levels, floor),
                    u32::from(needed).saturating_sub(1).min(floor)
                );
            }
        }
        assert_eq!(
            demand_want(5, 0, 12),
            5,
            "no margin: exactly the measured level"
        );
        assert_eq!(demand_want(5, 3, 12), 2);
        assert_eq!(
            demand_want(5, 8, 12),
            0,
            "a margin past the chain asks for the top"
        );
        assert_eq!(demand_want(200, 1, 4), 4, "the floor holds");

        // The timers follow the settings.
        let tuned = StreamingPolicy {
            demand_shrink_delay_ms: 9_000,
            demand_scan_interval_ms: 125,
            evict_unseen_seconds: 300,
            ..policy
        };
        let timing = demand_timing(&tuned);
        assert_eq!(
            (timing.delay, timing.interval, timing.unseen),
            (9_000, 125, 300_000)
        );

        // The frame's budget: 8 binds and 2 ms; 0 lifts a limit.
        let budget = frame_budget(&policy);
        assert_eq!(
            (budget.textures, budget.time),
            (8, Some(std::time::Duration::from_millis(2)))
        );
        let open = frame_budget(&StreamingPolicy {
            asset_bind_max_per_frame: 0,
            asset_bind_budget_ms: 0,
            ..policy
        });
        assert_eq!((open.textures, open.time), (0, None));
        let wide = frame_budget(&StreamingPolicy {
            asset_bind_max_per_frame: 64,
            asset_bind_budget_ms: 10,
            ..policy
        });
        assert_eq!(
            (wide.textures, wide.time),
            (64, Some(std::time::Duration::from_millis(10)))
        );
    }

    #[test]
    fn eviction_pressure_is_the_percentage_of_the_budget_the_setting_names() {
        const MB: u64 = 1024 * 1024;
        let default = StreamingPolicy::default().evict_budget_percent;
        assert_eq!(default, 75);
        assert!(!under_pressure(74 * MB, 100 * MB, default));
        assert!(under_pressure(75 * MB, 100 * MB, default));
        assert!(under_pressure(75 * MB, 100 * MB, 50));
        assert!(!under_pressure(49 * MB, 100 * MB, 50));
        assert!(under_pressure(1, 100 * MB, 0), "0: any use of a budget");
        assert!(!under_pressure(u64::MAX, 0, 0), "no budget is no pressure");
        assert!(
            under_pressure(300 * MB, 100 * MB, 300),
            "a percentage above 100 asks for over-use"
        );
        assert!(!under_pressure(299 * MB, 100 * MB, 300));
    }

    /// Sets a setting of the process-wide `streaming` owner and puts it back.
    struct Setting {
        key: &'static str,
        was: engine_state::settings::ConfigValue,
    }

    impl Setting {
        fn set(key: &'static str, value: impl Into<engine_state::settings::ConfigValue>) -> Self {
            let handle = streaming_settings();
            let was = handle.get(key).expect("a streaming key");
            handle.set(key, value).expect("a value in range");
            Self { key, was }
        }
    }

    impl Drop for Setting {
        fn drop(&mut self) {
            let _ = streaming_settings().set(self.key, self.was.clone());
        }
    }

    /// The Demanded row of `id`, when the registry has one.
    fn demanded_of(id: AssetId) -> Option<crate::texture_report::Demanded> {
        demands()
            .into_iter()
            .find(|((asset, _), _)| *asset == id)
            .map(|(_, seen)| seen)
    }

    #[test]
    fn predicted_demand_follows_the_dropdown_live_and_is_marked_as_predicted() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _timers = FastTimers::new(120);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "predict-live", 2, 1024);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let _margin = Setting::set("texture_demand_margin_levels", 0_i64);
        let _off = Setting::set("texture_demand_prediction", "off");
        let _lead = Setting::set("texture_demand_predict_lead_ms", 1_000_i64);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        let (held, other) = (slots[0], slots[1]);
        // Both textures settle at their coarse tier (level 3, 128 texels).
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while (width_at(&textures, held) != 128 || width_at(&textures, other) != 128)
            && crate::clock::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(15));
            crate::texture_demand::submit(&scene, &[demand_for(held, 3), demand_for(other, 3)]);
            finish_uploads(&ctx, &textures);
        }
        assert_eq!(width_at(&textures, other), 128);
        // A view that comes closer: levels 3, 3, 2, a request every 250 ms.
        let approach = |slot: u32| {
            for needed in [3_u8, 3, 2] {
                std::thread::sleep(std::time::Duration::from_millis(250));
                crate::texture_demand::submit(&scene, &[demand_for(slot, needed)]);
            }
        };

        // Off (the default): exactly the measured level.
        approach(other);
        let seen = demanded_of(bound[1].0).expect("a demand");
        assert_eq!(
            (seen.level, seen.predicted),
            (2, false),
            "off asks for what was measured"
        );

        // The dropdown changed live: the same approach is predicted, two levels
        // finer (the boost clamp), and marked.
        let mode = Setting::set("texture_demand_prediction", "mip_trend");
        assert!(
            crate::texture_policy::changed(),
            "the idle check sees the change"
        );
        approach(held);
        let seen = demanded_of(bound[0].0).expect("a demand");
        assert_eq!(
            (seen.level, seen.predicted),
            (0, true),
            "measured 2, predicted 0"
        );

        // A view mode with no extrapolated view behaves as the trend.
        let view = Setting::set("texture_demand_prediction", "mip_trend_and_view");
        let _ = crate::texture_policy::current();
        approach(other);
        assert!(
            demanded_of(bound[1].0).expect("a demand").predicted,
            "as mip_trend"
        );
        drop(view);

        // Back to off: the prediction is dropped by the next timer check, the
        // measured level stays.
        drop(mode);
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while bound
            .iter()
            .any(|(id, _)| demanded_of(*id).is_some_and(|seen| seen.predicted))
            && crate::clock::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(60));
            crate::texture_demand::delivered(&scene);
            reconcile_detail(&scene);
        }
        let seen = demanded_of(bound[0].0).expect("a demand");
        assert!(
            !seen.predicted && seen.level >= 2,
            "off again: at most the measured level (it may have timed out coarser): {seen:?}"
        );
    }

    #[test]
    fn a_change_of_a_setting_reaches_a_finished_store_and_the_idle_frame_reads_no_database() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _timers = FastTimers::new(120);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "policy-live", 2, 512);
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        // The margin starts where it was; the tests below change it live.
        let _margin = Setting::set("texture_demand_margin_levels", 0_i64);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        let (held, other) = (slots[0], slots[1]);
        // Level 2 is measured: with no margin the texture ends at level 2, which
        // is its 128 texel coarse tier (a margin of 1 would hold level 1: 256).
        let named = |_scene: &GpuMirrorHandle| [demand_for(held, 2), demand_for(other, 0)];
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while width_at(&textures, held) == 512 && crate::clock::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(15));
            crate::texture_demand::submit(&scene, &named(&scene));
            finish_uploads(&ctx, &textures);
        }
        assert_eq!(
            width_at(&textures, held),
            128,
            "margin 0: exactly the measured level 2"
        );

        // Settle the store, then count database reads over a lot of idle frames.
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        finish_uploads(&ctx, &textures);
        let _ = crate::texture_policy::current();
        let reads = crate::texture_policy::database_reads();
        for _ in 0..20_000 {
            reconcile_detail(&scene);
        }
        assert_eq!(
            crate::texture_policy::database_reads(),
            reads,
            "an idle frame never reads the settings database"
        );
        assert!(!crate::texture_policy::changed());

        // A finer margin, live: the same measurement now holds the texture finer
        // (level 0 = 512), with no restart and no rebind. The change reaches the
        // store through the idle check, and the next measurement uses it.
        let margin = Setting::set("texture_demand_margin_levels", 2_i64);
        assert!(
            crate::texture_policy::changed(),
            "the idle check sees the change"
        );
        crate::texture_demand::submit(&scene, &named(&scene));
        assert!(!crate::texture_policy::changed());
        assert_eq!(
            crate::texture_policy::database_reads(),
            reads + 1,
            "one read for one change"
        );
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        finish_uploads(&ctx, &textures);
        assert_eq!(
            width_at(&textures, held),
            512,
            "needed 2, margin 2: level 0"
        );
        drop(margin);

        // The master switch, live: the demand that held a texture coarse goes and
        // the budget alone decides, with no measurement arriving.
        let _margin = Setting::set("texture_demand_margin_levels", 0_i64);
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while width_at(&textures, held) == 512 && crate::clock::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(15));
            crate::texture_demand::submit(&scene, &named(&scene));
            finish_uploads(&ctx, &textures);
        }
        assert_eq!(width_at(&textures, held), 128);
        let switch = Setting::set("texture_demand_enabled", false);
        let off = crate::texture_demand::submit(&scene, &named(&scene));
        assert_eq!(
            off,
            DemandReport::default(),
            "off: a measurement changes nothing"
        );
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        finish_uploads(&ctx, &textures);
        assert_eq!(
            width_at(&textures, held),
            512,
            "demand off: back to what the budget allows, with nothing measured"
        );
        // And it stays off: a later measurement is ignored too.
        std::thread::sleep(std::time::Duration::from_millis(400));
        crate::texture_demand::submit(&scene, &named(&scene));
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(width_at(&textures, held), 512);
        drop(switch);
        // On again: the demand starts from nothing and trims it again.
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while width_at(&textures, held) == 512 && crate::clock::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(15));
            crate::texture_demand::submit(&scene, &named(&scene));
            finish_uploads(&ctx, &textures);
        }
        assert_eq!(width_at(&textures, held), 128, "demand is back on");
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    #[test]
    fn a_change_of_the_budget_or_its_ceiling_moves_the_detail_at_once_with_nothing_published() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "budget-live", 6, 1024);
        let (scene, textures) = scene_with(&ctx, 20);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        finish_uploads(&ctx, &textures);
        assert_eq!(width_at(&textures, slots[0]), 1024);
        let native_mb = shared_textures::totals().native_bytes / (1024 * 1024);
        assert!(native_mb >= 6, "{native_mb} MB of textures");

        // A budget a quarter of what the textures take: a level goes from every
        // texture, though nothing is bound or published after the change.
        set_budget_mb((native_mb / 3) as i64);
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        let bias = crate::texture_detail::detail_bias();
        assert!(
            bias >= 1,
            "the budget moved the bias with no publish: {bias}"
        );
        assert_eq!(width_at(&textures, slots[0]), 1024 >> bias);

        // The ceiling is a setting too: no level may be dropped, and the textures
        // come back to full, over the budget.
        let _ceiling = Setting::set("texture_budget_max_bias", 0_i64);
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(crate::texture_detail::detail_bias(), 0);
        assert_eq!(width_at(&textures, slots[0]), 1024);
        drop(_ceiling);
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert!(
            crate::texture_detail::detail_bias() >= 1,
            "the ceiling is back: so is the drop"
        );
        set_budget_mb(0);
        reconcile_to_the_end(&ctx, &scene, &textures, UNLIMITED);
        assert_eq!(
            crate::texture_detail::detail_bias(),
            0,
            "no budget: all the detail"
        );
        assert_eq!(width_at(&textures, slots[0]), 1024);
    }

    /// A level goes, by closing its scene or by releasing its assets, and nothing
    /// binds or publishes afterwards: the scene that stays gets its detail back.
    #[test]
    fn the_detail_comes_back_when_a_level_unloads_with_nothing_bound_after() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let level = images(dir.path(), "unload-level", 5, 512);
        let kept = images(dir.path(), "unload-kept", 1, 256);
        let (kept_scene, kept_textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slot =
            resident_slot_staged(kept[0].0, 1, &kept[0].1, TextureUse::Color, &kept_scene).unwrap();
        finish_uploads(&ctx, &kept_textures);
        set_budget_mb(1);

        for closes_scene in [true, false] {
            let (level_scene, level_textures) = scene(&ctx);
            for (id, image) in &level {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &level_scene).unwrap();
            }
            finish_uploads(&ctx, &level_textures);
            reconcile_to_the_end(&ctx, &kept_scene, &kept_textures, UNLIMITED);
            assert!(
                crate::texture_detail::detail_bias() >= 1,
                "five 512x512 textures pass a 1 MiB budget"
            );
            assert_eq!(width_at(&kept_textures, slot), 128);

            // Kept to the end of the round when only the assets are released.
            let mut open = Some((level_scene, level_textures));
            if closes_scene {
                open = None;
            } else if let Some((level_scene, _)) = &open {
                for (id, _) in &level {
                    assert_eq!(shared_textures::release(level_scene, *id), 1);
                }
            }
            let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(30);
            while width_at(&kept_textures, slot) != 256 && crate::clock::Instant::now() < deadline {
                reconcile_detail(&kept_scene);
                finish_uploads(&ctx, &kept_textures);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(
                (
                    crate::texture_detail::detail_bias(),
                    width_at(&kept_textures, slot)
                ),
                (0, 256),
                "closes_scene: {closes_scene}"
            );
            drop(open);
        }
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    #[test]
    fn an_unseen_variant_gives_its_memory_back_under_pressure_and_binds_again_at_its_last_level() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _timers = FastTimers::new(40);
        let dir = tempfile::tempdir().unwrap();
        let bound = images(dir.path(), "evict", 12, 512);
        let (scene, textures) = scene_with(&ctx, 20);
        set_budget_mb(0);
        pin_detail_bias(0);
        let slots: Vec<u32> = bound
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, &scene).unwrap()
            })
            .collect();
        // The same image of texture 2, sampled as data: another variant, which a
        // view keeps naming.
        let data_slot =
            resident_slot_staged(bound[2].0, 1, &bound[2].1, TextureUse::Data, &scene).unwrap();
        finish_uploads(&ctx, &textures);
        let resident = |slot: u32| textures.read().unwrap().texture(slot).is_some();

        // The budget is what the textures take in full, rounded up: they are
        // under it, and at 75 percent or more of it.
        const MB: u64 = 1024 * 1024;
        let native = shared_textures::totals().native_bytes;
        let megabytes = native.div_ceil(MB);
        assert!(
            native * 4 >= megabytes * MB * 3,
            "{native} bytes of {megabytes} MB"
        );
        set_budget_mb(megabytes as i64);

        // Every view names every texture once; then only texture 0 and the data
        // variant of texture 2 are named.
        let mut all: Vec<DemandEntry> = slots.iter().map(|&slot| demand_for(slot, 0)).collect();
        all.push(demand_for(data_slot, 0));
        crate::texture_demand::submit(&scene, &all);
        let seen = [demand_for(slots[0], 0), demand_for(data_slot, 0)];
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(30);
        while resident(slots[1]) && crate::clock::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            crate::texture_demand::submit(&scene, &seen);
            reconcile_detail_within(&scene, UNLIMITED);
            finish_uploads(&ctx, &textures);
        }
        assert!(
            !resident(slots[1]),
            "unseen for a long time: its memory is given back"
        );
        assert!(resident(slots[0]), "the texture a view names stays");
        assert!(resident(data_slot), "the data variant a view names stays");
        assert!(
            !resident(slots[2]),
            "the colour variant of the same image nobody names is judged on its own"
        );
        {
            // The ids are kept (rows holding the handles read the fallback, and no other
            // texture takes them), the physical slots are not: only the two textures a view
            // names are bound, so eleven slots are free for other textures.
            let store = textures.read().unwrap();
            assert_eq!(store.ids_in_use(), 13, "every texture keeps its id");
            assert_eq!(
                store.slots_in_use(),
                2,
                "eviction gives the physical slots back"
            );
            assert_eq!(store.physical_free(), store.slot_capacity() - 2);
            let gone = store
                .entry(pulsar_scenedb::gpu::texture_entry::handle_id(slots[1]))
                .unwrap();
            assert_eq!(
                gone.physical, 0,
                "an evicted texture is bound nowhere: it reads the fallback"
            );
            assert!(store.is_live(slots[1]), "and its handle is still its own");
        }
        // The level it comes back at is the last one it had (the coarse floor), not 0.
        let gone_level =
            bound_level(&textures, slots[1]).expect("the residency still knows the texture");
        assert!(gone_level >= 2, "{gone_level}");
        let id = pulsar_scenedb::gpu::texture_entry::handle_id(slots[1]);
        let generation = textures.read().unwrap().entry(id).unwrap().generation;

        // A view still names it (the measurement of an id that shows the fallback says
        // only that, and it arrives by id, though the texture holds no physical slot): it
        // binds again under the same handle at the level it had, and does not grow and
        // shrink while the views keep naming it.
        let last_width = 512 >> gone_level;
        let named = [demand_for(slots[1], u8::MAX)];
        crate::texture_demand::submit(&scene, &named);
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(20);
        while !resident(slots[1]) && crate::clock::Instant::now() < deadline {
            reconcile_detail_within(&scene, UNLIMITED);
            finish_uploads(&ctx, &textures);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(resident(slots[1]), "bound again in its own slot");
        assert_eq!(
            width_at(&textures, slots[1]),
            last_width,
            "no finer than it was"
        );
        let mut changes = 0;
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            let report = crate::texture_demand::submit(&scene, &named);
            changes += report.queued_grow + report.queued_trim;
            reconcile_detail_within(&scene, UNLIMITED);
            finish_uploads(&ctx, &textures);
            assert_eq!(
                width_at(&textures, slots[1]),
                last_width,
                "no restaging loop"
            );
        }
        assert_eq!(changes, 0, "no grow and no trim once it is back");
        let store = textures.read().unwrap();
        let back = store.entry(id).unwrap();
        assert_eq!(
            back.generation, generation,
            "the same texture, the same handle: no row was touched"
        );
        assert_ne!(
            back.physical, 0,
            "bound again, in a physical slot of the table"
        );
        assert!(
            store
                .texture_at(back.physical)
                .is_some_and(|bound| Some(bound) == store.texture(slots[1])),
            "the physical slot holds the texture the handle names"
        );
        assert_eq!(store.ids_in_use(), 13);
        assert_eq!(store.slots_in_use(), 3);
        drop(store);
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    // A group a plugin would register: no size limit.
    inventory::submit! {
        crate::texture_groups::TextureGroupRegistration {
            origin: pulsar_plugins::engine_origin!(),
            id: "tests_unlimited",
            label: "Test Unlimited",
            default_for: &[],
            presets: [crate::texture_groups::GroupValues {
                max_size: 0,
                min_resident_mip_size: 64,
                mip_bias: 0,
                coarse_size: 0,
                normal_format: crate::cooked_texture::NormalFormat::Bc7,
            }; 4],
        }
    }

    #[test]
    fn a_claim_that_arrives_later_makes_one_resolution_and_a_larger_texture_on_the_next_load() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claimed.png");
        image::RgbImage::from_fn(2300, 2300, |x, y| {
            image::Rgb([(x / 9) as u8, (y / 9) as u8, 3])
        })
        .save(&path)
        .unwrap();
        let source = texture_source_for_file(&path);
        let (scene, textures) = scene_with(&ctx, 8);
        set_budget_mb(0);
        pin_detail_bias(0);
        let cursor = crate::texture_groups::StaleCursor::new();

        // The first component wants it as data: the data group's size (2048 here).
        needed_texture(&source, TextureUse::Data);
        let first = decode_image_file_for(&path, TextureUse::Data).unwrap();
        assert_eq!(first.width.max(first.height), 2048);
        let id = AssetId::of(TEXTURE_ASSET_KIND, &source);
        let slot = resident_slot_staged(id, 1, &first, TextureUse::Data, &scene).unwrap();
        finish_uploads(&ctx, &textures);
        let before = width_at(&textures, slot);

        // A second component claims a group with no limit, later. One
        // resolution, whoever asks: the larger size wins for everyone.
        needed_texture_in_group(&source, TextureUse::Data, "tests_unlimited");
        let resolved = texture_source_values(&source);
        assert_eq!(resolved.max_size, 0, "no limit is the largest");
        let again = decode_image_file_for(&path, TextureUse::Data).unwrap();
        assert_eq!(
            again.held.values, resolved,
            "the loader, the cook cap and the entry agree"
        );
        assert_eq!(again.held.cap, 0);
        assert_eq!(
            crate::texture_groups::cook_settings(again.held.cap, CookFormat::Bc7, TextureUse::Data),
            crate::texture_groups::cook_settings(
                resolved.max_size,
                CookFormat::Bc7,
                TextureUse::Data
            ),
            "one cook key"
        );

        // The bound texture was loaded at 2048: its source is reported for the
        // host to load again (the claim reaches it on the next pump).
        reconcile_detail_within(&scene, UNLIMITED);
        assert!(
            cursor.read(usize::MAX).contains(&source),
            "a texture loaded at another size than its groups now ask for is reported"
        );

        // Loaded again (a new revision of the same asset), it takes the same
        // slot, larger.
        let second = resident_slot_staged(id, 2, &again, TextureUse::Data, &scene).unwrap();
        finish_uploads(&ctx, &textures);
        assert_eq!(second, slot, "one texture, one slot");
        assert_eq!(width_at(&textures, slot), 2300, "the larger size won");
        assert!(width_at(&textures, slot) > before);
        // The entry follows the image now bound: its cap and size agree.
        let registry = bound_registry().lock().unwrap();
        let entry = registry
            .entries
            .values()
            .find(|entry| entry.id == id)
            .expect("bound");
        assert_eq!((entry.cap, entry.width), (0, 2300));
        drop(registry);
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    #[test]
    fn a_released_claim_lets_the_size_fall_back_and_the_last_owner_decides() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let source = "/claims_test/pic.png";
        let plain = texture_source_values(source);
        claim_texture_group(1, source, TextureUse::Color, "tests_unlimited");
        assert_eq!(texture_source_values(source).max_size, 0);
        // Claiming again, or by a second owner, is free and changes nothing.
        let owners = || -> Vec<u64> {
            claimed_groups()
                .lock()
                .unwrap()
                .get(source)
                .map(|claims| {
                    claims
                        .iter()
                        .flat_map(|claim| claim.owners.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        claim_texture_group(1, source, TextureUse::Color, "tests_unlimited");
        claim_texture_group(2, source, TextureUse::Color, "tests_unlimited");
        assert_eq!(owners(), [1, 2], "one group, two owners, once each");
        // Releasing what nobody holds is free too.
        release_texture_claim(9, source, "tests_unlimited");
        release_texture_claim(1, source, "no_such_group");
        assert_eq!(owners(), [1, 2]);
        // One owner left: the group stays. The last one goes: the size falls back.
        release_texture_claim(1, source, "tests_unlimited");
        assert_eq!(owners(), [2]);
        assert_eq!(texture_source_values(source).max_size, 0);
        release_texture_claim(2, source, "tests_unlimited");
        assert_eq!(texture_source_values(source), plain);
        assert!(owners().is_empty());
        // A component that goes away gives back everything it claimed; a
        // permanent claim (no owner) outlives it.
        let other = "/claims_test/other.png";
        claim_texture_group(5, source, TextureUse::Color, "tests_unlimited");
        claim_texture_group(5, other, TextureUse::Color, "tests_unlimited");
        needed_texture_in_group(other, TextureUse::Color, "tests_unlimited");
        release_texture_claims(5);
        assert_eq!(texture_source_values(source), plain);
        assert_eq!(
            texture_source_values(other).max_size,
            0,
            "the permanent claim stays"
        );
    }
    // --- Texture groups: the floor and the bias of a group ---------------------

    /// Decode `path` as the group `values` say, as a loader does.
    fn decode_in_group(
        path: &std::path::Path,
        values: crate::texture_groups::GroupValues,
    ) -> LoadedTexture {
        decode_image_file_at(path, values, values.max_size, TextureUse::Color).unwrap()
    }

    fn group(max_size: u32, floor: u32, bias: u32) -> crate::texture_groups::GroupValues {
        crate::texture_groups::GroupValues {
            max_size,
            min_resident_mip_size: floor,
            mip_bias: bias,
            coarse_size: 128,
            normal_format: Default::default(),
        }
    }

    #[test]
    fn a_groups_smallest_mip_is_the_floor_of_the_demand_and_its_bias_lowers_what_it_holds() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let _timers = FastTimers::new(60);
        let dir = tempfile::tempdir().unwrap();
        let save = |name: &str| {
            let path = dir.path().join(name);
            image::RgbImage::from_fn(512, 512, |x, y| image::Rgb([x as u8, y as u8, 9]))
                .save(&path)
                .unwrap();
            path
        };
        let (scene, textures) = scene(&ctx);
        set_budget_mb(0);
        pin_detail_bias(0);

        // Two textures in two groups: the floor is 256 texels for one, 64 for the other.
        // These values are the test's own, not the registry's, and `refresh_group_values`
        // rereads every bound entry's values from the registry whenever the groups'
        // generation moved since it last ran (process-wide state). The first read of the
        // settings, the policy watch and the device tier (`note_device`, which the first bind
        // of a process notes) move that generation too, so in a process that has not done
        // those yet (this test run alone) the first reconcile replaced the test's floor of
        // 64 with the default group's 128; after any other test had bound a texture it did
        // not. Doing them and applying the generation now, with nothing bound, makes the
        // test the same in either order.
        let device = scene.store().device_arc();
        let _ = crate::texture_policy::current();
        crate::texture_groups::note_device(device.features(), &device.limits());
        let _ = texture_source_values("settings-and-overrides-are-read");
        refresh_group_values();
        let high_floor = decode_in_group(&save("floor-high.png"), group(0, 256, 0));
        let low_floor = decode_in_group(&save("floor-low.png"), group(0, 64, 0));
        let (id_a, id_b) = (
            AssetId::of(TEXTURE_ASSET_KIND, "group-floor-high"),
            AssetId::of(TEXTURE_ASSET_KIND, "group-floor-low"),
        );
        let slot_a = resident_slot_staged(id_a, 1, &high_floor, TextureUse::Color, &scene).unwrap();
        let slot_b = resident_slot_staged(id_b, 1, &low_floor, TextureUse::Color, &scene).unwrap();
        finish_uploads(&ctx, &textures);
        assert_eq!(
            (width_at(&textures, slot_a), width_at(&textures, slot_b)),
            (512, 512)
        );

        // Both are far away (level 6 measured): demand drops each to its floor.
        let entries = [demand_for(slot_a, 6), demand_for(slot_b, 6)];
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(20);
        while width_at(&textures, slot_b) > 64 && crate::clock::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(15));
            crate::texture_demand::submit(&scene, &entries);
            finish_uploads(&ctx, &textures);
        }
        assert_eq!(width_at(&textures, slot_b), 64, "the floor of 64 texels");
        assert_eq!(
            width_at(&textures, slot_a),
            256,
            "the other group's floor holds its texture at 256 texels"
        );

        // The bias of a group is on top of the budget's: 512 texels, one level
        // for the group and one for the budget, is 128.
        pin_detail_bias(1);
        let biased = decode_in_group(&save("bias.png"), group(0, 64, 1));
        let plain = decode_in_group(&save("plain.png"), group(0, 64, 0));
        let slot_biased = resident_slot_staged(
            AssetId::of(TEXTURE_ASSET_KIND, "group-bias"),
            1,
            &biased,
            TextureUse::Color,
            &scene,
        )
        .unwrap();
        let slot_plain = resident_slot_staged(
            AssetId::of(TEXTURE_ASSET_KIND, "group-plain"),
            1,
            &plain,
            TextureUse::Color,
            &scene,
        )
        .unwrap();
        finish_uploads(&ctx, &textures);
        assert_eq!(width_at(&textures, slot_biased), 128);
        assert_eq!(width_at(&textures, slot_plain), 256);
        set_budget_mb(0);
        pin_detail_bias(0);
    }

    #[test]
    fn a_texture_is_decoded_to_its_groups_size_and_the_cook_key_follows_only_that() {
        let _residency = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        image::RgbImage::from_fn(1024, 512, |x, y| image::Rgb([x as u8, y as u8, 1]))
            .save(&path)
            .unwrap();
        let capped = decode_in_group(&path, group(256, 64, 0));
        assert_eq!((capped.width, capped.height), (256, 128));
        let free = decode_in_group(&path, group(0, 64, 0));
        assert_eq!((free.width, free.height), (1024, 512), "0 is no limit");
        // Another floor, bias or first-version size is the same decode and the
        // same cooked bytes; another size is not.
        let other = decode_in_group(
            &path,
            crate::texture_groups::GroupValues {
                max_size: 256,
                min_resident_mip_size: 512,
                mip_bias: 3,
                coarse_size: 32,
                normal_format: Default::default(),
            },
        );
        assert_eq!((other.width, other.height), (256, 128));
        assert_eq!(
            other.held.cap, capped.held.cap,
            "the cap that is cooked is the size alone"
        );
    }
}

/// Sets the residency budget for a test and puts the old one back when it is
/// dropped, also when the test panics, so one test cannot change the next.
#[cfg(test)]
struct BudgetGuard(usize);

#[cfg(test)]
impl BudgetGuard {
    fn set(bytes: usize) -> Self {
        let old = pulsar_scenedb::residency_budget();
        pulsar_scenedb::set_residency_budget(bytes);
        Self(old)
    }
}

#[cfg(test)]
impl Drop for BudgetGuard {
    fn drop(&mut self) {
        pulsar_scenedb::set_residency_budget(self.0);
    }
}
