//! Which squares are shown: for each thing exactly one of the squares it is in,
//! or what stands for it nearer by.
//!
//! A square of size `k` is split into those below it while someone is nearer to
//! it than [`SquareSettings::from`](super::SquareSettings) times `2^k`. Nearer
//! than that to a square of size 0, its objects and their own stand-ins are
//! shown instead. A change is made only once all that replaces a square is
//! ready.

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
    /// The objects of this square of size 0, or their own stand-ins.
    Objects(ChunkId),
}

impl Piece {
    pub fn square(self) -> ChunkId {
        match self {
            Self::Square(square) | Self::Objects(square) => square,
        }
    }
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
    viewers: &'a [(FrameKey, [f64; 3])],
    ready: &'a dyn Fn(Piece) -> bool,
    split: HashSet<ChunkId>,
}

impl Cut {
    /// What to show now. `viewers` are where the level is seen from, each in the
    /// axes of the frame it is given with; a viewer is given once for every
    /// frame it is carried into. `ready` says whether a piece can be drawn in
    /// this very step. What is shown has to stay ready until it is not returned
    /// any more: then nothing that was there is ever missing.
    pub fn update(
        &mut self,
        squares: &Squares,
        viewers: &[(FrameKey, [f64; 3])],
        ready: &dyn Fn(Piece) -> bool,
    ) -> &[Piece] {
        let mut look = Look {
            squares,
            viewers,
            ready,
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
        if !self.wants_split(look, square) {
            if (look.ready)(whole) {
                out.push(whole);
                return true;
            }
            // What is there stays. Only that is looked for, so that a level
            // that is still loading costs no walk through all of it.
            if square.size == 0 {
                return push_ready(look, Piece::Objects(square), out);
            }
            return self.above.contains(&square) && self.show_below(look, square, out);
        }
        look.split.insert(square);
        let start = out.len();
        let complete = if square.size == 0 {
            push_ready(look, Piece::Objects(square), out)
        } else {
            self.show_below(look, square, out)
        };
        if !complete && (look.ready)(whole) {
            out.truncate(start);
            out.push(whole);
            return true;
        }
        complete
    }

    fn show_below(&self, look: &mut Look, square: ChunkId, out: &mut Vec<Piece>) -> bool {
        let squares = look.squares;
        let mut complete = true;
        for &child in squares.children(square) {
            complete &= self.show(look, child, out);
        }
        complete
    }

    fn wants_split(&self, look: &Look, square: ChunkId) -> bool {
        let settings = look.squares.settings;
        let cube = settings.cube(square);
        let cube = Box3 {
            min: cube.min,
            max: cube.max,
        };
        let stays = if self.split.contains(&square) {
            LEAVE_BEYOND
        } else {
            1.0
        };
        let within = settings.from * f64::from(square.size).exp2() * stays;
        look.viewers
            .iter()
            .any(|(frame, at)| *frame == square.frame && cube.distance_to(*at) < within)
    }
}

fn push_ready(look: &Look, piece: Piece, out: &mut Vec<Piece>) -> bool {
    let ready = (look.ready)(piece);
    if ready {
        out.push(piece);
    }
    ready
}
