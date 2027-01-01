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
//!
//! What play destroyed or changed is [taken out](super::gone) of a stand-in on a
//! worker. The one that shows it stays until the other is loaded; one that is not
//! shown yet waits for it.
//!
//! In the project, stand-ins that are missing are made while the level plays, and
//! shown once all of them are done.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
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
use super::bake::{BakeReport, MissingSquares, ShownValue, SquareCutterRegistration};
use super::cut::{nearness, Ready, Viewer};
use super::gone::{Gone, Numbers};
use super::objects::frames_of;
use super::{parent_of, Cut, FarSquares, Piece, SquareSettings, Squares};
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
/// How many are made without what is gone at once.
const CUT_AT_ONCE: usize = 4;

/// The stand-in of a square in the world.
struct Drawn {
    entity: Entity,
    at: TransformValue,
    is_ready: bool,
    /// The objects that it does not show.
    without: Numbers,
}

/// A stand-in that is made without what is gone.
struct Cutting {
    without: Numbers,
    made: Receiver<Result<Option<ShownValue>, String>>,
}

/// The stand-ins that a worker makes; dropped, it stops.
struct Making {
    made: Receiver<Result<BakeReport, String>>,
    is_over: Arc<AtomicBool>,
}

impl Drop for Making {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
    }
}

impl Making {
    fn begin(missing: MissingSquares) -> Self {
        let is_over = Arc::new(AtomicBool::new(false));
        let (tell, made) = channel();
        let over = Arc::clone(&is_over);
        editor_task_queue::pools::spawn_background(move || {
            let _ = tell.send(missing.bake(&|| over.load(Ordering::Relaxed)));
        });
        Self { made, is_over }
    }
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

/// How the list of a level's squares names their spaces.
struct Names {
    frames: HashMap<Option<String>, FrameKey>,
    tags: HashMap<Option<String>, Tag>,
}

impl Names {
    fn of(plan: &StreamedCells, frames: &[FrameKey]) -> Self {
        let names = plan.frames.iter().map(|frame| Some(frame.id.clone()));
        let layers = plan.layers.iter().cloned().map(Some);
        Self {
            frames: std::iter::once(None)
                .chain(names)
                .zip(frames.iter().copied())
                .collect(),
            tags: std::iter::once(None)
                .chain(layers)
                .enumerate()
                .map(|(number, layer)| (layer, tag_of(number)))
                .collect(),
        }
    }

    /// The squares of `all`, `None` for those of a space the level has not.
    fn ids(&self, all: &FarSquares) -> Vec<Option<ChunkId>> {
        let squares = all.squares.iter().map(|square| {
            Some(ChunkId {
                frame: *self.frames.get(&square.frame)?,
                channel: super::SQUARES,
                tag: *self.tags.get(&square.layer)?,
                size: square.size,
                place: square.place,
            })
        });
        squares.collect()
    }
}

/// What is shown of the far places of one level.
pub(in super::super) struct Far {
    squares: Squares,
    /// Those that were made and can be loaded, with the asset of each. One without
    /// has nothing in it that is still to be seen.
    made: HashMap<ChunkId, Option<String>>,
    /// Those that are still to be made.
    missing: HashSet<ChunkId>,
    making: Option<Making>,
    /// The file that says what of a stand-in is of which object.
    owners: HashMap<ChunkId, String>,
    pub(super) gone: Gone,
    names: Names,
    /// The cells whose objects each of them has.
    cells: HashMap<ChunkId, Vec<usize>>,
    /// The square of each of those cells.
    square_of: HashMap<usize, ChunkId>,
    cut: Cut,
    shown: HashSet<Piece>,
    drawn: HashMap<ChunkId, Drawn>,
    /// What is to take the place of those of `drawn` that show what is gone.
    next: HashMap<ChunkId, Drawn>,
    cutting: HashMap<ChunkId, Cutting>,
    /// What took the place of these.
    replaced: Vec<Drawn>,
    unseen: BTreeMap<usize, Unseen>,
    /// Cells that are out for the grid, and in the world while they are shown.
    pub(super) held: BTreeSet<usize>,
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
        let names = Names::of(plan, &frames);
        let ids = names.ids(all);
        let known: HashSet<ChunkId> = ids.iter().flatten().copied().collect();
        let mut cells: HashMap<ChunkId, Vec<usize>> = HashMap::new();
        let mut square_of = HashMap::new();
        for (number, cell) in plan.cells.iter().enumerate() {
            let chunk = chunk_of(cell, frames[cell.frame]).id;
            let square = settings.square_of(plan.settings.cell_size, chunk);
            if let Some(square) = square.filter(|it| known.contains(it)) {
                cells.entry(square).or_default().push(number);
                square_of.insert(number, square);
            }
        }
        let gone = Gone::new(plan, all, &ids);
        let mut far = Self {
            squares: Squares::new(settings, cells.keys().copied()),
            made: HashMap::new(),
            missing: HashSet::new(),
            making: None,
            owners: HashMap::new(),
            gone,
            names,
            cells,
            square_of,
            cut: Cut::default(),
            shown: HashSet::new(),
            drawn: HashMap::new(),
            next: HashMap::new(),
            cutting: HashMap::new(),
            replaced: Vec::new(),
            unseen: BTreeMap::new(),
            held: BTreeSet::new(),
            failed: HashSet::new(),
            scenery: 1.0,
            comes: Vec::new(),
            goes: Vec::new(),
        };
        far.take(all, &ids);
        Some(far)
    }

