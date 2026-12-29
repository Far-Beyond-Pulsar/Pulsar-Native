//! Unloading a layer: what play changed in it is forgotten.

use engine_backend::scene::SpawnObject;

use super::*;

fn height(world: &World, id: &str) -> f64 {
    let entity = world.entity_for(id).expect("in the world");
    world.get::<Transform>(entity).unwrap().load().position[1]
}

fn lift(world: &mut World, id: &str) {
    let entity = world.entity_for(id).expect("in the world");
    let mut transform = world.get_mut::<Transform>(entity).unwrap();
    transform.get_mut().position[1] = 700.0;
}

fn destroy(world: &mut World, id: &str) {
    let entity = world.entity_for(id).expect("in the world");
    world.despawn_tree(entity);
}

/// Turned off and on again a layer has what play changed, and unloaded and
/// turned on again it is as the level has it, wherever its cells were read from.
#[test]
fn an_unloaded_layer_comes_back_as_the_level_has_it() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            object("house", 0.0, None, block(1.0)),
            in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
            in_layer(object("fire", 2.0, None, block(1.0)), "quest"),
            in_layer(object("far", 5000.0, None, block(1.0)), "quest"),
        ]);
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        go(&mut streaming, &mut world, 0.0);
        lift(&mut world, "house");
        lift(&mut world, "tent");
        destroy(&mut world, "fire");

        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(streaming.changed_out().len(), 1);
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["house", "tent"]);
        assert_eq!(height(&world, "tent"), 700.0);

        assert!(layers::unload(&world, "quest"));
        assert!(!layers::unload(&world, "autumn"), "there is none");
        assert!(!layers::is_ready(&world, "quest"));
        go(&mut streaming, &mut world, 0.0);
        assert!(layers::is_ready(&world, "quest") && !layers::is_on(&world, "quest"));
        assert_eq!(ids(&world), ["house"]);
        assert_eq!(streaming.changed_out().len(), 0);
        assert!(streaming.is_streamed_out("fire"), "it is not destroyed");
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "house", "tent"]);
        assert_eq!(height(&world, "tent"), 0.0);
        assert_eq!(height(&world, "house"), 700.0, "it is in no layer");

        // One that was off, and changed before.
        lift(&mut world, "tent");
        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        layers::unload(&world, "quest");
        go(&mut streaming, &mut world, 0.0);
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(height(&world, "tent"), 0.0);
    }
}

/// Both are asked for before the streaming looks: a quest that begins anew.
#[test]
fn a_layer_can_be_unloaded_and_turned_on_at_once() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
            in_layer(object("fire", 2.0, None, block(1.0)), "quest"),
            object("house", 5000.0, None, block(1.0)),
        ]);
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        go(&mut streaming, &mut world, 0.0);
        let again = |world: &World| {
            assert!(layers::unload(world, "quest"));
            assert!(layers::set_on(world, "quest", true));
        };
        lift(&mut world, "tent");
        destroy(&mut world, "fire");
        again(&world);
        assert!(!layers::is_ready(&world, "quest"));
        go(&mut streaming, &mut world, 0.0);
        assert!(layers::is_ready(&world, "quest"));
        assert_eq!(ids(&world), ["fire", "tent"]);
        assert_eq!(height(&world, "tent"), 0.0);

        // Nothing says that no script holds it: it stayed when everyone left.
        lift(&mut world, "tent");
        go(&mut streaming, &mut world, 5000.0);
        assert_eq!(ids(&world), ["house", "tent"]);
        again(&world);
        go(&mut streaming, &mut world, 5000.0);
        assert_eq!(ids(&world), ["house"]);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(height(&world, "tent"), 0.0);
    }
}

