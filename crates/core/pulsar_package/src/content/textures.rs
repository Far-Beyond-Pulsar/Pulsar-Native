//! The shipped textures, ready for the GPU: decoded, with their mips and
//! compressed, so that the player's computer does none of it
//! (`helio_textures::shipped_textures`).

use std::collections::BTreeMap;
use std::path::Path;

use engine_fs::virtual_fs;
use helio_textures::cooked_texture::TextureUse;
use helio_textures::shipped_textures::{
    plan, Prepared, ShippedImage, TextureUseReader, SHIPPED_TEXTURES_DIR,
};
use helio_textures::texture_groups::{self, Overrides};
use plugin_editor_api::CookOptimization;
use pulsar_content::{AssetKind, BuildProfile, TEXTURE_OVERRIDES_FILE};
use pulsar_cook_builders::TextureInput;
use pulsar_nebula::proto::{BuildId, JobId, JobSpec, LaneKind, Outcome};
use pulsar_nebula::{Build, BuilderJob, Input, Resources, Status};

use super::Cook;
use crate::cook;
use crate::shipped::{Content, ShippedFile};
use crate::{platform_of, PackageError};

/// How many textures are made at once on this machine: each holds its decoded
/// image, 85 MiB for one of 4096 x 4096 with its mips.
const AT_ONCE: usize = 8;

