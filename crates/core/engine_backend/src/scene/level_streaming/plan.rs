//! Splitting a prepared level into what stays and the cells that stream.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use glam::DMat4;
use pulsar_scene::format::{SceneFile, SceneObject};
use serde_json::Value;

use super::stand_ins::Makers;
use super::{Box3, PlaceStandIns, Reach, StandInObject, StreamingClassRegistration};
use crate::scene::hierarchy_transform::{file_has_world_space_transforms, to_matrix};
use crate::scene::runtime_level::{
    component_records_of, object_type, persisted_components, version_string, ComponentRecord,
    PreparedLevelFile,
};
use crate::scene::{ObjectType, TransformValue};
use pulsar_scene_model::frames::FRAME_PROP;
use pulsar_scene_model::partitions::CONTENT_SPACE_PROP;

/// How a level streams: its `world_settings`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamingSettings {
    /// Side of the smallest cell, in metres.
    pub cell_size: f64,
    /// How near a source brings a smallest cell in, in metres.
    pub load_range: f64,
}

impl StreamingSettings {
    pub const ENABLED_KEY: &'static str = "level_streaming";
    pub const CELL_SIZE_KEY: &'static str = "streaming_cell_size";
    pub const LOAD_RANGE_KEY: &'static str = "streaming_load_range";
    pub const DEFAULT: Self = Self {
        cell_size: 64.0,
        load_range: 256.0,
    };

    /// `None` for a level that does not stream.
    pub fn of(world_settings: &Value) -> Option<Self> {
        let on = world_settings.get(Self::ENABLED_KEY)?.as_bool()?;
        let metres = |key: &str, default: f64| {
            world_settings
                .get(key)
                .and_then(Value::as_f64)
                .filter(|metres| metres.is_finite() && *metres >= 1.0)
                .unwrap_or(default)
        };
        on.then(|| Self {
            cell_size: metres(Self::CELL_SIZE_KEY, Self::DEFAULT.cell_size),
            load_range: metres(Self::LOAD_RANGE_KEY, Self::DEFAULT.load_range),
        })
    }
}

/// The cells of one level, as the worker made them.
pub struct StreamedCells {
    pub(super) settings: StreamingSettings,
    pub(super) cells: Vec<Cell>,
    pub(super) units: Vec<Unit>,
    /// What is drawn of the objects that are out, until it is in the world.
    pub(super) stand_ins: Vec<Box<dyn PlaceStandIns>>,
}

/// Objects that come and go together.
pub(super) struct Cell {
    pub(super) bounds: Box3,
    /// How near a source brings it in.
    pub(super) range: f64,
    /// Its objects and their components, unit after unit.
    pub(super) file: Arc<SceneFile>,
    /// What [`super::ObjectsOut`] calls each object of `file`.
    pub(super) numbers: Vec<u32>,
    /// Its units, in [`StreamedCells::units`].
    pub(super) units: Range<usize>,
}

/// A subtree of the level: what a cell takes out or leaves as a whole.
pub(super) struct Unit {
    /// Its objects in its cell's file, parents before children: the first is
    /// the subtree's top.
    pub(super) objects: Range<usize>,
}

impl StreamedCells {
    /// How many cells there are.
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// How many objects stream.
    pub fn objects(&self) -> usize {
        self.cells.iter().map(|cell| cell.file.objects.len()).sum()
    }
}

impl PreparedLevelFile {
    /// Take what may stream out of this level and into cells, except the
    /// objects whose ids are in `kept`: they stay in the world. `None`, and the
    /// level unchanged, when it does not opt in or nothing in it streams.
    /// Decodes every component: for the worker that prepared it.
    pub fn split_for_streaming(&mut self, kept: &HashSet<String>) -> Option<StreamedCells> {
        profiling::profile_scope!("level_streaming::split");
        let settings = StreamingSettings::of(&self.file.world_settings)?;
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
        let reaches: HashMap<&str, Reach> =
            pulsar_plugins::registered::<StreamingClassRegistration>()
                .map(|class| (class.class_name, class.reach))
                .collect();
        let mut makers = Makers::registered();
        let tree = Tree::of(&self.file, &reaches, kept, &mut makers);
        let units = tree.units(settings);
        // What an author asks first: why is this level still whole?
        tracing::info!(
            objects = self.file.objects.len(),
            streaming_units = units.len(),
            kept_by_class = ?tree.kept_by,
            "Level split for streaming"
        );
        if units.is_empty() {
            return None;
        }
        let file = Arc::make_mut(&mut self.file);
        Some(take_units(file, &tree, units, settings, makers))
    }
}

/// The level's objects with what the split asks about each subtree. Objects
/// are named by their place in the file.
struct Tree {
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
    has_components: Vec<bool>,
    subtree: Vec<Subtree>,
    /// How many objects each class keeps in the world.
    kept_by: BTreeMap<String, usize>,
}