/// With no time to spare it takes many steps, and in none of them does anyone
/// take what is to be forgotten for what play left there. What is needed before
/// is brought in again at once, and is not taken out a second time.
#[test]
fn a_layer_is_unloaded_bit_by_bit() {
    let tents = (0..5).map(|n| object(&format!("t{n}"), f64::from(n), None, block(1.0)));
    let (mut world, cells) = load(tents.map(|tent| in_layer(tent, "quest")).collect());
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    let all = ["t0", "t1", "t2", "t3", "t4"];
    for id in all {
        lift(&mut world, id);
    }
    layers::unload(&world, "quest");
    layers::set_on(&world, "quest", true);
    assert!(!streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO));
    assert!(streaming.is_to_be_forgotten("t4") && streaming.has_to_forget());

    assert!(streaming.keep(&mut world, "t4"));
    assert_eq!(height(&world, "t4"), 0.0);
    let kept = world.entity_for("t4");
    let mut steps = 0;
    while !streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO) {
        for id in all.iter().filter(|id| world.entity_for(id).is_some()) {
            assert!(streaming.is_to_be_forgotten(id) || height(&world, id) == 0.0);
        }
        steps += 1;
        assert!(steps < 1000, "it never ends");
    }
    assert_eq!(ids(&world), all);
    assert!(all.iter().all(|id| height(&world, id) == 0.0));
    assert_eq!(world.entity_for("t4"), kept);
    assert!(!streaming.has_to_forget());
}

fn come(world: &mut World, id: &str) {
    let guest = SpawnObject::new(id).with_id(id);
    world.spawn_object(guest).expect("it is not there");
    lift(world, id);
}

/// An object leaves for another server when its layer is on its way out already.
/// The layer does not bring it back, and leaves it alone once it is here again.
#[test]
fn what_went_elsewhere_is_not_brought_back() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
            in_layer(object("fire", 2.0, None, block(1.0)), "quest"),
        ]);
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        go(&mut streaming, &mut world, 0.0);
        let again = |world: &World| {
            assert!(layers::unload(world, "quest"));
            assert!(layers::set_on(world, "quest", true));
        };
        again(&world);
        assert!(!streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO));
        assert!(streaming.is_to_be_forgotten("fire"));
        destroy(&mut world, "fire");
        streaming.went_elsewhere("fire".into());
        assert!(!streaming.is_to_be_forgotten("fire") && !streaming.is_streamed_out("fire"));
        assert!(streaming.is_to_be_forgotten("tent"));
        let unloaded = streaming.take_unloaded().expect("a layer was");
        assert!(unloaded.objects.contains("tent") && !unloaded.objects.contains("fire"));
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["tent"]);
        let (here, elsewhere) = streaming.objects_of_layer("quest");
        assert_eq!(
            (here, elsewhere),
            (vec!["tent".into()], vec!["fire".into()])
        );

        come(&mut world, "fire");
        again(&world);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "tent"]);
        assert_eq!(height(&world, "fire"), 700.0);
        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire"]);
    }
}

/// A player comes back with an object of a layer that is off. When the layer is
/// turned on, the rest of it comes in.
#[test]
fn what_is_here_already_does_not_come_in_a_second_time() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
            in_layer(object("fire", 2.0, None, block(1.0)), "quest"),
        ]);
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), [""; 0]);
        come(&mut world, "fire");
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "tent"]);
        assert_eq!(height(&world, "fire"), 700.0);
    }
}

/// Whoever hears that a layer was unloaded, and that something of it was
/// destroyed after that, does not have that again: also when nothing of the layer
/// went out yet, and when it had been destroyed before too.
#[test]
fn what_is_destroyed_right_after_an_unload_does_not_come_back() {
    for load in WAYS {
        for before in [false, true] {
            let (mut world, cells) = load(vec![
                in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
                in_layer(object("fire", 2.0, None, block(1.0)), "quest"),
            ]);
            let cells = cells.unwrap();
            layers::begin(&world, cells.layers(), &json!({}), Default::default());
            let mut streaming = LevelStreaming::new(cells);
            go(&mut streaming, &mut world, 0.0);
            if before {
                destroy(&mut world, "fire");
            }
            assert!(layers::unload(&world, "quest"));
            assert!(layers::set_on(&world, "quest", true));
            if !before {
                destroy(&mut world, "fire");
            }
            streaming.destroy(&world, "fire");
            go(&mut streaming, &mut world, 0.0);
            assert_eq!(ids(&world), ["tent"], "{before}");
        }
    }
}

