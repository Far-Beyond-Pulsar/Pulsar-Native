//! The squares of a level that plays, in the world.
//!
//! A stand-in is an object that is not the level's: without an id, so no save,
//! no other machine and no tool knows it, and nothing runs into it. It comes in
//! a little before it may be seen and is [veiled](shown::veil) until
//! [`Cut`] shows it.
//!
//! The objects of a cell come in one by one. While a square stands for them
//! they are veiled, until all that takes its place is there. The other way round
//! the cells that the grid takes out are held in the world for as long as they
//! are shown.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use glam::DMat4;
use helio_component::asset_component::{component_for_asset, AssetKind};
use pulsar_scene_model::attachments::NewInstance;
use pulsar_scenedb::stream::{ChunkId, FrameKey, Tag};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::{attach_component, ComponentPayload};

use super::super::grid::{chunk_of, tag_of};
use super::super::layers::LayerState;
use super::super::plan::StreamedCells;
use super::super::run::Work;
use super::super::{Box3, LevelStreaming};
use super::cut::{nearness, Ready, Viewer};
use super::objects::frames_of;
use super::{parent_of, Cut, Piece, SquareSettings, Squares};
use crate::clock::Instant;
use crate::scene::content::{is_arriving, shows_something};
use crate::scene::frames::LEVEL_FRAME;
use crate::scene::hierarchy_transform::from_matrix;
use crate::scene::{shown, SceneWorldExt, Transform, TransformValue, Transient, Visibility};

/// A square comes in this many times further away than it is needed at, and
/// goes this many times nearer. More than what a split square needs to be shown
/// as a whole again. A guess.
const AHEAD: f64 = 1.3;
/// How many stand-ins a step puts into the world.
const AT_ONCE: usize = 8;

/// The stand-in of a square in the world.
struct Drawn {
    entity: Entity,
    at: TransformValue,
    is_ready: bool,
}

/// A cell that is in the world, or on its way in, and is not shown.
#[derive(Default)]
struct Unseen {
    veiled: HashSet<Entity>,
    /// Whether that is all of it.
    is_veiled: bool,
    /// Those that do not show yet what they are to show; `None` while some are
    /// not even in the world.
    waiting: Option<Vec<Entity>>,
}

/// What is shown of the far places of one level.
pub(in super::super) struct Far {
    squares: Squares,
    /// Those that were made and can be loaded, with the asset of each. One without
    /// has nothing in it that is still to be seen.
    made: HashMap<ChunkId, Option<String>>,
    /// The cells whose objects each of them has.
    cells: HashMap<ChunkId, Vec<usize>>,
    /// The square of each of those cells.
    square_of: HashMap<usize, ChunkId>,
    cut: Cut,
    shown: HashSet<Piece>,
    drawn: HashMap<ChunkId, Drawn>,
    unseen: BTreeMap<usize, Unseen>,
    /// Cells that are out for the grid, and in the world while they are shown.
    held: BTreeSet<usize>,
    /// Cells that could not be brought in: nothing waits for them.
    failed: HashSet<usize>,
    /// As [`LevelStreaming::set_scenery_distance`].
    pub(in super::super) scenery: f64,
    /// Those that are to come into the world and to leave it.
    comes: Vec<ChunkId>,
    goes: Vec<ChunkId>,
}

