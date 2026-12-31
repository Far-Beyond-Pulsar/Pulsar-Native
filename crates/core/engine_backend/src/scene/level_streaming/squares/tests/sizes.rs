//! Which squares go with the cells of a level.

use std::collections::HashSet;

use pulsar_scenedb::stream::{Channel, ChunkId, Tag};

use super::super::super::StreamingSettings;
use super::super::{Cut, Piece, SquareSettings, Squares, SQUARES};
use super::{parent_of, LEVEL};

fn of(cell_size: f64, load_range: f64) -> SquareSettings {
    SquareSettings::of(StreamingSettings {
        cell_size,
        load_range,
    })
}

fn cell(size: i8, place: [i64; 3]) -> ChunkId {
    ChunkId {
        frame: LEVEL,
        channel: Channel(1),
        tag: Tag(2),
        size,
        place,
    }
}

#[test]
fn squares_take_over_where_the_cells_end() {
    let sides = [
        (64.0, 256.0),
        (256.0, 1024.0),
        (64.0, 2000.0),
        (100.0, 50.0),
    ];
    let sides = sides.map(|(cell, range)| {
        let settings = of(cell, range);
        assert_eq!(settings.from, range);
        settings.side
    });
    assert_eq!(sides, [128.0, 512.0, 1024.0, 100.0]);
}

#[test]
fn a_cell_is_in_the_square_of_its_size_that_is_around_it() {
    let settings = of(64.0, 256.0);
    for size in [0, 1, 4] {
        for place in [[0, 1, 2], [-1, -2, -3], [1001, -1000, 7]] {
            let square = settings.square_of(64.0, cell(size, place)).unwrap();
            assert_eq!(
                (square.channel, square.tag, square.size),
                (SQUARES, Tag(2), size)
            );
            let cube = settings.cube(square);
            let side = 64.0 * f64::from(size).exp2();
            for (axis, place) in place.into_iter().enumerate() {
                let from = place as f64 * side;
                assert!(cube.min[axis] <= from && from + side <= cube.max[axis]);
            }
        }
    }
    for size in [-1, ChunkId::FIXED] {
        assert_eq!(settings.square_of(64.0, cell(size, [0; 3])), None);
    }
}

/// A tower among houses: it is there from twice as far, and then in the square
/// of its size and not in one of theirs.
#[test]
fn a_large_object_is_shown_with_the_smaller_squares_around_it() {
    let settings = of(64.0, 256.0);
    let square = |size, place| settings.square_of(64.0, cell(size, place)).unwrap();
    let houses = [square(0, [0; 3]), square(0, [2, 0, 0])];
    let tower = square(1, [0; 3]);
    assert_eq!(parent_of(houses[0]), tower);
    let squares = Squares::new(settings, houses.into_iter().chain([tower]));
    let shown = |cut: &mut Cut, x: f64, ready: &dyn Fn(Piece) -> bool| -> HashSet<Piece> {
        let pieces = cut.update(&squares, &[(LEVEL, [x, 0.0, 0.0])], ready);
        pieces.iter().copied().collect()
    };
    let mut cut = Cut::default();
    let whole = HashSet::from([Piece::Square(tower)]);
    assert_eq!(shown(&mut cut, 1000.0, &|_| true), whole);
    // Its square stays until the tower itself is in.
    let without = |piece| piece != Piece::Objects(tower);
    assert_eq!(shown(&mut cut, 700.0, &without), whole);
    let split = HashSet::from([
        Piece::Objects(tower),
        Piece::Square(houses[0]),
        Piece::Square(houses[1]),
    ]);
    assert_eq!(shown(&mut cut, 700.0, &|_| true), split);
    // And the tower stays until its square is.
    let without = |piece| piece != Piece::Square(tower);
    assert_eq!(shown(&mut cut, 1000.0, &without), split);
}
