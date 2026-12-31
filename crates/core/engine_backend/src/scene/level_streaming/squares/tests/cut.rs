//! Which squares are shown.

use std::collections::HashSet;

use super::super::{Cut, Piece, SquareSettings, Squares, SQUARES_FROM};
use super::{assert_whole, flat, parent_of, times_shown, LEVEL};

/// Across a level of 16 km and out of it again, high and low.
fn flight() -> impl Iterator<Item = [f64; 3]> {
    (0..400).map(|step| {
        let t = f64::from(step);
        [
            -12_000.0 + t * 61.0,
            (t / 30.0).sin().abs() * 6000.0,
            (t / 50.0).sin() * 7000.0,
        ]
    })
}

fn level() -> (Vec<super::ChunkId>, Squares) {
    let leaves = flat(32);
    let squares = Squares::new(SquareSettings::default(), leaves.iter().copied());
    (leaves, squares)
}

fn all_ready(_: Piece) -> bool {
    true
}

#[test]
fn everything_is_shown_once_from_anywhere() {
    let (leaves, squares) = level();
    let mut cut = Cut::default();
    for at in flight() {
        let pieces = cut.update(&squares, &[(LEVEL, at)], &all_ready);
        assert_whole(&squares, pieces, &leaves);
    }
}

#[test]
fn a_larger_square_is_shown_farther_away() {
    let (_, squares) = level();
    let at = [100.0, 50.0, 100.0];
    let pieces = Cut::default()
        .update(&squares, &[(LEVEL, at)], &all_ready)
        .to_vec();
    let settings = squares.settings();
    let distance = |square| {
        let cube = settings.cube(square);
        super::super::super::Box3 {
            min: cube.min,
            max: cube.max,
        }
        .distance_to(at)
    };
    let mut sizes = HashSet::new();
    for piece in pieces {
        let square = piece.square();
        let from = SQUARES_FROM * f64::from(square.size).exp2();
        match piece {
            Piece::Objects(_) => assert!(distance(square) < from),
            Piece::Square(_) => {
                sizes.insert(square.size);
                assert!(distance(square) >= from, "{square:?} is too near");
                assert!(distance(parent_of(square)) < 2.0 * from, "{square:?}");
            }
        }
    }
    assert!(sizes.len() > 1, "{sizes:?}");
}

#[test]
fn a_viewer_at_a_border_changes_nothing() {
    let (_, squares) = level();
    // The border of the square of size 0 at 2.5 km east of the viewer.
    let border = 3072.0 - SQUARES_FROM;
    let mut cut = Cut::default();
    cut.update(&squares, &[(LEVEL, [border + 1.0, 1.0, 1.0])], &all_ready);
    let near = cut
        .update(&squares, &[(LEVEL, [border - 1.0, 1.0, 1.0])], &all_ready)
        .to_vec();
    for step in 0..20 {
        let x = border + if step % 2 == 0 { 3.0 } else { -3.0 };
        let now = cut.update(&squares, &[(LEVEL, [x, 1.0, 1.0])], &all_ready);
        assert_eq!(now, near, "step {step}");
    }
}

#[test]
fn of_several_viewers_the_nearest_counts() {
    let (leaves, squares) = level();
    let viewers = [(LEVEL, [-7000.0, 0.0, 0.0]), (LEVEL, [7000.0, 0.0, 0.0])];
    let pieces = Cut::default()
        .update(&squares, &viewers, &all_ready)
        .to_vec();
    assert_whole(&squares, &pieces, &leaves);
    for (_, at) in viewers {
        let leaf = squares
            .settings()
            .leaf_of(LEVEL, Default::default(), at)
            .unwrap();
        assert!(pieces.contains(&Piece::Objects(leaf)));
    }
}

/// A level of two squares of size 0 next to each other, seen from far and near.
struct Pair {
    squares: Squares,
    leaves: [super::ChunkId; 2],
    top: super::ChunkId,
    cut: Cut,
}

const FAR: [f64; 3] = [30_000.0, 0.0, 0.0];
const NEAR: [f64; 3] = [500.0, 0.0, 0.0];

impl Pair {
    fn new() -> Self {
        let settings = SquareSettings {
            seen_from: 0.0,
            ..Default::default()
        };
        let leaf = |x| {
            settings
                .leaf_of(LEVEL, Default::default(), [x, 0.0, 0.0])
                .unwrap()
        };
        let leaves = [leaf(100.0), leaf(600.0)];
        let squares = Squares::new(settings, leaves);
        let top = squares.tops()[0];
        assert_eq!(squares.len(), 3);
        Self {
            squares,
            leaves,
            top,
            cut: Cut::default(),
        }
    }

