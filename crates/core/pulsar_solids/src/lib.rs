//! What is solid in a scene.
//!
//! A simulation that rests on or runs around solid things needs two answers:
//! where a patch of space is solid, and where that changed. Whoever owns
//! solid things gives them through a [`SolidSource`], which its plugin's root
//! registers with a [`SolidsRegistration`]. The reader asks every source
//! ([`sources`]) and joins what they say, so it names no kind.
//!
//! The answer is a set of vertical columns, each with the height intervals
//! that are solid. Intervals from several sources add up, and what is left
//! is open space: a cave, a room, the sky ([`SolidColumns::open`]).
//!
//! What walks needs more than a simulation does: the trees and rocks standing
//! on the ground as well ([`SolidSource::footing`]).
//!
//! The columns stand on the world's ground plane, and the ones of a ball (a
//! planet) run out from its middle: it says that it is one
//! ([`SolidSource::ball`]), and what goes on all the way round it asks it for
//! those ([`SolidSource::round_columns`], [`SolidSource::round_footing`]), and
//! the other sources for what they have standing there
//! ([`SolidSource::columns_around`]). Who wants the whole planet at once asks
//! for its map ([`SolidSource::round_map`]).
//!
//! Who works something out about many places round an eye (the weather's mist,
//! the depth of a sea) keeps them in a map that moves with it ([`map`]).
//!
//! What is thinner than a reader's columns stands between two of them as often
//! as not. A reader to whom that matters asks for it as it is
//! ([`SolidSource::panels`]).
//!
//! Every solid thing may say what it is made of: the name of its surface type
//! ("wood"), or [`UNNAMED`]. The names are open: whoever owns the thing gives
//! them, and a reader that does not know one treats it as unnamed.
//!
//! What is solid and moves (a door on its hinge, a lift) is in none of that,
//! or everything around it would change all the time. Who has a use for it
//! asks for it as boxes ([`SolidSource::movers`]).
//!
//! What collides with solid things needs their surface instead, close up and
//! at any angle: a source cuts it into blocks ([`SolidSource::blocks`]) and
//! gives each as triangles ([`SolidSource::block`]). Blocks are in the
//! source's own frame, and [`SolidSource::frame`] says where that is, so one
//! that moves or turns (a planet) keeps its blocks and takes along what is on
//! it.
//!
//! A line of any length asks the source itself where it ends
//! ([`SolidSource::raycast`]): a shot or a line of sight goes much further than
//! anyone keeps blocks.
//!
//! Where one place leads to another that is not beside it (a portal), what
//! spreads through open space goes on there ([`passages`]), a ray that looks
//! into one goes on out of the other ([`legs`]), and what moves into one comes
//! out of the other ([`entered`], [`CrossingRegistration`]).
//!
//! A source is shared with the reader's thread and answers there. It never
//! needs the scene, a renderer or the frame's thread.
//!
//! Solid things that physics moves are another contract: [`loose`]. A world
//! that has only part of its level says where it lacks something: [`absent`].

use std::collections::VecDeque;
use std::sync::Arc;

use glam::{DQuat, DVec2, DVec3, Vec3};
use pulsar_scenedb::{Entity, World};

pub mod absent;
mod legs;
pub mod loose;
pub mod map;
mod passage;
pub mod round;

pub use legs::{Leg, legs};
pub use passage::{Crossing, CrossingRegistration, crossed, entered};

/// The surface of what does not say what it is made of.
pub const UNNAMED: &str = "";

/// A rectangle of vertical columns, sampled at their centres. Lengths are
/// metres in the world's frame, +Y up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColumnArea {
    /// The lowest x and z.
    pub min: [f64; 2],
    /// The width of a column.
    pub cell: f64,
    /// Columns along x and z.
    pub size: [u32; 2],
}