impl Far {
    /// `None` for a level without squares, or with those of another one.
    pub(in super::super) fn of(plan: &StreamedCells) -> Option<Self> {
        let all = plan.far.as_ref()?;
        let settings = SquareSettings::of(plan.settings);
        if (all.side, all.from) != (settings.side, settings.from) {
            tracing::warn!("The far squares of the level were made for other distances");
            return None;
        }
        let frames = frames_of(plan);
        let names = plan.frames.iter().map(|frame| Some(frame.id.as_str()));
        let by_name: HashMap<Option<&str>, FrameKey> = std::iter::once(None)
            .chain(names)
            .zip(frames.iter().copied())
            .collect();
        let tag = |layer: &Option<String>| -> Option<Tag> {
            let Some(layer) = layer else {
                return Some(tag_of(0));
            };
            let at = plan.layers.iter().position(|it| it == layer)?;
            Some(tag_of(at + 1))
        };
        let made = all.squares.iter().filter_map(|square| {
            let id = ChunkId {
                frame: *by_name.get(&square.frame.as_deref())?,
                channel: super::SQUARES,
                tag: tag(&square.layer)?,
                size: square.size,
                place: square.place,
            };
            Some((id, square.asset.clone()))
        });
        let made: HashMap<_, _> = made.collect();
        let mut cells: HashMap<ChunkId, Vec<usize>> = HashMap::new();
        let mut square_of = HashMap::new();
        for (number, cell) in plan.cells.iter().enumerate() {
            let chunk = chunk_of(cell, frames[cell.frame]).id;
            let square = settings.square_of(plan.settings.cell_size, chunk);
            if let Some(square) = square.filter(|it| made.contains_key(it)) {
                cells.entry(square).or_default().push(number);
                square_of.insert(number, square);
            }
        }
        Some(Self {
            squares: Squares::new(settings, cells.keys().copied()),
            made,
            cells,
            square_of,
            cut: Cut::default(),
            shown: HashSet::new(),
            drawn: HashMap::new(),
            unseen: BTreeMap::new(),
            held: BTreeSet::new(),
            failed: HashSet::new(),
            scenery: 1.0,
            comes: Vec::new(),
            goes: Vec::new(),
        })
    }

    /// The cube that `cell` comes in and goes with, in the axes of its frame:
    /// that of its square, so all that takes the place of one square is wanted
    /// at once, and just when it is split.
    pub(in super::super) fn cube_of(&self, cell: usize) -> Option<Box3> {
        let cube = self.squares.settings().cube(*self.square_of.get(&cell)?);
        Some(Box3 {
            min: cube.min,
            max: cube.max,
        })
    }

    /// Whether the objects of `cell` are what is to be seen there now.
    fn shows(&self, cell: usize) -> bool {
        let square = self.square_of.get(&cell);
        square.is_some_and(|square| self.shown.contains(&Piece::Objects(*square)))
    }

    /// Whether the stand-in of `square`, or of one it is in, is shown.
    fn is_covered(&self, mut square: ChunkId) -> bool {
        while self.squares.contains(square) {
            if self.shown.contains(&Piece::Square(square)) {
                return true;
            }
            square = parent_of(square);
        }
        false
    }

    /// Add those below and including `square` that may be shown soon.
    fn add_wanted(&self, square: ChunkId, viewers: &[Viewer], out: &mut Vec<ChunkId>) {
        let is_there = self.made.contains_key(&square);
        let nearness = nearness(&self.squares, square, viewers);
        if is_there && nearness >= 1.0 / AHEAD {
            out.push(square);
        }
        if !is_there || nearness < AHEAD {
            for child in self.squares.children(square) {
                self.add_wanted(*child, viewers, out);
            }
        }
    }
}

impl LevelStreaming {
    /// Decide what stands for the far places of the level, after
    /// [`Self::is_settled`] was told who sees it. `false` when the world has to
    /// change for it: [`Self::step`] does that.
    pub fn follow_far(&mut self, world: &World) -> bool {
        let Some(mut far) = self.far.take() else {
            return true;
        };
        let is_settled = self.look_far(world, &mut far);
        self.far = Some(far);
        is_settled
    }

