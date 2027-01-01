//! What the tests of squares share.

mod cut;
mod grid;
mod key;
mod sizes;

use std::collections::HashSet;

use pulsar_scenedb::stream::{ChunkId, FrameKey, Tag};

use super::{parent_of, Piece, SquareSettings, Squares};

const LEVEL: FrameKey = FrameKey(0);

/// The squares of size 0 of a flat level with `across` of them along x and z,
/// around the origin.
fn flat(across: i64) -> Vec<ChunkId> {
    let settings = SquareSettings::default();
    let half = across / 2;
    let places = (-half..across - half).flat_map(|x| (-half..across - half).map(move |z| (x, z)));
    places
        .map(|(x, z)| {
            let at = [x, 0, z].map(|it| (it as f64 + 0.5) * settings.side);
            settings.leaf_of(LEVEL, Tag(0), at).unwrap()
        })
        .collect()
}

/// How many of `pieces` stand for what is in `leaf`.
fn times_shown(squares: &Squares, pieces: &HashSet<Piece>, leaf: ChunkId) -> usize {
    let mut square = leaf;
    let mut times = usize::from(pieces.contains(&Piece::Objects(leaf)));
    loop {
        times += usize::from(pieces.contains(&Piece::Square(square)));
        square = parent_of(square);
        if !squares.children.contains_key(&square) {
            return times;
        }
    }
}

/// Every leaf is shown exactly once.
fn assert_whole(squares: &Squares, pieces: &[Piece], leaves: &[ChunkId]) {
    let pieces: HashSet<Piece> = pieces.iter().copied().collect();
    for &leaf in leaves {
        assert_eq!(times_shown(squares, &pieces, leaf), 1, "{leaf:?}");
    }
}