    /// Have what is still to be made of the squares made by a worker, as long as
    /// the level plays.
    pub(in super::super) fn make(&mut self, missing: MissingSquares) {
        self.making = Some(Making::begin(missing));
    }

    /// Show the stand-ins of `all` from here on, whose squares are `ids`.
    fn take(&mut self, all: &FarSquares, ids: &[Option<ChunkId>]) {
        self.missing.clear();
        for (square, id) in all.squares.iter().zip(ids) {
            let Some(id) = *id else {
                continue;
            };
            if square.is_missing {
                self.missing.insert(id);
                continue;
            }
            self.owners.extend(square.owners.clone().map(|it| (id, it)));
            self.made.insert(id, square.asset.clone());
        }
    }

    /// Take what the worker made, once it is done. What it could not make does
    /// not come.
    /// `wait`: until it is done.
    fn take_made(&mut self, wait: bool) {
        let Some(making) = &self.making else {
            return;
        };
        let read = match wait {
            true => making.made.recv().map_err(|_| TryRecvError::Disconnected),
            false => making.made.try_recv(),
        };
        let made = match read {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("their worker failed".to_owned()),
            Ok(made) => made,
        };
        self.making = None;
        self.missing.clear();
        match made {
            Ok(report) => {
                let (baked, kept) = (report.baked, report.kept);
                tracing::info!(baked, kept, "The far squares of the level are made");
                for warning in &report.warnings {
                    tracing::warn!("{warning}");
                }
                let ids = self.names.ids(&report.squares);
                self.take(&report.squares, &ids);
            }
            Err(error) => tracing::warn!("The far squares of the level are not made: {error}"),
        }
    }

    /// What the stand-in of `square` must not show, as far as it can be taken out.
    fn gone_of(&self, square: ChunkId) -> Numbers {
        match self.owners.contains_key(&square) {
            true => self.gone.of(square),
            false => Numbers::default(),
        }
    }

    /// Begin to make the stand-in of `square` without what is gone.
    /// A loop that blocks on its loads has it made here: it takes no longer to
    /// step than the worker would need.
    fn cut_out(&mut self, square: ChunkId, cutter: &SquareCutterRegistration, blocking: bool) {
        let without = self.gone_of(square);
        let (Some(Some(asset)), Some(owners)) = (self.made.get(&square), self.owners.get(&square))
        else {
            return;
        };
        let (tell, made) = channel();
        let (asset, owners) = (asset.clone(), owners.clone());
        let (gone, cut) = (Arc::clone(&without), cutter.without);
        let make = move || {
            profiling::profile_scope!("level_streaming::cut_square");
            let _ = tell.send(cut(&asset, &owners, &gone));
        };
        if blocking {
            make();
        } else {
            editor_task_queue::pools::spawn_background(make);
        }
        self.cutting.insert(square, Cutting { without, made });
    }

    /// Those stand-ins without what is gone that are done.
    fn cut(&mut self) -> Vec<(ChunkId, Numbers, Option<ShownValue>)> {
        let mut done = Vec::new();
        let mut failed = Vec::new();
        self.cutting.retain(|square, cutting| {
            let made = match cutting.made.try_recv() {
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => Err("its worker failed".to_owned()),
                Ok(made) => made,
            };
            match made {
                Ok(value) => done.push((*square, Arc::clone(&cutting.without), value)),
                Err(error) => failed.push((*square, error)),
            }
            false
        });
        for (square, error) in failed {
            tracing::warn!(
                ?square,
                "A far place shows what is not there any more: {error}"
            );
            self.owners.remove(&square);
        }
        done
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

    /// The cells whose stand-in is in the world, shown or not.
    pub(super) fn cells_with_stand_in(&self) -> impl Iterator<Item = usize> + '_ {
        let cells = self.drawn.keys().filter_map(|it| self.cells.get(it));
        cells.flatten().copied()
    }