#[derive(Clone, Copy)]
struct Subtree {
    /// Everything in it may leave the world.
    streams: bool,
    has_components: bool,
    bounds: Box3,
}

/// What one object alone says.
struct Own<'a> {
    streams: bool,
    has_components: bool,
    reach: f32,
    /// The first class of it that does not stream.
    kept_by: Option<&'a str>,
}

impl Own<'_> {
    /// The object as a subtree of its own, placed by `matrix`.
    fn at(&self, matrix: &DMat4) -> Subtree {
        let scale = [matrix.x_axis, matrix.y_axis, matrix.z_axis]
            .map(|axis| axis.truncate().length())
            .into_iter()
            .fold(0.0, f64::max);
        Subtree {
            streams: self.streams,
            has_components: self.has_components,
            bounds: Box3::sphere(
                matrix.w_axis.truncate().to_array(),
                f64::from(self.reach) * scale,
            ),
        }
    }
}

fn own<'a>(
    object: &SceneObject,
    records: &'a [ComponentRecord],
    reaches: &HashMap<&str, Reach>,
    mut stand_in: impl FnMut(&str, &dyn std::any::Any),
) -> Own<'a> {
    let mut own = Own {
        streams: object_type(object.object_type) != ObjectType::Camera
            && !object.props.contains_key(FRAME_PROP)
            && !object.props.contains_key(CONTENT_SPACE_PROP),
        has_components: !records.is_empty(),
        reach: 0.0,
        kept_by: None,
    };
    for record in records {
        if !own.streams {
            break;
        }
        let reach = reaches.get(record.class_name.as_str()).and_then(|reach| {
            let record = pulsar_scene_model::ComponentInstance {
                class_name: record.class_name.clone(),
                enabled: record.enabled,
                data: record.data.clone(),
            };
            let value = pulsar_world_registry::instances::decode_record(&record).ok()??;
            let reach = reach(value.as_ref());
            if reach.is_some() && record.enabled {
                stand_in(&record.class_name, value.as_ref());
            }
            reach
        });
        match reach {
            Some(reach) if reach.is_finite() => own.reach = own.reach.max(reach),
            _ => {
                own.streams = false;
                own.kept_by = Some(&record.class_name);
            }
        }
    }
    own
}

/// The children of each object, and the objects with no parent.
fn children_of(parent: &[Option<usize>]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let mut children = vec![Vec::new(); parent.len()];
    let mut roots = Vec::new();
    for (index, parent) in parent.iter().enumerate() {
        match parent {
            Some(parent) => children[*parent].push(index),
            None => roots.push(index),
        }
    }
    (children, roots)
}

/// Whether each object is shown: a hidden one hides what is under it. Parents
/// come before children.
fn visible(objects: &[SceneObject], parent: &[Option<usize>]) -> Vec<bool> {
    let mut visible = Vec::with_capacity(objects.len());
    for (object, parent) in objects.iter().zip(parent) {
        visible.push(object.visible && parent.is_none_or(|parent| visible[parent]));
    }
    visible
}

impl Tree {
    fn of(
        file: &SceneFile,
        reaches: &HashMap<&str, Reach>,
        kept: &HashSet<String>,
        makers: &mut Makers,
    ) -> Self {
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
        let (children, roots) = children_of(&parent);
        let visible = visible(objects, &parent);

        let persisted = persisted_components(&file.components);
        let mut named = References::new(&by_id);
        named.read(None, &file.world_settings);
        let mut world: Vec<DMat4> = Vec::with_capacity(objects.len());
        let mut subtree = Vec::with_capacity(objects.len());
        let mut kept_by = BTreeMap::new();
        for (index, object) in objects.iter().enumerate() {
            // The file lists parents before children (validated).
            let above = parent[index].map_or(DMat4::IDENTITY, |parent| world[parent]);
            let matrix = above
                * to_matrix(&TransformValue {
                    position: object.world_position(),
                    rotation: object.world_rotation(),
                    scale: object.world_scale(),
                });
            world.push(matrix);
            let records = component_records_of(&persisted, object);
            for record in &records {
                named.read(Some(index), &record.data);
            }
            for value in object.props.values() {
                named.read(Some(index), value);
            }
            let own = own(object, &records, reaches, |class, component| {
                if visible[index] {
                    let object = StandInObject {
                        number: index as u32,
                        id: &object.id,
                        transform: &matrix,
                    };
                    makers.add(class, object, component);
                }
            });
            if let Some(class) = own.kept_by {
                *kept_by.entry(class.to_owned()).or_insert(0) += 1;
            }
            subtree.push(own.at(&matrix));
        }
        for id in file.blueprint_bindings.keys() {
            if let Some(object) = by_id.get(id.as_str()) {
                subtree[*object].streams = false;
            }
        }
        for (object, own) in objects.iter().zip(&mut subtree) {
            own.streams &= !kept.contains(&object.id);
        }
        let has_components = subtree.iter().map(|own| own.has_components).collect();

        let walk = walk(&children, &roots);
        // An object named from outside a subtree keeps that subtree here.
        for (from, to) in named.found {
            let mut above = Some(to);
            while let Some(at) = above {
                if from.is_some_and(|from| walk[at].contains(&walk[from].start)) {
                    break;
                }
                subtree[at].streams = false;
                above = parent[at];
            }
        }
        for index in (0..objects.len()).rev() {
            if let Some(parent) = parent[index] {
                let below = subtree[index];
                let above = &mut subtree[parent];
                above.streams &= below.streams;
                above.has_components |= below.has_components;
                above.bounds = above.bounds.with(below.bounds);
            }
        }
        Self {
            children,
            roots,
            has_components,
            subtree,
            kept_by,
        }
    }