/// What play put under something else, as what a player carries, stays when its
/// layer is turned off. Unloading the layer takes it away, and it is where the
/// level has it when the layer is on again.
#[test]
fn an_unloaded_layer_takes_what_is_carried() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            object("house", 0.0, None, block(1.0)),
            in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
            in_layer(object("fire", 2.0, None, block(1.0)), "quest"),
        ]);
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        go(&mut streaming, &mut world, 0.0);
        lift(&mut world, "tent");
        let (house, tent) = (world.entity_for("house"), world.entity_for("tent"));
        world.reparent(tent.unwrap(), house).unwrap();
        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["house", "tent"]);
        assert_eq!(world.parent_of(tent.unwrap()), house);

        layers::unload(&world, "quest");
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["house"]);
        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "house", "tent"]);
        assert_eq!(world.parent_of(world.entity_for("tent").unwrap()), None);
        assert_eq!(height(&world, "tent"), 0.0);
    }
}

/// No layer takes out what does not stream, so unloading one does not reset it.
#[test]
fn what_does_not_stream_is_not_reset() {
    let (mut world, cells) = load(vec![
        in_layer(object("door", 0.0, None, undeclared("")), "quest"),
        in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
    ]);
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    lift(&mut world, "door");
    lift(&mut world, "tent");
    layers::unload(&world, "quest");
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["door"]);
    layers::set_on(&world, "quest", true);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(height(&world, "door"), 700.0);
    assert_eq!(height(&world, "tent"), 0.0);
}

/// As when the layer is turned off: with it would go what is not the level's.
#[test]
fn what_has_something_of_plays_under_it_stays() {
    let (mut world, cells) = load(vec![
        in_layer(object("tent", 0.0, None, block(1.0)), "quest"),
        in_layer(object("fire", 1.0, None, block(1.0)), "quest"),
    ]);
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    lift(&mut world, "tent");
    let tent = world.entity_for("tent");
    let guest = SpawnObject::new("guest").with_id("guest");
    world.spawn_object(guest.with_parent(tent)).unwrap();
    layers::unload(&world, "quest");
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["guest", "tent"]);
    layers::set_on(&world, "quest", true);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["fire", "guest", "tent"]);
    assert_eq!(height(&world, "tent"), 700.0);
}

/// Unload the layer `quest` and turn it on again.
fn anew(world: &World) {
    assert!(layers::unload(world, "quest"));
    assert!(layers::set_on(world, "quest", true));
}

fn begin(world: &World, cells: StreamedCells) -> LevelStreaming {
    layers::begin(world, cells.layers(), &json!({}), Default::default());
    LevelStreaming::new(cells)
}

/// A script holds what play changed, so it waits in the world although its cell
/// is out. The cell is read again for it to leave, and nothing of it is kept.
#[test]
fn what_waits_for_a_script_goes_with_an_unloaded_layer() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            in_layer(object("tent", 0.0, None, block(1.0)), "quest"),
            in_layer(object("fire", 1.0, None, block(1.0)), "quest"),
        ]);
        let mut streaming = begin(&world, cells.unwrap());
        streaming.let_changed_leave();
        hold(&mut streaming).lock().unwrap().push("tent");
        go(&mut streaming, &mut world, 0.0);
        lift(&mut world, "tent");
        go(&mut streaming, &mut world, 5000.0);
        assert_eq!(ids(&world), ["tent"], "held");

        anew(&world);
        go(&mut streaming, &mut world, 5000.0);
        assert!(ids(&world).is_empty());
        assert!(layers::is_ready(&world, "quest") && !streaming.has_to_forget());
        assert!(streaming.changed_out().is_empty());
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["fire", "tent"]);
        assert_eq!(height(&world, "tent"), 0.0);
    }
}

/// Play destroys the top of a tree that is coming in, and the layer is unloaded
/// before the rest finds nothing to hang under.
#[test]
fn what_was_destroyed_on_its_way_in_comes_back_with_its_layer() {
    let mut objects = vec![in_layer(object("tree", 0.0, None, block(1.0)), "quest")];
    let leaf = |n: u32| object(&format!("leaf{n}"), 0.0, Some("tree"), block(1.0));
    objects.extend((0..4).map(leaf));
    let (mut world, cells) = load(objects);
    let mut streaming = begin(&world, cells.unwrap());
    for _ in 0..1000 {
        if has(&world, "leaf0") {
            break;
        }
        assert!(!streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO));
    }
    assert!(has(&world, "leaf0") && !has(&world, "leaf3"));
    destroy(&mut world, "tree");
    anew(&world);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["leaf0", "leaf1", "leaf2", "leaf3", "tree"]);
    assert!(streaming.changes().failed.is_empty());
}
