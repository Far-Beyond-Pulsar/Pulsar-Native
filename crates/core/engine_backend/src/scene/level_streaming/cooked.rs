//! A level that was split for streaming when it was packaged.
//!
//! Splitting a level reads all of it. A package has the split beside the level,
//! in `<level>.cells`: what stays in the world and where every cell is, then
//! the cells. A game that starts such a level reads only the first part.
//!
//! ```text
//! PLCELLS1 | length of the plan, u64 LE | the plan, JSON | the cells, JSON each
//! ```
//!
//! The level itself is in the package too: a saved game and a zone of a server
//! change what is in the cells, and split it as it loads.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::virtual_fs;
use glam::DMat4;
use pulsar_class::{ClassInstance, ClassRegistry, ClassTemplate};
use pulsar_scene::format::SceneFile;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::missed::{hash_of, hash_on, Named, HASH_OF_NOTHING};
use super::plan::{
    part_of, template_of, Cell, Frame, Place, StreamedCells, StreamingSettings, Unit,
};
use super::store::{decode, encode, serve, Extent, Source};
use super::Box3;
use crate::scene::runtime_level::PreparedLevelFile;

const MAGIC: &[u8; 8] = b"PLCELLS1";
/// No plan is this long: such a length is a damaged file's.
const MAX_PLAN: u64 = 1 << 32;

#[derive(Serialize, Deserialize)]
struct Plan {
    /// Of the level's file: a level that has another size since is split again.
    level_size: u64,
    /// Of what the file holds, for a change that keeps the size. A package from
    /// before it was written has none.
    #[serde(default)]
    level_hash: Option<u64>,
    version: Value,
    world_settings: Value,
    editor: Value,
    /// What stays, as a cell is written.
    resident: Value,
    cell_size: f64,
    load_range: f64,
    frames: Vec<(String, usize, [f64; 16])>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    layers: Vec<String>,
    cells: Vec<CellPlan>,
    /// Of each unit, how many objects each of its subtrees has.
    units: Vec<Vec<usize>>,
    /// The ids of each unit's objects.
    ids: Vec<Vec<String>>,
    /// `hash_of` the name of each of them, one unit after the other. A package
    /// from before they were written has none.
    #[serde(default)]
    names: Vec<u64>,
    /// The placed classes in the cells, which have the components of their class
    /// as it was then: its id, and the ids of its objects.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    classes: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize)]
struct CellPlan {
    frame: usize,
    #[serde(default, skip_serializing_if = "is_level")]
    layer: usize,
    #[serde(default, skip_serializing_if = "is_no_scenery")]
    scenery: bool,
    place: Place,
    bounds: Sides,
    solid: Sides,
    objects: usize,
    /// How many units it has: they follow those of the cell before.
    units: usize,
    at: u64,
    len: usize,
}

fn is_level(layer: &usize) -> bool {
    *layer == 0
}

fn is_no_scenery(scenery: &bool) -> bool {
    !scenery
}

/// `None` for an empty box: JSON has no infinity.
type Sides = Option<([f64; 3], [f64; 3])>;

fn sides(of: Box3) -> Sides {
    (of != Box3::EMPTY).then_some((of.min, of.max))
}

fn from_sides(sides: Sides) -> Box3 {
    sides.map_or(Box3::EMPTY, |(min, max)| Box3 { min, max })
}

/// Where the split of the level in `level` is.
pub fn cooked_path(level: &Path) -> PathBuf {
    let mut name = level.as_os_str().to_owned();
    name.push(".cells");
    PathBuf::from(name)
}

/// The split of a level for its package, from the bytes of the level's file
/// there. `None` for a level that does not stream and has no layers, or that
/// would not load.
pub fn cook(level: &[u8], registry: &ClassRegistry) -> Result<Option<Vec<u8>>, String> {
    let mut value: Value = serde_json::from_slice(level).map_err(|e| e.to_string())?;
    pulsar_class::migrate::migrate_level_value(&mut value, registry);
    let file: SceneFile = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let mut prepared = PreparedLevelFile::of_file(file, registry);
    prepared.validate().map_err(|e| e.to_string())?;
    let Some(cells) = prepared.split_for_streaming(&Default::default()) else {
        return Ok(None);
    };
    write(&prepared.file, &cells, level).map(Some)
}

fn write(resident: &SceneFile, plan: &StreamedCells, level: &[u8]) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let mut cells = Vec::with_capacity(plan.cells.len());
    let mut units = Vec::with_capacity(plan.units.len());
    let mut ids = Vec::with_capacity(plan.units.len());
    let mut names = Vec::new();
    for cell in &plan.cells {
        let file = cell.file.as_deref().ok_or("a cell is not in memory")?;
        let bytes = encode(file).map_err(|e| e.to_string())?;
        cells.push(CellPlan {
            frame: cell.frame,
            layer: cell.layer,
            scenery: cell.scenery,
            place: cell.place,
            bounds: sides(cell.bounds),
            solid: sides(cell.solid),
            objects: cell.objects,
            units: cell.units.len(),
            at: data.len() as u64,
            len: bytes.len(),
        });
        data.extend_from_slice(&bytes);
        for unit in &plan.units[cell.units.clone()] {
            units.push(unit.trees.iter().map(ExactSizeIterator::len).collect());
            let objects = &file.objects[unit.objects()];
            ids.push(objects.iter().map(|it| it.id.clone()).collect());
            names.extend(objects.iter().map(|it| hash_of(&it.name)));
        }
    }
    let stays = encode(resident).map_err(|e| e.to_string())?;
    let header = Plan {
        level_size: level.len() as u64,
        level_hash: Some(hash_on(HASH_OF_NOTHING, level)),
        version: resident.version.clone(),
        world_settings: resident.world_settings.clone(),
        editor: resident.editor.clone(),
        resident: serde_json::from_slice(&stays).map_err(|e| e.to_string())?,
        cell_size: plan.settings.cell_size,
        load_range: plan.settings.load_range,
        frames: plan
            .frames
            .iter()
            .map(|frame| (frame.id.clone(), frame.within, frame.at.to_cols_array()))
            .collect(),
        layers: plan.layers.clone(),
        cells,
        units,
        ids,
        names,
        classes: placed(plan),
    };
    let header = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(16 + header.len() + data.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(header.len() as u64).to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&data);
    Ok(out)
}