impl ColumnArea {
    pub fn len(&self) -> usize {
        self.size[0] as usize * self.size[1] as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every column's index and the x and z of its centre, x fastest.
    pub fn centres(&self) -> impl Iterator<Item = (usize, [f64; 2])> {
        let Self { min, cell, size } = *self;
        (0..size[1]).flat_map(move |j| {
            (0..size[0]).map(move |i| {
                let index = j as usize * size[0] as usize + i as usize;
                let centre = [i, j].map(|v| (f64::from(v) + 0.5) * cell);
                (index, [min[0] + centre[0], min[1] + centre[1]])
            })
        })
    }
}

/// A stretch of a column that is solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solid {
    /// May be -infinity.
    pub bottom: f64,
    /// May be infinity.
    pub top: f64,
    pub surface: &'static str,
}

/// The solid height intervals of an area's columns.
#[derive(Clone, Debug, Default)]
pub struct SolidColumns {
    /// By column.
    solids: Vec<(u32, Solid)>,
    /// Column, height.
    sheets: Vec<(u32, f64, &'static str)>,
}

/// Metres of solid under a sheet that has open space below it.
pub const SHEET: f64 = 0.1;

impl SolidColumns {
    pub fn clear(&mut self) {
        self.solids.clear();
        self.sheets.clear();
    }

    /// Whether nothing is solid in any column.
    pub fn is_empty(&self) -> bool {
        self.solids.is_empty() && self.sheets.is_empty()
    }

    /// `column` is solid from `bottom` (may be -infinity) up to `top`.
    pub fn add(&mut self, column: usize, bottom: f64, top: f64) {
        self.add_of(column, bottom, top, UNNAMED);
    }

    /// [`Self::add`] of what is made of `surface`.
    pub fn add_of(&mut self, column: usize, bottom: f64, top: f64, surface: &'static str) {
        if bottom < top {
            let solid = Solid {
                bottom,
                top,
                surface,
            };
            self.solids.push((column as u32, solid));
        }
    }

    /// `column` has a surface at `height` with no known underside: a
    /// triangle mesh that encloses nothing. It is the ground, solid all the
    /// way down, unless something else is solid under it. Then it is
    /// [`SHEET`] thick: a bridge, an awning.
    pub fn add_sheet(&mut self, column: usize, height: f64) {
        self.add_sheet_of(column, height, UNNAMED);
    }

    /// [`Self::add_sheet`] of what is made of `surface`.
    pub fn add_sheet_of(&mut self, column: usize, height: f64, surface: &'static str) {
        self.sheets.push((column as u32, height, surface));
    }

    fn sort(&mut self) {
        self.solids.sort_unstable_by(|(a, one), (b, other)| {
            a.cmp(b).then(one.bottom.total_cmp(&other.bottom))
        });
    }

    fn settle(&mut self) {
        self.sort();
        if self.sheets.is_empty() {
            return;
        }
        self.sheets
            .sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let solids = self.solids.len();
        let mut last = None;
        for (column, height, surface) in self.sheets.drain(..) {
            let first = self.solids[..solids].partition_point(|solid| solid.0 < column);
            let lowest = self.solids[..solids]
                .get(first)
                .filter(|solid| solid.0 == column);
            let on_something =
                last == Some(column) || lowest.is_some_and(|(_, solid)| solid.bottom < height);
            let bottom = if on_something {
                height - SHEET
            } else {
                f64::NEG_INFINITY
            };
            let solid = Solid {
                bottom,
                top: height,
                surface,
            };
            self.solids.push((column, solid));
            last = Some(column);
        }
        self.sort();
    }

    /// What is solid in the first `columns` columns, in order: `visit` is
    /// given each column's, lowest first and none over another. Where two
    /// were, the one that starts lower is; what is over its top is the
    /// other's.
    pub fn solid(&mut self, columns: usize, mut visit: impl FnMut(&[Solid])) {
        self.settle();
        let mut solids = self.solids.iter().peekable();
        let mut stack: Vec<Solid> = Vec::new();
        for column in 0..columns as u32 {
            stack.clear();
            while let Some((_, solid)) = solids.next_if(|solid| solid.0 == column) {
                let below = stack.last().map_or(f64::NEG_INFINITY, |below| below.top);
                let bottom = solid.bottom.max(below);
                if bottom < solid.top {
                    stack.push(Solid { bottom, ..*solid });
                }
            }
            visit(&stack);
        }
    }

