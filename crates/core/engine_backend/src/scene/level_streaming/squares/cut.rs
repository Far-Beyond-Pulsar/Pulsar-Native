//! Which squares are shown: for each thing exactly one of the squares it is in,
//! or what stands for it nearer by.
//!
//! A square of size `k` is split while someone is nearer to it than
//! [`SquareSettings::from`](super::SquareSettings) times `2^k`: into those below
//! it and, where it has objects of its own size, these themselves. A change is
//! made only once all that replaces a square is ready. A square that cannot be
//! shown at all is split from any distance.

use std::collections::HashSet;

use pulsar_scenedb::stream::{ChunkId, FrameKey};

use super::super::grid::LEAVE_BEYOND;
use super::super::Box3;
use super::{parent_of, Squares};

/// Something that is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Piece {
    /// The stand-in of this square.
    Square(ChunkId),
    /// The objects that this square has besides those in the squares below it, or
    /// their own stand-ins.
    Objects(ChunkId),
}

impl Piece {
    pub fn square(self) -> ChunkId {
        match self {
            Self::Square(square) | Self::Objects(square) => square,
        }
    }
}

/// Whether a piece can be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// In this very step.
    Now,
    Later,
    /// It is not there and does not come: nobody waits for it.
    Never,
    /// Neither it nor what is below it is to be seen.
    Off,
}

impl From<bool> for Ready {
    fn from(now: bool) -> Self {
        if now {
            Self::Now
        } else {
            Self::Later
        }
    }
}

/// Someone who sees a level.
#[derive(Clone, Copy, Debug)]
pub struct Viewer {
    /// The frame that `at` is in the axes of.
    pub frame: FrameKey,
    pub at: [f64; 3],
    /// Every distance is this many times as far for them.
    pub reach: f64,
}

impl From<(FrameKey, [f64; 3])> for Viewer {
    fn from((frame, at): (FrameKey, [f64; 3])) -> Self {
        Self {
            frame,
            at,
            reach: 1.0,
        }
    }
}

/// How far `square` is from the nearest of `viewers`, in parts of the distance
/// at which it is split: below 1 it is.
pub(super) fn nearness(squares: &Squares, square: ChunkId, viewers: &[Viewer]) -> f64 {
    let settings = squares.settings;
    let cube = settings.cube(square);
    let cube = Box3 {
        min: cube.min,
        max: cube.max,
    };
    let from = settings.from * f64::from(square.size).exp2();
    let here = viewers.iter().filter(|it| it.frame == square.frame);
    here.map(|it| cube.distance_to(it.at) / (from * it.reach))
        .fold(f64::INFINITY, f64::min)
}

/// What is shown of one level, and what was before.
#[derive(Default, Debug)]
pub struct Cut {
    pieces: Vec<Piece>,
    /// The squares that were to be split. One stays split until everyone is
    /// further away, so one at the border does not flicker.
    split: HashSet<ChunkId>,
    /// The squares above what is shown.
    above: HashSet<ChunkId>,
}

/// What one look at the level asks about.
struct Look<'a> {
    squares: &'a Squares,
    viewers: &'a [Viewer],
    ready: &'a dyn Fn(Piece) -> Ready,
    split: HashSet<ChunkId>,
}

impl Cut {
    /// What to show now. A viewer is given once for every frame it is carried
    /// into. `ready` says whether a piece can be drawn in
    /// this very step. What is shown has to stay ready until it is not returned
    /// any more: then nothing that was there is ever missing.
    pub fn update<R: Into<Ready>>(
        &mut self,
        squares: &Squares,
        viewers: &[impl Copy + Into<Viewer>],
        ready: &dyn Fn(Piece) -> R,
    ) -> &[Piece] {
        let viewers: Vec<Viewer> = viewers.iter().map(|it| (*it).into()).collect();
        let mut look = Look {
            squares,
            viewers: &viewers,
            ready: &|piece| ready(piece).into(),
            split: HashSet::new(),
        };
        let mut pieces = Vec::new();
        for &top in squares.tops() {
            self.show(&mut look, top, &mut pieces);
        }
        self.split = look.split;
        self.above.clear();
        for piece in &pieces {
            let mut square = piece.square();
            if matches!(piece, Piece::Objects(_)) {
                self.above.insert(square);
            }
            while squares.children.contains_key(&parent_of(square)) {
                square = parent_of(square);
                // The rest of the way up is in it already.
                if !self.above.insert(square) {
                    break;
                }
            }
        }
        self.pieces = pieces;
        &self.pieces
    }

    /// Add to `out` what is shown of `square`. Whether that is all of it.
    fn show(&self, look: &mut Look, square: ChunkId, out: &mut Vec<Piece>) -> bool {
        let whole = Piece::Square(square);
        let ready = (look.ready)(whole);
        if ready == Ready::Off {
            return true;
        }
        let is_near = self.wants_split(look, square);
        if !is_near && ready != Ready::Never {
            if ready == Ready::Now {
                out.push(whole);
                return true;
            }
            // What is there stays. Only that is looked for, so that a level
            // that is still loading costs no walk through all of it.
            let is_smallest = look.squares.children(square).is_empty();
            return (is_smallest || self.above.contains(&square))
                && self.show_below(look, square, true, out);
        }
        if is_near {
            look.split.insert(square);
        }
        let start = out.len();
        let complete = self.show_below(look, square, is_near, out);
        if !complete && ready == Ready::Now {
            out.truncate(start);
            out.push(whole);
            return true;
        }
        complete
    }

    /// `awaited`: whether its own objects have to be there for all of it to be.
    fn show_below(
        &self,
        look: &mut Look,
        square: ChunkId,
        awaited: bool,
        out: &mut Vec<Piece>,
    ) -> bool {
        let squares = look.squares;
        let mut complete = true;
        if squares.has_objects(square) {
            let objects = Piece::Objects(square);
            match (look.ready)(objects) {
                Ready::Now => out.push(objects),
                Ready::Later => complete = !awaited,
                Ready::Never | Ready::Off => {}
            }
        }
        for &child in squares.children(square) {
            complete &= self.show(look, child, out);
        }
        complete
    }

    fn wants_split(&self, look: &Look, square: ChunkId) -> bool {
        let stays = match self.split.contains(&square) {
            true => LEAVE_BEYOND,
            false => 1.0,
        };
        nearness(look.squares, square, look.viewers) < stays
    }
}
