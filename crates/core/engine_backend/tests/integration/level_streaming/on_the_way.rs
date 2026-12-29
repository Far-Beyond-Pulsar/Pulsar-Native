//! What happens while something is on the move or on its way in or out.

use super::*;
use engine_backend::scene::SpawnObject;

/// A viewer on a planet that flies along sees as far as one at rest, and what
/// is ahead of them when they run over its ground.
#[test]
fn a_viewer_on_a_moving_planet_looks_ahead_over_its_ground() {
    const DT: Duration = Duration::from_millis(16);
    const SPEED: f64 = 30_000.0;
    const START: f64 = 1.0e9;
    let (mut world, mut streaming) = planet(START);
    let viewer = carry(&mut world, START, 1000.0);
    streaming.follow_frames(&world, Duration::ZERO);
    assert!(streaming.step(&mut world, &[viewer], Duration::MAX));
    let at_rest = ids(&world);
    assert!(has(&world, "n100") && !has(&world, "n125"));

    let x = START + SPEED * DT.as_secs_f64();
    let position = carry(&mut world, x, 1000.0);
    let ahead = carry(&mut world, x, 1001.0);
    streaming.follow_frames(&world, DT);
    // What a viewer that runs `pace` metres a second over the ground wants.
    let run = |pace: f64| {
        let mut velocity = [0, 1, 2].map(|axis| (ahead[axis] - position[axis]) * pace);
        velocity[0] += SPEED;
        StreamingSource {
            velocity,
            ..StreamingSource::at(position)
        }
    };
    assert!(streaming.step(&mut world, &[run(0.0)], Duration::MAX));
    assert_eq!(ids(&world), at_rest);
    assert!(streaming.step(&mut world, &[run(100.0)], Duration::MAX));
    assert!(has(&world, "n125") && !has(&world, "n145"));
}

/// Who rides a train sees what the train comes to.
#[test]
fn a_viewer_on_a_small_moving_space_looks_ahead_in_the_level() {
    const DT: Duration = Duration::from_millis(16);
    let mut train = object("train", 0.0, None, undeclared(""));
    train["props"] = json!({"rigid_frame": true});
    let mut objects = vec![train, object("seat", 1.0, Some("train"), block(1.0))];
    objects.extend((0..50).map(|n| {
        let id = format!("b{n:02}");
        object(&id, f64::from(n) * 10.0, None, block(1.0))
    }));
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.follow_frames(&world, Duration::ZERO);
    go(&mut streaming, &mut world, 0.0);
    assert!(has(&world, "seat") && !has(&world, "b18"));

    let train = world.entity_for("train").unwrap();
    let moved = world
        .shared_view()
        .update::<Transform>(train, |value| value.position[0] = 1.6);
    moved.unwrap();
    streaming.follow_frames(&world, DT);
    let rider = StreamingSource {
        velocity: [100.0, 0.0, 0.0],
        ..StreamingSource::at([1.6, 0.0, 0.0])
    };
    assert!(streaming.step(&mut world, &[rider], Duration::MAX));
    assert!(has(&world, "seat") && has(&world, "b18"));
}

/// The layer `quest` with `tent` in it, and `fire`, which has no place.
fn quest(load: Load) -> (World, LevelStreaming) {
    let (world, cells) = load(vec![
        object("house", 0.0, None, block(1.0)),
        in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
        in_layer(object("fire", 2.0, None, passive()), "quest"),
    ]);
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    (world, LevelStreaming::new(cells))
}

/// It says nothing of how far it matters.
fn passive() -> Value {
    json!([{"class_name": "StreamingPassive", "data": {"target": ""}}])
}

/// What stays in the world goes with its layer, but not before its cell does:
/// nobody would bring it back when the layer is on again in the next tick.
#[test]
fn a_layer_that_is_off_for_a_tick_loses_nothing() {
    for load in WAYS {
        let (mut world, mut streaming) = quest(load);
        go(&mut streaming, &mut world, 0.0);
        assert!(streaming.keep(&mut world, "tent"));
        assert!(streaming.keep(&mut world, "fire"));

        layers::set_on(&world, "quest", false);
        assert!(!streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO));
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "house", "tent"]);

        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["house"]);
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "house", "tent"]);
    }
}

