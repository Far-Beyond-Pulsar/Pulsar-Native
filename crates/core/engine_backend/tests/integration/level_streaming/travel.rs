//! Who travels: over the edges of cells, back again, and the same way twice.

use super::*;

use engine_backend::scene::level_streaming::events::CellInfo;

/// The entities with the id `id`: a world has one at most.
fn all_with_id(world: &World, id: &str) -> usize {
    let ids = world.query::<&engine_backend::scene::StableId>();
    ids.filter(|(_, stable)| stable.0 == id).count()
}

fn put(world: &mut World, id: &str, x: f64) {
    let object = world.entity_for(id).unwrap();
    let mut transform = world.get_mut::<Transform>(object).unwrap();
    transform.get_mut().position[0] = x;
}

/// Something that play moves over the edges of cells is one object, the same
/// one, wherever it and the viewer go: the cell it was in comes and goes without
/// it.
#[test]
fn an_object_that_goes_from_cell_to_cell_is_one_object() {
    for (way, load) in WAYS.into_iter().enumerate() {
        for changed_leaves in [false, true] {
            let what = format!("way {way}, changes leave: {changed_leaves}");
            let mut objects: Vec<Value> = (0..60)
                .map(|n| object(&format!("o{n:02}"), f64::from(n) * 10.0, None, block(1.0)))
                .collect();
            objects.push(object("cart", 2.0, None, block(1.0)));
            objects.push(object("load", 1.0, Some("cart"), block(1.0)));
            let (mut world, cells) = load(objects);
            let mut streaming = LevelStreaming::new(cells.unwrap());
            if changed_leaves {
                streaming.let_changed_leave();
            }
            go(&mut streaming, &mut world, 0.0);
            let cart = world.entity_for("cart").unwrap();
            let on_it = world.entity_for("load").unwrap();
            let parts = [cart, on_it].map(|it| attachments::instances(&world, it));

            // With the viewer, a cell at a time, there and back.
            let there = (0..=50).map(f64::from);
            let back = (0..50).rev().map(f64::from);
            for x in there.chain(back).map(|n| 2.0 + n * 10.0) {
                put(&mut world, "cart", x);
                go(&mut streaming, &mut world, x);
                assert_eq!(world.entity_for("cart"), Some(cart), "{what}, at {x}");
                assert_eq!(world.entity_for("load"), Some(on_it), "{what}, at {x}");
                for id in ["cart", "load"] {
                    assert_eq!(all_with_id(&world, id), 1, "{what}, {id} at {x}");
                    assert!(!streaming.is_streamed_out(id), "{what}, {id} at {x}");
                }
                let now = [cart, on_it].map(|it| attachments::instances(&world, it));
                assert_eq!(now, parts, "{what}, at {x}");
            }

            // Left alone in a cell that is not its own, which goes and comes
            // back, and so does the one it came from.
            put(&mut world, "cart", 402.0);
            for viewer in [0.0, 5000.0, 400.0, 0.0, 5000.0, 0.0] {
                go(&mut streaming, &mut world, viewer);
                let (count, out) = (
                    all_with_id(&world, "cart"),
                    streaming.is_streamed_out("cart"),
                );
                assert_eq!(count + usize::from(out), 1, "{what}, seen from {viewer}");
                let failed = streaming.changes().failed;
                assert!(failed.is_empty(), "{what}, {failed:?}");
            }
            go(&mut streaming, &mut world, 400.0);
            let cart = world.entity_for("cart").expect("near it again");
            let place = world.get::<Transform>(cart).unwrap().load().position[0];
            assert_eq!(place, 402.0, "{what}");
            let on_it = world.entity_for("load").unwrap();
            assert_eq!(world.parent_of(on_it), Some(cart), "{what}");
        }
    }
}

/// `o000` to `o199`, 10 m apart.
fn long_row() -> Vec<Value> {
    (0..200)
        .map(|n| object(&format!("o{n:03}"), f64::from(n) * 10.0, None, block(1.0)))
        .collect()
}

fn runner(x: f64, speed: f64) -> [StreamingSource; 1] {
    [StreamingSource {
        velocity: [speed, 0.0, 0.0],
        ..StreamingSource::at([x, 0.0, 0.0])
    }]
}

/// What lay ahead of a viewer that turns back is not brought in any more, also
/// when it was asked for: what lies on the way back is.
#[test]
fn who_turns_back_leaves_what_was_ahead() {
    for (way, load) in WAYS.into_iter().enumerate() {
        let (mut world, cells) = load(long_row());
        let mut streaming = LevelStreaming::new(cells.unwrap());
        go(&mut streaming, &mut world, 1000.0);
        streaming.changes();
        let ahead = |cell: &CellInfo| cell.min[0] > 1115.0;
        let behind = |cell: &CellInfo| cell.max[0] < 885.0;

        // On the way there: the cells ahead are wanted, and one is in or read.
        let there = runner(1000.0, 200.0);
        for _ in 0..2 {
            let _ = streaming.step(&mut world, &there, Duration::ZERO);
        }
        assert!(!streaming.is_settled(&there), "way {way}: more is ahead");
        let began = streaming.changes().loaded;
        assert!(began.len() <= 2 && !began.iter().any(behind), "way {way}");

        let back = runner(1000.0, -200.0);
        assert!(!streaming.is_settled(&back), "way {way}");
        assert!(streaming.step(&mut world, &back, Duration::MAX));
        let changes = streaming.changes();
        assert!(!changes.loaded.iter().any(ahead), "way {way}: {changes:?}");
        assert!(changes.loaded.iter().any(behind), "way {way}: {changes:?}");
        assert!(changes.failed.is_empty(), "way {way}");
        // Nothing that was asked for in vain stays in memory.
        if way > 0 {
            assert_eq!(streaming.cells_in_memory(), streaming.cells().0);
        }

        // To and fro at every step: it ends where it ends.
        for turn in 0..50 {
            let speed = if turn % 2 == 0 { 200.0 } else { -200.0 };
            let _ = streaming.step(&mut world, &runner(1000.0, speed), Duration::ZERO);
        }
        go(&mut streaming, &mut world, 1000.0);
        let here = ids(&world);
        let all_once = here.windows(2).all(|two| two[0] != two[1]);
        assert!(all_once && has(&world, "o100"), "way {way}: {here:?}");
        assert!(!has(&world, "o080") && !has(&world, "o120"), "way {way}");
    }
}