    fn look_far(&self, world: &World, far: &mut Far) -> bool {
        profiling::profile_scope!("level_streaming::look_far");
        let viewers = self.grid.viewers();
        if viewers.is_empty() {
            return true;
        }
        for (square, drawn) in &mut far.drawn {
            if drawn.is_ready || is_arriving(world, drawn.entity) {
                continue;
            }
            drawn.is_ready = shows_something(world, drawn.entity);
            if !drawn.is_ready {
                tracing::warn!(?square, "The stand-in of a far place could not be loaded");
                far.made.remove(square);
            }
        }
        let mut unveiled = self.look_at_unseen(world, far);
        let mut cut = std::mem::take(&mut far.cut);
        let pieces = cut.update(&far.squares, &viewers, &|piece| self.is_ready(far, piece));
        let before = std::mem::replace(&mut far.shown, pieces.iter().copied().collect());
        far.cut = cut;

        let mut veiled = Vec::new();
        for piece in before.symmetric_difference(&far.shown) {
            let is_shown = far.shown.contains(piece);
            match piece {
                Piece::Square(square) => {
                    let entity = far.drawn.get(square).map(|it| it.entity);
                    if is_shown { &mut unveiled } else { &mut veiled }.extend(entity);
                }
                Piece::Objects(_) if is_shown => {}
                Piece::Objects(square) => {
                    let cells = far.cells.get(square).into_iter().flatten();
                    let there = cells.filter(|cell| self.is_in(**cell) || far.held.contains(cell));
                    let all_came = || Unseen {
                        waiting: Some(Vec::new()),
                        ..Unseen::default()
                    };
                    far.unseen.extend(there.map(|cell| (*cell, all_came())));
                }
            }
        }
        let mut unseen = std::mem::take(&mut far.unseen);
        unseen.retain(|cell, of| {
            let is_shown = far.shows(*cell);
            if is_shown || !far.is_covered(far.square_of[cell]) {
                unveiled.extend(of.veiled.drain());
                of.is_veiled = false;
            } else if !of.is_veiled {
                let objects = self.objects_in_world(world, *cell).into_iter();
                veiled.extend(objects.filter(|object| of.veiled.insert(*object)));
                of.is_veiled = of.waiting.is_some();
            }
            !is_shown
        });
        far.unseen = unseen;
        shown::veil(world, &veiled, &unveiled);

        let mut wanted = Vec::new();
        let config = far.squares.settings().channel_config(u64::MAX);
        let seen_from = config.range / far.squares.settings().from;
        for top in far.squares.tops() {
            let is_on = self.is_ready(far, Piece::Square(*top)) != Ready::Off;
            if is_on && nearness(&far.squares, *top, &viewers) < seen_from {
                far.add_wanted(*top, &viewers, &mut wanted);
            }
        }
        let is_new = |square: &ChunkId| {
            far.made.get(square).is_some_and(Option::is_some) && !far.drawn.contains_key(square)
        };
        far.comes = wanted.iter().copied().filter(is_new).collect();
        let wanted: HashSet<ChunkId> = wanted.into_iter().collect();
        let is_gone = |square: &ChunkId| {
            !wanted.contains(square) && !far.shown.contains(&Piece::Square(*square))
        };
        far.goes = far.drawn.keys().copied().filter(is_gone).collect();
        let is_moved = |(square, drawn): (&ChunkId, &Drawn)| {
            square.frame != LEVEL_FRAME && drawn.at != self.place_of(far, *square)
        };
        far.comes.is_empty()
            && far.goes.is_empty()
            && far.held.iter().all(|cell| far.shows(*cell))
            && !far.drawn.iter().any(is_moved)
    }

    /// Whether `piece` can be drawn in this step.
    fn is_ready(&self, far: &Far, piece: Piece) -> Ready {
        let square = piece.square();
        let layer = (square.tag.0 as usize).checked_sub(1);
        let is_on = layer.is_none_or(|layer| self.layers[layer] == LayerState::On);
        if !is_on || self.grid.pose_of(square.frame).is_none() {
            return Ready::Off;
        }
        match piece {
            Piece::Square(square) => match (far.made.get(&square), far.drawn.get(&square)) {
                (None, _) => Ready::Never,
                (Some(None), _) => Ready::Now,
                (Some(Some(_)), None) => Ready::Later,
                (Some(Some(_)), Some(drawn)) => drawn.is_ready.into(),
            },
            // It is held in the world.
            Piece::Objects(_) if far.shown.contains(&piece) => Ready::Now,
            Piece::Objects(square) => {
                let cells = far.cells.get(&square).into_iter().flatten();
                cells.copied().all(|cell| self.is_there(far, cell)).into()
            }
        }
    }