    /// The open intervals of the first `columns` columns, in order: `visit`
    /// is given each column's, lowest first. The lowest starts at the first
    /// solid's top, since space with nothing below it holds nothing. The
    /// highest ends at infinity.
    pub fn open(&mut self, columns: usize, mut visit: impl FnMut(&[[f64; 2]])) {
        let mut open = Vec::new();
        self.solid(columns, |solids| {
            open.clear();
            let ends = solids.iter().skip(1).map(|solid| solid.bottom);
            let ends = ends.chain([f64::INFINITY]);
            let between = solids.iter().zip(ends).map(|(solid, end)| [solid.top, end]);
            open.extend(between.filter(|[low, high]| low < high));
            visit(&open);
        });
    }
}

/// A box, in the world's frame or a source's own ([`SolidSource::frame`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub min: DVec3,
    pub max: DVec3,
}

impl Region {
    pub const EVERYWHERE: Self = Self {
        min: DVec3::NEG_INFINITY,
        max: DVec3::INFINITY,
    };

    /// Whether they share a point.
    pub fn meets(&self, other: &Self) -> bool {
        self.min.cmple(other.max).all() && other.min.cmple(self.max).all()
    }

    /// Whether all of `other` is in this one.
    pub fn holds(&self, other: &Self) -> bool {
        self.min.cmple(other.min).all() && other.max.cmple(self.max).all()
    }

    /// The box around `centre`, `half` each way.
    pub fn around(centre: DVec3, half: DVec3) -> Self {
        Self {
            min: centre - half,
            max: centre + half,
        }
    }
}

/// Where something is in the world, and how it is turned.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    pub position: DVec3,
    /// Of unit length.
    pub rotation: DQuat,
}

impl Placement {
    pub const IDENTITY: Self = Self {
        position: DVec3::ZERO,
        rotation: DQuat::IDENTITY,
    };

    /// A place in its frame, in the world.
    pub fn to_world(&self, local: DVec3) -> DVec3 {
        self.position + self.rotation * local
    }

    /// A place in the world, in its frame.
    pub fn to_local(&self, world: DVec3) -> DVec3 {
        self.rotation.inverse() * (world - self.position)
    }

    /// A placement in its frame, in the world.
    pub fn then(&self, local: &Self) -> Self {
        Self {
            position: self.to_world(local.position),
            rotation: (self.rotation * local.rotation).normalize(),
        }
    }

    /// A placement in the world, in its frame.
    pub fn sees(&self, world: &Self) -> Self {
        Self {
            position: self.to_local(world.position),
            rotation: (self.rotation.inverse() * world.rotation).normalize(),
        }
    }

    /// The box in its frame around a box in the world (everywhere, around one
    /// without an end).
    pub fn around(&self, world: &Region) -> Region {
        let half = (world.max - world.min) * 0.5;
        if !half.is_finite() {
            return Region::EVERYWHERE;
        }
        let back = self.rotation.inverse();
        let reach = (back * DVec3::X * half.x).abs()
            + (back * DVec3::Y * half.y).abs()
            + (back * DVec3::Z * half.z).abs();
        Region::around(self.to_local(world.min + half), reach)
    }
}

/// A line from `from` along `way` (of unit length), `reach` metres long.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub from: DVec3,
    pub way: DVec3,
    pub reach: f64,
}

impl Ray {
    pub fn at(&self, distance: f64) -> DVec3 {
        self.from + self.way * distance
    }

    /// This line of the world, in the frame at `place`.
    pub fn seen_from(&self, place: &Placement) -> Self {
        Self {
            from: place.to_local(self.from),
            way: place.rotation.inverse() * self.way,
            reach: self.reach,
        }
    }
}

/// Where a [`Ray`] meets something first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Met {
    /// Metres along it; 0 when it starts inside.
    pub distance: f64,
    /// Out of what is solid, in the frame the line was given in. Zero when it
    /// starts inside.
    pub normal: DVec3,
}

