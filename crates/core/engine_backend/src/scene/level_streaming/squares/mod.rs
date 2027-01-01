//! Squares of a level: what a stand-in of everything far away is made for.
//!
//! A square is a chunk of the [`StreamGrid`](pulsar_scenedb::stream::StreamGrid)
//! in the channel [`SQUARES`]. Each size has twice the side of the one below, so
//! one square of a size holds eight of the one below. They are cubes of the
//! grid's frame, the level's or a moving one's, so they also work on a planet.
//! Each layer has squares of its own.
//!
//! A cell of the level is in the square of its own size
//! ([`SquareSettings::square_of`]): a large object is seen from further away
//! than a small one, so it leaves the world, and its stand-in takes over, just
//! as much further away.
//!
//! [`Squares`] is which of them a level has, [`Cut`] is which are shown to
//! those who look, [`Squares::keys`] says when one is out of date, [`bake`]
//! makes them, and [`LevelStreaming::follow_far`] shows them in a level that
//! plays.
//!
//! [`LevelStreaming::follow_far`]: super::LevelStreaming::follow_far

pub mod bake;
mod cut;
mod drawn;
mod gone;
mod key;
mod objects;
mod stored;

#[cfg(test)]
mod tests;

pub use cut::{Cut, Piece, Ready, Viewer};
pub(super) use drawn::Far;
pub use key::{content_of, Builder, SquareKey, SquareObject};
pub use stored::{FarSquare, FarSquares};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use pulsar_scenedb::stream::{Box3, Channel, ChannelConfig, Chunk, ChunkId, FrameKey, Tag};

use super::grid::LEAVE_BEYOND;
use super::StreamingSettings;

/// The channel of the squares, after those of the level's cells.
pub const SQUARES: Channel = Channel(3);
/// How far away, in metres, squares of the smallest size take over from the
/// stand-ins of single objects. Each size above takes over at twice the distance
/// of the one below.
pub const SQUARES_FROM: f64 = 2500.0;
/// The side of the smallest square, in metres.
pub const SMALLEST_SIDE: f64 = 512.0;
/// From how far a level is still to be seen, in metres. A guess.
pub const SEEN_FROM: f64 = 100_000.0;
/// No square is larger: places are 64-bit numbers.
const LARGEST_SIZE: i8 = 62;

/// The distances and sizes of squares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SquareSettings {
    /// The side of a square of size 0, more than 0.
    pub side: f64,
    /// Where size 0 takes over, as [`SQUARES_FROM`].
    pub from: f64,
    /// As [`SEEN_FROM`].
    pub seen_from: f64,
}

impl Default for SquareSettings {
    fn default() -> Self {
        Self {
            side: SMALLEST_SIDE,
            from: SQUARES_FROM,
            seen_from: SEEN_FROM,
        }
    }
}

impl SquareSettings {
    /// The squares of a level that streams like this. They take over where its
    /// cells end. A square comes in as a whole, so the larger it is the more is
    /// loaded around a viewer, and the smaller the more squares there are: the
    /// side is the smallest number of whole cells, a power of two, that is half
    /// the load range or more. For the ranges the engine picks that is two cells.
    pub fn of(streaming: StreamingSettings) -> Self {
        let StreamingSettings {
            cell_size,
            load_range,
        } = streaming;
        let doublings = (load_range / 2.0 / cell_size).log2().ceil().max(0.0);
        Self {
            side: cell_size * doublings.exp2(),
            from: load_range,
            seen_from: SEEN_FROM,
        }
    }

    /// The square that `cell`, a chunk of a level with cells of `cell_size`, is
    /// in: one of the same size, which takes over where that cell leaves. `None`
    /// for one that comes in from nearer than the rest, by an author's choice, or
    /// that no distance takes out.
    pub fn square_of(&self, cell_size: f64, cell: ChunkId) -> Option<ChunkId> {
        let doublings = (self.side / cell_size).log2().round() as u32;
        (cell.size >= 0).then(|| ChunkId {
            channel: SQUARES,
            place: cell.place.map(|it| it >> doublings),
            ..cell
        })
    }

    /// The square of size 0 that something at `position`, in the axes of
    /// `frame`, is in. `None` for a position that is not finite.
    pub fn leaf_of(&self, frame: FrameKey, tag: Tag, position: [f64; 3]) -> Option<ChunkId> {
        let finite = position.iter().all(|it| it.is_finite());
        finite.then(|| ChunkId {
            frame,
            channel: SQUARES,
            tag,
            size: 0,
            place: position.map(|it| (it / self.side).floor() as i64),
        })
    }

    /// The side of a square of `size`.
    pub fn side_of(&self, size: i8) -> f64 {
        self.side * f64::from(size).exp2()
    }

    /// The space of `square`, in the axes of its frame.
    pub fn cube(&self, square: ChunkId) -> Box3 {
        let side = self.side_of(square.size);
        Box3 {
            min: square.place.map(|it| it as f64 * side),
            max: square.place.map(|it| (it as f64 + 1.0) * side),
        }
    }

