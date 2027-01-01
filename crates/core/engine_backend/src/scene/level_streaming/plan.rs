//! Splitting a prepared level into what stays and the cells that stream.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use glam::{DMat4, DVec3};
use pulsar_class::save_rule::SAVE_GAME_COMPONENT;
use pulsar_class::streaming_rule::LEVEL_STREAMING_COMPONENT;
use pulsar_class::ClassTemplate;
use pulsar_scene::format::{SceneFile, SceneObject};
use serde_json::Value;

use super::layers::named_in;
use super::measured::{read_from_files, REACH_KEY};
use super::missed::{hash_of, Named};
use super::squares::bake::MissingSquares;
use super::squares::FarSquares;
use super::store::{CellStore, Extent};
use super::ALWAYS_LOADED_PROP;
use super::{
    Box3, HowFar, Reach, SolidClassRegistration, SolidReach, StreamingClassRegistration,
    StreamingRole, StreamingRoleRegistration,
};
use crate::scene::hierarchy_transform::{file_has_world_space_transforms, to_matrix};
use crate::scene::runtime_level::{
    component_records_of, object_type, persisted_components, version_string, ComponentRecord,
    PreparedLevelFile,
};
use crate::scene::{ObjectType, TransformValue};
use pulsar_scene_model::frames::FRAME_PROP;
use pulsar_scene_model::partitions::CONTENT_SPACE_PROP;
use pulsar_scenedb::stream::ChunkId;

mod classes;
mod groups;
mod heads;
mod placeless;
mod range;
mod report;
mod sizes;

pub(super) use classes::template_of;
use classes::Built;
pub(in crate::scene) use classes::BUILT_KEY;
pub use heads::heads;
pub use placeless::placeless;
pub use range::load_range_of;
use range::Wanted;
pub use report::{ClassStays, KeptGroup, KeptReason, StreamingReport};
use sizes::Sizes;
pub use sizes::StreamingSettings;

/// The cells of one level, as the worker made them.
pub struct StreamedCells {
    pub(super) settings: StreamingSettings,
    /// The spaces of the level that move as a whole, parents first.
    pub(super) frames: Vec<Frame>,
    /// The names of the level's layers ([`super::layers`]), in order.
    pub(super) layers: Vec<String>,
    /// The units with objects a save speaks of, in order: they come in for the
    /// save to be put back ([`super::LevelStreaming::bring_what_is_kept`]).
    /// With each, whether only its layer may take it out again.
    pub(super) kept: Vec<(usize, bool)>,
    /// Objects that play destroyed before: see [`StreamedCells::without`].
    pub(super) gone: HashSet<String>,
    pub(super) cells: Vec<Cell>,
    /// What stands for its far places ([`super::squares`]).
    pub(super) far: Option<FarSquares>,
    /// Makes those of `far` that are missing.
    pub(super) missing: Option<MissingSquares>,
    pub(super) units: Vec<Unit>,
    /// Each streaming object's unit.
    pub(super) unit_of: HashMap<String, usize>,
    /// The class of each placed class that streams, by the id of its object.
    pub(super) classes: HashMap<String, Arc<ClassTemplate>>,
    /// Every streaming object by its name, sorted ([`super::missed`]).
    pub(super) names: Vec<Named>,
    /// Where the cells are that are not in memory
    /// ([`StreamedCells::keep_on_disk`]).
    pub(super) store: Option<CellStore>,
}

/// A cell as the level has it, for a view of the cells.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedCell {
    /// From the axes of `min` and `max` to the world's.
    pub to_world: DMat4,
    /// The stable id of the rigid frame it goes with; `None` for the level itself.
    pub frame: Option<String>,
    /// Around everything in it, in metres.
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub objects: usize,
    /// Whether all of it is only there to be seen.
    pub scenery: bool,
    /// `None` for the level itself.
    pub layer: Option<String>,
}

/// A space with cells of its own, which go where its object goes: a planet, a
/// station.
pub(super) struct Frame {
    /// The object that is a rigid frame.
    pub(super) id: String,
    /// The space that object is in: the one with this number, counted from 1;
    /// 0 is the level.
    pub(super) within: usize,
    /// From its axes to the world's, as the level has it. In metres: the
    /// object's scale is part of what is in it.
    pub(super) at: DMat4,
}

/// Where `world` puts what is in it, without its scale.
pub(super) fn rigid(world: DMat4) -> DMat4 {
    let (_, rotation, translation) = world.to_scale_rotation_translation();
    DMat4::from_rotation_translation(rotation, translation)
}

/// What [`rigid`] leaves away of `world`: the scale of what is in a frame.
pub(super) fn scale_of(world: DMat4) -> DMat4 {
    let axes = [world.x_axis, world.y_axis, world.z_axis];
    let scale = axes.map(|axis| axis.truncate().length());
    DMat4::from_scale(DVec3::from_array(scale))
}