/// Something solid that moves, as the box around it that turns with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mover {
    /// In the world's frame.
    pub centre: DVec3,
    /// From the centre to the middle of a face, one for each of its three
    /// directions.
    pub half: [Vec3; 3],
    pub surface: &'static str,
}

/// Something flat that stands upright and stays where it is, thinner than
/// whoever asked can see in columns: a pane, a plank fence, a curtain, or the
/// part of one that a triangle of a mesh is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    /// Around the middle of it, one after the other, in the world's frame. A
    /// triangle has its last one twice.
    pub corners: [DVec3; 4],
    /// Metres from one side to the other.
    pub thick: f32,
    pub surface: &'static str,
}

impl Panel {
    /// How far it may lean and stand upright: the sine of 20 degrees.
    pub const LEAN: f32 = 0.342;

    /// The box around its corners.
    pub fn bounds(&self) -> Region {
        let [a, rest @ ..] = self.corners;
        let around = Region { min: a, max: a };
        rest.into_iter().fold(around, |around, corner| Region {
            min: around.min.min(corner),
            max: around.max.max(corner),
        })
    }
}

impl Mover {
    /// The box around it that does not turn.
    pub fn bounds(&self) -> Region {
        let half = self.half.iter().fold(Vec3::ZERO, |sum, v| sum + v.abs());
        Region::around(self.centre, half.as_dvec3())
    }
}

/// Some solid things: one terrain, or everything one kind placed.
pub trait SolidSource: Send + Sync {
    /// Adds what is solid in each column of `area`. False when the source
    /// does not know yet, because that place is still loading; a change
    /// ([`Self::changes`]) follows once it does.
    fn columns(&self, area: &ColumnArea, out: &mut SolidColumns) -> bool;

    /// Adds what a body stands on or bumps into in each column of `area`:
    /// [`Self::columns`], and what stands on the ground that a simulation can
    /// do without (trees, rocks). The kind of answer
    /// ([`Footing::Components`] or not) is the same for every area, an empty
    /// one too.
    fn footing(&self, _area: &ColumnArea, _out: &mut SolidColumns) -> Footing {
        Footing::Components
    }

    /// The ball it is, around the middle of its [`Self::frame`], if it is one.
    fn ball(&self) -> Option<round::Ball> {
        None
    }

    /// [`Self::columns`] of a ball, all the way round it: heights are metres
    /// from its middle. What changed since is in [`Self::block_changes`],
    /// and moving or turning it changes nothing.
    fn round_columns(&self, _area: &round::RoundArea, _out: &mut SolidColumns) -> bool {
        true
    }

    /// The land of a ball as a map of it shows it, for who wants to know all of
    /// a planet at once: `tops` gets how high its ground is in each column of
    /// `area`, and of what. A source that can smooths that over the width of a
    /// column, and leaves out caves, and what was dug or built. None where there
    /// is no ground. False while the source does not know yet; then `tops` is of
    /// no use.
    ///
    /// Unless a source says otherwise, these are the tops of its
    /// [`Self::round_columns`]. One whose columns take long to tell should.
    fn round_map(&self, area: &round::RoundArea, tops: &mut Vec<Option<round::Top>>) -> bool {
        tops.clear();
        let mut columns = SolidColumns::default();
        if !self.round_columns(area, &mut columns) {
            return false;
        }
        columns.solid(area.len(), |solids| {
            tops.push(solids.last().map(|solid| round::Top {
                height: solid.top,
                surface: solid.surface,
            }));
        });
        true
    }

    /// Adds what this source has solid in columns out of the middle of a ball
    /// that is another's, which is at `ball`: a wall on a planet. Heights are
    /// metres from that middle. False while it does not know yet. None of it,
    /// as unless a source says otherwise, when it can not tell.
    fn columns_around(
        &self,
        _ball: &Placement,
        _area: &round::RoundArea,
        _out: &mut SolidColumns,
    ) -> bool {
        true
    }

    /// [`Self::footing`] of a ball, as [`Self::round_columns`] are.
    fn round_footing(&self, _area: &round::RoundArea, _out: &mut SolidColumns) -> Footing {
        Footing::Components
    }