/// A server turns a layer on and speaks of an object in it, both between two
/// steps: that object is the level's own.
#[test]
fn an_object_of_a_layer_that_was_just_turned_on_can_be_kept() {
    for load in WAYS {
        let (mut world, mut streaming) = quest(load);
        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        assert!(!streaming.keep(&mut world, "fire"), "its layer is off");

        layers::set_on(&world, "quest", true);
        assert!(streaming.keep(&mut world, "fire"));
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "house", "tent"]);
        assert!(streaming.changes().failed.is_empty());
    }
}

/// Someone else made an object of a layer while it was off here. The rest of
/// its cell comes in all the same when the layer is turned on.
#[test]
fn a_copy_of_an_object_does_not_keep_its_cell_out() {
    let mark = |id: &str| in_layer(object(id, 0.0, None, passive()), "quest");
    let (mut world, cells) = load(vec![mark("copied"), mark("other")]);
    let cells = cells.unwrap();
    assert_eq!(cells.len(), 1);
    let settings = json!({"layers_off_at_start": "quest"});
    layers::begin(&world, cells.layers(), &settings, Default::default());
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    let copy = world.spawn_object(SpawnObject::new("copy").with_id("copied"));
    let copy = copy.unwrap();

    layers::set_on(&world, "quest", true);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["copied", "other"]);
    assert_eq!(world.entity_for("copied"), Some(copy));
    assert!(streaming.changes().failed.is_empty());
}

/// Bring the cells around the start in one unit of work at a time until the
/// object `id` is in the world.
fn load_until(streaming: &mut LevelStreaming, world: &mut World, id: &str) {
    for _ in 0..1000 {
        if has(world, id) {
            return;
        }
        assert!(!streaming.step(world, &[[0.0; 3]], Duration::ZERO));
    }
    panic!("{id} never came");
}

/// A server destroys an object that is about to come in here.
#[test]
fn what_is_destroyed_while_its_cell_comes_in_does_not_come() {
    let row = |n: u32| object(&format!("o{n}"), f64::from(n), None, block(0.1));
    let (mut world, cells) = load((0..5).map(row).collect());
    let mut streaming = LevelStreaming::new(cells.unwrap());
    load_until(&mut streaming, &mut world, "o1");
    assert!(!has(&world, "o3"));
    streaming.destroy(&world, "o3");
    for x in [0.0, 5000.0, 0.0] {
        go(&mut streaming, &mut world, x);
        assert!(!has(&world, "o3"), "at {x}");
    }
    assert_eq!(ids(&world), ["o0", "o1", "o2", "o4"]);
    assert!(!streaming.is_streamed_out("o3"));
}

/// Play destroys an object before what hangs under it is in.
#[test]
fn a_cell_comes_in_without_the_tree_that_was_destroyed_on_the_way() {
    let mut objects = vec![
        object("before", 0.0, None, block(1.0)),
        object("tree", 1.0, None, block(1.0)),
    ];
    let leaf = |n: u32| object(&format!("leaf{n}"), 0.0, Some("tree"), block(1.0));
    objects.extend((0..4).map(leaf));
    objects.push(object("after", 2.0, None, block(1.0)));
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    load_until(&mut streaming, &mut world, "leaf0");
    assert!(!has(&world, "leaf3"));
    let tree = world.entity_for("tree").unwrap();
    world.despawn_tree(tree);
    for _ in 0..2 {
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["after", "before"]);
        assert!(streaming.changes().failed.is_empty());
        go(&mut streaming, &mut world, 5000.0);
    }
}