/// Objects that come and go together.
pub(super) struct Cell {
    /// The space it is in, and its boxes with it: see [`Frame::within`].
    pub(super) frame: usize,
    /// Its layer, counted from 1; 0 is the level itself.
    pub(super) layer: usize,
    /// Whether all of it is only there to be seen. The same on every machine:
    /// no setting changes it.
    pub(super) scenery: bool,
    pub(super) place: Place,
    pub(super) bounds: Box3,
    /// Around what of it is solid to bodies; [`Box3::EMPTY`] when nothing is.
    pub(super) solid: Box3,
    /// Its objects and their components, unit after unit; `None` while they
    /// are only on disk.
    pub(super) file: Option<Arc<SceneFile>>,
    pub(super) stored: Option<Extent>,
    /// How many objects it has.
    pub(super) objects: usize,
    /// Its units, in [`StreamedCells::units`].
    pub(super) units: Range<usize>,
}

/// What a cell takes out or leaves as a whole: a subtree of the level, or
/// several whose objects name each other ([`groups`]).
pub(super) struct Unit {
    /// The objects of each subtree in the cell's file, parents before
    /// children: the first is the subtree's top. One after the other.
    pub(super) trees: Vec<Range<usize>>,
}

impl Unit {
    /// [`Self::trees`] in a file with nothing but this unit.
    pub(super) fn trees_from_zero(&self) -> Vec<Range<usize>> {
        let start = self.objects().start;
        let trees = self.trees.iter();
        trees
            .map(|tree| tree.start - start..tree.end - start)
            .collect()
    }

    /// All its objects in its cell's file.
    pub(super) fn objects(&self) -> Range<usize> {
        let start = self.trees.first().map_or(0, |tree| tree.start);
        start..self.trees.last().map_or(start, |tree| tree.end)
    }
}

impl StreamedCells {
    /// How many cells there are.
    /// Every cell of the level, in no particular order.
    pub fn planned_cells(&self) -> Vec<PlannedCell> {
        let of = |cell: &Cell| {
            let frame = cell.frame.checked_sub(1).map(|at| &self.frames[at]);
            let layer = cell.layer.checked_sub(1);
            PlannedCell {
                to_world: frame.map_or(DMat4::IDENTITY, |frame| frame.at),
                frame: frame.map(|frame| frame.id.clone()),
                min: cell.bounds.min,
                max: cell.bounds.max,
                objects: cell.objects,
                scenery: cell.scenery,
                layer: layer.map(|at| self.layers[at].clone()),
            }
        };
        self.cells.iter().map(of).collect()
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// The names of the level's layers, in order.
    pub fn layers(&self) -> &[String] {
        &self.layers
    }

    /// Whether nothing streams.
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// These, but the objects of `gone` do not come in: play destroyed them
    /// before. When their layer is unloaded they are there again.
    pub fn without(mut self, gone: &HashSet<String>) -> Self {
        let gone = gone.iter().filter(|id| self.unit_of.contains_key(*id));
        self.gone = gone.cloned().collect();
        self
    }

    /// Whether objects of classes are among what streams, which leave with their
    /// scripts ([`super::LevelScripts`]).
    pub fn has_classes(&self) -> bool {
        !self.classes.is_empty()
    }

    /// Show the far places of the level with `squares`, which were made of it.
    pub fn show_far(&mut self, squares: Option<FarSquares>) {
        self.far = squares;
    }

    /// Have what is [missing](super::squares::FarSquare::is_missing) of the squares
    /// made while the level plays.
    pub fn make_far(&mut self, missing: Option<MissingSquares>) {
        self.missing = missing;
    }

    /// The sizes of its cells, those the engine picked too.
    pub fn settings(&self) -> StreamingSettings {
        self.settings
    }

    /// How many objects stream.
    pub fn objects(&self) -> usize {
        self.cells.iter().map(|cell| cell.objects).sum()
    }
}

impl PreparedLevelFile {
    /// The ids of the objects that are in a layer, their own or the one of what
    /// they are under.
    pub fn objects_in_layers(&self) -> HashSet<String> {
        let mut found = HashSet::new();
        // The file lists parents before children.
        for object in self.objects() {
            let above = object.parent.as_ref().is_some_and(|it| found.contains(it));
            if above || layer_of(object).is_some() {
                found.insert(object.id.clone());
            }
        }
        found
    }

    /// The names of the level's layers ([`super::layers`]), in order, whether or
    /// not anything in them can leave the world. An older level that never
    /// [streams](Self::split_for_streaming) has none.
    pub fn layers(&self) -> Vec<String> {
        if file_has_world_space_transforms(&version_string(&self.file.version)) {
            return Vec::new();
        }
        layer_names(&self.file.objects)
    }

