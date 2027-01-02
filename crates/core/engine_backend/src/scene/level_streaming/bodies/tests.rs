use std::io::{Cursor, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DMat4, DVec3};
use pulsar_scene::format::{SceneFile, SceneObject};
use pulsar_solids::{Region, SolidSource};
use serde_json::Value;

use super::super::grid::LevelGrid;
use super::super::plan::{part_of, Cell, Frame, StreamedCells, Unit};
use super::super::store::{encode, serve, Extent, Source};
use super::super::{Box3, LevelStreaming, StreamingSettings};
use super::*;
use crate::scene::{SceneWorldExt, SpawnObject, Transform};

/// A body of the tests, on an entity that is no object of the level.
#[derive(Clone, Copy)]
struct Falls(StreamingBody);

pulsar_plugins::inventory::submit! {
    StreamingBodiesRegistration {
        origin: "engine:level_streaming_bodies_test",
        name: "test.falls",
        bodies: |world, out| {
            out.extend(world.query::<&Falls>().map(|(_, body)| body.0));
        },
    }
}

/// A disk that reads a cell when it is let to, or at once when nobody is there
/// any more to let it.
struct SlowDisk {
    file: Cursor<Vec<u8>>,
    turns: Receiver<()>,
}

impl Read for SlowDisk {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(out)
    }
}

impl Seek for SlowDisk {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let _ = self.turns.recv();
        self.file.seek(to)
    }
}

/// `f0` to `f4`, solid, 1 km apart: the first three are in memory and the
/// others on a disk that is slow, or broken.
fn floors(is_broken: bool) -> (LevelStreaming, Sender<()>) {
    floors_in(Vec::new(), is_broken)
}

/// As [`floors`], in the last of `frames`.
fn floors_in(frames: Vec<Frame>, is_broken: bool) -> (LevelStreaming, Sender<()>) {
    let level = SceneFile {
        version: "2.3".into(),
        ..Default::default()
    };
    let mut disk = Vec::new();
    let mut plan = StreamedCells {
        settings: StreamingSettings {
            cell_size: 10.0,
            load_range: 100.0,
        },
        frames,
        layers: Vec::new(),
        kept: Vec::new(),
        cells: Vec::new(),
        units: Vec::new(),
        unit_of: Default::default(),
        classes: Default::default(),
        names: Default::default(),
        gone: Default::default(),
        far: None,
        missing: None,
        store: None,
    };
    for n in 0..5 {
        let (id, x) = (format!("f{n}"), place(n));
        let object = SceneObject {
            id: id.clone(),
            name: id.clone(),
            position: [x, 5.0, 5.0],
            scale: [1.0; 3],
            ..Default::default()
        };
        let file = part_of(&level, vec![object], Value::Null);
        let bytes = encode(&file).unwrap();
        let extent = Extent {
            at: disk.len() as u64,
            len: bytes.len(),
        };
        disk.extend(bytes);
        let is_stored = n > 2;
        let around = Box3::sphere([x, 5.0, 5.0], 4.0);
        plan.cells.push(Cell {
            frame: plan.frames.len(),
            layer: 0,
            scenery: false,
            place: (0, [i64::from(n) * 100, 0, 0]),
            bounds: around,
            solid: around,
            file: (!is_stored).then(|| Arc::new(file)),
            stored: is_stored.then_some(extent),
            objects: 1,
            units: n as usize..n as usize + 1,
        });
        plan.units.push(Unit {
            trees: vec![Range { start: 0, end: 1 }],
        });
        plan.unit_of.insert(id, n as usize);
    }
    if is_broken {
        disk.clear();
    }
    let (let_read, turns) = std::sync::mpsc::channel();
    let disk = SlowDisk {
        file: Cursor::new(disk),
        turns,
    };
    plan.store = Some(serve(Source::shared(Box::new(disk)), level).unwrap());
    (LevelStreaming::new(plan), let_read)
}