/// Its components cannot be read, so nothing of it is in the world.
#[test]
fn an_object_that_cannot_be_kept_leaves_nothing_behind() {
    let broken = json!([{"class_name": "StreamingPassive", "data": {"target": 5}}]);
    // Not validated: that would refuse the level.
    let mut prepared = prepare(vec![
        in_layer(object("broken", 0.0, None, broken), "quest"),
        object("house", 0.0, None, block(1.0)),
    ]);
    let cells = prepared.split_for_streaming(&Default::default()).unwrap();
    assert_eq!(cells.objects(), 2);
    let mut world = World::new();
    RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
    let mut streaming = LevelStreaming::new(cells);
    assert!(!streaming.keep(&mut world, "broken"));
    assert!(ids(&world).is_empty());
}

/// Someone else made one object of a tree while its layer was off here. The
/// rest of the tree comes in, and what is under that object hangs there.
#[test]
fn a_copy_does_not_keep_the_rest_of_its_tree_out() {
    let part = |id: &str, parent| in_layer(object(id, 1.0, parent, passive()), "quest");
    for load in WAYS {
        for copied in ["cart", "wheel"] {
            let (mut world, cells) = load(vec![
                part("cart", None),
                part("wheel", Some("cart")),
                part("load", Some("cart")),
            ]);
            let cells = cells.unwrap();
            let settings = json!({"layers_off_at_start": "quest"});
            layers::begin(&world, cells.layers(), &settings, Default::default());
            let mut streaming = LevelStreaming::new(cells);
            go(&mut streaming, &mut world, 0.0);
            let copy = world.spawn_object(SpawnObject::new("copy").with_id(copied));
            let copy = copy.unwrap();

            layers::set_on(&world, "quest", true);
            assert!(streaming.keep(&mut world, "load"), "beside {copied}");
            go(&mut streaming, &mut world, 0.0);
            assert_eq!(ids(&world), ["cart", "load", "wheel"], "beside {copied}");
            assert_eq!(world.entity_for(copied), Some(copy));
            let load = world.entity_for("load").unwrap();
            assert_eq!(world.parent_of(load), world.entity_for("cart"));
            assert!(streaming.changes().failed.is_empty());
        }
    }
}

/// A server destroys an object that is out here, and makes one of the same id.
#[test]
fn what_was_made_anew_does_not_keep_the_rest_of_its_tree_out() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            object("cart", 0.0, None, block(1.0)),
            object("wheel", 1.0, Some("cart"), block(1.0)),
            object("load", 1.0, Some("cart"), block(1.0)),
        ]);
        let mut streaming = LevelStreaming::new(cells.unwrap());
        go(&mut streaming, &mut world, 5000.0);
        streaming.destroy(&world, "wheel");
        assert!(!streaming.keep(&mut world, "wheel"));
        let anew = world.spawn_object(SpawnObject::new("anew").with_id("wheel"));
        let anew = anew.unwrap();
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["cart", "load", "wheel"]);
        assert_eq!(world.entity_for("wheel"), Some(anew));
    }
}

/// The layer goes off while its cell comes in, and then the cell fails. It never
/// leaves, so it cannot take out what stayed of it.
#[test]
fn what_stays_goes_with_its_layer_when_its_cell_fails() {
    let broken = json!([{"class_name": "StreamingPassive", "data": {"target": 5}}]);
    let mark = |id: &str, components| in_layer(object(id, 0.0, None, components), "quest");
    // Not validated: that would refuse the level.
    let mut prepared = prepare(vec![
        mark("kept", passive()),
        mark("one", passive()),
        mark("two", passive()),
        mark("broken", broken),
    ]);
    let cells = prepared.split_for_streaming(&Default::default()).unwrap();
    let mut world = World::new();
    RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    assert!(streaming.keep(&mut world, "kept"));
    load_until(&mut streaming, &mut world, "one");
    assert!(!has(&world, "broken"), "the cell is on its way in");

    layers::set_on(&world, "quest", false);
    go(&mut streaming, &mut world, 0.0);
    assert!(ids(&world).is_empty());
}
