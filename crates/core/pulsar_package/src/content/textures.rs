//! The shipped textures, ready for the GPU: decoded, with their mips and
//! compressed, so that the player's computer does none of it
//! (`helio_component::shipped_textures`).

use std::collections::BTreeMap;

use helio_component::cooked_texture::TextureUse;
use helio_component::shipped_textures::{
    plan, Prepared, ShippedImage, TextureUseReader, SHIPPED_TEXTURES_DIR,
};
use plugin_editor_api::CookOptimization;
use pulsar_content::{AssetKind, BuildProfile};
use rayon::prelude::*;

use super::Cook;
use crate::shipped::{Content, ShippedFile};
use crate::{platform_of, PackageError};

/// How many textures are made at once: each holds its decoded image, 85 MiB
/// for one of 4096 x 4096 with its mips.
const AT_ONCE: usize = 8;

impl Cook<'_> {
    /// Add the textures among `asset_files` as the game wants them. The images
    /// ship too: a device or a setting that asks for another form cooks it from
    /// them. Not for a build made to iterate (neither a shipping one nor asked
    /// to be optimized), whose game cooks what it shows, nor for a device that
    /// cannot sample the compressed formats.
    pub(super) fn add_prepared_textures(
        &mut self,
        asset_files: &mut Content,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), PackageError> {
        let options = self.options;
        let samples_bc = matches!(
            platform_of(options.target.as_deref()).map(|platform| platform.family().os()),
            Some("windows" | "linux" | "macos")
        );
        let iterating = options.optimization != CookOptimization::Optimized
            && options.profile != BuildProfile::Shipping;
        if options.server || !samples_bc || iterating {
            return Ok(());
        }
        let mut wanted = Vec::new();
        for (id, uses) in self.texture_uses() {
            let Some(len) = asset_files.get(&id).map(|file| file.len) else {
                continue;
            };
            let image = ShippedImage { id, len };
            match plan(&self.assets.assets[&image.id], &image, &uses) {
                Ok(files) => wanted.extend(files.into_iter().map(|file| (image.id.clone(), file))),
                Err(error) => self.not_prepared(&image.id, &error),
            }
        }
        for some in wanted.chunks(AT_ONCE) {
            if cancelled() {
                return Err(PackageError::Cancelled);
            }
            let made: Vec<_> = some
                .par_iter()
                .map(|(_, file): &(String, Prepared)| ShippedFile::texture(file.clone()))
                .collect();
            for ((id, file), made) in some.iter().zip(made) {
                match made {
                    Ok(made) => {
                        let path = format!("{SHIPPED_TEXTURES_DIR}/{}", file.name);
                        asset_files.insert(path, made);
                    }
                    Err(error) => self.not_prepared(id, &error),
                }
            }
        }
        Ok(())
    }

    /// The image still ships, and the game says what is wrong with it.
    fn not_prepared(&mut self, id: &str, error: &str) {
        self.report.warnings.push(format!(
            "texture {id} is not prepared, so the game does it as it loads: {error}"
        ));
    }

    /// Every shipped image with what it is sampled as: what the assets that
    /// sample it say, a colour when none does.
    fn texture_uses(&self) -> BTreeMap<String, Vec<TextureUse>> {
        let readers: Vec<_> = pulsar_plugins::registered::<TextureUseReader>().collect();
        let mut said: BTreeMap<String, Vec<TextureUse>> = BTreeMap::new();
        for source in self.assets.assets.values() {
            for (name, usage) in readers.iter().flat_map(|reader| (reader.uses)(source)) {
                if let Some((id, _)) = self.resolver.resolve(&name) {
                    let uses = said.entry(id).or_default();
                    if !uses.contains(&usage) {
                        uses.push(usage);
                    }
                }
            }
        }
        let images = self.assets.assets.keys();
        images
            .filter(|id| AssetKind::from_path(id) == AssetKind::Texture)
            .filter_map(|id| match said.remove(id) {
                Some(uses) => Some((id.clone(), uses)),
                // A sky's light, which is no texture of a surface.
                None if [".hdr", ".exr"]
                    .iter()
                    .any(|e| id.to_lowercase().ends_with(e)) =>
                {
                    None
                }
                None => Some((id.clone(), vec![TextureUse::Color])),
            })
            .collect()
    }
}
