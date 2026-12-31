//! Making the stand-ins of a level's squares.
//!
//! [`bake_level`] makes those that are not there yet, the smallest first, each
//! larger one from the stand-ins below it. What a stand-in is made of, and how,
//! is a plugin's to say ([`SquareBakerRegistration`]).
//!
//! Each stand-in has a folder named by its [key](super::Squares::keys), so one
//! that is made of the same things is made once, for every level. What a bake
//! wrote is listed in it last of all: a folder without that list, or with a file
//! that is not as listed, counts as not there.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use glam::DMat4;
use pulsar_class::ClassRegistry;
use pulsar_content::pak::content_hash;
use pulsar_scene::format::SceneFile;
use pulsar_scene_model::ComponentInstance;
use pulsar_scenedb::stream::{ChunkId, FrameKey};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::plan::{StreamedCells, StreamingSettings};
use super::objects::{frames_of, shown_objects, Shown};
use super::{Builder, FarSquare, FarSquares, SquareKey, SquareSettings, Squares};
use crate::scene::runtime_level::PreparedLevelFile;

/// Whether far places of a level are shown by squares: a key of its
/// `world_settings`. A level that streams and does not say has them.
pub const ENABLED_KEY: &str = "streaming_far_squares";

/// Where the stand-ins of a project are, below its folder.
const FOLDER: &str = ".pulsar/cache/derived/squares";
/// What a bake wrote, in the folder of its stand-in.
const RECORD: &str = "square.json";
/// The hash of each asset file that a square was made of, below [`FOLDER`].
const HASHES: &str = "hashes.json";
/// A file written so recently, in nanoseconds, may be written again without its
/// time changing.
const CLOCK_SLACK: u64 = 2_000_000_000;

/// A plugin's way to make stand-ins. The first that is enabled makes them.
pub struct SquareBakerRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    pub name: &'static str,
    /// Raised when the output changes for the same input.
    pub version: u32,
    /// The quality settings it reads, all of them.
    pub quality: fn() -> Value,
    /// Begin a run for the project in this folder. What it keeps to make
    /// several squares goes with it.
    pub open: fn(&Path) -> Box<dyn SquareBaker>,
}

impl pulsar_plugins::Contribution for SquareBakerRegistration {
    const CATEGORY: &'static str = "level.square_baker";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SquareBakerRegistration);

/// Makes the squares of one run, several at once.
pub trait SquareBaker: Send + Sync {
    /// The files that what `component` shows is made of, or `None` when a
    /// stand-in does not show it.
    fn assets(&self, component: &ComponentInstance) -> Option<Vec<PathBuf>>;

    /// Write the stand-in of `job` into its folder, which is there.
    fn bake(&self, job: &SquareJob) -> Result<BakedSquare, String>;
}

/// One stand-in to make.
pub struct SquareJob<'a> {
    pub project: &'a Path,
    /// The folder for its files, below `project`.
    pub folder: &'a Path,
    /// From how far away it is seen at the nearest, in metres.
    pub seen_from: f64,
    /// The objects in it that are in no square below it.
    pub objects: Vec<SquarePart<'a>>,
    /// The files of the stand-ins below it, and where each is in it.
    pub below: Vec<(PathBuf, DMat4)>,
}

/// An object of a square.
pub struct SquarePart<'a> {
    /// From its axes to the square's, from its corner, in metres.
    pub at: DMat4,
    /// Those [`SquareBaker::assets`] knows.
    pub components: &'a [ComponentInstance],
}

/// What a bake made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BakedSquare {
    /// The file in the folder that is placed to show it; `None` when there is nothing to show.
    pub asset: Option<String>,
    /// What could not be read and is not in it, for the author.
    pub problems: Vec<String>,
}

/// [`RECORD`].
#[derive(Serialize, Deserialize)]
struct Record {
    baked: BakedSquare,
    /// Something below it could not be made: it is made again next time.
    is_partial: bool,
    /// Every file and its length.
    files: Vec<(String, u64)>,
}

/// What [`bake_level`] did.
#[derive(Debug, Default)]
pub struct BakeReport {
    pub squares: FarSquares,
    pub baked: usize,
    /// How many were there already.
    pub kept: usize,
    /// What is not as it should be, for the author.
    pub warnings: Vec<String>,
}

