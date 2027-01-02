//! Import companions: extra work plugins offer to do for an import.
//!
//! This crate knows nothing about what a companion makes. A plugin adds an
//! [`ImportCompanionRegistration`] from its root build; the configurator asks [`offers_for`] which of them
//! have something to say about the sources being imported, and the import
//! runs the ones the user accepted ([`run_companions`]) after the native
//! asset exists. See `plugin_editor_api::import_companion` for the contract.

use std::path::{Path, PathBuf};

use plugin_editor_api::{
    CompanionOutput, ImportCompanion, ImportCompanionContext, ImportOffer, ImportProbe,
    SourceImage, SourceImageRole, SourceLamp, SourceSurface,
};

use crate::db::{relative_key, ImportOutput};
use crate::model_class::Made;

/// A plugin's import companion, added in its root's build (linked or in a
/// plugin library alike).
pub struct ImportCompanionRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub companion: &'static dyn ImportCompanion,
}

impl pulsar_plugins::Contribution for ImportCompanionRegistration {
    const CATEGORY: &'static str = "asset.import_companion";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.companion.id().to_string()
    }
}

pulsar_plugins::registration!(ImportCompanionRegistration);

fn companions() -> impl Iterator<Item = &'static dyn ImportCompanion> {
    pulsar_plugins::registered::<ImportCompanionRegistration>()
        .map(|registration| registration.companion)
}

/// A registered companion's offer for a set of sources.
#[derive(Clone, Debug)]
pub struct CompanionOffer {
    pub companion_id: String,
    pub offer: ImportOffer,
}

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "tga", "bmp", "webp", "tif", "tiff", "dds",
];

fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn images_in(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = engine_fs::virtual_fs::list_dir(dir) else {
        return;
    };
    for path in entries
        .into_iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| dir.join(&entry.name))
    {
        if is_image(&path) && !found.contains(&path) {
            found.push(path);
        }
    }
}

const IMAGE_FOLDERS: &[&str] = &["textures", "tex", "maps"];

/// Image files near `source`: its folder, the usual texture subfolders and
/// the `.fbm` folder some FBX exporters write beside the model.
pub fn nearby_images(source: &Path) -> Vec<PathBuf> {
    let Some(dir) = source.parent() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    images_in(dir, &mut found);
    // The subfolders as they are on disk: asking for each spelling would list
    // a folder twice on a file system that ignores case.
    for sub in engine_fs::virtual_fs::list_dir(dir).unwrap_or_default() {
        if sub.is_dir
            && IMAGE_FOLDERS
                .iter()
                .any(|name| sub.name.eq_ignore_ascii_case(name))
        {
            images_in(&dir.join(&sub.name), &mut found);
        }
    }
    if let Some(stem) = source.file_stem() {
        let mut fbm = stem.to_os_string();
        fbm.push(".fbm");
        images_in(&dir.join(fbm), &mut found);
    }
    found.sort();
    found
}

/// The offers registered companions make for `sources`, to be imported by
/// the importer `importer_id`.
pub fn offers_for(importer_id: &str, sources: &[PathBuf]) -> Vec<CompanionOffer> {
    let mut companions = companions().peekable();
    if companions.peek().is_none() {
        return Vec::new();
    }
    let mut nearby = Vec::new();
    for source in sources {
        for image in nearby_images(source) {
            if !nearby.contains(&image) {
                nearby.push(image);
            }
        }
    }
    let probe = ImportProbe {
        importer: importer_id,
        sources,
        nearby_images: &nearby,
    };
    companions
        .filter_map(|companion| {
            companion.offer(&probe).map(|offer| CompanionOffer {
                companion_id: companion.id().to_owned(),
                offer,
            })
        })
        .collect()
}

/// Role hints in image file names, longest first so `metallicroughness`
/// wins over `metallic`.
const ROLE_SUFFIXES: &[(&str, SourceImageRole)] = &[
    ("metallicroughness", SourceImageRole::MetallicRoughness),
    ("metallic_roughness", SourceImageRole::MetallicRoughness),
    ("basecolor", SourceImageRole::BaseColor),
    ("base_color", SourceImageRole::BaseColor),
    ("roughness", SourceImageRole::Roughness),
    ("metalness", SourceImageRole::Metallic),
    ("metallic", SourceImageRole::Metallic),
    ("occlusion", SourceImageRole::Occlusion),
    ("emissive", SourceImageRole::Emissive),
    ("albedo", SourceImageRole::BaseColor),
    ("diffuse", SourceImageRole::BaseColor),
    ("normal", SourceImageRole::Normal),
    ("color", SourceImageRole::BaseColor),
    ("_nrm", SourceImageRole::Normal),
    ("_ao", SourceImageRole::Occlusion),
    ("_orm", SourceImageRole::MetallicRoughness),
];