    /// Whether nothing of `cell` that is to come is missing.
    fn is_there(&self, far: &Far, cell: usize) -> bool {
        if self.is_in(cell) || far.held.contains(&cell) {
            let unseen = far.unseen.get(&cell);
            return unseen.is_none_or(|it| it.waiting.as_ref().is_some_and(Vec::is_empty));
        }
        // Scenery may be asked for only from nearer by.
        far.failed.contains(&cell) || self.plan.cells[cell].scenery && far.scenery < 1.0
    }

    /// See what became of the cells that are not shown. Gives what was veiled of
    /// those that are out of the world: what stays without its cell is seen.
    fn look_at_unseen(&self, world: &World, far: &mut Far) -> Vec<Entity> {
        let mut gone = Vec::new();
        far.unseen.retain(|cell, of| {
            let is_in =
                self.is_in(*cell) || self.work.contains_key(cell) || far.held.contains(cell);
            if !is_in {
                gone.extend(of.veiled.drain());
            } else if !matches!(self.work.get(cell), Some(Work::Load(_))) {
                let objects = || self.objects_in_world(world, *cell);
                let waiting = of.waiting.get_or_insert_with(objects);
                waiting.retain(|object| is_arriving(world, *object));
            }
            is_in
        });
        gone
    }

    /// The objects that came in with `cell`, or came so far.
    fn objects_in_world(&self, world: &World, cell: usize) -> Vec<Entity> {
        if let Some(Work::Load(loading)) = self.work.get(&cell) {
            return loading.spawned().map(|(_, entity)| entity).collect();
        }
        let Some(file) = &self.plan.cells[cell].file else {
            return Vec::new();
        };
        let units = self.plan.cells[cell].units.clone();
        let units = units.filter(|unit| !self.units[*unit].outlasts_its_cell());
        let objects = units.flat_map(|unit| self.members(unit, file));
        objects
            .filter_map(|object| world.entity_for(&object.id))
            .collect()
    }

    /// Where the stand-in of `square` is in the world.
    fn place_of(&self, far: &Far, square: ChunkId) -> TransformValue {
        let corner = far.squares.settings().cube(square).min;
        if square.frame == LEVEL_FRAME {
            return TransformValue {
                position: corner,
                rotation: [0.0; 3],
                scale: [1.0; 3],
            };
        }
        let frame = self.grid.pose_of(square.frame).unwrap_or(DMat4::IDENTITY);
        from_matrix(frame * DMat4::from_translation(corner.into()))
    }

    /// Do in the world what [`Self::follow_far`] decided.
    pub(in super::super) fn carry_out_far(
        &mut self,
        world: &mut World,
        started: Instant,
        budget: Duration,
    ) {
        let Some(mut far) = self.far.take() else {
            return;
        };
        for square in std::mem::take(&mut far.goes) {
            if let Some(drawn) = far.drawn.remove(&square) {
                take_out(world, drawn);
            }
        }
        far.comes.truncate(AT_ONCE);
        for square in std::mem::take(&mut far.comes) {
            let at = self.place_of(&far, square);
            let Some(Some(asset)) = far.made.get(&square) else {
                continue;
            };
            match put_in(world, asset, at) {
                Ok(drawn) => {
                    far.drawn.insert(square, drawn);
                }
                Err(error) => {
                    tracing::warn!("The stand-in `{asset}` of a far place is not shown: {error}");
                    far.made.remove(&square);
                }
            }
        }
        let moving = far.drawn.keys().filter(|it| it.frame != LEVEL_FRAME);
        let places: Vec<_> = moving.map(|it| (*it, self.place_of(&far, *it))).collect();
        for (square, at) in places {
            let Some(drawn) = far.drawn.get_mut(&square).filter(|it| it.at != at) else {
                continue;
            };
            drawn.at = at;
            world.insert(drawn.entity, Transform::new(at));
        }
        let left = far.held.iter().filter(|cell| !far.shows(**cell));
        let left: Vec<usize> = left.copied().collect();
        self.far = Some(far);
        for cell in left {
            self.let_leave(world, cell);
            if started.elapsed() >= budget {
                return;
            }
        }
    }