    /// Take what may stream out of this level and into cells, except the
    /// objects whose ids are in `kept`: they stay in the world. `None`, and the
    /// level unchanged, when it does not opt in or nothing in it streams. What
    /// is in a layer may leave in any level, and is in cells even when it is
    /// `kept`, but for the folders there, which stay without what is in them.
    /// Decodes every component: for the worker that prepared it.
    pub fn split_for_streaming(&mut self, kept: &HashSet<String>) -> Option<StreamedCells> {
        self.split_for_save(kept, &HashSet::new())
    }

    /// [`split_for_streaming`](Self::split_for_streaming) for a level that goes on
    /// from a save, which speaks of the objects `saved`. They are in the world
    /// when it is put back ([`super::LevelStreaming::bring_what_is_kept`]) and
    /// leave later like anything else that play changed.
    pub fn split_for_save(
        &mut self,
        kept: &HashSet<String>,
        saved: &HashSet<String>,
    ) -> Option<StreamedCells> {
        profiling::profile_scope!("level_streaming::split");
        let sizes = Sizes::of(&self.file.world_settings);
        let has_layers = || self.file.objects.iter().any(|it| layer_of(it).is_some());
        if sizes.is_none() && !has_layers() {
            return None;
        }
        // A level saved with world-space transforms is converted as a whole,
        // in the world.
        let version = version_string(&self.file.version);
        if file_has_world_space_transforms(&version) {
            tracing::warn!(
                version,
                "This level is set to stream but was saved by an older version, so all of it \
                 stays in the world. Save it again in the editor."
            );
            return None;
        }
        let started = Instant::now();
        let built = self.build_classes();
        let classes_ms = started.elapsed().as_millis() as u64;
        // A tick that asks later how far something goes must not read files.
        let from_files = read_from_files();
        let mut read = Vec::new();
        let mut note = |of, record: &ComponentRecord, declared| {
            let reach = measure(record, declared);
            if let Some(reach) = reach.filter(|_| from_files.contains(record.class_name.as_str())) {
                read.push((of, reach));
            }
            reach
        };
        // Thousands of objects show the same few files: what the disk says of
        // one is asked once for all of them.
        let ahead = self.ahead.clone();
        let mut tree = ahead.during(|| Tree::measured_by(&self.file, &own_reaches(), &mut note));
        let measured_ms = started.elapsed().as_millis() as u64 - classes_ms;
        tree.by_distance = sizes.is_some();
        // Before anything is kept: a saved game gets the sizes of a new one.
        let settings = sizes.map_or(StreamingSettings::DEFAULT, |sizes| sizes.settle(&tree));
        tree.keep_for_save(&self.file, kept, saved);
        let units = tree.group(&self.file, settings).units;
        let ms = started.elapsed().as_millis() as u64;
        // What an author asks first: why is this level still whole?
        tracing::info!(
            objects = self.file.objects.len(),
            streaming_units = units.len(),
            cell_size = settings.cell_size,
            load_range = settings.load_range,
            kept_by_class = ?tree.kept_by,
            classes_ms,
            measured_ms,
            ms,
            "Level split for streaming"
        );
        if units.is_empty() {
            if !built.is_empty() {
                built.take_back(Arc::make_mut(&mut self.file), |_| false);
            }
            return None;
        }
        let file = Arc::make_mut(&mut self.file);
        note_reaches(file, read);
        let mut cells = take_units(file, tree, units, settings);
        cells.classes = built.take_back(file, |id| cells.unit_of.contains_key(id));
        let units = |ids: &HashSet<String>| -> BTreeSet<usize> {
            let units = ids.iter().filter_map(|id| cells.unit_of.get(id));
            units.copied().collect()
        };
        let (stay, begin) = (units(kept), units(saved));
        let all = stay.union(&begin);
        cells.kept = all.map(|unit| (*unit, stay.contains(unit))).collect();
        Some(cells)
    }

    /// Make the objects of the placed classes that may leave the world.
    fn build_classes(&mut self) -> Built {
        if self.classes_stay {
            return Built::default();
        }
        let registry = self.registry().clone();
        Built::of(&mut self.file, &registry)
    }
}

/// The layer `object` itself is put in.
fn layer_of(object: &SceneObject) -> Option<&str> {
    named_in(&object.props)
}

/// The layers `objects` are put in, in order.
fn layer_names(objects: &[SceneObject]) -> Vec<String> {
    let names: BTreeSet<&str> = objects.iter().filter_map(layer_of).collect();
    names.into_iter().map(str::to_owned).collect()
}

/// What a class declared of how far it matters.
#[derive(Clone, Copy)]
pub(super) enum Declared {
    /// In its object's own units.
    Scaled(Reach),
    /// The same, and it is only there to be seen.
    Scenery(Reach),
    /// In metres.
    Metres(Reach),
    /// Solid to bodies.
    Solid(SolidReach),
    /// Not at all, but this.
    Role(StreamingRole),
}

pub(super) type Reaches<'a> = HashMap<&'a str, Declared>;

/// The engine's own components that are rules about their object: plain data,
/// which goes with it.
pub(super) const RULES: [&str; 2] = [LEVEL_STREAMING_COMPONENT, SAVE_GAME_COMPONENT];

/// The reach of every class the enabled plugins declare.
pub(super) fn own_reaches() -> Reaches<'static> {
    let reach = pulsar_plugins::registered::<StreamingClassRegistration>().map(|class| {
        let declared = if class.in_metres {
            Declared::Metres
        } else if class.scenery {
            Declared::Scenery
        } else {
            Declared::Scaled
        };
        (class.class_name, declared(class.reach))
    });
    let solid = pulsar_plugins::registered::<SolidClassRegistration>()
        .map(|class| (class.class_name, Declared::Solid(class.reach)));
    let roles = pulsar_plugins::registered::<StreamingRoleRegistration>()
        .map(|class| (class.class_name, Declared::Role(class.role)));
    let passive = Declared::Role(StreamingRole::Passive);
    let roles = roles.chain(RULES.map(|class| (class, passive)));
    // What a class says of its reach counts for more than its role.
    roles.chain(reach).chain(solid).collect()
}

