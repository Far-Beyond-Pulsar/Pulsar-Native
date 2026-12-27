//! Splitting a prepared level into what stays and the cells that stream.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use glam::{DMat4, DVec3};
use pulsar_scene::format::{SceneFile, SceneObject};
use serde_json::Value;

use super::layers::LAYER_PROP;
use super::missed::{hash_of, Named};
use super::stand_ins::{Makers, OfClass, StandInObject};
use super::store::{CellStore, Extent};
use super::ALWAYS_LOADED_PROP;
use super::{
    Box3, Reach, SolidClassRegistration, StreamingClassRegistration, StreamingRole,
    StreamingRoleRegistration,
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

mod groups;
mod placeless;
mod report;

pub use placeless::placeless;
pub use report::{KeptGroup, KeptReason, StreamingReport};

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
    /// The level is split into regions, and one file per object (`level_files`).
    pub const SPLIT_KEY: &'static str = "split_into_regions";
    pub const CELL_SIZE_KEY: &'static str = "streaming_cell_size";
    pub const LOAD_RANGE_KEY: &'static str = "streaming_load_range";
    pub const DEFAULT: Self = Self {
        cell_size: 64.0,
        load_range: 256.0,
    };

    /// `None` for a level that does not stream.
    pub fn of(world_settings: &Value) -> Option<Self> {
        let is = |key: &str| world_settings.get(key).and_then(Value::as_bool);
        // A level that is split into regions always streams.
        let on = is(Self::ENABLED_KEY) == Some(true) || is(Self::SPLIT_KEY) == Some(true);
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
    /// The spaces of the level that move as a whole, parents first.
    pub(super) frames: Vec<Frame>,
    /// The names of the level's layers ([`super::layers`]), in order.
    pub(super) layers: Vec<String>,
    /// Objects a save speaks of whose layer may be off: they come in for the
    /// save to be put back ([`super::LevelStreaming::bring_what_is_kept`]).
    pub(super) kept: Vec<String>,
    pub(super) cells: Vec<Cell>,
    pub(super) units: Vec<Unit>,
    /// Each streaming object's unit.
    pub(super) unit_of: HashMap<String, usize>,
    /// Every streaming object by its name, sorted ([`super::missed`]).
    pub(super) names: Vec<Named>,
    /// Where the cells are that are not in memory
    /// ([`StreamedCells::keep_on_disk`]).
    pub(super) store: Option<CellStore>,
    /// What is drawn of the objects that are out. They call an object by its
    /// place among the objects of all cells, one cell after the other.
    pub(super) stand_ins: Vec<OfClass>,
    /// With stand-ins, each object that stays and has some that stream below it,
    /// and their units.
    pub(super) above: Vec<(String, Vec<usize>)>,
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

/// Objects that come and go together.
pub(super) struct Cell {
    /// The space it is in, and its boxes with it: see [`Frame::within`].
    pub(super) frame: usize,
    /// Its layer, counted from 1; 0 is the level itself.
    pub(super) layer: usize,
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
    /// How far what is shown goes, in metres, from each object that is solid as
    /// far as that ([`crate::scene::content::content_reach`]), by its id. The
    /// game would have to read the meshes' files for it.
    pub(super) reaches: Vec<(String, f64)>,
}

/// What a cell takes out or leaves as a whole: a subtree of the level, or
/// several whose objects name each other ([`groups`]).
pub(super) struct Unit {
    /// The objects of each subtree in the cell's file, parents before
    /// children: the first is the subtree's top. One after the other.
    pub(super) trees: Vec<Range<usize>>,
}

impl Unit {
    /// All its objects in its cell's file.
    pub(super) fn objects(&self) -> Range<usize> {
        let start = self.trees.first().map_or(0, |tree| tree.start);
        start..self.trees.last().map_or(start, |tree| tree.end)
    }
}

impl StreamedCells {
    /// How many cells there are.
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// The names of the level's layers, in order.
    pub fn layers(&self) -> &[String] {
        &self.layers
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// How many objects stream.
    pub fn objects(&self) -> usize {
        self.cells.iter().map(|cell| cell.objects).sum()
    }
}

impl PreparedLevelFile {
    /// Take what may stream out of this level and into cells, except the
    /// objects whose ids are in `kept`: they stay in the world. `None`, and the
    /// level unchanged, when it does not opt in or nothing in it streams. What
    /// is in a layer may leave in any level, and is in cells even when it is
    /// `kept`.
    /// Decodes every component: for the worker that prepared it.
    pub fn split_for_streaming(&mut self, kept: &HashSet<String>) -> Option<StreamedCells> {
        profiling::profile_scope!("level_streaming::split");
        let by_distance = StreamingSettings::of(&self.file.world_settings);
        let has_layers = || self.file.objects.iter().any(|it| layer_of(it).is_some());
        if by_distance.is_none() && !has_layers() {
            return None;
        }
        let settings = by_distance.unwrap_or(StreamingSettings::DEFAULT);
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
        // A layer is on or off for a reason: nothing stands in for it.
        let mut makers = by_distance.map(|_| Makers::registered());
        let mut tree = Tree::of(&self.file, &own_reaches(), kept, makers.as_mut());
        tree.by_distance = by_distance.is_some();
        let units = tree.group(&self.file, settings).units;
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
        let mut cells = take_units(file, tree, units, settings, makers);
        if !cells.layers.is_empty() {
            let kept = kept.iter().filter(|id| cells.unit_of.contains_key(*id));
            cells.kept = kept.cloned().collect();
            cells.kept.sort_unstable();
        }
        Some(cells)
    }
}

/// The layer `object` itself is put in.
fn layer_of(object: &SceneObject) -> Option<&str> {
    let layer = object.props.get(LAYER_PROP)?.as_str()?.trim();
    (!layer.is_empty()).then_some(layer)
}

/// What a class declared of how far it matters.
#[derive(Clone, Copy)]
pub(super) enum Declared {
    /// In its object's own units.
    Scaled(Reach),
    /// In metres.
    Metres(Reach),
    /// In metres, and solid to bodies.
    Solid(Reach),
    /// Not at all, but this.
    Role(StreamingRole),
}

pub(super) type Reaches<'a> = HashMap<&'a str, Declared>;

/// The reach of every class the enabled plugins declare.
pub(super) fn own_reaches() -> Reaches<'static> {
    let reach = pulsar_plugins::registered::<StreamingClassRegistration>().map(|class| {
        let declared = if class.in_metres {
            Declared::Metres
        } else {
            Declared::Scaled
        };
        (class.class_name, declared(class.reach))
    });
    let solid = pulsar_plugins::registered::<SolidClassRegistration>()
        .map(|class| (class.class_name, Declared::Solid(class.reach)));
    let roles = pulsar_plugins::registered::<StreamingRoleRegistration>()
        .map(|class| (class.class_name, Declared::Role(class.role)));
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
    /// See [`Cell::reaches`].
    shown_reach: HashMap<usize, f64>,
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
    /// Not all of it is in one layer.
    mixed: bool,
    /// In the space it is in; without meaning when part of it is in another,
    /// and then it does not stream.
    pub(super) bounds: Box3,
    /// Of it, around what is solid.
    solid: Box3,
    /// From how far something in it matters that is not seen, a sound, in
    /// metres.
    heard: f64,
}

/// What one object alone says.
struct Own {
    streams: bool,
    has_components: bool,
    has_extent: bool,
    reach: f32,
    /// How far it matters without being seen, in metres.
    metres: f32,
    /// How far what is solid of it goes, in metres.
    solid: Option<f32>,
    /// What it and all under it show is solid. Lights count too, so that may be
    /// much further than anything solid.
    solid_as_shown: bool,
    /// Why it does not stream.
    reason: Option<KeptReason>,
}

impl Own {
    /// Where the object is, and how far around that it is seen.
    fn seen(&self, world: &DMat4) -> (DVec3, f64) {
        let scale = [world.x_axis, world.y_axis, world.z_axis]
            .map(|axis| axis.truncate().length())
            .into_iter()
            .fold(0.0, f64::max);
        (world.w_axis.truncate(), f64::from(self.reach) * scale)
    }

    /// Around all of the object, and around what is solid of it.
    fn boxes(&self, world: &DMat4) -> (Box3, Box3) {
        let (at, reach) = self.seen(world);
        let at = at.to_array();
        let solid = self.solid.map_or(Box3::EMPTY, |reach| {
            Box3::sphere(at, f64::from(reach.max(0.0)))
        });
        let bounds = Box3::sphere(at, reach).with(solid);
        (bounds, solid)
    }
}

fn own(
    object: &SceneObject,
    records: &[ComponentRecord],
    reaches: &Reaches,
    mut stand_in: impl FnMut(&str, &dyn std::any::Any),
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
        reach: 0.0,
        metres: 0.0,
        solid: None,
        solid_as_shown: false,
        reason,
    };
    for record in records {
        if !own.streams {
            break;
        }
        let declared = reaches.get(record.class_name.as_str()).copied();
        if let Some(Declared::Role(role)) = declared {
            let class = record.class_name.clone();
            own.reason = match role {
                StreamingRole::Passive => continue,
                StreamingRole::Behaviour => Some(KeptReason::BehaviourClass(class)),
                StreamingRole::Resident => Some(KeptReason::ResidentClass(class)),
            };
            own.streams = false;
            break;
        }
        let reach = declared.and_then(|declared| {
            let (Declared::Scaled(reach) | Declared::Metres(reach) | Declared::Solid(reach)) =
                declared
            else {
                return None;
            };
            let record = pulsar_scene_model::ComponentInstance {
                class_name: record.class_name.clone(),
                enabled: record.enabled,
                data: record.data.clone(),
            };
            let value = pulsar_world_registry::instances::decode_record(&record).ok()??;
            let as_shown = matches!(declared, Declared::Solid(_));
            let reach = reach(value.as_ref())
                .filter(|reach| reach.is_finite() || as_shown && *reach == f32::INFINITY);
            if reach.is_some() && record.enabled {
                stand_in(&record.class_name, value.as_ref());
            }
            reach
        });
        match (reach, declared) {
            (Some(reach), Some(Declared::Scaled(_))) => {
                own.has_extent = true;
                own.reach = own.reach.max(reach);
            }
            (Some(reach), Some(Declared::Metres(_))) => {
                own.has_extent = true;
                own.metres = own.metres.max(reach);
            }
            // It says nothing of how far that is.
            (Some(f32::INFINITY), Some(Declared::Solid(_))) => own.solid_as_shown = true,
            (Some(reach), Some(Declared::Solid(_))) => {
                own.has_extent = true;
                own.solid = Some(own.solid.unwrap_or(0.0).max(reach));
            }
            _ => {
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

/// How far what the object `top` and all under it show goes from it. `seen`:
/// [`Own::seen`] of each object, in the world. `None` when they show nothing.
fn shown_reach(top: usize, children: &[Vec<usize>], seen: &[(DVec3, f64)]) -> Option<f64> {
    let mut furthest: Option<f64> = None;
    let mut next = vec![top];
    while let Some(object) = next.pop() {
        let (at, around) = seen[object];
        if around > 0.0 {
            let to = at.distance(seen[top].0) + around;
            furthest = Some(furthest.unwrap_or(0.0).max(to));
        }
        next.extend(&children[object]);
    }
    furthest
}

impl Tree {
    /// `makers`: shown what may have a stand-in.
    pub(super) fn of(
        file: &SceneFile,
        reaches: &Reaches,
        kept: &HashSet<String>,
        mut makers: Option<&mut Makers>,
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
        let mut children = vec![Vec::new(); objects.len()];
        let mut roots = Vec::new();
        for (index, parent) in parent.iter().enumerate() {
            match parent {
                Some(parent) => children[*parent].push(index),
                None => roots.push(index),
            }
        }

        let layers: std::collections::BTreeSet<&str> =
            objects.iter().filter_map(layer_of).collect();
        let layers: Vec<String> = layers.into_iter().map(str::to_owned).collect();
        let mut in_layer: Vec<usize> = Vec::with_capacity(objects.len());

        let persisted = persisted_components(&file.components);
        let mut named = References::new(&by_id);
        named.read(None, &file.world_settings);
        let mut world: Vec<DMat4> = Vec::with_capacity(objects.len());
        // The same in the space each object is in.
        let mut placed: Vec<DMat4> = Vec::with_capacity(objects.len());
        let mut frames: Vec<Frame> = Vec::new();
        let mut frame_of: Vec<usize> = Vec::with_capacity(objects.len());
        // The number of the space an object is.
        let mut frame_at: Vec<Option<usize>> = Vec::with_capacity(objects.len());
        let mut subtree = Vec::with_capacity(objects.len());
        let mut solid_as_shown = Vec::with_capacity(objects.len());
        let mut seen = Vec::with_capacity(objects.len());
        let mut kept_by = BTreeMap::new();
        let mut reasons = Vec::with_capacity(objects.len());
        let mut always: Vec<bool> = Vec::with_capacity(objects.len());
        // A hidden object hides what is under it.
        let mut visible: Vec<bool> = Vec::with_capacity(objects.len());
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
                    Some(frame) => {
                        let axes = [above.x_axis, above.y_axis, above.z_axis];
                        let scale = axes.map(|axis| axis.truncate().length());
                        (frame, DMat4::from_scale(DVec3::from_array(scale)))
                    }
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
            let is_visible = object.visible && parent[index].is_none_or(|parent| visible[parent]);
            visible.push(is_visible);
            let mut own = own(object, &records, reaches, |class, component| {
                if let (Some(makers), true, 0) = (makers.as_mut(), is_visible, frame) {
                    let object = StandInObject {
                        index,
                        id: &object.id,
                        transform: &in_world,
                    };
                    makers.add(class, object, component);
                }
            });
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
            let (bounds, solid) = own.boxes(&matrix);
            solid_as_shown.push(own.solid_as_shown);
            seen.push(own.seen(&in_world));
            reasons.push(own.reason);
            subtree.push(Subtree {
                streams: own.streams,
                has_components: own.has_components,
                has_extent: own.has_extent,
                mixed: false,
                bounds,
                solid,
                heard: f64::from(own.metres),
            });
        }
        for id in file.blueprint_bindings.keys() {
            if let Some(object) = by_id.get(id.as_str()) {
                subtree[*object].streams = false;
                reasons[*object].get_or_insert(KeptReason::BlueprintBinding);
            }
        }
        for (index, object) in objects.iter().enumerate() {
            if in_layer[index] == 0 && kept.contains(&object.id) {
                subtree[index].streams = false;
                reasons[index].get_or_insert(KeptReason::KeptBySave);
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
            if solid_as_shown[index] {
                subtree[index].solid = subtree[index].solid.with(subtree[index].bounds);
            }
            if let Some(parent) = parent[index] {
                let below = subtree[index];
                let other = in_layer[index] != in_layer[parent];
                let above = &mut subtree[parent];
                above.streams &= below.streams;
                above.has_components |= below.has_components;
                above.has_extent |= below.has_extent;
                above.mixed |= below.mixed || other;
                above.bounds = above.bounds.with(below.bounds);
                above.heard = above.heard.max(below.heard);
                above.solid = above.solid.with(below.solid);
            }
        }
        let as_shown = (0..objects.len()).filter(|index| solid_as_shown[*index]);
        let shown_reach = as_shown
            .filter_map(|index| Some((index, shown_reach(index, &children, &seen)?)))
            .collect();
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
            shown_reach,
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

/// The grid level of what reaches further than any world.
const LARGEST: f64 = 100.0;

/// How much further than it is heard a sound is brought in.
const HEARD_EARLY: f64 = 1.25;

/// A cell's key: its grid level, then its place.
pub(super) type Place = (i32, [i64; 3]);

fn take_units(
    file: &mut SceneFile,
    tree: Tree,
    groups: Vec<Vec<usize>>,
    settings: StreamingSettings,
    makers: Option<Makers>,
) -> StreamedCells {
    let mut by_place: BTreeMap<(usize, usize, Place), Vec<Vec<usize>>> = BTreeMap::new();
    for tops in groups {
        let (frame, layer) = (tree.frame_of[tops[0]], tree.layer_of[tops[0]]);
        if tops.iter().any(|top| tree.leaves_with_layer(*top)) {
            // Wanted wherever the viewer is.
            let place = (i32::from(ChunkId::FIXED), [0; 3]);
            by_place
                .entry((frame, layer, place))
                .or_default()
                .push(tops);
            continue;
        }
        let bounds = tree.bounds_of(&tops);
        // What is large is seen from afar, so a cell of a level is wanted from
        // twice as far as one of the level below. A sound is there a little
        // before it is heard.
        let heard = tops.iter().map(|top| tree.subtree[*top].heard);
        let heard = heard.fold(0.0, f64::max) * HEARD_EARLY;
        let level = (bounds.diagonal() / settings.cell_size)
            .max(heard / settings.load_range)
            .log2()
            .ceil()
            .clamp(0.0, LARGEST);
        let side = settings.cell_size * level.exp2();
        let place = bounds.centre().map(|c| (c / side).floor() as i64);
        let key = (frame, layer, (level as i32, place));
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
    // What stand-ins call each object.
    let mut numbers: Vec<Option<u32>> = vec![None; objects.len()];
    let mut next = 0;
    let mut cells = Vec::with_capacity(by_place.len());
    let mut units = Vec::new();
    let mut unit_of = HashMap::new();
    let mut names = Vec::new();
    for ((frame, layer, place), mut groups) in by_place {
        groups.sort_unstable();
        let first = units.len();
        let mut bounds = Box3::EMPTY;
        let mut solid = Box3::EMPTY;
        let mut own_objects: Vec<SceneObject> = Vec::new();
        let mut reaches = Vec::new();
        for tops in groups {
            let mut trees = Vec::with_capacity(tops.len());
            for top in tops {
                bounds = bounds.with(tree.subtree[top].bounds);
                solid = solid.with(tree.subtree[top].solid);
                let start = own_objects.len();
                let members = tree.objects_of(top);
                for at in &members {
                    numbers[*at] = Some(next);
                    next += 1;
                    if let (Some(reach), Some(object)) = (tree.shown_reach.get(at), &objects[*at]) {
                        reaches.push((object.id.clone(), *reach));
                    }
                }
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
            reaches,
        });
    }
    file.objects = objects.into_iter().flatten().collect();
    file.components = Value::Object(components);
    let stand_ins = makers.map(|makers| makers.finish(&|index| numbers[index]));
    let stand_ins = stand_ins.unwrap_or_default();
    let above = if stand_ins.is_empty() {
        Vec::new()
    } else {
        what_is_above(&cells, &units)
    };
    names.sort_unstable();
    StreamedCells {
        settings,
        frames: tree.frames,
        layers: tree.layers,
        kept: Vec::new(),
        cells,
        units,
        unit_of,
        names,
        store: None,
        stand_ins,
        above,
    }
}

/// [`StreamedCells::above`] of cells in memory.
fn what_is_above(cells: &[Cell], units: &[Unit]) -> Vec<(String, Vec<usize>)> {
    let mut above: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for cell in cells {
        let Some(file) = &cell.file else {
            continue;
        };
        for unit in cell.units.clone() {
            for tree in &units[unit].trees {
                if let Some(parent) = file.objects[tree.start].parent.as_deref() {
                    above.entry(parent).or_default().push(unit);
                }
            }
        }
    }
    let above = above.into_iter();
    above.map(|(id, units)| (id.to_owned(), units)).collect()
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