    /// How the grid has to bring squares in, so that every one [`Cut`] may show
    /// is wanted in time.
    pub fn channel_config(&self, memory: u64) -> ChannelConfig {
        // A square is shown only while the one above it is split, which is up to
        // `LEAVE_BEYOND` times twice its own distance away, and it may be at the
        // far corner of that one. The grid does not look again before a source
        // moved a sixteenth of a side.
        let diagonal = 3f64.sqrt() * self.side;
        ChannelConfig {
            cell_size: self.side,
            range: LEAVE_BEYOND * 2.0 * self.from + diagonal + self.side / 16.0,
            leave_at: LEAVE_BEYOND,
            min_stay: Duration::ZERO,
            memory,
        }
    }
}

/// The square above `square`, of twice its side.
pub fn parent_of(square: ChunkId) -> ChunkId {
    ChunkId {
        size: square.size + 1,
        place: square.place.map(|it| it >> 1),
        ..square
    }
}

/// The squares of one level that have something in them, from the smallest up to
/// ones that cover each frame and layer of it.
#[derive(Clone, Debug)]
pub struct Squares {
    settings: SquareSettings,
    /// Those below each square, sorted.
    children: HashMap<ChunkId, Vec<ChunkId>>,
    /// Those with objects of their own size.
    with_objects: HashSet<ChunkId>,
    /// Those with none above them, sorted.
    tops: Vec<ChunkId>,
}

impl Squares {
    /// Those that have `with_objects` in them, which are squares of any size
    /// ([`SquareSettings::square_of`]).
    pub fn new(settings: SquareSettings, with_objects: impl IntoIterator<Item = ChunkId>) -> Self {
        let mut squares = Self {
            settings,
            children: HashMap::new(),
            with_objects: with_objects.into_iter().collect(),
            tops: Vec::new(),
        };
        let mut spaces: BTreeMap<_, BTreeMap<i8, BTreeSet<ChunkId>>> = BTreeMap::new();
        for square in &squares.with_objects {
            let sizes = spaces.entry((square.frame, square.tag)).or_default();
            sizes.entry(square.size).or_default().insert(*square);
        }
        for sizes in spaces.into_values() {
            squares.grow(sizes);
        }
        squares
    }

    /// Add the squares of one frame and layer, which has `own` with objects, by
    /// size.
    fn grow(&mut self, mut own: BTreeMap<i8, BTreeSet<ChunkId>>) {
        let range = self.settings.channel_config(u64::MAX).range;
        let Some((mut size, mut level)) = own.pop_first() else {
            return;
        };
        for square in &level {
            self.children.entry(*square).or_default();
        }
        // The largest has to be wanted from where the level is still seen.
        while size < LARGEST_SIZE
            && (!own.is_empty()
                || !covers(&level)
                || range * f64::from(size).exp2() < self.settings.seen_from)
        {
            size += 1;
            let mut above = own.remove(&size).unwrap_or_default();
            for square in &level {
                let parent = parent_of(*square);
                self.children.entry(parent).or_default().push(*square);
                above.insert(parent);
            }
            for square in &above {
                self.children.entry(*square).or_default();
            }
            level = above;
        }
        self.tops.extend(level);
    }

    pub fn settings(&self) -> SquareSettings {
        self.settings
    }

    /// How many squares there are, of all sizes.
    pub fn len(&self) -> usize {
        self.children.len()
    }

    pub fn is_empty(&self) -> bool {
        self.children.is_empty()
    }

    pub fn contains(&self, square: ChunkId) -> bool {
        self.children.contains_key(&square)
    }

    /// The squares that no other is above, in order.
    pub fn tops(&self) -> &[ChunkId] {
        &self.tops
    }

    /// The squares below `square` that have something in them, in order.
    pub fn children(&self, square: ChunkId) -> &[ChunkId] {
        self.children.get(&square).map_or(&[], Vec::as_slice)
    }

    /// Whether something in `square` is as large as the square itself says, and
    /// so in none of those below it.
    pub fn has_objects(&self, square: ChunkId) -> bool {
        self.with_objects.contains(&square)
    }

    /// Every square as a chunk for the grid.
    pub fn chunks(&self) -> Vec<Chunk> {
        let chunk = |id: &ChunkId| Chunk {
            id: *id,
            bounds: self.settings.cube(*id),
            solid: None,
            baseline: 0,
        };
        let mut chunks: Vec<Chunk> = self.children.keys().map(chunk).collect();
        chunks.sort_unstable_by_key(|chunk| chunk.id);
        chunks
    }
}

/// Whether squares of one size cover their level: no two of them along an axis
/// can end up in one larger square. Those on the two sides of 0 never do.
fn covers(level: &BTreeSet<ChunkId>) -> bool {
    (0..3).all(|axis| {
        let places = level.iter().map(|square| square.place[axis]);
        let (min, max) = places.fold((i64::MAX, i64::MIN), |(min, max), it| {
            (min.min(it), max.max(it))
        });
        min >= max || (min, max) == (-1, 0)
    })
}