/// The level's objects with what the split asks about each subtree. Objects
/// are named by their place in the file.
pub(super) struct Tree {
    frames: Vec<Frame>,
    /// The space each object is in: see [`Frame::within`].
    frame_of: Vec<usize>,
    /// Whether an object is one of the `frames`.
    is_frame: Vec<bool>,
    /// The names of the layers, in order.
    layers: Vec<String>,
    /// The layer each object is in: see [`Cell::layer`].
    layer_of: Vec<usize>,
    /// Whether something besides layers comes and goes.
    by_distance: bool,
    children: Vec<Vec<usize>>,
    pub(super) roots: Vec<usize>,
    has_components: Vec<bool>,
    pub(super) subtree: Vec<Subtree>,
    /// Why each object may not leave by itself.
    reasons: Vec<Option<KeptReason>>,
    parent: Vec<Option<usize>>,
    /// `(from, to)`: object `from` names object `to`; `None` is the level
    /// itself. In order, so that the same file gives the same plan.
    named: Vec<(Option<usize>, usize)>,
    /// How many objects each class keeps in the world.
    kept_by: BTreeMap<String, usize>,
}

#[derive(Clone, Copy)]
pub(super) struct Subtree {
    /// Everything in it may leave the world.
    pub(super) streams: bool,
    has_components: bool,
    /// Something in it says how far it matters.
    has_extent: bool,
    /// All its components are only there to be seen.
    scenery: bool,
    /// Not all of it is in one layer.
    mixed: bool,
    /// In the space it is in; without meaning when part of it is in another,
    /// and then it does not stream.
    pub(super) bounds: Box3,
    /// Of it, around what is solid.
    solid: Box3,
    /// From how far it is wanted, whatever its size.
    wanted: Wanted,
}

/// What one object alone says.
struct Own {
    streams: bool,
    has_components: bool,
    has_extent: bool,
    /// All its components are only there to be seen.
    scenery: bool,
    reach: f32,
    /// How far it matters without being seen, in metres.
    metres: f32,
    /// How far what is solid of it goes, in metres and in its own units.
    solid: Option<f32>,
    solid_scaled: Option<f32>,
    /// All that it and those under it show is solid.
    is_shown_solid: bool,
    /// Why it does not stream.
    reason: Option<KeptReason>,
}

impl Own {
    /// Around all of the object, and around what is solid of it.
    fn boxes(&self, world: &DMat4) -> (Box3, Box3) {
        let at = world.w_axis.truncate().to_array();
        let scale = [world.x_axis, world.y_axis, world.z_axis]
            .map(|axis| axis.truncate().length())
            .into_iter()
            .fold(0.0, f64::max);
        let around = |reach: Option<f32>, scale: f64| {
            reach.map_or(Box3::EMPTY, |reach| {
                Box3::sphere(at, f64::from(reach.max(0.0)) * scale)
            })
        };
        let solid = around(self.solid, 1.0).with(around(self.solid_scaled, scale));
        let reach = f64::from(self.reach) * scale;
        let bounds = Box3::sphere(at, reach).with(solid);
        (bounds, solid)
    }
}

/// The value `record` holds; `None` when its class is not there or cannot read
/// it.
pub(super) fn decoded(record: &ComponentRecord) -> Option<Box<dyn Any + Send + Sync>> {
    let record = pulsar_scene_model::ComponentInstance {
        class_name: record.class_name.clone(),
        enabled: record.enabled,
        data: record.data.clone(),
    };
    pulsar_world_registry::instances::decode_record(&record).ok()?
}

/// How far `value`, of a class that `declared` this, matters.
pub(super) fn reach_of(value: &dyn Any, declared: Declared) -> Option<HowFar> {
    match declared {
        Declared::Scaled(reach) | Declared::Scenery(reach) => reach(value).map(HowFar::Scaled),
        Declared::Metres(reach) => reach(value).map(HowFar::Metres),
        Declared::Solid(reach) => reach(value),
        Declared::Role(_) => None,
    }
    .filter(HowFar::is_known)
}

