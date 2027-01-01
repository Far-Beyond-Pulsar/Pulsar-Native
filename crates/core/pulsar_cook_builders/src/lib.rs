//! The engine's own [`Builder`]s. `pulsar_package` runs them when it cooks a
//! game, and a builder host links this crate to offer them to a cluster.
//!
//! | Builder | Input | Output |
//! |---|---|---|
//! | [`TEXTURE`] | [`TextureInput`] | the prepared texture's file |
//! | [`PACK`] | [`PackInput`], and the outputs of the jobs it needs | [`PackOutput`] |

// The builders work in temporary folders of the machine they run on, which is
// no project's.
#![expect(clippy::disallowed_methods)]

use std::collections::BTreeMap;

use helio_textures::cooked_texture::COOK_VERSION;
use helio_textures::shipped_textures::Recipe;
use nebula_proto::LaneKind;
use pulsar_content::{ContentKey, PackSettings, PakInput, write_pak_set_from};
use pulsar_nebula::{Builder, JobContext, Resources};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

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

/// A game's content, to be written as its pak set.
#[derive(Serialize, Deserialize)]
pub struct PackInput {
    /// The project's content key, which the game holds too.
    pub key: [u8; 32],
    /// A shipping build's settings, else a development build's.
    pub shipping: bool,
    /// Content-relative paths and their bytes.
    pub files: Vec<(String, Vec<u8>)>,
    /// The paths of the files that the jobs this one needs make, in the order
    /// of the needs.
    pub needed: Vec<String>,
}

/// The files of a pak set, by name in the `Content/` folder.
#[derive(Serialize, Deserialize)]
pub struct PackOutput {
    pub files: Vec<(String, Vec<u8>)>,
}

const FORMAT: bincode::config::Configuration = bincode::config::standard();

pub fn encode(value: &impl Serialize) -> Result<Vec<u8>, String> {
    bincode::serde::encode_to_vec(value, FORMAT).map_err(|e| e.to_string())
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    bincode::serde::decode_from_slice(bytes, FORMAT)
        .map(|(value, _)| value)
        .map_err(|e| e.to_string())
}

/// Makes a texture ready for the GPU.
pub static TEXTURE: Builder = texture_builder();
/// Writes a game's content as its pak set.
pub static PACK: Builder = pack_builder();

const fn texture_builder() -> Builder {
    Builder {
        origin: "engine:pulsar_cook_builders",
        id: "cook.texture",
        version: COOK_VERSION,
        lane: LaneKind::Cpu,
        build: cook_texture,
    }
}

const fn pack_builder() -> Builder {
    Builder {
        origin: "engine:pulsar_cook_builders",
        id: "pack.content",
        version: 1,
        lane: LaneKind::Cpu,
        build: pack_content,
    }
}

pulsar_nebula::inventory::submit! { texture_builder() }
pulsar_nebula::inventory::submit! { pack_builder() }

/// The engine's builders. A program that only looks builders up by id calls
/// this, so that the linker keeps their registrations.
pub fn builders() -> [&'static Builder; 2] {
    [&TEXTURE, &PACK]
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
    std::fs::write(&image, &input.image).map_err(|e| e.to_string())?;
    input.recipe.make(&image)
}

fn pack_content(job: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
    let input: PackInput = decode(input)?;
    if input.needed.len() != job.needed().len() {
        return Err(format!(
            "the pack names {} needed file(s) and was given {}",
            input.needed.len(),
            job.needed().len()
        ));
    }
    let mut files: BTreeMap<&str, PakInput<'_>> = input
        .files
        .iter()
        .map(|(rel, bytes)| (rel.as_str(), PakInput::bytes(bytes)))
        .collect();
    for (rel, bytes) in input.needed.iter().zip(job.needed()) {
        files.insert(rel, PakInput::bytes(bytes));
    }
    let settings = if input.shipping {
        PackSettings::SHIPPING
    } else {
        PackSettings::DEV
    };
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let report = write_pak_set_from(
        dir.path(),
        &files,
        ContentKey(input.key),
        settings,
        &mut |_| {},
        &|| false,
    )
    .map_err(|e| e.to_string())?;
    job.log(format!(
        "{} entries in {} containers",
        report.entries,
        report.containers.len()
    ));
    let mut made = Vec::new();
    for entry in std::fs::read_dir(dir.path()).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "the pak set has a file whose name is not text")?;
        made.push((
            name,
            std::fs::read(entry.path()).map_err(|e| e.to_string())?,
        ));
    }
    made.sort();
    encode(&PackOutput { files: made })
}