/// Split `name` (an image file stem) into the surface name it is prefixed by
/// and the role its suffix names, if it names one.
fn role_of(stem: &str) -> Option<(String, SourceImageRole)> {
    let lower = stem.to_ascii_lowercase();
    ROLE_SUFFIXES.iter().find_map(|(suffix, role)| {
        let prefix = lower.strip_suffix(suffix)?;
        let prefix = prefix.trim_end_matches(['_', '-', '.', ' ']);
        Some((strip_resolution(prefix).to_owned(), *role))
    })
}

/// Drop trailing resolution tags (`_4K`, `-2k`, `_2048`) that texture packs
/// put between the name and the role: `xdhlcfc_4k` is `xdhlcfc`.
fn strip_resolution(mut name: &str) -> &str {
    while let Some(index) = name.rfind(['_', '-', '.', ' ']) {
        let tag = &name[index + 1..];
        let digits = tag.strip_suffix('k').unwrap_or(tag);
        let is_resolution = !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && (tag.ends_with('k') || digits.len() >= 3);
        if !is_resolution {
            break;
        }
        name = name[..index].trim_end_matches(['_', '-', '.', ' ']);
    }
    name
}

/// Add images for the roles `surface` has none for, from `nearby` files
/// named after the surface (`Rock_Normal.png` for the surface `Rock`) or,
/// for a model with a single surface, after the model (`rock_albedo.png` next
/// to `rock.fbx`).
pub fn complete_from_siblings(
    surface: &mut SourceSurface,
    model_stem: &str,
    only_surface: bool,
    nearby: &[PathBuf],
) {
    let surface_name = surface.name.to_ascii_lowercase();
    let model_name = model_stem.to_ascii_lowercase();
    for path in nearby {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Some((prefix, role)) = role_of(stem) else {
            continue;
        };
        let named_for_surface = !surface_name.is_empty() && prefix == surface_name;
        let named_for_model = only_surface && prefix == model_name;
        if (named_for_surface || named_for_model)
            && !surface.images.iter().any(|image| covers(image.role, role))
        {
            surface.images.push(SourceImage::new(role, path.clone()));
        }
    }
}

/// Whether an image for `has` already gives what one for `role` would: a
/// packed roughness and metalness map is both of the separate ones.
pub fn covers(has: SourceImageRole, role: SourceImageRole) -> bool {
    use SourceImageRole::{Metallic, MetallicRoughness, Roughness};
    has == role
        || matches!(
            (has, role),
            (MetallicRoughness, Roughness | Metallic) | (Roughness | Metallic, MetallicRoughness)
        )
}

/// Run the registered companions named in `ids`. A companion that fails is
/// skipped and told in `missing`: the import itself has already succeeded.
///
/// Returns what they wrote, project-relative, and the surface slot each
/// output is the suggested default for.
pub fn run_companions(
    ids: &[String],
    project_root: &Path,
    source: &Path,
    native_asset: &Path,
    surfaces: &[SourceSurface],
    missing: &mut Vec<String>,
) -> (Vec<ImportOutput>, Vec<(u32, String)>) {
    let context = ImportCompanionContext {
        project_root,
        source,
        native_asset,
        surfaces,
    };
    let mut outputs = Vec::new();
    let mut assignments = Vec::new();
    for companion in companions().filter(|c| ids.iter().any(|id| id == c.id())) {
        let written: Vec<CompanionOutput> = match companion.run(&context) {
            Ok(written) => written,
            Err(error) => {
                missing.push(format!("{}: {error}", companion.id()));
                continue;
            }
        };
        for output in written {
            let path = relative_key(project_root, &output.path);
            if let Some(slot) = output.assign_to_slot {
                assignments.push((slot, path.clone()));
            }
            outputs.push(ImportOutput {
                path,
                kind: output.kind,
                id: None,
                source_name: output.source_name,
                source_skin: None,
            });
        }
    }
    (outputs, assignments)
}