/// How far the component of `record` goes. It decodes it, and may read files.
pub(super) fn measure(record: &ComponentRecord, declared: Declared) -> Option<HowFar> {
    reach_of(decoded(record)?.as_ref(), declared)
}

/// Says how far a component goes: the object, the place of the component among
/// those of the object, its record and what its class declared.
pub(super) type Measure<'a> =
    &'a mut dyn FnMut((usize, usize), &ComponentRecord, Declared) -> Option<HowFar>;

fn own(
    index: usize,
    object: &SceneObject,
    records: &[ComponentRecord],
    reaches: &Reaches,
    measure: Measure,
) -> Own {
    let reason = if object_type(object.object_type) == ObjectType::Camera {
        Some(KeptReason::Camera)
    } else if object.props.contains_key(FRAME_PROP) || object.props.contains_key(CONTENT_SPACE_PROP)
    {
        Some(KeptReason::CoordinateSpace)
    } else {
        None
    };
    let mut own = Own {
        streams: reason.is_none(),
        has_components: !records.is_empty(),
        has_extent: false,
        scenery: true,
        reach: 0.0,
        metres: 0.0,
        solid: None,
        solid_scaled: None,
        is_shown_solid: false,
        reason,
    };
    for (place, record) in records.iter().enumerate() {
        if !own.streams {
            break;
        }
        if record.is_built {
            // What it is made of says how far it matters. It acts, so no setting
            // takes it out as scenery.
            own.scenery = false;
            continue;
        }
        let declared = reaches.get(record.class_name.as_str()).copied();
        if let Some(Declared::Role(role)) = declared {
            let class = record.class_name.clone();
            own.reason = match role {
                // Data goes with what it is on, scenery or not.
                StreamingRole::Passive => continue,
                StreamingRole::Behaviour => Some(KeptReason::BehaviourClass(class)),
                StreamingRole::Resident => Some(KeptReason::ResidentClass(class)),
            };
            own.streams = false;
            break;
        }
        own.scenery &= matches!(declared, Some(Declared::Scenery(_)));
        let reach = declared.and_then(|declared| measure((index, place), record, declared));
        // What it shows says how far that is.
        own.has_extent |= reach.is_some_and(|reach| reach != HowFar::Shown);
        let is_solid = matches!(declared, Some(Declared::Solid(_)));
        match reach {
            Some(HowFar::Scaled(reach)) if is_solid => {
                own.solid_scaled = Some(own.solid_scaled.unwrap_or(0.0).max(reach));
            }
            Some(HowFar::Metres(reach)) if is_solid => {
                own.solid = Some(own.solid.unwrap_or(0.0).max(reach));
            }
            Some(HowFar::Shown) => own.is_shown_solid = true,
            Some(HowFar::Scaled(reach)) => own.reach = own.reach.max(reach),
            Some(HowFar::Metres(reach)) => own.metres = own.metres.max(reach),
            None => {
                own.streams = false;
                let class = record.class_name.clone();
                own.reason = Some(if declared.is_some() {
                    KeptReason::UnknownReach(class)
                } else {
                    KeptReason::UndeclaredClass(class)
                });
            }
        }
    }
    own
}

impl Tree {
    /// The components are measured: it may read files.
    pub(super) fn of(file: &SceneFile, reaches: &Reaches) -> Self {
        Self::measured_by(file, reaches, &mut |_, record, declared| {
            measure(record, declared)
        })
    }

