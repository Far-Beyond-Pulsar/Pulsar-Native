//! Squares in SceneDB's grid: what is shown is what the grid brings in.

use std::time::Duration;

use pulsar_scenedb::stream::{ChunkState, FrameKey, Outcome, Pose, Source, SourceKey, StreamGrid};

use super::super::{Cut, Piece, SquareSettings, Squares, SQUARES};
use super::{assert_whole, flat, ChunkId, LEVEL};

struct Host {
    grid: StreamGrid,
    now: Duration,
}

impl Host {
    fn new(squares: &Squares) -> Self {
        let mut grid = StreamGrid::new();
        grid.set_channel(SQUARES, squares.settings().channel_config(u64::MAX));
        grid.add_chunks(&squares.chunks());
        Self {
            grid,
            now: Duration::ZERO,
        }
    }

    fn see_from(&mut self, at: [f64; 3]) {
        let source = Source {
            frame: LEVEL,
            position: at,
            velocity: [0.0; 3],
            range_scale: 1.0,
            priority: 0,
            channels: 1 << SQUARES.0,
        };
        self.grid.set_source(SourceKey(0), Some(source));
    }

    /// Carry out at most `orders` of what the grid asks for, in a step.
    fn step(&mut self, orders: usize) {
        self.now += Duration::from_millis(100);
        for _ in 0..orders {
            let Some(order) = self.grid.next(self.now) else {
                return;
            };
            self.grid
                .report(order, Outcome::Done { bytes: 1 }, Duration::ZERO);
        }
    }

    fn settle(&mut self) {
        for _ in 0..30 {
            self.step(usize::MAX);
        }
    }

    fn is_active(&self, square: ChunkId) -> bool {
        self.grid.state(square) == Some(ChunkState::Active)
    }
}

/// The grid brings squares in; objects are always there in these tests.
fn ready(host: &Host) -> impl Fn(Piece) -> bool + '_ {
    |piece| match piece {
        Piece::Square(square) => host.is_active(square),
        Piece::Objects(_) => true,
    }
}

#[test]
fn the_grid_brings_in_every_square_that_is_to_be_shown() {
    let leaves = flat(32);
    let squares = Squares::new(SquareSettings::default(), leaves.iter().copied());
    let mut host = Host::new(&squares);
    let (mut cut, mut wanted) = (Cut::default(), Cut::default());
    // To and fro, so that squares that stay split for being near are asked for.
    let out = (0..80).map(|step| f64::from(step) * 400.0 - 16_000.0);
    for x in out.clone().chain(out.rev()).chain([60_000.0, -90_000.0]) {
        let viewers = [(LEVEL, [x, 300.0, 900.0])];
        host.see_from(viewers[0].1);
        host.settle();
        let all = wanted.update(&squares, &viewers, &|_| true).to_vec();
        let shown = cut.update(&squares, &viewers, &ready(&host));
        assert_eq!(shown, all, "at {x}");
    }
}

#[test]
fn a_fast_viewer_and_a_slow_host_leave_no_hole() {
    let leaves = flat(32);
    let squares = Squares::new(SquareSettings::default(), leaves.iter().copied());
    let mut host = Host::new(&squares);
    host.see_from([0.0; 3]);
    host.settle();
    let mut cut = Cut::default();
    cut.update(&squares, &[(LEVEL, [0.0; 3])], &ready(&host));
    for step in 0..100 {
        let at = [f64::from(step) * 200.0, 0.0, 0.0];
        host.see_from(at);
        host.step(3);
        let pieces = cut.update(&squares, &[(LEVEL, at)], &ready(&host));
        // The host here keeps nothing for being shown: the ranges of the grid
        // alone have to do.
        assert_whole(&squares, pieces, &leaves);
    }
}

#[test]
fn a_moving_frame_is_looked_at_where_it_is() {
    let planet = FrameKey(9);
    let settings = SquareSettings::default();
    let leaf = settings
        .leaf_of(planet, Default::default(), [10.0, 10.0, 10.0])
        .unwrap();
    let squares = Squares::new(settings, [leaf]);
    let mut host = Host::new(&squares);
    for distance in [1_000_000.0, 50_000.0] {
        let pose = Pose {
            position: [distance, 0.0, 0.0],
            ..Pose::default()
        };
        host.grid.set_frame(LEVEL, None, Pose::default()).unwrap();
        host.grid.set_frame(planet, Some(LEVEL), pose).unwrap();
        host.see_from([0.0; 3]);
        host.settle();
        let viewers = [(planet, [-distance, 0.0, 0.0])];
        let shown = Cut::default()
            .update(&squares, &viewers, &ready(&host))
            .to_vec();
        // Too far to be seen at all at 1000 km, a stand-in at 50 km.
        assert_eq!(shown.len(), usize::from(distance < 100_000.0), "{distance}");
    }
}

#[test]
fn a_larger_level_does_not_mean_many_more_squares_for_the_same_viewer() {
    let count = |across| {
        let squares = Squares::new(SquareSettings::default(), flat(across));
        let mut host = Host::new(&squares);
        host.see_from([0.0; 3]);
        host.settle();
        let mut active = 0;
        host.grid.visit_loaded(&mut |_, _| active += 1);
        let shown = Cut::default()
            .update(&squares, &[(LEVEL, [0.0; 3])], &ready(&host))
            .len();
        (squares.len(), shown, active)
    };
    let [small, middle, large] = [32, 128, 512].map(count);
    // Sixteen times the squares each time.
    assert!(large.0 > 200 * small.0, "{small:?} {large:?}");
    // Four times as wide is two sizes more, and each size adds only its own ring
    // around the viewer: some 250 shown, and 600 held.
    assert!(large.1 < middle.1 + 2 * 350, "{middle:?} {large:?}");
    assert!(large.2 < middle.2 + 2 * 800, "{middle:?} {large:?}");
}