    /// Whether `drawn`, the stand-in of `square`, shows what is gone, or lacks what
    /// is there again.
    fn is_outdated(&self, square: ChunkId, drawn: &Drawn) -> bool {
        self.owners.contains_key(&square) && drawn.without != self.gone_of(square)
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
        let is_made = self.made.contains_key(&square);
        let is_there = is_made || self.missing.contains(&square);
        let nearness = nearness(&self.squares, square, viewers);
        if is_made && nearness >= 1.0 / AHEAD {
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
    /// Wait for the stand-ins that are being made: for a loop that blocks on
    /// its loads, which steps without pausing. The cells that are to leave are
    /// held until theirs is there. Hold no lock on the world.
    pub fn wait_for_far(&mut self) {
        if let Some(far) = &mut self.far {
            far.take_made(true);
        }
    }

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
        far.take_made(false);
        let viewers = self.grid.viewers();
        if viewers.is_empty() {
            return true;
        }
        self.look_at_gone(world, far);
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
        let replaced = replace(world, far);
        let mut unveiled = self.look_at_unseen(world, far);
        let mut cut = std::mem::take(&mut far.cut);
        let pieces = cut.update(&far.squares, &viewers, &|piece| self.is_ready(far, piece));
        let before = std::mem::replace(&mut far.shown, pieces.iter().copied().collect());
        far.cut = cut;

        let mut veiled = Vec::new();
        for (square, entity) in replaced {
            veiled.push(entity);
            let piece = Piece::Square(square);
            if before.contains(&piece) && far.shown.contains(&piece) {
                unveiled.push(far.drawn[&square].entity);
            }
        }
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
            far.made.get(square).is_some_and(Option::is_some)
                && !far.drawn.contains_key(square)
                && !far.cutting.contains_key(square)
        };
        far.comes = wanted.iter().copied().filter(is_new).collect();
        let wanted: HashSet<ChunkId> = wanted.into_iter().collect();
        let is_gone = |square: &ChunkId| {
            !wanted.contains(square) && !far.shown.contains(&Piece::Square(*square))
        };
        far.goes = far.drawn.keys().copied().filter(is_gone).collect();
        far.cutting
            .retain(|square, _| wanted.contains(square) || !is_gone(square));
        let is_moved = |(square, drawn): (&ChunkId, &Drawn)| {
            square.frame != LEVEL_FRAME && drawn.at != self.place_of(far, *square)
        };
        far.comes.is_empty()
            && far.goes.is_empty()
            && far.cutting.is_empty()
            && far.next.is_empty()
            && far.replaced.is_empty()
            && !far
                .drawn
                .iter()
                .any(|(square, drawn)| far.is_outdated(*square, drawn))
            && far.held.iter().all(|cell| far.shows(*cell))
            && !far.drawn.iter().chain(&far.next).any(is_moved)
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
                (None, _) if far.missing.contains(&square) => Ready::Later,
                (None, _) => Ready::Never,
                (Some(None), _) => Ready::Now,
                (Some(Some(_)), None) => Ready::Later,
                // What is shown stays until the other can be.
                (Some(Some(_)), Some(drawn)) => {
                    let is_shown = far.shown.contains(&piece);
                    (drawn.is_ready && (is_shown || !far.is_outdated(square, drawn))).into()
                }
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
            for drawn in [far.drawn.remove(&square), far.next.remove(&square)] {
                far.replaced.extend(drawn);
            }
        }
        for drawn in std::mem::take(&mut far.replaced) {
            take_out(world, drawn);
        }
        self.put_in_cut(world, &mut far, budget == Duration::MAX);
        far.comes.truncate(AT_ONCE);
        for square in std::mem::take(&mut far.comes) {
            let at = self.place_of(&far, square);
            if !far.gone_of(square).is_empty() {
                // It comes without them, from a worker.
                continue;
            }
            let Some(Some(asset)) = far.made.get(&square) else {
                continue;
            };
            match put_in(world, asset, None, at) {
                Ok(drawn) => {
                    far.drawn.insert(square, drawn);
                }
                Err(error) => {
                    tracing::warn!("The stand-in `{asset}` of a far place is not shown: {error}");
                    far.made.remove(&square);
                }
            }
        }
        let moving = far.drawn.keys().chain(far.next.keys());
        let moving = moving.filter(|it| it.frame != LEVEL_FRAME);
        let places: Vec<_> = moving.map(|it| (*it, self.place_of(&far, *it))).collect();
        for (square, at) in places {
            let both = [far.drawn.get_mut(&square), far.next.get_mut(&square)];
            for drawn in both.into_iter().flatten().filter(|it| it.at != at) {
                drawn.at = at;
                world.insert(drawn.entity, Transform::new(at));
            }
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

    /// Put the stand-ins without what is gone into the world that are done, and
    /// have those made that are still to be.
    fn put_in_cut(&self, world: &mut World, far: &mut Far, blocking: bool) {
        for (square, without, value) in far.cut() {
            let Some(Some(asset)) = far.made.get(&square) else {
                continue;
            };
            match put_in(world, asset, Some(value), self.place_of(far, square)) {
                Ok(drawn) => {
                    let drawn = Drawn { without, ..drawn };
                    let there = far.drawn.contains_key(&square);
                    let to = if there { &mut far.next } else { &mut far.drawn };
                    far.replaced.extend(to.insert(square, drawn));
                }
                Err(error) => {
                    tracing::warn!("`{asset}` shows what is not there any more: {error}");
                    far.owners.remove(&square);
                }
            }
        }
        let mut cutters = pulsar_plugins::registered::<SquareCutterRegistration>();
        let Some(cutter) = cutters.next() else {
            far.owners.clear();
            return;
        };
        let old = far.drawn.iter();
        let old = old.filter(|(square, drawn)| {
            !far.next.contains_key(square) && far.is_outdated(**square, drawn)
        });
        let new = far.comes.iter();
        let new = new.filter(|square| !far.gone_of(**square).is_empty());
        let mut next: Vec<ChunkId> = old.map(|it| it.0).chain(new).copied().collect();
        next.retain(|square| !far.cutting.contains_key(square));
        next.truncate(CUT_AT_ONCE.saturating_sub(far.cutting.len()));
        for square in next {
            far.cut_out(square, cutter, blocking);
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
        let Some(far) = self.far.take() else {
            return;
        };
        let there = far.drawn.into_values().chain(far.next.into_values());
        for drawn in there.chain(far.replaced) {
            take_out(world, drawn);
        }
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

/// Take over from the stand-ins that show what is gone, where the others are
/// loaded: the squares, and what stood there.
fn replace(world: &World, far: &mut Far) -> Vec<(ChunkId, Entity)> {
    let (mut ready, mut lost) = (Vec::new(), Vec::new());
    for (square, next) in &far.next {
        if next.is_ready || shows_something(world, next.entity) {
            ready.push(*square);
        } else if !is_arriving(world, next.entity) {
            lost.push(*square);
        }
    }
    for square in lost {
        tracing::warn!(?square, "A far place shows what is not there any more");
        far.owners.remove(&square);
        far.replaced.extend(far.next.remove(&square));
    }
    let replaced = ready.into_iter().filter_map(|square| {
        let mut next = far.next.remove(&square)?;
        next.is_ready = true;
        let before = far.drawn.insert(square, next)?;
        let entity = before.entity;
        far.replaced.push(before);
        Some((square, entity))
    });
    replaced.collect()
}

/// Put the stand-in that is `asset` into the world, veiled. `instead` is what is
/// shown in its place, if not all of it is: `Some(None)` is nothing.
fn put_in(
    world: &mut World,
    asset: &str,
    instead: Option<Option<ShownValue>>,
    at: TransformValue,
) -> Result<Drawn, String> {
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
    let value = instead.unwrap_or_else(|| Some((shows.value_for)(asset)));
    let is_nothing = value.is_none();
    if let Some(value) = value {
        let value = ComponentPayload::Value(value);
        let shown = attach_component(world, entity, NewInstance::new(shows.class_name), value);
        if let Err(error) = shown {
            world.despawn_tree(entity);
            return Err(error.to_string());
        }
    }
    shown::veil(world, &[entity], &[]);
    Ok(Drawn {
        entity,
        at,
        is_ready: is_nothing,
        without: Numbers::default(),
    })
}

fn take_out(world: &mut World, drawn: Drawn) {
    world.despawn_tree(drawn.entity);
    shown::veil(world, &[], &[drawn.entity]);
}