    pub(super) fn measured_by(file: &SceneFile, reaches: &Reaches, measure: Measure) -> Self {
        let objects = &file.objects;
        let by_id: HashMap<&str, usize> = objects
            .iter()
            .enumerate()
            .map(|(index, object)| (object.id.as_str(), index))
            .collect();
        let parent: Vec<Option<usize>> = objects
            .iter()
            .map(|object| by_id.get(object.parent.as_deref()?).copied())
            .collect();
        let mut children = vec![Vec::new(); objects.len()];
        let mut roots = Vec::new();
        for (index, parent) in parent.iter().enumerate() {
            match parent {
                Some(parent) => children[*parent].push(index),
                None => roots.push(index),
            }
        }

        let layers = layer_names(objects);
        let mut in_layer: Vec<usize> = Vec::with_capacity(objects.len());

        let persisted = persisted_components(&file.components);
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, object) in objects.iter().enumerate() {
            by_name.entry(object.name.as_str()).or_default().push(index);
        }
        let mut named = References::new(&by_id, &by_name);
        named.read(None, &file.world_settings);
        let mut world: Vec<DMat4> = Vec::with_capacity(objects.len());
        // The same in the space each object is in.
        let mut placed: Vec<DMat4> = Vec::with_capacity(objects.len());
        let mut frames: Vec<Frame> = Vec::new();
        let mut frame_of: Vec<usize> = Vec::with_capacity(objects.len());
        // The number of the space an object is.
        let mut frame_at: Vec<Option<usize>> = Vec::with_capacity(objects.len());
        let mut subtree = Vec::with_capacity(objects.len());
        let mut is_shown_solid = Vec::with_capacity(objects.len());
        let mut kept_by = BTreeMap::new();
        let mut reasons = Vec::with_capacity(objects.len());
        let mut always: Vec<bool> = Vec::with_capacity(objects.len());
        // Whether each object or one above it has something solid, which may be
        // made of what is under it.
        let mut in_solid: Vec<bool> = Vec::with_capacity(objects.len());
        // The range set for each object, or for the nearest one above it.
        let mut ranges: Vec<Option<f64>> = Vec::with_capacity(objects.len());
        for (index, object) in objects.iter().enumerate() {
            // The file lists parents before children (validated).
            let above = parent[index].map_or(DMat4::IDENTITY, |parent| world[parent]);
            let own_matrix = to_matrix(&TransformValue {
                position: object.world_position(),
                rotation: object.world_rotation(),
                scale: object.world_scale(),
            });
            let in_world = above * own_matrix;
            let (frame, above) = match parent[index] {
                None => (0, DMat4::IDENTITY),
                Some(parent) => match frame_at[parent] {
                    Some(frame) => (frame, scale_of(above)),
                    None => (frame_of[parent], placed[parent]),
                },
            };
            let matrix = above * own_matrix;
            let own_layer = layer_of(object).and_then(|layer| {
                let at = layers.binary_search_by(|it| it.as_str().cmp(layer));
                Some(at.ok()? + 1)
            });
            let above_it = || parent[index].map_or(0, |parent| in_layer[parent]);
            let layer = own_layer.unwrap_or_else(above_it);
            in_layer.push(layer);
            world.push(in_world);
            placed.push(matrix);
            frame_of.push(frame);
            let owns = object.props.contains_key(FRAME_PROP);
            frame_at.push(owns.then(|| {
                frames.push(Frame {
                    id: object.id.clone(),
                    within: frame,
                    at: rigid(in_world),
                });
                frames.len()
            }));
            let records = component_records_of(&persisted, object);
            for record in &records {
                named.read(Some(index), &record.data);
            }
            for value in object.props.values() {
                named.read(Some(index), value);
            }
            let mut own = own(index, object, &records, reaches, measure);
            let is_solid = |record: &ComponentRecord| {
                let declared = reaches.get(record.class_name.as_str());
                matches!(declared, Some(Declared::Solid(_)))
            };
            let is_in_solid = records.iter().any(is_solid)
                || parent[index].is_some_and(|parent| in_solid[parent]);
            in_solid.push(is_in_solid);
            let is_always = object.props.get(ALWAYS_LOADED_PROP) == Some(&Value::Bool(true))
                || parent[index].is_some_and(|parent| always[parent]);
            always.push(is_always);
            if is_always {
                own.streams = false;
                own.reason = Some(KeptReason::AlwaysLoaded);
            }
            if let Some(KeptReason::UndeclaredClass(class) | KeptReason::UnknownReach(class)) =
                &own.reason
            {
                *kept_by.entry(class.clone()).or_insert(0) += 1;
            }
            let above_it = || parent[index].and_then(|parent| ranges[parent]);
            let range = load_range_of(&object.props).or_else(above_it);
            ranges.push(range);
            // A range that a designer set holds whatever a project chose.
            own.scenery &= !is_in_solid && (range.is_none() || !own.has_components);
            let wanted = if own.has_components {
                Wanted::of(own.metres, range)
            } else {
                Wanted::NOTHING
            };
            let (bounds, solid) = own.boxes(&matrix);
            reasons.push(own.reason);
            is_shown_solid.push(own.is_shown_solid);
            subtree.push(Subtree {
                streams: own.streams,
                has_components: own.has_components,
                has_extent: own.has_extent,
                scenery: own.scenery,
                mixed: false,
                bounds,
                solid,
                wanted,
            });
        }
        for id in file.blueprint_bindings.keys() {
            if let Some(object) = by_id.get(id.as_str()) {
                subtree[*object].streams = false;
                reasons[*object].get_or_insert(KeptReason::BlueprintBinding);
            }
        }
        let has_components = subtree.iter().map(|own| own.has_components).collect();

