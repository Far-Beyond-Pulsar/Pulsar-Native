//! The level's cells as chunks of SceneDB's streaming grid, which decides what comes and goes and in which order.

use std::collections::HashMap;
use std::time::Duration;

use glam::{DMat4, DVec3};
use pulsar_scenedb::stream::{
    self, Area, Body, Channel, ChannelConfig, Chunk, ChunkId, ChunkState, FrameKey, Keep, Pose,
    Source, SourceKey, StreamGrid, Tag,
};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Placement;

use super::layers::LayerState;
use super::plan::{rigid, Cell, StreamedCells, StreamingSettings};
use super::sources::{AreaState, SourceId, StreamingSource};
use super::squares::{Far, Viewer};
use super::{Box3, StreamingBody};
use crate::scene::frames::{frame_key, LEVEL_FRAME as LEVEL};
use crate::scene::hierarchy_transform::world_matrix_of;
use crate::scene::SceneWorldExt;

/// What the cells hold: ordinary objects.
const OBJECTS: Channel = Channel(0);
/// The cells of what is only there to be seen, which have a range of their own.
const SCENERY: Channel = Channel(1);
/// Of those, the ones that play changed: with the range of the level again.
const CHANGED_SCENERY: Channel = Channel(2);
/// A cell in the world leaves when every source is this many times its range away, so one at the edge does not come
/// and go. The value is a guess.
pub(super) const LEAVE_BEYOND: f64 = 1.15;

/// A body so near to something solid may touch it before the next step, metres, besides the way it goes: for what
/// pushes it all of a sudden. A guess.
const AT_GROUND: f64 = 4.0;
/// The steps a body goes on for before the next look at it. Physics runs beside the game, so where it is said to be is
/// one step old.
const STEPS_AHEAD: f64 = 2.0;

/// A space of the level that moves as a whole ([`super::plan::Frame`]).
struct Moving {
    id: String,
    /// While it is in the scene.
    object: Option<Entity>,
    key: FrameKey,
    /// As [`super::plan::Frame::within`].
    within: usize,
    /// From its axes to the world's, now and a step ago.
    at: DMat4,
    before: DMat4,
    /// Around all its cells, in its axes.
    content: Box3,
}

/// The grid of one level, and which chunk is which cell.
pub(super) struct LevelGrid {
    pub(super) grid: StreamGrid,
    /// Parents first.
    frames: Vec<Moving>,
    /// The seconds between [`Moving::before`] and [`Moving::at`].
    step: f64,
    /// How far around its content a space is where a body is.
    near: f64,
    cells: HashMap<ChunkId, usize>,
    /// The chunk that each cell is.
    chunks: Vec<ChunkId>,
    /// Whether something in it is solid.
    pub(super) has_ground: bool,
    /// The sources that were given last.
    sources: Vec<SourceKey>,
    /// Where they are in the world, and what they multiply every range by.
    seen_from: Vec<(DVec3, f64)>,
}

impl LevelGrid {
    /// With squares in `far`, a cell comes and goes with its square.
    pub(super) fn new(plan: &StreamedCells, far: Option<&Far>) -> Self {
        let mut grid = StreamGrid::new();
        let config = config_of(plan.settings, 1.0);
        grid.set_channel(OBJECTS, config);
        grid.set_channel(SCENERY, config);
        grid.set_channel(CHANGED_SCENERY, config);
        let mut frames: Vec<Moving> = Vec::with_capacity(plan.frames.len());
        for frame in &plan.frames {
            frames.push(Moving {
                id: frame.id.clone(),
                object: None,
                key: frame_key(&frame.id),
                within: frame.within,
                at: frame.at,
                before: frame.at,
                content: Box3::EMPTY,
            });
        }
        for cell in &plan.cells {
            if let Some(frame) = frame_in(&mut frames, cell.frame) {
                frame.content = frame.content.with(cell.bounds);
            }
        }
        // At rest, and there before what is in it.
        let _ = grid.set_frame(LEVEL, None, Pose::default());
        for number in 0..frames.len() {
            put_frame(&mut grid, &frames, number);
        }
        let key = |number: usize| number.checked_sub(1).map_or(LEVEL, |at| frames[at].key);
        let cells = plan.cells.iter();
        let chunks: Vec<Chunk> = cells
            .enumerate()
            .map(|(number, cell)| {
                let mut chunk = chunk_of(cell, key(cell.frame));
                if let Some(cube) = far.and_then(|far| far.cube_of(number)) {
                    chunk.bounds = in_grid(cell.bounds.with(cube));
                }
                chunk
            })
            .collect();
        grid.add_chunks(&chunks);
        Self {
            grid,
            frames,
            step: 0.0,
            near: plan.settings.load_range,
            has_ground: chunks.iter().any(|chunk| chunk.solid.is_some()),
            cells: chunks.iter().map(|chunk| chunk.id).zip(0..).collect(),
            chunks: chunks.iter().map(|chunk| chunk.id).collect(),
            sources: Vec::new(),
            seen_from: Vec::new(),
        }
    }