fn placed(plan: &StreamedCells) -> BTreeMap<String, Vec<String>> {
    let mut placed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (object, class) in &plan.classes {
        let objects = placed.entry(class.def.id.0.clone()).or_default();
        objects.push(object.clone());
    }
    for objects in placed.values_mut() {
        objects.sort_unstable();
    }
    placed
}

/// The class of each of the `placed` objects; `None` when one is not in the game
/// or is made by its construction script, which a package does not always see.
fn classes_of(
    placed: &BTreeMap<String, Vec<String>>,
    registry: &ClassRegistry,
) -> Option<HashMap<String, Arc<ClassTemplate>>> {
    let mut classes = HashMap::new();
    for (class, objects) in placed {
        let instance = ClassInstance::new(class.as_str().into(), "");
        let template = template_of(registry, &instance)?;
        let objects = objects.iter().cloned();
        classes.extend(objects.map(|object| (object, Arc::clone(&template))));
    }
    Some(classes)
}

/// The level in `level` from the split its package has: what stays, and the
/// cells, which are read when they are wanted. `None` when there is no split of
/// this level as it is.
pub fn open_cooked(
    level: &Path,
    registry: &ClassRegistry,
) -> Result<Option<(PreparedLevelFile, StreamedCells)>, String> {
    profiling::profile_scope!("level_streaming::open_cooked");
    let path = cooked_path(level);
    if !virtual_fs::is_file(&path) {
        return Ok(None);
    }
    let mut file = virtual_fs::open_read(&path).map_err(|e| format!("{e:#}"))?;
    let mut start = [0; 16];
    file.read_exact(&mut start).map_err(|e| e.to_string())?;
    let (magic, length) = start.split_at(8);
    let length = u64::from_le_bytes(length.try_into().map_err(|_| "it is damaged")?);
    if magic != MAGIC || length > MAX_PLAN {
        return Err("it is not a level's cells, or another version's".into());
    }
    let mut header = Vec::new();
    let read = file.by_ref().take(length).read_to_end(&mut header);
    if read.map_err(|e| e.to_string())? as u64 != length {
        return Err("it is cut short".into());
    }
    let plan: Plan = serde_json::from_slice(&header).map_err(|e| e.to_string())?;
    let size = virtual_fs::metadata(level)
        .map_err(|e| format!("{e:#}"))?
        .size;
    if size != plan.level_size {
        return Ok(None);
    }
    if let Some(cooked) = plan.level_hash {
        if hash_of_file(level)? != cooked {
            return Ok(None);
        }
    }
    let Some(classes) = classes_of(&plan.classes, registry) else {
        return Ok(None);
    };
    let data = file.stream_position().map_err(|e| e.to_string())?;
    let ends = plan.cells.iter();
    let ends = ends.map(|cell| cell.at.saturating_add(cell.len as u64));
    let end = data.saturating_add(ends.max().unwrap_or(0));
    let whole = virtual_fs::metadata(&path).map_err(|e| format!("{e:#}"))?;
    if whole.size < end {
        return Err("it is cut short".into());
    }
    let (level, mut cells) = of_plan(plan, data, Source::shared(file), registry)?;
    cells.classes = classes;
    Ok(Some((level, cells)))
}