        // A layer that is off is not there for who names what is in it.
        let is_there = |(from, to): &(Option<usize>, usize)| {
            in_layer[*to] == 0 || from.is_some_and(|from| in_layer[from] == in_layer[*to])
        };
        let mut named: Vec<_> = named.found.into_iter().filter(is_there).collect();
        named.sort_unstable();
        for index in (0..objects.len()).rev() {
            // All that is under it is in its bounds by now.
            if is_shown_solid[index] {
                subtree[index].solid = subtree[index].solid.with(subtree[index].bounds);
            }
            if let Some(parent) = parent[index] {
                let below = subtree[index];
                let other = in_layer[index] != in_layer[parent];
                let above = &mut subtree[parent];
                above.streams &= below.streams;
                above.has_components |= below.has_components;
                above.has_extent |= below.has_extent;
                above.scenery &= below.scenery;
                above.mixed |= below.mixed || other;
                above.bounds = above.bounds.with(below.bounds);
                above.wanted = above.wanted.with(below.wanted);
                above.solid = above.solid.with(below.solid);
            }
        }
        Self {
            frames,
            frame_of,
            is_frame: frame_at.iter().map(Option::is_some).collect(),
            layers,
            layer_of: in_layer,
            by_distance: true,
            children,
            roots,
            has_components,
            subtree,
            reasons,
            parent,
            named,
            kept_by,
        }
    }

    /// The tops of the subtrees that stream as far as each of them goes, and
    /// the tops of those with components that stay whole.
    fn split(&self, settings: StreamingSettings) -> (Vec<usize>, Vec<usize>) {
        let mut units = Vec::new();
        let mut held = Vec::new();
        let mut next = self.roots.clone();
        while let Some(object) = next.pop() {
            let Subtree {
                streams,
                has_components,
                has_extent,
                mixed,
                bounds,
                ..
            } = self.subtree[object];
            // Nothing but empty objects: marks for scripts, and no cost.
            if !has_components {
                continue;
            }
            let groups = !self.has_components[object];
            let wide = bounds.diagonal() > settings.cell_size * 0.5;
            let leaves = self.leaves_with_layer(object) || self.by_distance && has_extent;
            if streams && leaves && !(groups && (wide || mixed)) {
                units.push(object);
            } else if groups || self.is_frame[object] {
                // What is in a space streams there, wherever it goes and
                // whatever the object itself is.
                next.extend(&self.children[object]);
            } else {
                held.push(object);
            }
        }
        (units, held)
    }

    /// Whether `object` comes and goes with its layer and nothing else: nothing
    /// says how far it matters, or the level does not stream.
    fn leaves_with_layer(&self, object: usize) -> bool {
        self.layer_of[object] != 0 && !(self.by_distance && self.subtree[object].has_extent)
    }

    /// The objects of a subtree, parents before children.
    fn objects_of(&self, top: usize) -> Vec<usize> {
        let mut objects = vec![top];
        let mut read = 0;
        while let Some(object) = objects.get(read) {
            objects.extend(&self.children[*object]);
            read += 1;
        }
        objects
    }

    /// How many objects of a subtree have components: the others cost next to
    /// nothing.
    fn with_components(&self, top: usize) -> usize {
        let objects = self.objects_of(top).into_iter();
        objects.filter(|at| self.has_components[*at]).count()
    }
}

/// The fields that may name an object by its name instead of its id.
const BY_NAME_FIELDS: [&str; 1] = ["connected_object"];

/// Every place the level's data names one of its objects by id, or by name in
/// one of the [`BY_NAME_FIELDS`].
struct References<'a> {
    by_id: &'a HashMap<&'a str, usize>,
    by_name: &'a HashMap<&'a str, Vec<usize>>,
    /// `(from, to)`; from `None` is the level itself.
    found: HashSet<(Option<usize>, usize)>,
}

impl<'a> References<'a> {
    fn new(by_id: &'a HashMap<&'a str, usize>, by_name: &'a HashMap<&'a str, Vec<usize>>) -> Self {
        Self {
            by_id,
            by_name,
            found: HashSet::new(),
        }
    }