    /// Bring in scenery from `part` of the level's range, from the next step.
    pub(super) fn set_scenery_distance(&mut self, settings: StreamingSettings, part: f64) {
        let config = config_of(settings, part);
        self.grid.set_channel(SCENERY, config);
    }

    /// From now on `cell`, which is out, comes and goes as far as the rest of the
    /// level. It is another chunk then; events may still speak of the old one.
    pub(super) fn make_ordinary(&mut self, cell: usize) {
        let old = self.chunks[cell];
        let Some(mut chunk) = self.grid.chunk(old) else {
            return;
        };
        chunk.id.channel = CHANGED_SCENERY;
        self.grid.remove_chunks(&[old]);
        self.grid.add_chunks(&[chunk]);
        self.cells.insert(chunk.id, cell);
        self.chunks[cell] = chunk.id;
    }

    /// The cell that is `chunk`.
    pub(super) fn cell(&self, chunk: ChunkId) -> usize {
        self.cells[&chunk]
    }

    /// How far in `cell` is. One that leaves is not active any more once its
    /// objects begin to go.
    pub(super) fn state(&self, cell: usize) -> ChunkState {
        let state = self.grid.state(self.chunks[cell]);
        state.unwrap_or(ChunkState::Out)
    }

    /// Where the spaces of the level are now, `step` after the last time.
    pub(super) fn follow_frames(&mut self, world: &World, step: Duration) {
        self.step = step.as_secs_f64();
        for number in 0..self.frames.len() {
            let entity = world.entity_for(&self.frames[number].id);
            // One that is gone stays where it was last.
            let now = entity.and_then(|entity| world_matrix_of(world, entity));
            let frame = &mut self.frames[number];
            frame.object = entity;
            frame.before = frame.at;
            if let Some(now) = now {
                frame.at = rigid(now);
            }
        }
        for number in 0..self.frames.len() {
            let frame = &self.frames[number];
            let parent = frame.within.checked_sub(1).map(|at| &self.frames[at]);
            if frame.at != frame.before || parent.is_some_and(|it| it.at != it.before) {
                put_frame(&mut self.grid, &self.frames, number);
            }
        }
    }

    /// `body` in the innermost space it is in or next to.
    pub(super) fn place(&self, body: StreamingBody) -> Body {
        self.place_in(body, 0.0)
    }

    /// As [`Self::place`], only in a space whose content is `across` metres or
    /// more from corner to corner.
    fn place_in(&self, body: StreamingBody, across: f64) -> Body {
        let position = DVec3::from_array(body.position);
        let velocity = DVec3::from_array(body.velocity);
        for frame in self.frames.iter().rev() {
            let into = frame.at.inverse();
            let here = into.transform_point3(position);
            let is_near = frame.content.distance_to(here.to_array()) <= self.near;
            if !is_near || frame.content.diagonal() < across {
                continue;
            }
            let over = self.over_ground(frame, position, here, velocity);
            return Body {
                frame: frame.key,
                position: here.to_array(),
                velocity: into.transform_vector3(over).to_array(),
                radius: body.radius,
            };
        }
        Body {
            frame: LEVEL,
            position: body.position,
            velocity: body.velocity,
            radius: body.radius,
        }
    }

    /// The object of the space with this number ([`Cell::frame`]), while it is there.
    pub(super) fn space(&self, number: usize) -> Option<Entity> {
        self.frames[number.checked_sub(1)?].object
    }

    /// The objects that have a space of their own with ground in it, and where
    /// that is.
    pub(super) fn spaces(&self) -> Vec<(Entity, Placement)> {
        if !self.has_ground {
            return Vec::new();
        }
        let placed = |frame: &Moving| {
            let (_, rotation, position) = frame.at.to_scale_rotation_translation();
            let at = Placement { position, rotation };
            frame.object.map(|object| (object, at))
        };
        self.frames.iter().filter_map(placed).collect()
    }