    fn see(&mut self, at: [f64; 3], ready: &[Piece]) -> Vec<Piece> {
        let ready = |piece| ready.contains(&piece);
        self.cut
            .update(&self.squares, &[(LEVEL, at)], &ready)
            .to_vec()
    }
}

#[test]
fn a_square_stays_until_all_that_replaces_it_is_ready() {
    let mut pair = Pair::new();
    let [a, b] = pair.leaves;
    let top = Piece::Square(pair.top);
    let (near_a, near_b) = (Piece::Objects(a), Piece::Objects(b));
    assert_eq!(pair.see(FAR, &[top]), [top]);
    // One of the two is not enough.
    assert_eq!(pair.see(NEAR, &[top, near_a]), [top]);
    assert_eq!(pair.see(NEAR, &[top, near_a, near_b]), [near_a, near_b]);
    // And the other way round.
    assert_eq!(pair.see(FAR, &[near_a, near_b]), [near_a, near_b]);
    assert_eq!(pair.see(FAR, &[near_a, near_b, top]), [top]);
}

#[test]
fn objects_and_the_smallest_square_replace_each_other_when_ready() {
    let mut pair = Pair::new();
    let [a, b] = pair.leaves;
    let squares = [Piece::Square(a), Piece::Square(b)];
    let objects = [Piece::Objects(a), Piece::Objects(b)];
    // 3 km away: the two squares of size 0.
    let middle = [3700.0, 0.0, 0.0];
    assert_eq!(pair.see(middle, &squares), squares);
    assert_eq!(pair.see(NEAR, &squares), squares);
    assert_eq!(
        pair.see(NEAR, &[squares[0], squares[1], objects[0]]),
        [objects[0], squares[1]]
    );
    assert_eq!(pair.see(middle, &objects), objects);
}

#[test]
fn what_loads_first_is_shown_until_the_rest_is_there() {
    let mut pair = Pair::new();
    let [a, _] = pair.leaves;
    assert_eq!(pair.see(NEAR, &[]), []);
    assert_eq!(pair.see(NEAR, &[Piece::Objects(a)]), [Piece::Objects(a)]);
}

/// A host that loads slowly and in any order, and keeps what is shown.
#[test]
fn nothing_that_was_there_goes_missing_while_things_load() {
    let (leaves, squares) = level();
    let mut ready: HashSet<Piece> = squares
        .tops()
        .iter()
        .map(|top| Piece::Square(*top))
        .collect();
    let mut cut = Cut::default();
    let mut seed = 7_u64;
    let mut random = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        seed >> 33
    };
    let everything: Vec<Piece> = squares
        .chunks()
        .into_iter()
        .map(|chunk| Piece::Square(chunk.id))
        .chain(leaves.iter().map(|leaf| Piece::Objects(*leaf)))
        .collect();
    for at in flight() {
        let pieces = cut
            .update(&squares, &[(LEVEL, at)], &|piece| ready.contains(&piece))
            .to_vec();
        assert_whole(&squares, &pieces, &leaves);
        // Some of what is not shown goes, and some of everything comes.
        let shown: HashSet<Piece> = pieces.into_iter().collect();
        ready.retain(|piece| shown.contains(piece) || random() % 4 != 0);
        ready.extend(everything.iter().filter(|_| random() % 8 == 0));
    }
}

#[test]
fn a_layer_and_a_moving_frame_have_squares_of_their_own() {
    let settings = SquareSettings::default();
    let planet = pulsar_scenedb::stream::FrameKey(9);
    let at = [10.0, 10.0, 10.0];
    let leaf = |frame, tag| {
        settings
            .leaf_of(frame, pulsar_scenedb::stream::Tag(tag), at)
            .unwrap()
    };
    let leaves = [leaf(LEVEL, 0), leaf(LEVEL, 1), leaf(planet, 0)];
    let squares = Squares::new(settings, leaves);
    let pieces: HashSet<Piece> = Cut::default()
        .update(&squares, &[(LEVEL, at)], &all_ready)
        .iter()
        .copied()
        .collect();
    for leaf in leaves {
        assert_eq!(times_shown(&squares, &pieces, leaf), 1, "{leaf:?}");
    }
    // Near in the level says nothing of how near the planet is.
    assert!(pieces.contains(&Piece::Objects(leaves[0])));
    assert!(pieces.contains(&Piece::Objects(leaves[1])));
    assert!(!pieces.contains(&Piece::Objects(leaves[2])));
}
