//! The engine's own [`Builder`]s. `pulsar_package` runs them when it cooks a
//! game, and a builder host links this crate to offer them to a cluster.
//!
//! | Builder | Input | Output |
//! |---|---|---|
//! | [`TEXTURE`] | [`TextureInput`] | the prepared texture's file |
//! | [`COMPRESS`] | [`pack::CompressInput`], a shard of a game's content | [`pack::CompressOutput`] |
//!
//! [`pack`] writes a game's pak set with [`COMPRESS`] jobs.

pub mod pack;

// The builders work in temporary folders of the machine they run on, which are
// no project's: the local disk itself, whatever provider a project has.
use engine_fs::{FsProvider as _, LocalFsProvider};
use helio_textures::cooked_texture::COOK_VERSION;
use helio_textures::shipped_textures::Recipe;
use nebula_proto::LaneKind;
use pulsar_nebula::{Builder, JobContext, Resources};
use serde::{Deserialize, Serialize};

/// The plugin a cluster's manifest lists these builders under.
pub const PLUGIN_ID: &str = "pulsar.engine";

/// An image and what to make of it.
#[derive(Serialize, Deserialize)]
pub struct TextureInput {
    /// The image file's extension, which says how it is decoded.
    pub extension: String,
    pub recipe: Recipe,
    pub image: Vec<u8>,
}

pub use pulsar_nebula::{decode, encode};

/// Makes a texture ready for the GPU.
pub static TEXTURE: Builder = texture_builder();
/// Compresses a shard of a game's content into pak blocks.
pub static COMPRESS: Builder = compress_builder();

const fn texture_builder() -> Builder {
    Builder {
        origin: "engine:pulsar_cook_builders",
        id: "cook.texture",
        version: COOK_VERSION,
        lane: LaneKind::Cpu,
        build: cook_texture,
    }
}

const fn compress_builder() -> Builder {
    Builder {
        origin: "engine:pulsar_cook_builders",
        id: "pack.compress",
        version: 1,
        lane: LaneKind::Cpu,
        build: pack::compress,
    }
}

pulsar_nebula::inventory::submit! { texture_builder() }
pulsar_nebula::inventory::submit! { compress_builder() }

/// The engine's builders. A program that only looks builders up by id calls
/// this, so that the linker keeps their registrations.
pub fn builders() -> [&'static Builder; 2] {
    [&TEXTURE, &COMPRESS]
}

fn cook_texture(_: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
    let input: TextureInput = decode(input)?;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    // Only the extension of the project's name reaches this machine.
    let extension: String = input
        .extension
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let image = dir.path().join(format!("image.{extension}"));
    LocalFsProvider::new()
        .write_file_atomically(&image, &input.image)
        .map_err(|e| e.to_string())?;
    input.recipe.make(&image)
}