    /// The tops of the subtrees that stream.
    fn units(&self, settings: StreamingSettings) -> Vec<usize> {
        let mut units = Vec::new();
        let mut next = self.roots.clone();
        while let Some(object) = next.pop() {
            let Subtree {
                streams,
                has_components,
                bounds,
            } = self.subtree[object];
            // Nothing but empty objects: marks for scripts, and no cost.
            if !has_components {
                continue;
            }
            let groups = !self.has_components[object];
            let wide = bounds.diagonal() > settings.cell_size * 0.5;
            if streams && !(groups && wide) {
                units.push(object);
            } else if groups {
                next.extend(&self.children[object]);
            }
        }
        units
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
}

/// Each object's place in a depth first walk, and where its subtree ends.
fn walk(children: &[Vec<usize>], roots: &[usize]) -> Vec<Range<usize>> {
    let mut places = vec![0..0; children.len()];
    let mut at = 0;
    let mut next: Vec<(usize, bool)> = roots.iter().map(|root| (*root, false)).collect();
    while let Some((object, left)) = next.pop() {
        if left {
            places[object].end = at;
            continue;
        }
        places[object].start = at;
        at += 1;
        next.push((object, true));
        next.extend(children[object].iter().map(|child| (*child, false)));
    }
    places
}

/// Every place the level's data names one of its objects by id.
struct References<'a> {
    by_id: &'a HashMap<&'a str, usize>,
    /// `(from, to)`; from `None` is the level itself.
    found: HashSet<(Option<usize>, usize)>,
}

impl<'a> References<'a> {
    fn new(by_id: &'a HashMap<&'a str, usize>) -> Self {
        Self {
            by_id,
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
            Value::Object(fields) => fields.values().for_each(|field| self.read(from, field)),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// A cell's key: its grid level, then its place.
type Place = (i32, [i64; 3]);

fn take_units(
    file: &mut SceneFile,
    tree: &Tree,
    tops: Vec<usize>,
    settings: StreamingSettings,
    makers: Makers,
) -> StreamedCells {
    let mut by_place: BTreeMap<Place, Vec<usize>> = BTreeMap::new();
    for top in tops {
        let bounds = tree.subtree[top].bounds;
        let level = (bounds.diagonal() / settings.cell_size)
            .log2()
            .ceil()
            .max(0.0);
        let side = settings.cell_size * level.exp2();
        let place = bounds.centre().map(|c| (c / side).floor() as i64);
        by_place.entry((level as i32, place)).or_default().push(top);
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
    for ((level, _), mut tops) in by_place {
        tops.sort_unstable();
        let first = units.len();
        let mut bounds = Box3::EMPTY;
        let mut own_objects: Vec<SceneObject> = Vec::new();
        let mut numbers: Vec<u32> = Vec::new();
        for top in tops {
            bounds = bounds.with(tree.subtree[top].bounds);
            let start = own_objects.len();
            let members = tree.objects_of(top);
            numbers.extend(members.iter().map(|at| *at as u32));
            own_objects.extend(members.into_iter().filter_map(|at| objects[at].take()));
            units.push(Unit {
                objects: start..own_objects.len(),
            });
        }
        let own_components = own_objects
            .iter()
            .filter_map(|object| components.remove_entry(&object.id))
            .collect();
        cells.push(Cell {
            bounds,
            range: settings.load_range * f64::from(level).exp2(),
            file: Arc::new(part_of(file, own_objects, Value::Object(own_components))),
            numbers,
            units: first..units.len(),
        });
    }
    let stand_ins = makers.finish(&|number| objects[number as usize].is_none());
    file.objects = objects.into_iter().flatten().collect();
    file.components = Value::Object(components);
    StreamedCells {
        settings,
        cells,
        units,
        stand_ins,
    }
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
