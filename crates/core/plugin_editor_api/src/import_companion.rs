//! # Import companions
//!
//! A plugin can offer to do extra work when the user imports a source file,
//! without the engine knowing what that work is. The shader plugin, for
//! example, offers to build a material from the images found next to an
//! imported model; the import pipeline only knows "a companion has an offer
//! for these sources", shows its label, and runs it if the user accepts.
//!
//! The contract is deliberately one-directional and made of neutral data:
//!
//! - the host describes what it found in the source as [`SourceSurface`]s
//!   (a named surface slot plus the image files it refers to, by role);
//! - the companion answers with an [`ImportOffer`] and, when accepted,
//!   [`CompanionOutput`]s: files it wrote, optionally to be used as the
//!   default for a surface slot;
//! - the host describes the lamps of the source as [`SourceLamp`]s, and the
//!   companion answers with the [`ModelComponent`]s it makes of them. The host
//!   writes them, with the model's own, as one class the user places.
//!
//! Nothing here names a material, a shader or a blueprint. A companion is
//! registered by the host (built-in providers at startup); the registry lives
//! in the host, since a plugin library links its own copy of this crate.

use std::path::{Path, PathBuf};

/// What an image is for, as far as the source says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceImageRole {
    BaseColor,
    Normal,
    /// A roughness map on its own.
    Roughness,
    /// A metalness map on its own.
    Metallic,
    /// Roughness and metalness packed in one image (green and blue).
    MetallicRoughness,
    Occlusion,
    Emissive,
    /// How much of the light glass lets through, by texel (red channel;
    /// glTF's `KHR_materials_transmission` texture), scaling its
    /// specular transmission.
    Transmission,
}

/// How a source surface maps its mesh UVs onto one of its images, as the
/// source authors it: glTF's `KHR_texture_transform`. The image is sampled
/// at `offset + R(rotation) * (scale * uv)`, with
/// `R(θ)(u, v) = (cos θ u + sin θ v, -sin θ u + cos θ v)` and the UV origin
/// at the image's top-left. A companion that builds a surface from the
/// image keeps this mapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceUvTransform {
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    /// Radians.
    pub rotation: f32,
}

impl SourceUvTransform {
    /// UVs as they are.
    pub const IDENTITY: Self = Self {
        offset: [0.0, 0.0],
        scale: [1.0, 1.0],
        rotation: 0.0,
    };

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }
}

impl Default for SourceUvTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// An image file a source surface refers to, located on disk.
#[derive(Clone, Debug)]
pub struct SourceImage {
    pub role: SourceImageRole,
    pub path: PathBuf,
    /// The mesh UV set the image is sampled with (glTF `texCoord`).
    pub uv_set: u32,
    /// How the UVs map onto the image.
    pub transform: SourceUvTransform,
    /// For a normal map: its green channel points down the image (the
    /// DirectX convention) rather than up (OpenGL's and glTF's).
    pub green_down: bool,
    /// For an emissive image: what its colour is multiplied by, so a texture
    /// (at most 1) can emit more than 1.
    pub strength: f32,
}

impl SourceImage {
    /// `path` for `role`, read from UV set 0 as it is: an image found next
    /// to the source rather than named by one of its texture slots.
    pub fn new(role: SourceImageRole, path: PathBuf) -> Self {
        Self {
            role,
            path,
            uv_set: 0,
            transform: SourceUvTransform::IDENTITY,
            green_down: false,
            strength: 1.0,
        }
    }
}

/// How a source surface covers what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SourceAlpha {
    /// The base colour's alpha is not coverage.
    #[default]
    Opaque,
    /// Texels whose alpha (times the factor's) is under `cutoff` are holes.
    Mask { cutoff: f32 },
    /// Blended by the base colour's alpha (times the factor's).
    Blend,
}

/// The constants a source surface multiplies its images by (and uses alone
/// where it has none), from a format that states them exactly (glTF).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceFactors {
    /// Linear colour and alpha.
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    /// Linear emission.
    pub emissive: [f32; 3],
    pub alpha: SourceAlpha,
    /// The share of light a thin two-sided surface scatters through itself (0 to
    /// 1; leaves, paper): the material graph's `transmission`. 0 for an opaque one.
    pub transmission: f32,
    /// The share of light a surface lets straight through (0 to 1; glass): the
    /// graph's `specular_transmission`, drawn refracted and tinted. 0 for an
    /// opaque one.
    pub specular_transmission: f32,
    /// Glass's index of refraction (1.5 for none stated).
    pub ior: f32,
    /// The volume under a glass surface: its thickness in the mesh's units (0:
    /// a thin wall) and the colour white light keeps after crossing
    /// `attenuation_distance` of it (0: no absorption).
    pub thickness: f32,
    pub attenuation_color: [f32; 3],
    pub attenuation_distance: f32,
    /// The surface is seen from both sides (glTF `doubleSided`): drawn
    /// without back-face culling.
    pub double_sided: bool,
    /// The sheen layer of a cloth (`KHR_materials_sheen`): its colour (black:
    /// none) and roughness.
    pub sheen_color: [f32; 3],
    pub sheen_roughness: f32,
    /// `KHR_materials_unlit`: the base colour is drawn as it is, lit by nothing.
    pub unlit: bool,
    /// `KHR_materials_specular`: the colour and weight of a dielectric's
    /// specular (white and 1 for none).
    pub specular_color: [f32; 3],
    pub specular_weight: f32,
    /// `KHR_materials_clearcoat`: the coat's strength (0: none) and roughness.
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    /// The base colour is multiplied by the mesh's vertex colours (glTF's
    /// `COLOR_0`), and a blended surface's coverage by their alpha.
    pub vertex_colors: bool,
}