    /// Adds the regions of the world that changed since `cursor`, and returns
    /// the cursor to ask with next time. The first cursor is 0, and everything
    /// changed since. A source that forgot what happened since `cursor`
    /// answers [`Region::EVERYWHERE`], as does one that moved.
    fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64;

    /// Where its blocks are now. None, as unless a source says otherwise, when
    /// it has none: its things collide by components of their own.
    fn frame(&self) -> Option<Placement> {
        None
    }

    /// The place of the world it may turn out to be solid in, while it is still
    /// being made and answers for nothing. What moves there waits. None once
    /// it is there. One with several such places ([`Self::all_coming`]) gives
    /// the box around them.
    fn coming(&self) -> Option<Region> {
        None
    }

    /// Adds every place it is [coming](Self::coming) in, as the scene is now.
    /// What comes there may be something of another source. So whoever works on
    /// with a moment of the scene, on a thread of its own, takes them along
    /// when it reads the rest of that moment: asked later, a place may be there
    /// already, and what is in it not known to that thread yet.
    fn all_coming(&self, out: &mut Vec<Region>) {
        out.extend(self.coming());
    }

    /// The box around its ground while that is still on its way to the screen:
    /// from before there is any ([`Self::coming`]) until it was drawn once. What
    /// lies on it (a planet's sea) is not shown without it. None after that, and,
    /// as unless a source says otherwise, when it cannot tell or draws nothing.
    fn undrawn(&self) -> Option<Region> {
        None
    }

    /// Adds the objects that take along, wherever they go, what comes with them
    /// ([`Self::comes_with`]), and where each is in the scene now. They are told
    /// of whether or not something is to come: who holds what waits there has to
    /// know how they go before it does.
    fn spaces(&self, _out: &mut Vec<(Entity, Placement)>) {}

    /// Which of [`Self::spaces`] takes `place` along, one of [`Self::all_coming`].
    /// What waits there goes with it, or it would be left behind. None for a
    /// place of the scene's own.
    fn comes_with(&self, _place: &Region) -> Option<Entity> {
        None
    }

    /// [`Self::changes`] of its blocks, in its own frame: moving it changes
    /// none.
    fn block_changes(&self, _cursor: u64, _out: &mut Vec<Region>) -> u64 {
        1
    }

    /// Adds what this source holds in `region` that is solid and moves, where
    /// it was a moment ago. A source may start to keep them as it is first
    /// asked, and stop when nobody asks for a while: ask again and again.
    fn movers(&self, _region: &Region, _out: &mut Vec<Mover>) {}

    /// Adds what this source holds in `region` that stays where it is, stands
    /// upright and is thinner than `width`. Its [`Self::columns`] tell of the
    /// same things where one happens to stand on a column's centre. None, as
    /// unless a source says otherwise, when nothing of it is as thin.
    fn panels(&self, _region: &Region, _width: f32, _out: &mut Vec<Panel>) {}

    /// Adds the blocks of its surface that may reach into `region`, each with
    /// a box that holds it, all in its own frame.
    fn blocks(&self, _region: &Region, _out: &mut Vec<(BlockId, Region)>) {}

    /// The surface in block `id`, in its own frame. It stays the same until a
    /// change ([`Self::block_changes`]) meets its box; one of
    /// [`Region::EVERYWHERE`] may also move the blocks.
    fn block(&self, _id: BlockId) -> Block {
        Block::Open
    }

    /// Where a line first meets its surface, both in its own frame: at any
    /// distance, whether or not anybody asked for the blocks there, and as
    /// they have it. Very far away it may pass what is thinner than a view
    /// from the line's start would show. None where it meets nothing, where
    /// the source knows nothing yet, and from one that has no blocks.
    fn raycast(&self, _ray: &Ray) -> Option<Met> {
        None
    }