/// What each registered companion named in `ids` makes of the source's lamps.
/// One that fails is logged and left out, as if it had not run.
pub fn components_of(ids: &[String], lamps: &[SourceLamp]) -> Vec<Made> {
    companions()
        .filter(|companion| ids.iter().any(|id| id == companion.id()))
        .filter_map(|companion| match companion.components(lamps) {
            Ok(components) => Some(Made {
                maker: companion.id().to_owned(),
                components,
            }),
            Err(error) => {
                tracing::warn!("import companion '{}' failed: {error}", companion.id());
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(name: &str) -> SourceSurface {
        SourceSurface {
            slot: 0,
            name: name.into(),
            images: Vec::new(),
            factors: None,
            double_sided: false,
            vertex_colors: false,
        }
    }

    #[test]
    fn siblings_named_for_the_surface_fill_missing_roles_only() {
        let nearby = vec![
            PathBuf::from("t/Rock_BaseColor.png"),
            PathBuf::from("t/Rock_Normal.png"),
            PathBuf::from("t/Moss_Normal.png"),
        ];
        let mut rock = surface("Rock");
        rock.images.push(SourceImage::new(
            SourceImageRole::Normal,
            PathBuf::from("declared_normal.png"),
        ));
        complete_from_siblings(&mut rock, "scene", false, &nearby);
        assert_eq!(rock.images.len(), 2);
        assert!(rock
            .images
            .iter()
            .any(|image| image.path == Path::new("declared_normal.png")));
        assert!(rock
            .images
            .iter()
            .any(|image| image.role == SourceImageRole::BaseColor));
    }

    #[test]
    fn a_single_surface_model_matches_images_named_for_the_model() {
        let nearby = vec![PathBuf::from("t/crate_albedo.jpg")];
        let mut only = surface("Material #25");
        complete_from_siblings(&mut only, "crate", true, &nearby);
        assert_eq!(only.images.len(), 1);
        let mut one_of_many = surface("Material #25");
        complete_from_siblings(&mut one_of_many, "crate", false, &nearby);
        assert!(one_of_many.images.is_empty());
    }

    #[test]
    fn a_texture_pack_with_resolution_tags_matches_the_model_name() {
        let nearby: Vec<PathBuf> = [
            "xdhlcfc_4K_AO.jpg",
            "xdhlcfc_4K_BaseColor.jpg",
            "xdhlcfc_4K_Bump.jpg",
            "xdhlcfc_4K_Normal.jpg",
            "xdhlcfc_4K_Roughness.jpg",
            "xdhlcfc_4K_Specular.jpg",
        ]
        .iter()
        .map(|name| PathBuf::from("bazzar").join(name))
        .collect();
        let mut only = surface("Material.001");
        complete_from_siblings(&mut only, "xdhlcfc", true, &nearby);
        let roles: Vec<_> = only.images.iter().map(|image| image.role).collect();
        for role in [
            SourceImageRole::Occlusion,
            SourceImageRole::BaseColor,
            SourceImageRole::Normal,
            SourceImageRole::Roughness,
        ] {
            assert!(roles.contains(&role), "{role:?} missing from {roles:?}");
        }
    }

    #[test]
    fn a_packed_map_is_not_completed_with_the_separate_ones() {
        let nearby = vec![
            PathBuf::from("t/Rock_Roughness.png"),
            PathBuf::from("t/Rock_Metalness.png"),
        ];
        let mut rock = surface("Rock");
        rock.images.push(SourceImage::new(
            SourceImageRole::MetallicRoughness,
            PathBuf::from("t/Rock_RoughnessRock_Metalness.png"),
        ));
        complete_from_siblings(&mut rock, "scene", false, &nearby);
        assert_eq!(rock.images.len(), 1, "{:?}", rock.images);
    }

    #[test]
    fn a_texture_folder_is_listed_once_whatever_its_case() {
        let dir = std::env::temp_dir().join(format!("nearby-images-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Textures")).unwrap();
        std::fs::write(dir.join("Textures").join("a.png"), b"png").unwrap();
        let found = nearby_images(&dir.join("model.gltf"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, vec![dir.join("Textures").join("a.png")]);
    }

    #[test]
    fn metallic_roughness_is_not_mistaken_for_a_plain_role() {
        let (prefix, role) = role_of("Rock_MetallicRoughness").unwrap();
        assert_eq!(
            (prefix.as_str(), role),
            ("rock", SourceImageRole::MetallicRoughness)
        );
    }
}