impl Cook<'_> {
    /// Add what the project says of single textures, for the paths they have in
    /// the game, and return it.
    pub(super) fn add_texture_overrides(&mut self) -> Overrides {
        let project = match texture_groups::read_overrides_of(self.project) {
            Ok(Some(overrides)) => overrides,
            Ok(None) => return Overrides::default(),
            Err(error) => {
                self.report.warnings.push(format!(
                    "{TEXTURE_OVERRIDES_FILE} is not used, so textures get the sizes of their \
                     groups: {error}"
                ));
                return Overrides::default();
            }
        };
        let is_texture = |path: &str| AssetKind::from_path(path) == AssetKind::Texture;
        let root = cook::canonical(self.project);
        let assets = self.assets.assets.iter().filter(|(id, _)| is_texture(id));
        let mut textures: Vec<(String, &str)> = assets
            .filter_map(|(id, source)| Some((path_in(&root, source)?, id.as_str())))
            .collect();
        // Those of a package that ships whole keep their paths.
        let whole = self.package_files.keys().filter(|path| is_texture(path));
        textures.extend(whole.map(|path| (path.clone(), path.as_str())));
        let text = Overrides::for_game(&project, textures.iter().map(|(a, b)| (a.as_str(), *b)));
        let Some(text) = text else {
            return Overrides::default();
        };
        let limit = helio_textures::texture_policy::current().overrides_max_kb * 1024;
        if text.len() as u64 > limit {
            self.report.warnings.push(format!(
                "the game ignores what the project says of single textures: it takes {} bytes, \
                 over the limit of {limit} (Streaming: Texture Overrides File Limit)",
                text.len()
            ));
            return Overrides::default();
        }
        let overrides = Overrides::parse(&text).unwrap_or_default();
        self.files
            .insert(TEXTURE_OVERRIDES_FILE.to_owned(), text.into_bytes());
        overrides
    }

    /// Add the textures among `asset_files` as the game wants them. The images
    /// ship too: a device or a setting that asks for another form cooks it from
    /// them. Not for a build made to iterate (neither a shipping one nor asked
    /// to be optimized), whose game cooks what it shows, nor for a device that
    /// cannot sample the compressed formats.
    pub(super) fn add_prepared_textures(
        &mut self,
        asset_files: &mut Content,
        overrides: &Overrides,
        cancelled: &(dyn Fn() -> bool + Sync),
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
            match plan(&self.assets.assets[&image.id], &image, &uses, overrides) {
                Ok(files) => wanted.extend(files.into_iter().map(|file| (image.id.clone(), file))),
                Err(error) => self.not_prepared(&image.id, &error),
            }
        }
        let made = make_textures(&wanted, cancelled)?;
        for ((id, file), made) in wanted.iter().zip(made) {
            match made {
                Ok(made) => {
                    let path = format!("{SHIPPED_TEXTURES_DIR}/{}", file.name);
                    asset_files.insert(path, made);
                }
                Err(error) => self.not_prepared(id, &error),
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

pub(crate) type Made = Result<ShippedFile, String>;

/// Make every file of `wanted`, one Nebula job each: on the cluster when one is
/// configured, else here, [`AT_ONCE`] at a time.
pub(crate) fn make_textures(
    wanted: &[(String, Prepared)],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Made>, PackageError> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let made = if pulsar_nebula::cluster_available() {
        make_as_builders(wanted, cancelled)?
    } else {
        make_here(wanted, cancelled)?
    };
    if cancelled() {
        return Err(PackageError::Cancelled);
    }
    Ok(made)
}

fn title(id: &str) -> String {
    format!("Texture: {id}")
}

fn no_job(error: pulsar_nebula::proto::GraphError) -> PackageError {
    PackageError::Cook(error.to_string())
}

/// As closures, which keep what they make in this machine's derived-data cache.
pub(crate) fn make_here(
    wanted: &[(String, Prepared)],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Made>, PackageError> {
    let mut made: Vec<Option<Made>> = wanted.iter().map(|_| None).collect();
    {
        let mut build = Build::new(BuildId::new()).label("Cook textures");
        let mut jobs: Vec<JobId> = Vec::new();
        for (at, ((id, file), slot)) in wanted.iter().zip(&mut made).enumerate() {
            let mut spec = JobSpec::new(title(id), "cook.texture", LaneKind::Cpu);
            // Each waits for the one `AT_ONCE` before it.
            spec.needs = at
                .checked_sub(AT_ONCE)
                .map(|before| jobs[before])
                .into_iter()
                .collect();
            let job = build
                .job(spec, move |_| {
                    *slot = Some(match cancelled() {
                        true => Err("cancelled".to_owned()),
                        false => ShippedFile::texture(file.clone()),
                    });
                    // A texture that cannot be made ships as it is, so the
                    // jobs after it go on.
                    Ok(Status::Done)
                })
                .map_err(no_job)?;
            jobs.push(job);
        }
        pulsar_nebula::run(build);
    }
    Ok(made
        .into_iter()
        .map(|made| made.unwrap_or_else(|| Err("the job did not run".to_owned())))
        .collect())
}

/// As [`pulsar_cook_builders::TEXTURE`] jobs, which can run anywhere: each reads
/// only its image's bytes.
fn make_as_builders(
    wanted: &[(String, Prepared)],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Made>, PackageError> {
    let mut outputs: Vec<Option<Vec<u8>>> = wanted.iter().map(|_| None).collect();
    let mut jobs = Vec::new();
    let report = {
        let mut build = Build::new(BuildId::new()).label("Cook textures");
        build.cancel_when(cancelled);
        for ((id, file), output) in wanted.iter().zip(&mut outputs) {
            let input = Input::lazy(move || {
                let source = file.source();
                let image = virtual_fs::read_file(source)
                    .map_err(|e| format!("{}: {e:#}", source.display()))?;
                let extension = source.extension().unwrap_or_default();
                pulsar_cook_builders::encode(&TextureInput {
                    extension: extension.to_string_lossy().into_owned(),
                    recipe: file.recipe(),
                    image,
                })
            });
            let job = BuilderJob {
                title: title(id),
                builder: &pulsar_cook_builders::TEXTURE,
                input,
                store: None,
                resources: Resources::default(),
                output,
            };
            jobs.push(build.builder_job(job, &[]).map_err(no_job)?);
        }
        pulsar_nebula::run(build)
    };
    Ok(jobs
        .into_iter()
        .zip(outputs)
        .map(|(job, output)| match (report.outcome(job), output) {
            (_, Some(bytes)) => Ok(ShippedFile::made_texture(bytes)),
            (Some(Outcome::Failed(why)), None) => Err(why.clone()),
            _ => Err("the job did not run".to_owned()),
        })
        .collect())
}

/// The path of the file at `source` in the project at `root`, with `/`.
fn path_in(root: &Path, source: &Path) -> Option<String> {
    let source = cook::canonical(source);
    let path = source.strip_prefix(root).ok()?;
    Some(path.to_string_lossy().replace('\\', "/"))
}