    fn read(&mut self, from: Option<usize>, value: &Value) {
        match value {
            Value::String(text) => {
                if let Some(to) = self.by_id.get(text.as_str()) {
                    if from != Some(*to) {
                        self.found.insert((from, *to));
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| self.read(from, item)),
            Value::Object(fields) => {
                for (key, field) in fields {
                    if BY_NAME_FIELDS.contains(&key.as_str()) {
                        self.read_name(from, field);
                    }
                    self.read(from, field);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    /// Several objects may share a name, so all of them are kept.
    fn read_name(&mut self, from: Option<usize>, value: &Value) {
        let Some(name) = value.as_str() else {
            return;
        };
        if self.by_id.contains_key(name) {
            return;
        }
        for &to in self.by_name.get(name).into_iter().flatten() {
            if from != Some(to) {
                self.found.insert((from, to));
            }
        }
    }
}

/// A cell's key: its grid level, then its place.
pub(super) type Place = (i32, [i64; 3]);

/// Put each of `read` with the record of its component: the object in `file`, the
/// place among its components, and how far that was measured to go.
fn note_reaches(file: &mut SceneFile, read: Vec<((usize, usize), HowFar)>) {
    let Some(components) = file.components.as_object_mut() else {
        return;
    };
    for ((object, place), reach) in read {
        let object = &file.objects[object];
        // An object may bring its components itself.
        let entries = components.entry(&object.id).or_insert_with(|| {
            let records = component_records_of(&HashMap::new(), object).into_iter();
            Value::Array(records.map(ComponentRecord::into_entry).collect())
        });
        // Those that `records_in` reads.
        let records = entries.as_array_mut().into_iter().flatten();
        let mut records = records.filter(|entry| entry["class_name"].is_string());
        if let Some(record) = records.nth(place) {
            record[REACH_KEY] = serde_json::json!(reach);
        }
    }
}

fn take_units(
    file: &mut SceneFile,
    tree: Tree,
    groups: Vec<Vec<usize>>,
    settings: StreamingSettings,
) -> StreamedCells {
    let mut by_place: BTreeMap<(usize, usize, bool, Place), Vec<Vec<usize>>> = BTreeMap::new();
    for tops in groups {
        let (frame, layer) = (tree.frame_of[tops[0]], tree.layer_of[tops[0]]);
        if tops.iter().any(|top| tree.leaves_with_layer(*top)) {
            // Wanted wherever the viewer is.
            let place = (i32::from(ChunkId::FIXED), [0; 3]);
            by_place
                .entry((frame, layer, false, place))
                .or_default()
                .push(tops);
            continue;
        }
        let bounds = tree.bounds_of(&tops);
        let wanted = tops.iter().map(|top| tree.subtree[*top].wanted);
        let wanted = wanted.fold(Wanted::NOTHING, Wanted::with);
        let level = wanted.grid_level(bounds.diagonal(), settings);
        let side = settings.cell_size * level.exp2();
        let place = bounds.centre().map(|c| (c / side).floor() as i64);
        let scenery = tops.iter().all(|top| tree.subtree[*top].scenery);
        let key = (frame, layer, scenery, (level as i32, place));
        by_place.entry(key).or_default().push(tops);
    }

    let mut objects: Vec<Option<SceneObject>> = std::mem::take(&mut file.objects)
        .into_iter()
        .map(Some)
        .collect();
    let mut components = match std::mem::take(&mut file.components) {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let mut cells = Vec::with_capacity(by_place.len());
    let mut units = Vec::new();
    let mut unit_of = HashMap::new();
    let mut names = Vec::new();
    for ((frame, layer, scenery, place), mut groups) in by_place {
        groups.sort_unstable();
        let first = units.len();
        let mut bounds = Box3::EMPTY;
        let mut solid = Box3::EMPTY;
        let mut own_objects: Vec<SceneObject> = Vec::new();
        for tops in groups {
            let mut trees = Vec::with_capacity(tops.len());
            for top in tops {
                bounds = bounds.with(tree.subtree[top].bounds);
                solid = solid.with(tree.subtree[top].solid);
                let start = own_objects.len();
                let members = tree.objects_of(top);
                own_objects.extend(members.into_iter().filter_map(|at| objects[at].take()));
                let ids = own_objects[start..].iter().map(|object| &object.id);
                unit_of.extend(ids.map(|id| (id.clone(), units.len())));
                names.extend(own_objects[start..].iter().map(|object| Named {
                    name: hash_of(&object.name),
                    id: hash_of(&object.id),
                    unit: units.len(),
                }));
                trees.push(start..own_objects.len());
            }
            units.push(Unit { trees });
        }
        let own_components = own_objects
            .iter()
            .filter_map(|object| components.remove_entry(&object.id))
            .collect();
        cells.push(Cell {
            frame,
            layer,
            scenery,
            place,
            bounds,
            solid,
            objects: own_objects.len(),
            file: Some(Arc::new(part_of(
                file,
                own_objects,
                Value::Object(own_components),
            ))),
            stored: None,
            units: first..units.len(),
        });
    }
    file.objects = objects.into_iter().flatten().collect();
    file.components = Value::Object(components);
    names.sort_unstable();
    StreamedCells {
        settings,
        frames: tree.frames,
        layers: tree.layers,
        kept: Vec::new(),
        gone: HashSet::new(),
        cells,
        far: None,
        missing: None,
        units,
        unit_of,
        classes: HashMap::new(),
        names,
        store: None,
    }
}

/// What `components` of a level's file says of `objects`. A small part of a
/// large cell is made of this, and not of a copy of everything in the cell.
pub(super) fn components_of(components: &Value, objects: &[SceneObject]) -> Value {
    let records = objects.iter().filter_map(|object| {
        let records = components.get(&object.id)?;
        Some((object.id.clone(), records.clone()))
    });
    Value::Object(records.collect())
}

/// `objects` as a level file of their own, in `level`'s format.
pub(in crate::scene) fn part_of(
    level: &SceneFile,
    objects: Vec<SceneObject>,
    components: Value,
) -> SceneFile {
    SceneFile {
        version: level.version.clone(),
        objects,
        components,
        metadata: Value::Null,
        editor: Value::Null,
        world_settings: Value::Null,
        blueprint_bindings: BTreeMap::new(),
    }
}