    /// Around where `solid` of a cell in the space with this number
    /// ([`Cell::frame`]) is in the world until the next step.
    pub(super) fn in_world(&self, number: usize, solid: Box3) -> Box3 {
        let Some(frame) = number.checked_sub(1).map(|at| &self.frames[at]) else {
            return solid;
        };
        // It goes on as it did in the last step.
        let next = frame.at * frame.before.inverse() * frame.at;
        let mut around = Box3::EMPTY;
        for corner in 0..8 {
            let side = |axis: usize| [solid.min[axis], solid.max[axis]][corner >> axis & 1];
            let corner = DVec3::new(side(0), side(1), side(2));
            for at in [frame.at, next] {
                let place = at.transform_point3(corner).to_array();
                around = around.with(Box3::sphere(place, 0.0));
            }
        }
        around
    }

    /// How fast something goes over the ground of `frame`, in the world's axes. It
    /// is at `position`, which is `here` in the axes of `frame`, and says that its
    /// speed is `velocity`.
    fn over_ground(&self, frame: &Moving, position: DVec3, here: DVec3, velocity: DVec3) -> DVec3 {
        // Some bodies say how fast they go in the world, and some how fast over
        // the ground they stand on, whatever that does. Nothing goes over ground
        // at the speed of a planet: it is the smaller one. A source that says
        // nothing of its speed has 0, which is right too. It is wrong only for
        // who goes against a moving ground about as fast as it moves: then too
        // little is looked ahead for.
        let ground = if self.step > 0.0 {
            (position - frame.before.transform_point3(here)) / self.step
        } else {
            DVec3::ZERO
        };
        let over = velocity - ground;
        if over.length_squared() < velocity.length_squared() {
            over
        } else {
            velocity
        }
    }

    /// Of each space of the level, by [`Cell::frame`]: where each of `bodies` is in
    /// its axes, and how near something solid is that it may touch before the next
    /// step.
    pub(super) fn reaches(&self, bodies: &[StreamingBody]) -> Vec<Vec<([f64; 3], f64)>> {
        let in_space = |frame: Option<&Moving>| {
            let into = frame.map(|frame| (frame, frame.at.inverse()));
            let reach = |body: &StreamingBody| {
                let position = DVec3::from_array(body.position);
                let velocity = DVec3::from_array(body.velocity);
                let (here, over) = match into {
                    Some((frame, into)) => {
                        let here = into.transform_point3(position);
                        (here, self.over_ground(frame, position, here, velocity))
                    }
                    None => (position, velocity),
                };
                let way = over.length() * self.step * STEPS_AHEAD;
                let way = if way.is_finite() { way } else { 0.0 };
                let reach = body.radius.max(0.0) + AT_GROUND + way;
                here.is_finite().then_some((here.to_array(), reach))
            };
            bodies.iter().filter_map(reach).collect()
        };
        let spaces = std::iter::once(None).chain(self.frames.iter().map(Some));
        spaces.map(in_space).collect()
    }

    /// A layer that is not on is out of the world, wherever its cells are. `keep`
    /// says what becomes of the grid's own records of it.
    pub(super) fn set_layer(&mut self, layer: usize, to: LayerState, keep: Keep) {
        let limit = match to {
            LayerState::Off => ChunkState::Out,
            LayerState::Ready => ChunkState::Ready,
            LayerState::On => ChunkState::Active,
        };
        self.grid.set_tag(tag_of(layer), limit, keep);
    }

    /// Where the level is seen from. None at all changes nothing.
    pub(super) fn set_sources(&mut self, sources: &[impl Copy + Into<StreamingSource>]) {
        if sources.is_empty() {
            return;
        }
        let mut keys = Vec::with_capacity(sources.len());
        self.seen_from.clear();
        for (number, source) in sources.iter().enumerate() {
            let source: StreamingSource = (*source).into();
            let key = source.id.map_or(SourceKey(number as u64), added);
            keys.push(key);
            // What lies ahead is on the ground it goes over, not on the way of
            // the planet under it. A space smaller than the range, such as a
            // train, is no ground: all of it is near, and what comes towards it
            // is outside. The gap: from a moving space larger than the range,
            // such as a carrier, what the level has ahead comes in at the range
            // and not before.
            let viewer = StreamingBody {
                position: source.position,
                velocity: source.velocity,
                radius: 0.0,
            };
            let at = self.place_in(viewer, self.near);
            let source = Source {
                frame: at.frame,
                position: at.position,
                velocity: at.velocity,
                range_scale: source.range_scale.clamp(0.1, 4.0),
                priority: source.priority,
                channels: 1 << OBJECTS.0 | 1 << SCENERY.0 | 1 << CHANGED_SCENERY.0,
            };
            let reach = f64::from(source.range_scale);
            self.seen_from.push((viewer.position.into(), reach));
            self.grid.set_source(key, Some(source));
        }
        for gone in std::mem::replace(&mut self.sources, keys) {
            if !self.sources.contains(&gone) {
                self.grid.set_source(gone, None);
            }
        }
    }