/// What a surface that states nothing has (glTF's neutral values): white,
/// dielectric, half rough, opaque.
impl Default for SourceFactors {
    fn default() -> Self {
        Self {
            base_color: [1.0; 4],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0; 3],
            alpha: SourceAlpha::Opaque,
            transmission: 0.0,
            specular_transmission: 0.0,
            ior: 1.5,
            thickness: 0.0,
            attenuation_color: [1.0; 3],
            attenuation_distance: 0.0,
            double_sided: false,
            sheen_color: [0.0; 3],
            sheen_roughness: 0.0,
            unlit: false,
            specular_color: [1.0; 3],
            specular_weight: 1.0,
            clearcoat: 0.0,
            clearcoat_roughness: 0.0,
            vertex_colors: false,
        }
    }
}

/// One surface slot of an imported source (an FBX material) and the image
/// files found for it.
#[derive(Clone, Debug)]
pub struct SourceSurface {
    /// The slot index on the native asset this surface belongs to.
    pub slot: u32,
    pub name: String,
    pub images: Vec<SourceImage>,
    /// `None` where the format's constants are not a complete description of
    /// the surface; its images then speak for themselves.
    pub factors: Option<SourceFactors>,
    /// The source states that this surface is seen from both sides, for a
    /// format that says so without `factors` (which state it themselves).
    /// `false` is also what a source that says nothing gives.
    pub double_sided: bool,
    /// The mesh's vertex colours multiply its base colour, for a format
    /// without `factors` (which state it themselves).
    pub vertex_colors: bool,
}

/// What kind of lamp a [`SourceLamp`] is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SourceLampKind {
    /// Parallel light, as a sun's.
    Directional,
    Point,
    /// A cone, from its axis: full inside `inner`, none outside `outer`
    /// (radians).
    Spot {
        inner: f32,
        outer: f32,
    },
    /// A rectangle that shines from one face, its width along
    /// [`SourceLamp::across`] (metres).
    Area {
        width: f32,
        height: f32,
    },
}

/// A lamp of an imported source, where it stands in the model: in the space of
/// the native asset, the import's scale and up axis applied.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceLamp {
    /// Names this lamp in its source, the same on every import: the names of
    /// the nodes above it and its own.
    pub key: String,
    pub kind: SourceLampKind,
    /// Linear, without the intensity.
    pub color: [f32; 3],
    /// Lux for [`SourceLampKind::Directional`], candela for the others.
    pub intensity: f32,
    /// How far it reaches, in metres; `None` where the source sets no end.
    pub range: Option<f32>,
    pub position: [f32; 3],
    /// Unit vector: where it shines.
    pub direction: [f32; 3],
    /// Unit vector across [`Self::direction`].
    pub across: [f32; 3],
}

/// Where a [`ModelComponent`] stands in the model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelPlace {
    pub position: [f64; 3],
    /// A unit quaternion, `x, y, z, w`.
    pub rotation: [f32; 4],
}

/// A component of an imported model, made by the plugin that owns its class.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelComponent {
    /// Names what it was made from, the same on every import. Unique among the
    /// components of one maker.
    pub key: String,
    pub class_name: String,
    /// The component as a level stores it. What it leaves out is the class's
    /// default.
    pub data: serde_json::Value,
    /// `None` for one that stands at the model's origin.
    pub place: Option<ModelPlace>,
}

/// What the host knows before the user decides, cheap to compute.
pub struct ImportProbe<'a> {
    /// The importer that will convert the sources (`mesh`).
    pub importer: &'a str,
    /// The source files about to be imported.
    pub sources: &'a [PathBuf],
    /// Image files found next to the sources (same folder, a `textures`
    /// subfolder, the model's `.fbm` folder).
    pub nearby_images: &'a [PathBuf],
}

/// A companion's offer, shown as an option in the import configurator.
#[derive(Clone, Debug)]
pub struct ImportOffer {
    pub label: String,
    pub description: String,
    pub default_enabled: bool,
}

/// What a companion works from when it runs, after the native asset exists.
pub struct ImportCompanionContext<'a> {
    pub project_root: &'a Path,
    pub source: &'a Path,
    /// The primary native asset the import wrote.
    pub native_asset: &'a Path,
    pub surfaces: &'a [SourceSurface],
}

/// A file a companion wrote.
#[derive(Clone, Debug)]
pub struct CompanionOutput {
    /// Absolute path of the file or folder written (or already present).
    pub path: PathBuf,
    /// What it is, in the companion's own words; recorded with the import.
    pub kind: String,
    /// The surface name it was made from, to pair it on the next import.
    pub source_name: Option<String>,
    /// Use it as the native asset's default for this surface slot, if the
    /// slot has none yet.
    pub assign_to_slot: Option<u32>,
}

pub trait ImportCompanion: Send + Sync {
    /// Stable id, stored with the import so a re-import runs it again.
    fn id(&self) -> &'static str;

    /// Whether this companion can help with these sources. `None` keeps the
    /// option out of the configurator.
    fn offer(&self, probe: &ImportProbe) -> Option<ImportOffer>;

    /// Do the work. Must not overwrite anything the user may have edited:
    /// a file that already exists is reported as an output and left alone.
    fn run(&self, context: &ImportCompanionContext) -> Result<Vec<CompanionOutput>, String>;

    /// The components this companion makes of the source's lamps. The host
    /// writes them and keeps what the user changed since the last import.
    fn components(&self, _lamps: &[SourceLamp]) -> Result<Vec<ModelComponent>, String> {
        Ok(Vec::new())
    }
}