/// The middle of `f{n}`, along x.
fn place(n: i32) -> f64 {
    f64::from(n) * 1000.0 + 5.0
}

fn falls_at(world: &mut World, n: i32) {
    let body = world.spawn();
    world.insert(
        body,
        Falls(StreamingBody {
            position: [place(n), 10.0, 5.0],
            velocity: [0.0, -1.0, 0.0],
            radius: 1.0,
        }),
    );
}

/// Where nothing is.
const AWAY: [[f64; 3]; 1] = [[-9000.0, 0.0, 0.0]];

/// As a tick does, with the viewer where nothing is.
fn tick(streaming: &mut LevelStreaming, world: &mut World) {
    streaming.follow_bodies(world);
    streaming.secure_bodies(world);
    let _ = streaming.step(world, &AWAY, Duration::ZERO);
    streaming.hold_bodies(world);
}

/// Ticks until no body waits.
fn until_nobody_waits(streaming: &mut LevelStreaming, world: &mut World) {
    let started = Instant::now();
    while (0..5).any(|n| waits_at(world, n)) {
        assert!(started.elapsed() < Duration::from_secs(20), "it waits on");
        std::thread::yield_now();
        tick(streaming, world);
    }
}

/// Whether what falls on `f{n}` is to stay where it is, as whoever moves it
/// finds out.
fn waits_at(world: &World, n: i32) -> bool {
    waits_around(world, DVec3::new(place(n), 10.0, 5.0))
}

fn waits_around(world: &World, at: DVec3) -> bool {
    let at = Region::around(at, DVec3::ONE);
    let mut coming = Vec::new();
    for (_, placed) in pulsar_solids::sources(world) {
        placed.source.all_coming(&mut coming);
    }
    coming.iter().any(|ground| ground.meets(&at))
}

fn awaited(world: &World) -> Arc<dyn SolidSource> {
    let sources = pulsar_solids::sources(world);
    let mut own = sources
        .into_iter()
        .filter(|(name, _)| *name == "level_streaming.awaited");
    let (_, placed) = own.next().unwrap();
    assert!(own.next().is_none(), "one for all cells");
    placed.source
}

fn has(world: &World, n: i32) -> bool {
    world.entity_for(&format!("f{n}")).is_some()
}

/// The disk is slow: a body over ground that is on it waits, and the tick, the
/// ground in memory and the other bodies do not.
#[test]
fn only_the_body_whose_ground_is_on_disk_waits() {
    let (mut streaming, let_read) = floors(false);
    let mut world = World::new();
    for n in [1, 3] {
        falls_at(&mut world, n);
    }
    tick(&mut streaming, &mut world);
    assert!(has(&world, 1) && !waits_at(&world, 1), "in memory");
    assert!(!has(&world, 3) && waits_at(&world, 3), "on disk");

    // Meanwhile another one falls elsewhere.
    falls_at(&mut world, 2);
    tick(&mut streaming, &mut world);
    assert!(has(&world, 2) && !waits_at(&world, 2));
    assert!(!has(&world, 3) && waits_at(&world, 3), "it waits on");

    let_read.send(()).unwrap();
    until_nobody_waits(&mut streaming, &mut world);
    assert!(has(&world, 3));
    assert!(!has(&world, 0) && !has(&world, 4), "nobody needs them");
}