/// What became of one step: `+` came in, `-` went, `!` failed, and where.
fn told(streaming: &mut LevelStreaming) -> Vec<String> {
    let changes = streaming.changes();
    let kinds = [
        ('+', changes.loaded),
        ('-', changes.unloaded),
        ('!', changes.failed),
    ];
    let of = |(sign, cells): (char, Vec<CellInfo>)| {
        cells
            .into_iter()
            .map(move |cell| format!("{sign}{}", cell.min[0].round()))
    };
    kinds.into_iter().flat_map(of).collect()
}

/// A way through the level: walks, a turn, a jump and a stop.
fn journey() -> Vec<[StreamingSource; 1]> {
    let walk = (0..40).map(|n| runner(f64::from(n) * 10.0, 100.0));
    let back = (0..20).map(|n| runner(400.0 - f64::from(n) * 10.0, -100.0));
    let jump = (0..40).map(|n| runner(1500.0 + f64::from(n) * 5.0, 50.0));
    let stop = (0..200).map(|_| runner(300.0, 0.0));
    walk.chain(back).chain(jump).chain(stop).collect()
}

/// The same way through the same level asks for the same cells in the same
/// order, one unit of work at a time, and what cannot be brought in fails at the
/// same moments.
#[test]
fn the_same_way_again_brings_the_same_in_the_same_order() {
    let travel = || {
        let broken = json!([{"class_name": "StreamingPassive", "data": {"target": 5}}]);
        let mut objects = long_row();
        for n in [12, 33, 155] {
            // Beside a block, which says where it is.
            let id = format!("broken{n}");
            objects.push(object(&id, 0.0, Some(&format!("o{n:03}")), broken.clone()));
        }
        // Not validated: that would refuse the level.
        let mut prepared = prepare(objects);
        let cells = prepared.split_for_streaming(&Default::default()).unwrap();
        let mut world = World::new();
        RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
        let mut streaming = LevelStreaming::new(cells);
        let steps = journey().into_iter().map(|sources| {
            let _ = streaming.step(&mut world, &sources, Duration::ZERO);
            told(&mut streaming)
        });
        let steps: Vec<Vec<String>> = steps.collect();
        (steps, ids(&world))
    };
    let first = travel();
    let all: Vec<&String> = first.0.iter().flatten().collect();
    for sign in ['+', '-', '!'] {
        assert!(all.iter().any(|it| it.starts_with(sign)), "{sign}: {all:?}");
    }
    for again in 0..5 {
        let next = travel();
        for (step, (was, is)) in first.0.iter().zip(&next.0).enumerate() {
            assert_eq!(was, is, "step {step}, time {again}");
        }
        assert_eq!(first.1, next.1);
    }
}

/// The file of a packaged level is cut off while it plays: what cannot be read
/// fails, the same each time, and the rest streams on.
#[test]
fn what_cannot_be_read_fails_the_same_each_time() {
    let travel = || {
        let classes = pulsar_class::ClassRegistry::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.level");
        let level = level_of(100.0, long_row());
        let cooked = cook(level.as_bytes(), &classes).unwrap().unwrap();
        std::fs::write(&path, &level).unwrap();
        std::fs::write(cooked_path(&path), &cooked).unwrap();
        let (prepared, cells) = open_cooked(&path, &classes).unwrap().unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(cooked_path(&path))
            .unwrap();
        file.set_len(cooked.len() as u64 * 3 / 4).unwrap();
        let mut world = World::new();
        RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
        let mut streaming = LevelStreaming::new(cells);
        let mut all = Vec::new();
        for x in (0..20).chain((0..20).rev()).map(|n| f64::from(n) * 100.0) {
            // The disk decides in which order they come, so all of each stop.
            assert!(streaming.step(&mut world, &[[x, 0.0, 0.0]], Duration::MAX));
            let mut told = told(&mut streaming);
            told.sort();
            all.push((told, ids(&world)));
        }
        all
    };
    let first = travel();
    let told: Vec<&String> = first.iter().flat_map(|(told, _)| told).collect();
    let failed = told.iter().filter(|it| it.starts_with('!')).count();
    let came = told.iter().filter(|it| it.starts_with('+')).count();
    assert!(failed > 10 && came > 50, "{failed} failed, {came} came");
    // (One cell more: what leaves does so a little further off than it comes.)
    let (last, start) = (&first[39].1, &first[0].1);
    assert!(start.iter().all(|id| last.contains(id)), "{last:?}");
    assert!(last.len() <= start.len() + 2, "{last:?}");
    assert_eq!(travel(), first);
}