    /// What its blocks are made of at `point`, on their surface; `out` faces
    /// out of what is solid there, both in its own frame. [`UNNAMED`], as
    /// unless a source says otherwise, when it does not know. It is asked for
    /// each thing that hits them, from any thread, and answers in some
    /// microseconds.
    fn surface_at(&self, _point: DVec3, _out: Vec3) -> &'static str {
        UNNAMED
    }
}

/// What a source answers for its [`SolidSource::footing`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Footing {
    /// It was added. Where nothing was, there is nothing to stand on.
    Known,
    /// Not known yet. A change ([`SolidSource::changes`]) follows once it is.
    Loading,
    /// None of it: its things are components with colliders of their own, and
    /// whoever asks reads those.
    Components,
}

/// A block of a source's surface, as the source names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub [i32; 4]);

/// What a source answers for a block.
#[derive(Clone, Debug)]
pub enum Block {
    /// Not known yet: being loaded, or changing. It was asked for, so ask
    /// again; what was there until now stays.
    Loading,
    /// No surface: open space, or solid through and through.
    Open,
    Surface(Surface),
}

/// Triangles facing out of what is solid.
#[derive(Clone, Debug, Default)]
pub struct Surface {
    /// What the vertices are relative to, in the source's frame.
    pub origin: DVec3,
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

/// What a [`ChangeLog`] keeps: something that changed.
pub trait Everything: Copy {
    /// All of it.
    const EVERYTHING: Self;
}

impl Everything for Region {
    const EVERYTHING: Self = Self::EVERYWHERE;
}

/// The last changes of a source, for its [`SolidSource::changes`],
/// [`SolidSource::block_changes`] or [`loose::LooseSource::changes`].
#[derive(Debug)]
pub struct ChangeLog<T = Region> {
    /// How many changes there have been.
    count: u64,
    recent: VecDeque<T>,
}

impl<T> Default for ChangeLog<T> {
    fn default() -> Self {
        Self {
            count: 0,
            recent: VecDeque::new(),
        }
    }
}

impl<T: Everything> ChangeLog<T> {
    /// Changes kept. A reader that falls further behind reads everything
    /// again.
    pub const KEPT: usize = 1024;

    pub fn push(&mut self, change: T) {
        if self.recent.len() == Self::KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back(change);
        self.count += 1;
    }

    /// [`SolidSource::changes`]. Cursors are one past the change count, so 0
    /// means never read.
    pub fn since(&self, cursor: u64, out: &mut Vec<T>) -> u64 {
        let missed = cursor
            .checked_sub(1)
            .and_then(|seen| self.count.checked_sub(seen));
        match missed {
            Some(missed) if missed <= self.recent.len() as u64 => {
                out.extend(self.recent.iter().skip(self.recent.len() - missed as usize));
            }
            _ => out.push(T::EVERYTHING),
        }
        self.count + 1
    }
}

/// A source in a scene.
#[derive(Clone)]
pub struct PlacedSource {
    /// The same for as long as the source is in the scene, and unlike any
    /// other's of its registration. When one goes, what it held is no longer
    /// solid.
    pub id: u64,
    /// Whose it is: whoever hits its blocks, or finds them, is told so, and
    /// what stands on one that moves goes along with that object. `None` when
    /// what it holds belongs to many, or to nobody.
    pub of: Option<Owner>,
    pub source: Arc<dyn SolidSource>,
}

/// An object, and its component that is something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub object: Entity,
    pub component: Entity,
}

/// A plugin's solid things.
pub struct SolidsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's sources. Asked every frame, so it only hands over
    /// what is already there.
    pub sources: fn(&World, &mut Vec<PlacedSource>),
}