/// It would fall out of the level. The disk is asked once, which is said once,
/// and then there is nothing to do.
#[test]
fn a_body_stays_where_its_ground_cannot_be_read() {
    let (mut streaming, let_read) = floors(true);
    let mut world = World::new();
    falls_at(&mut world, 3);
    tick(&mut streaming, &mut world);
    assert!(waits_at(&world, 3));
    let_read.send(()).unwrap();
    let started = Instant::now();
    while streaming.changes().failed.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(20), "it is read");
        std::thread::yield_now();
        tick(&mut streaming, &mut world);
    }
    for _ in 0..3 {
        tick(&mut streaming, &mut world);
        assert!(!has(&world, 3) && waits_at(&world, 3));
        // One that is asked for again waits for its turn, and is work.
        assert!(streaming.is_settled(&AWAY));
        assert!(streaming.changes().failed.is_empty());
    }

    // Others find their ground as before.
    falls_at(&mut world, 1);
    tick(&mut streaming, &mut world);
    assert!(has(&world, 1) && !waits_at(&world, 1));
    assert!(waits_at(&world, 3));
}

/// Whoever keeps ground compares the sources and reads all of it again when
/// they are others. It is told where something changed, and of nothing else.
#[test]
fn awaited_ground_is_always_told_of_by_the_same_source() {
    let (mut streaming, let_read) = floors(false);
    let mut world = World::new();
    tick(&mut streaming, &mut world);
    // A first source would say that the level's solid things are known.
    assert!(pulsar_solids::sources(&world).is_empty());

    falls_at(&mut world, 3);
    tick(&mut streaming, &mut world);
    let source = awaited(&world);
    let cursor = source.changes(0, &mut Vec::new());
    let at = |n: i32| Region::around(DVec3::new(place(n), 5.0, 5.0), DVec3::ONE);
    let is_told = |changed: &[Region], n: i32| changed.iter().any(|region| region.meets(&at(n)));
    let is_both =
        |changed: &[Region]| changed.len() == 2 && is_told(changed, 3) && is_told(changed, 4);
    falls_at(&mut world, 4);
    tick(&mut streaming, &mut world);
    let mut changed = Vec::new();
    let cursor = source.changes(cursor, &mut changed);
    assert!(changed.len() == 1 && is_told(&changed, 4), "{changed:?}");
    let around = source.coming().unwrap();
    assert!([3, 4].iter().all(|n| around.meets(&at(*n))));

    changed.clear();
    tick(&mut streaming, &mut world);
    assert_eq!(source.changes(cursor, &mut changed), cursor);
    assert!(changed.is_empty(), "nothing is new: {changed:?}");

    for _ in 0..2 {
        let_read.send(()).unwrap();
    }
    until_nobody_waits(&mut streaming, &mut world);
    source.changes(cursor, &mut changed);
    assert!(is_both(&changed), "they are there: {changed:?}");
    assert_eq!(source.coming(), None);
    assert!(Arc::ptr_eq(&source, &awaited(&world)));
}

#[test]
fn nobody_waits_after_the_level() {
    let (mut streaming, _let_read) = floors(false);
    let mut world = World::new();
    falls_at(&mut world, 3);
    tick(&mut streaming, &mut world);
    assert!(waits_at(&world, 3));
    clear(&world);
    assert!(pulsar_solids::sources(&world).is_empty());
}

/// Who holds bodies compares the ground with where they are in the world, on
/// ground that goes on until the next step.
#[test]
fn ground_in_a_space_of_its_own_is_awaited_where_that_is() {
    let turned = DMat4::from_rotation_y(std::f64::consts::FRAC_PI_2);
    let plan = StreamedCells {
        settings: StreamingSettings::DEFAULT,
        frames: vec![Frame {
            id: "planet".into(),
            within: 0,
            at: DMat4::from_translation(DVec3::X * 1.0e6) * turned,
        }],
        layers: Vec::new(),
        kept: Vec::new(),
        cells: Vec::new(),
        units: Vec::new(),
        unit_of: Default::default(),
        classes: Default::default(),
        names: Default::default(),
        gone: Default::default(),
        far: None,
        missing: None,
        store: None,
    };
    let grid = LevelGrid::new(&plan, None);
    let solid = Box3 {
        min: [10.0, 0.0, 0.0],
        max: [20.0, 1.0, 2.0],
    };
    assert_eq!(grid.in_world(0, solid), solid, "the level's own");
    // Its x is the world's -z, and its z the world's x.
    let there = grid.in_world(1, solid);
    let wanted = Box3 {
        min: [1.0e6, 0.0, -20.0],
        max: [1.0e6 + 2.0, 1.0, -10.0],
    };
    assert!(
        there.grown(1.0e-6).has(wanted) && wanted.grown(1.0e-6).has(there),
        "{there:?}"
    );
}