/// [`hash_on`] of all of the file in `path`, read a piece at a time.
fn hash_of_file(path: &Path) -> Result<u64, String> {
    profiling::profile_scope!("level_streaming::hash_level");
    let mut file = virtual_fs::open_read(path).map_err(|e| format!("{e:#}"))?;
    let mut piece = vec![0; 64 * 1024];
    let mut hash = HASH_OF_NOTHING;
    loop {
        match file.read(&mut piece).map_err(|e| e.to_string())? {
            0 => return Ok(hash),
            read => hash = hash_on(hash, &piece[..read]),
        }
    }
}

fn of_plan(
    plan: Plan,
    data: u64,
    source: Source,
    registry: &ClassRegistry,
) -> Result<(PreparedLevelFile, StreamedCells), String> {
    let mut level = SceneFile {
        version: plan.version,
        ..Default::default()
    };
    let empty = part_of(&level, Vec::new(), Value::Null);
    let resident = plan.resident.to_string();
    let resident = decode(&empty, resident.as_bytes())?;
    level.objects = resident.objects;
    level.components = resident.components;
    level.world_settings = plan.world_settings;
    level.editor = plan.editor;

    let mut units = Vec::with_capacity(plan.units.len());
    let mut unit_of = HashMap::new();
    let mut names = Vec::with_capacity(plan.names.len());
    let mut hashes = plan.names.into_iter();
    let mut left = plan.units.into_iter().zip(plan.ids);
    let mut cells = Vec::with_capacity(plan.cells.len());
    for cell in plan.cells {
        let first = units.len();
        let mut object = 0;
        for (trees, ids) in left.by_ref().take(cell.units) {
            let trees: Vec<_> = trees
                .into_iter()
                .map(|len| {
                    object += len;
                    object - len..object
                })
                .collect();
            names.extend(ids.iter().zip(hashes.by_ref()).map(|(id, name)| Named {
                name,
                id: hash_of(id),
                unit: units.len(),
            }));
            unit_of.extend(ids.into_iter().map(|id| (id, units.len())));
            units.push(Unit { trees });
        }
        if units.len() - first != cell.units || object != cell.objects {
            return Err("its cells do not fit together".into());
        }
        if cell.frame > plan.frames.len() || cell.layer > plan.layers.len() {
            return Err("a cell is in a space or a layer that is not there".into());
        }
        cells.push(Cell {
            frame: cell.frame,
            layer: cell.layer,
            scenery: cell.scenery,
            place: cell.place,
            bounds: from_sides(cell.bounds),
            solid: from_sides(cell.solid),
            file: None,
            stored: Some(Extent {
                at: data + cell.at,
                len: cell.len,
            }),
            objects: cell.objects,
            units: first..units.len(),
        });
    }
    names.sort_unstable();
    let store = serve(source, empty).map_err(|e| format!("no thread to read it: {e}"))?;
    let frames = plan.frames.into_iter().map(|(id, within, at)| Frame {
        id,
        within,
        at: DMat4::from_cols_array(&at),
    });
    let streamed = StreamedCells {
        settings: StreamingSettings {
            cell_size: plan.cell_size,
            load_range: plan.load_range,
        },
        frames: frames.collect(),
        layers: plan.layers,
        kept: Vec::new(),
        gone: Default::default(),
        cells,
        far: None,
        missing: None,
        units,
        unit_of,
        classes: HashMap::new(),
        names,
        store: Some(store),
    };
    Ok((PreparedLevelFile::of_file(level, registry), streamed))
}