/// Make what is missing of the squares of a level, from the bytes of its file in
/// the project. `None` for one that has none: it does not stream or has them
/// turned off, or no plugin makes them. Once `cancelled` it stops after the
/// squares it is at, with an error; those that are done are kept.
pub fn bake_level(
    level: &[u8],
    registry: &ClassRegistry,
    project: &Path,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<BakeReport>, String> {
    profiling::profile_scope!("level_streaming::bake_level");
    let mut value: Value = serde_json::from_slice(level).map_err(|e| e.to_string())?;
    if !is_on(&value["world_settings"]) {
        return Ok(None);
    }
    pulsar_class::migrate::migrate_level_value(&mut value, registry);
    let file: SceneFile = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let mut prepared = PreparedLevelFile::of_file(file, registry);
    prepared.validate().map_err(|e| e.to_string())?;
    let Some(cells) = prepared.split_for_streaming(&Default::default()) else {
        return Ok(None);
    };
    let Some(run) = Run::of(&prepared, &cells, project) else {
        return Ok(None);
    };
    run.bake(cancelled).map(Some)
}

/// The squares of a level that were made before and are as it is now: for a game
/// that is played in the project. `cells` are those of `resident`, in memory. It
/// makes none, and reads the files that changed: for a worker.
pub fn find_level(
    resident: &PreparedLevelFile,
    cells: &StreamedCells,
    project: &Path,
) -> Option<FarSquares> {
    if !is_on(resident.world_settings()) || !virtual_fs::is_dir(&project.join(FOLDER)) {
        return None;
    }
    profiling::profile_scope!("level_streaming::find_squares");
    let run = Run::of(resident, cells, project)?;
    let there = |square: &ChunkId| Some((*square, run.record(*square)?));
    let there: HashMap<_, _> = run.keys.keys().filter_map(there).collect();
    (!there.is_empty()).then(|| run.list(&there))
}

/// Whether a level with these `world_settings` has squares.
fn is_on(world_settings: &Value) -> bool {
    StreamingSettings::is_on(world_settings)
        && world_settings.get(ENABLED_KEY) != Some(&Value::Bool(false))
}

/// The squares of one level as it is now.
struct Run<'a> {
    project: &'a Path,
    /// The object that each moving space is, by its frame, and the layers.
    frames: HashMap<FrameKey, String>,
    layers: Vec<String>,
    baker: Box<dyn SquareBaker>,
    squares: Squares,
    keys: HashMap<ChunkId, SquareKey>,
    /// The objects of each square that has some of its own size.
    objects: HashMap<ChunkId, Vec<Shown>>,
}

impl<'a> Run<'a> {
    fn of(resident: &PreparedLevelFile, cells: &StreamedCells, project: &'a Path) -> Option<Self> {
        let registered = pulsar_plugins::registered::<SquareBakerRegistration>().next()?;
        let baker = (registered.open)(project);
        let settings = SquareSettings::of(cells.settings());
        let real = virtual_fs::canonicalize(project).ok();
        // Thousands of objects show the same few things.
        let mut known: HashMap<String, Option<Vec<String>>> = HashMap::new();
        let objects = shown_objects(&resident.file, cells, &settings, |component| {
            let what = format!("{}{}", component.class_name, component.data);
            let assets = known.entry(what).or_insert_with(|| {
                let files = baker.assets(component)?;
                let names = files.iter().map(|file| {
                    // The same name on every machine, also for a file that was
                    // found by its real path.
                    let real = real.as_deref().filter(|real| file.starts_with(real));
                    name_in(real.unwrap_or(project), file)
                });
                Some(names.collect())
            });
            assets.clone()
        });
        let squares = Squares::new(settings, objects.iter().map(|it| it.object.square));
        let mut hashes = Hashes::read(project);
        for asset in known.values().flatten().flatten() {
            hashes.look_at(project, asset);
        }
        hashes.write(project);
        let builder = Builder {
            version: registered.version,
            quality: (registered.quality)(),
        };
        let placed: Vec<_> = objects.iter().map(|it| it.object.clone()).collect();
        let keys = squares.keys(&placed, &builder, &|asset| hashes.of(asset));
        let mut by_square: HashMap<ChunkId, Vec<Shown>> = HashMap::new();
        for object in objects {
            let square = by_square.entry(object.object.square).or_default();
            square.push(object);
        }
        Some(Self {
            project,
            frames: frames_of(cells)
                .into_iter()
                .skip(1)
                .zip(cells.frames.iter().map(|frame| frame.id.clone()))
                .collect(),
            layers: cells.layers.clone(),
            baker,
            squares,
            keys,
            objects: by_square,
        })
    }