    /// `cell` is to come into the world. `true`: it never left.
    pub(in super::super) fn came_again(&mut self, cell: usize) -> bool {
        let Some(far) = &mut self.far else {
            return false;
        };
        far.failed.remove(&cell);
        let was_held = far.held.remove(&cell);
        if !was_held && far.square_of.contains_key(&cell) {
            let unseen = far.unseen.entry(cell).or_default();
            (unseen.is_veiled, unseen.waiting) = (false, None);
        }
        was_held
    }

    pub(in super::super) fn did_not_come(&mut self, cell: usize) {
        if let Some(far) = &mut self.far {
            far.failed.insert(cell);
        }
    }

    /// `cell` is to leave the world. `true`: it stays until its square is there.
    pub(in super::super) fn hold(&mut self, cell: usize) -> bool {
        let is_on = self.is_on(cell);
        let shown = self.far.as_mut().filter(|far| is_on && far.shows(cell));
        shown.is_some_and(|far| far.held.insert(cell))
    }

    pub(in super::super) fn is_held(&self, cell: usize) -> bool {
        self.far
            .as_ref()
            .is_some_and(|far| far.held.contains(&cell))
    }

    /// What is held of layers that are not on goes at once.
    pub(in super::super) fn let_layers_leave(&mut self, world: &mut World) {
        let held = self.far.iter().flat_map(|far| &far.held);
        let off: Vec<usize> = held.copied().filter(|cell| !self.is_on(*cell)).collect();
        for cell in off {
            self.let_leave(world, cell);
        }
    }

    fn let_leave(&mut self, world: &mut World, cell: usize) {
        if let Some(far) = &mut self.far {
            far.held.remove(&cell);
        }
        self.unload_all(world, cell);
    }

    /// Take what stands for the far places out of the world: the level ends.
    pub fn end_far(&mut self, world: &mut World) {
        for (_, drawn) in self.far.iter_mut().flat_map(|far| far.drawn.drain()) {
            take_out(world, drawn);
        }
        self.far = None;
    }

    /// `(stand-ins that are shown, those in the world)`.
    pub fn far_squares(&self) -> (usize, usize) {
        self.far.as_ref().map_or((0, 0), |far| {
            let shown = far.shown.iter();
            let shown = shown.filter(|it| matches!(it, Piece::Square(_)));
            (shown.count(), far.drawn.len())
        })
    }
}

/// Put the stand-in that is `asset` into the world, veiled.
fn put_in(world: &mut World, asset: &str, at: TransformValue) -> Result<Drawn, String> {
    let extension = Path::new(asset).extension().unwrap_or_default();
    let kind = AssetKind::from_extension(&extension.to_string_lossy());
    let shows = component_for_asset(&kind).ok_or("no enabled plugin shows it")?;
    let entity = world.spawn();
    world.insert(entity, Transform::new(at));
    let visibility = Visibility {
        visible: true,
        locked: true,
    };
    world.insert(entity, visibility);
    world.insert(entity, Transient);
    let value = ComponentPayload::Value((shows.value_for)(asset));
    let shown = attach_component(world, entity, NewInstance::new(shows.class_name), value);
    if let Err(error) = shown {
        world.despawn_tree(entity);
        return Err(error.to_string());
    }
    shown::veil(world, &[entity], &[]);
    Ok(Drawn {
        entity,
        at,
        is_ready: false,
    })
}

fn take_out(world: &mut World, drawn: Drawn) {
    world.despawn_tree(drawn.entity);
    shown::veil(world, &[], &[drawn.entity]);
}