/// A body over a planet that flies and turns waits at its place on the planet.
/// It is told to wait wherever the planet has taken that, and not where it was.
#[test]
fn a_body_waits_on_ground_that_moves_where_that_goes() {
    const STEP: Duration = Duration::from_millis(16);
    let at = |tick: u32| {
        let seconds = f64::from(tick) * STEP.as_secs_f64();
        let to = DVec3::new(1.0e6 + 30_000.0 * seconds, 0.0, 4_000.0 * seconds);
        DMat4::from_translation(to) * DMat4::from_rotation_y(0.05 * seconds)
    };
    let planet = Frame {
        id: "planet".into(),
        within: 0,
        at: at(0),
    };
    let (mut streaming, let_read) = floors_in(vec![planet], false);
    let mut world = World::new();
    let named = SpawnObject::new("planet").with_id("planet");
    let planet = world.spawn_object(named).unwrap();
    let body = world.spawn();
    let on_planet = DVec3::new(place(3), 10.0, 5.0);

    let mut go = |world: &mut World, tick: u32| {
        let now = at(tick);
        let (_, turn, to) = now.to_scale_rotation_translation();
        let (y, x, z) = turn.to_euler(glam::EulerRot::YXZ);
        {
            let mut placed = world.get_mut::<Transform>(planet).unwrap();
            let placed = placed.get_mut();
            placed.position = to.to_array();
            placed.rotation = [x, y, z].map(|angle| angle.to_degrees() as f32);
        }
        // Whoever moves it takes it along with the planet.
        let here = now.transform_point3(on_planet);
        let before = at(tick.saturating_sub(1)).transform_point3(on_planet);
        let falls = StreamingBody {
            position: here.to_array(),
            velocity: ((here - before) / STEP.as_secs_f64()).to_array(),
            radius: 1.0,
        };
        world.insert(body, Falls(falls));
        streaming.follow_frames(world, STEP);
        streaming.follow_bodies(world);
        streaming.secure_bodies(world);
        let _ = streaming.step(world, &AWAY, Duration::ZERO);
        streaming.hold_bodies(world);
        here
    };
    let first = go(&mut world, 1);
    assert!(waits_around(&world, first));
    // Who holds the body takes it along with the planet, so it has to know.
    let source = awaited(&world);
    let mut coming = Vec::new();
    source.all_coming(&mut coming);
    assert!(!coming.is_empty());
    let with = |place| source.comes_with(place) == Some(planet);
    assert!(coming.iter().all(with), "it goes with the planet");
    let mut spaces = Vec::new();
    source.spaces(&mut spaces);
    let [(object, to)] = spaces[..] else {
        panic!("one planet: {spaces:?}");
    };
    assert_eq!(object, planet);
    assert!(to.position.distance(at(1).w_axis.truncate()) < 1.0e-3);
    for tick in 2..60 {
        let here = go(&mut world, tick);
        assert!(waits_around(&world, here), "left behind in tick {tick}");
        // Also until the next tick, when physics steps it.
        let next = at(tick + 1).transform_point3(on_planet);
        assert!(waits_around(&world, next), "on its way in tick {tick}");
    }
    assert!(!waits_around(&world, first), "nothing is there any more");

    let_read.send(()).unwrap();
    let started = Instant::now();
    for tick in 60.. {
        let here = go(&mut world, tick);
        if !waits_around(&world, here) {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "it waits on");
        std::thread::yield_now();
    }
    assert!(has(&world, 3), "it has its ground");
}