    fn bake(&self, cancelled: &(dyn Fn() -> bool + Sync)) -> Result<BakeReport, String> {
        let mut by_size: BTreeMap<i8, Vec<ChunkId>> = BTreeMap::new();
        for chunk in self.squares.chunks() {
            by_size.entry(chunk.id.size).or_default().push(chunk.id);
        }
        let mut report = BakeReport::default();
        let mut there: HashMap<ChunkId, Record> = HashMap::new();
        for squares in by_size.into_values() {
            // Each is made from those below it, so one size after the other.
            let made: Vec<_> = squares
                .par_iter()
                .map(|square| (!cancelled()).then(|| self.make(*square, &there)))
                .collect();
            for (square, made) in squares.into_iter().zip(made) {
                let name = || self.name(square);
                match made.ok_or("cancelled")? {
                    Ok((record, is_new)) => {
                        report.baked += usize::from(is_new);
                        report.kept += usize::from(!is_new);
                        let problems = record.baked.problems.iter();
                        let problems = problems.map(|it| format!("{}: {it}", name()));
                        report.warnings.extend(problems);
                        there.insert(square, record);
                    }
                    Err(error) => {
                        let warning = format!("{} could not be made: {error}", name());
                        report.warnings.push(warning);
                    }
                }
            }
        }
        report.squares = self.list(&there);
        Ok(report)
    }

    /// The stand-in of `square`, and whether it was made now. `there` has all
    /// smaller ones that could be made.
    fn make(
        &self,
        square: ChunkId,
        there: &HashMap<ChunkId, Record>,
    ) -> Result<(Record, bool), String> {
        let children = self.squares.children(square);
        let is_whole = |child| there.get(child).is_some_and(|it| !it.is_partial);
        let folder = self.folder(square);
        if let Some(record) = self.record(square).filter(|it| !it.is_partial) {
            // Those that were used last are the last to be removed.
            write_json(&folder.join(RECORD), &record)?;
            return Ok((record, false));
        }
        profiling::profile_scope!("level_streaming::bake_square");
        // What a bake that was stopped left, or one without all that is below it.
        let _ = virtual_fs::delete_path(&folder);
        virtual_fs::create_dir_all(&folder).map_err(|e| format!("{e:#}"))?;
        let settings = self.squares.settings();
        let corner = settings.cube(square).min.map(|it| -it);
        let from_corner = DMat4::from_translation(corner.into());
        let below = children.iter().filter_map(|child| {
            let asset = there.get(child)?.baked.asset.as_ref()?;
            let at = DMat4::from_translation(settings.cube(*child).min.into());
            Some((self.folder(*child).join(asset), from_corner * at))
        });
        let objects = self.objects.get(&square).into_iter().flatten();
        let job = SquareJob {
            project: self.project,
            folder: &folder,
            seen_from: settings.from * f64::from(square.size).exp2(),
            objects: objects
                .map(|shown| SquarePart {
                    at: from_corner * shown.object.at,
                    components: &shown.components,
                })
                .collect(),
            below: below.collect(),
        };
        let baked = self.baker.bake(&job).and_then(|baked| {
            let record = Record {
                files: files_in(&folder)?,
                baked,
                is_partial: !children.iter().all(is_whole),
            };
            write_json(&folder.join(RECORD), &record)?;
            Ok(record)
        });
        if baked.is_err() {
            // What it wrote so far is no use to anyone.
            if let Err(error) = virtual_fs::delete_path(&folder) {
                tracing::warn!("{} was not removed: {error:#}", folder.display());
            }
        }
        baked.map(|record| (record, true))
    }

    /// What was made of `square` as it is now, if all of it is there.
    fn record(&self, square: ChunkId) -> Option<Record> {
        let folder = self.folder(square);
        let bytes = virtual_fs::read_file(&folder.join(RECORD)).ok()?;
        let record: Record = serde_json::from_slice(&bytes).ok()?;
        let is_there = |(name, length): &(String, u64)| {
            let file = virtual_fs::metadata(&folder.join(name));
            file.is_ok_and(|file| file.size == *length)
        };
        record.files.iter().all(is_there).then_some(record)
    }

    fn folder(&self, square: ChunkId) -> PathBuf {
        let key = self.keys[&square].0;
        self.project.join(FOLDER).join(format!("{key:032x}"))
    }