    /// The sources in the axes of the level and of each of its spaces.
    pub(super) fn viewers(&self) -> Vec<Viewer> {
        let spaces = self.frames.iter().map(|it| (it.key, it.at.inverse()));
        let spaces = std::iter::once((LEVEL, DMat4::IDENTITY)).chain(spaces);
        let in_space = |(frame, into): (FrameKey, DMat4)| {
            self.seen_from.iter().map(move |(at, reach)| Viewer {
                frame,
                at: into.transform_point3(*at).to_array(),
                reach: *reach,
            })
        };
        spaces.flat_map(in_space).collect()
    }

    /// Where the space `key` is in the world; `None` for one whose object is gone.
    pub(super) fn pose_of(&self, key: FrameKey) -> Option<DMat4> {
        if key == LEVEL {
            return Some(DMat4::IDENTITY);
        }
        let frame = self.frames.iter().find(|frame| frame.key == key)?;
        frame.object.map(|_| frame.at)
    }

    /// Which of the sources given last has `key`; `None` for one that has an id of
    /// its own.
    pub(super) fn number_of(&self, key: SourceKey) -> Option<usize> {
        (key.0 & ADDED == 0).then_some(key.0 as usize)
    }

    pub(super) fn area(&self, id: SourceId) -> AreaState {
        match self.grid.area(added(id)) {
            Area::Unknown => AreaState::Loading { left: 0 },
            Area::Loading { left } => AreaState::Loading { left },
            Area::Ready => AreaState::Ready,
            Area::Failed { chunks } => AreaState::Failed { cells: chunks },
        }
    }
}

/// The bit of a key that says it is made of an id.
const ADDED: u64 = 1 << 63;

/// Its key: apart from those that are only numbered.
fn added(id: SourceId) -> SourceKey {
    SourceKey(id.0 | ADDED)
}

fn frame_in(frames: &mut [Moving], number: usize) -> Option<&mut Moving> {
    frames.get_mut(number.checked_sub(1)?)
}

/// Tell the grid where a frame is in its parent. It is not told how fast it
/// goes: [`LevelGrid::place`] gives sources and bodies their speed over the
/// ground of the space they are in.
fn put_frame(grid: &mut StreamGrid, frames: &[Moving], number: usize) {
    let frame = &frames[number];
    let (parent, at) = match frame.within.checked_sub(1) {
        Some(parent) => {
            let parent = &frames[parent];
            (parent.key, parent.at.inverse() * frame.at)
        }
        None => (LEVEL, frame.at),
    };
    let (_, rotation, position) = at.to_scale_rotation_translation();
    let pose = Pose {
        position: position.to_array(),
        rotation: rotation.to_array(),
        ..Pose::default()
    };
    if let Err(error) = grid.set_frame(frame.key, Some(parent), pose) {
        tracing::warn!(
            object = frame.id,
            "What streams there stays where it was: {error}"
        );
    }
}

/// The cells of a level with these `settings` that come in from `part` of its
/// range.
fn config_of(settings: StreamingSettings, part: f64) -> ChannelConfig {
    ChannelConfig {
        cell_size: settings.cell_size,
        range: settings.load_range * part,
        leave_at: LEAVE_BEYOND,
        min_stay: Duration::ZERO,
        memory: u64::MAX,
    }
}

pub(super) fn tag_of(layer: usize) -> Tag {
    Tag(layer as u32)
}

fn in_grid(of: Box3) -> stream::Box3 {
    stream::Box3 {
        min: of.min,
        max: of.max,
    }
}

pub(super) fn chunk_of(cell: &Cell, frame: FrameKey) -> Chunk {
    let (level, place) = cell.place;
    Chunk {
        id: ChunkId {
            frame,
            channel: if cell.scenery { SCENERY } else { OBJECTS },
            tag: tag_of(cell.layer),
            size: level as i8,
            place,
        },
        bounds: in_grid(cell.bounds),
        solid: (cell.solid != Box3::EMPTY).then(|| in_grid(cell.solid)),
        baseline: 0,
    }
}