impl pulsar_plugins::Contribution for SolidsRegistration {
    const CATEGORY: &'static str = "scene.solids";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SolidsRegistration);

/// Every source in the scene, with the name of its registration.
pub fn sources(world: &World) -> Vec<(&'static str, PlacedSource)> {
    let mut placed = Vec::new();
    let mut all = Vec::new();
    for registration in pulsar_plugins::registered::<SolidsRegistration>() {
        (registration.sources)(world, &mut placed);
        all.extend(placed.drain(..).map(|source| (registration.name, source)));
    }
    all
}

/// Where a line through the world first meets the surface of any source in the
/// scene ([`SolidSource::raycast`]). It asks each of them, so it is for what
/// happens now and then.
pub fn raycast(world: &World, ray: &Ray) -> Option<Met> {
    let met = sources(world).into_iter().filter_map(|(_, placed)| {
        let frame = placed.source.frame()?;
        let back = frame.rotation.inverse();
        let mut met = placed.source.raycast(&Ray {
            from: frame.to_local(ray.from),
            way: back * ray.way,
            reach: ray.reach,
        })?;
        met.normal = frame.rotation * met.normal;
        Some(met)
    });
    met.min_by(|a, b| a.distance.total_cmp(&b.distance))
}

/// One side of a passage: a rectangle to go in at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opening {
    pub centre: DVec3,
    /// How it is turned: +X is to the right of who looks at it, +Y up, and +Z
    /// comes out of it towards them.
    pub turn: DQuat,
    /// Metres from the centre to its right and upper side.
    pub half: DVec2,
}

/// An opening that leads to another place: what goes in at `entry` comes out
/// of `exit`. One that leads both ways is two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Passage {
    pub entry: Opening,
    pub exit: Opening,
}

/// A plugin's passages.
pub struct PassagesRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's passages as they are now, in the same order each
    /// time. Asked every frame.
    pub passages: fn(&World, &mut Vec<Passage>),
}