    fn list(&self, there: &HashMap<ChunkId, Record>) -> FarSquares {
        let settings = self.squares.settings();
        let mut squares: Vec<_> = there.iter().collect();
        squares.sort_unstable_by_key(|(square, _)| **square);
        let squares = squares.into_iter().map(|(square, record)| {
            let (frame, layer) = self.space_of(*square);
            let asset = record.baked.asset.as_ref();
            let asset = asset.map(|it| name_in(self.project, &self.folder(*square).join(it)));
            FarSquare {
                frame: frame.map(str::to_owned),
                layer: layer.map(str::to_owned),
                size: square.size,
                place: square.place,
                asset,
            }
        });
        FarSquares {
            side: settings.side,
            from: settings.from,
            squares: squares.collect(),
        }
    }

    /// The object whose space `square` is in, and its layer.
    fn space_of(&self, square: ChunkId) -> (Option<&str>, Option<&str>) {
        let frame = self.frames.get(&square.frame);
        let layer = (square.tag.0 as usize).checked_sub(1);
        let layer = layer.and_then(|layer| self.layers.get(layer));
        (frame.map(String::as_str), layer.map(String::as_str))
    }

    /// How an author finds `square`.
    fn name(&self, square: ChunkId) -> String {
        let cube = self.squares.settings().cube(square);
        let (frame, layer) = self.space_of(square);
        let side = cube.max[0] - cube.min[0];
        let mut name = format!("the far square of {side} m from {:?}", cube.min);
        for (what, of) in [(" in the space of", frame), (" of the layer", layer)] {
            if let Some(of) = of {
                name.push_str(&format!("{what} `{of}`"));
            }
        }
        name
    }
}

/// `file` as assets name it: from the project's folder, if it is in it.
fn name_in(project: &Path, file: &Path) -> String {
    let file = file.strip_prefix(project).unwrap_or(file);
    file.to_string_lossy().replace('\\', "/")
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    virtual_fs::write_file_atomically(path, &bytes).map_err(|e| format!("{e:#}"))
}

/// Every file below `folder` but its record, with its length.
fn files_in(folder: &Path) -> Result<Vec<(String, u64)>, String> {
    let mut files = Vec::new();
    let mut folders = vec![String::new()];
    while let Some(below) = folders.pop() {
        let entries = virtual_fs::list_dir(&folder.join(&below)).map_err(|e| format!("{e:#}"))?;
        for entry in entries {
            let name = format!("{below}{}", entry.name);
            if entry.is_dir {
                folders.push(format!("{name}/"));
            } else if name != RECORD {
                files.push((name, entry.size));
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

/// The hashes of asset files, kept so that a file is read again only once it
/// changed: its size and the time it was written, and the hash.
struct Hashes {
    known: BTreeMap<String, (u64, u64, String)>,
    now: HashMap<String, Option<u128>>,
}

impl Hashes {
    fn read(project: &Path) -> Self {
        let bytes = virtual_fs::read_file(&project.join(FOLDER).join(HASHES)).ok();
        let known = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            known: known.unwrap_or_default(),
            now: HashMap::new(),
        }
    }

    fn of(&self, asset: &str) -> Option<u128> {
        self.now.get(asset).copied().flatten()
    }

    fn look_at(&mut self, project: &Path, asset: &str) {
        if self.now.contains_key(asset) {
            return;
        }
        let file = project.join(asset);
        let stamp = virtual_fs::metadata(&file)
            .ok()
            .and_then(|meta| Some((meta.size, u64::try_from(meta.modified_nanos()?).ok()?)));
        let known = self.known.get(asset);
        let known = known.filter(|(size, time, _)| Some((*size, *time)) == stamp);
        let known = known.and_then(|(_, _, hash)| u128::from_str_radix(hash, 16).ok());
        let hash = known.or_else(|| {
            let bytes = virtual_fs::read_file(&file).ok()?;
            Some(content_hash(&bytes))
        });
        if let (Some((size, time)), Some(hash)) = (stamp, hash) {
            self.known
                .insert(asset.to_owned(), (size, time, format!("{hash:x}")));
        }
        self.now.insert(asset.to_owned(), hash);
    }

    /// Only for the next time: when it cannot be written, that reads them again.
    fn write(&mut self, project: &Path) {
        let now = std::time::SystemTime::now();
        let now = now.duration_since(std::time::UNIX_EPOCH);
        let settled = now
            .map_or(0, |now| now.as_nanos() as u64)
            .saturating_sub(CLOCK_SLACK);
        self.known.retain(|_, (_, time, _)| *time < settled);
        let folder = project.join(FOLDER);
        let written = virtual_fs::create_dir_all(&folder)
            .map_err(|e| format!("{e:#}"))
            .and_then(|()| write_json(&folder.join(HASHES), &self.known));
        if let Err(error) = written {
            tracing::debug!("the hashes of the squares' assets are not kept: {error}");
        }
    }
}