impl pulsar_plugins::Contribution for PassagesRegistration {
    const CATEGORY: &'static str = "scene.passages";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(PassagesRegistration);

/// Every passage in the scene.
pub fn passages(world: &World) -> Vec<Passage> {
    let mut all = Vec::new();
    for registration in pulsar_plugins::registered::<PassagesRegistration>() {
        (registration.passages)(world, &mut all);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEEP: f64 = f64::NEG_INFINITY;
    const SKY: f64 = f64::INFINITY;

    fn open(columns: usize, solids: &[(usize, f64, f64)]) -> Vec<Vec<[f64; 2]>> {
        let mut out = SolidColumns::default();
        for &(column, bottom, top) in solids {
            out.add(column, bottom, top);
        }
        let mut open = Vec::new();
        out.open(columns, |spans| open.push(spans.to_vec()));
        open
    }

    #[test]
    fn open_space_is_what_no_source_fills() {
        // Ground with a cave, a slab from another source, given out of order.
        let spans = open(1, &[(0, 6.0, 7.0), (0, 2.0, 4.0), (0, DEEP, 1.0)]);
        assert_eq!(spans, [vec![[1.0, 2.0], [4.0, 6.0], [7.0, SKY]]]);
    }

    #[test]
    fn overlapping_and_touching_solids_are_one() {
        let spans = open(1, &[(0, DEEP, 3.0), (0, 1.0, 2.0), (0, 3.0, 5.0)]);
        assert_eq!(spans, [vec![[5.0, SKY]]]);
    }

    #[test]
    fn a_column_without_ground_holds_nothing() {
        let spans = open(3, &[(1, DEEP, 0.0), (2, DEEP, SKY)]);
        assert_eq!(spans, [vec![], vec![[0.0, SKY]], vec![]]);
    }

    #[test]
    fn the_lowest_sheet_is_the_ground_and_others_are_thin() {
        let mut out = SolidColumns::default();
        // A bridge over ground, a bridge over a box, and ground alone.
        out.add_sheet(0, 5.0);
        out.add_sheet(0, 1.0);
        out.add_sheet(1, 5.0);
        out.add(1, 0.0, 2.0);
        out.add_sheet(2, 5.0);
        let mut open = Vec::new();
        out.open(3, |spans| open.push(spans.to_vec()));
        let bridge = |over: f64| vec![[over, 5.0 - SHEET], [5.0, SKY]];
        assert_eq!(open, [bridge(1.0), bridge(2.0), vec![[5.0, SKY]]]);
    }

    #[test]
    fn a_column_says_what_each_part_of_it_is_made_of() {
        let mut out = SolidColumns::default();
        // A floor on the ground, a wall that starts in it, and a stone in it.
        out.add_of(0, 0.9, 4.0, "glass");
        out.add_of(0, DEEP, 1.0, "dirt");
        out.add_of(0, -3.0, -2.0, "stone");
        out.add_sheet_of(0, 6.0, "metal");
        let mut solids = Vec::new();
        out.solid(1, |found| solids.extend_from_slice(found));
        let solid = |bottom, top, surface| Solid {
            bottom,
            top,
            surface,
        };
        assert_eq!(
            solids,
            [
                solid(DEEP, 1.0, "dirt"),
                solid(1.0, 4.0, "glass"),
                solid(6.0 - SHEET, 6.0, "metal"),
            ]
        );
    }

    #[test]
    fn centres_run_along_x_first() {
        let area = ColumnArea {
            min: [10.0, -2.0],
            cell: 0.5,
            size: [2, 2],
        };
        let centres: Vec<_> = area.centres().collect();
        assert_eq!(
            centres,
            [
                (0, [10.25, -1.75]),
                (1, [10.75, -1.75]),
                (2, [10.25, -1.25]),
                (3, [10.75, -1.25])
            ]
        );
    }

    #[test]
    fn a_placement_goes_both_ways_and_its_boxes_hold_the_worlds() {
        let at = Placement {
            position: DVec3::new(1.0e7, -300.0, 20.0),
            rotation: DQuat::from_euler(glam::EulerRot::XYZ, 0.4, 1.3, -0.8),
        };
        let p = DVec3::new(1.0e7 + 12.0, 5.0, -80.0);
        assert!(at.to_world(at.to_local(p)).distance(p) < 1.0e-8);
        let there = Placement {
            position: p,
            rotation: DQuat::from_rotation_y(0.3),
        };
        let back = at.then(&at.sees(&there));
        assert!(back.position.distance(p) < 1.0e-8);
        assert!(back.rotation.angle_between(there.rotation) < 1.0e-6);

        let region = Region::around(p, DVec3::new(1.0, 2.0, 3.0));
        let seen = at.around(&region);
        for corner in 0..8 {
            let side = |axis: usize| f64::from((corner >> axis & 1) * 2 - 1);
            let corner = p + DVec3::new(side(0), 2.0 * side(1), 3.0 * side(2));
            let corner = Region::around(at.to_local(corner), DVec3::splat(-1.0e-6));
            assert!(seen.holds(&corner), "{seen:?} {corner:?}");
        }
        assert_eq!(at.around(&Region::EVERYWHERE), Region::EVERYWHERE);
    }

    #[test]
    fn a_turned_mover_is_within_its_bounds() {
        let turn = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_4);
        let door = Mover {
            centre: DVec3::new(100.0, 1.0, 0.0),
            half: [Vec3::X * 0.5, Vec3::Y, Vec3::Z * 0.02].map(|v| turn * v),
            surface: "wood",
        };
        let bounds = door.bounds();
        assert!((bounds.max.x - 100.0 - 0.52 / 2f64.sqrt()).abs() < 1e-5);
        assert_eq!((bounds.min.y, bounds.max.y), (0.0, 2.0));
    }

    #[test]
    fn a_reader_gets_each_change_once() {
        let region = |x: f64| Region::around(DVec3::new(x, 0.0, 0.0), DVec3::ONE);
        let mut log = ChangeLog::<Region>::default();
        let mut out = Vec::new();
        let cursor = log.since(0, &mut out);
        assert_eq!(std::mem::take(&mut out), [Region::EVERYWHERE]);
        log.push(region(1.0));
        log.push(region(2.0));
        let cursor = log.since(cursor, &mut out);
        assert_eq!(std::mem::take(&mut out), [region(1.0), region(2.0)]);
        assert_eq!(log.since(cursor, &mut out), cursor);
        assert!(out.is_empty());
        // Too far behind: everything.
        for x in 0..=ChangeLog::<Region>::KEPT {
            log.push(region(x as f64));
        }
        log.since(cursor, &mut out);
        assert_eq!(out, [Region::EVERYWHERE]);
    }
}
