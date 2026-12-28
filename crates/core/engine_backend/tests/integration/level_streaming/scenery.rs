//! What is only there to be seen, and how far from the viewer it comes in.

use super::*;

/// As [`StreamingBlock`], and only there to be seen.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingBush {
    #[property]
    pub radius: f32,
}

#[register_world_component]
impl StreamingBush {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingBush",
        reach: |value| Some(value.downcast_ref::<StreamingBush>()?.radius),
        in_metres: false,
        scenery: true,
        as_loaded: None,
    }
}

fn bush() -> Value {
    json!([{"class_name": "StreamingBush", "data": {"radius": 1.0}}])
}

fn with(mut components: Value, more: &Value) -> Value {
    let more = more.as_array().unwrap().iter().cloned();
    components.as_array_mut().unwrap().extend(more);
    components
}

/// All of it in the same place, between half the range and all of it.
fn at_80_metres() -> Vec<Value> {
    let passive = json!([{"class_name": "StreamingPassive", "data": {"target": ""}}]);
    let mut ranged = object("ranged", 80.0, None, bush());
    ranged["props"] = json!({"load_range": 100.0});
    // Its collider may be made of the deck, which comes and goes by itself.
    let mut frame = object("station", 0.0, None, floor(1.0));
    frame["props"] = json!({"rigid_frame": true});
    vec![
        object("bush", 80.0, None, bush()),
        object("hedge", 80.0, None, bush()),
        object("hedge_end", 1.0, Some("hedge"), bush()),
        object("block", 80.0, None, block(1.0)),
        object("floor", 80.0, None, floor(1.0)),
        object("solid_bush", 80.0, None, with(bush(), &floor(1.0))),
        object("over_floor", 80.0, None, bush()),
        object("its_floor", 1.0, Some("over_floor"), floor(1.0)),
        object("with_data", 80.0, None, with(bush(), &passive)),
        ranged,
        frame,
        object("deck", 80.0, Some("station"), bush()),
        object("near", 30.0, None, bush()),
    ]
}

/// Those of [`at_80_metres`] that any choice brings in.
const OTHERS: [&str; 9] = [
    "block",
    "deck",
    "floor",
    "its_floor",
    "near",
    "over_floor",
    "ranged",
    "solid_bush",
    "station",
];

/// How many [`at_80_metres`] has.
const ALL: usize = 13;

#[test]
fn a_shorter_distance_leaves_out_scenery_and_nothing_else() {
    for load in WAYS {
        let (mut world, cells) = load(at_80_metres());
        let mut streaming = LevelStreaming::new(cells.unwrap());
        streaming.set_scenery_distance(0.5);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), OTHERS);
        go(&mut streaming, &mut world, 50.0);
        assert_eq!(ids(&world).len(), ALL, "nearer, all of it is there");
    }
}

#[test]
fn a_level_starts_with_scenery_as_far_as_the_rest() {
    let (mut world, cells) = load(at_80_metres());
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world).len(), ALL);
}

#[test]
fn the_distance_may_change_while_the_level_plays() {
    let (mut world, cells) = load(at_80_metres());
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    streaming.set_scenery_distance(0.5);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), OTHERS);
    streaming.set_scenery_distance(1.0);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world).len(), ALL);
    // Never none of it.
    streaming.set_scenery_distance(0.0);
    go(&mut streaming, &mut world, 75.0);
    assert!(has(&world, "bush"));
    streaming.set_scenery_distance(f64::NAN);
    go(&mut streaming, &mut world, 0.0);
    assert!(has(&world, "bush"));
}

#[test]
fn a_longer_distance_brings_in_scenery_from_beyond_the_range() {
    let far = |id: &str, components: Value| object(id, 130.0, None, components);
    let objects = vec![far("bush", bush()), far("block", block(1.0))];
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world).len(), 0);
    streaming.set_scenery_distance(1.5);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["bush"]);
}

/// What names each other comes and goes together, so one that is no scenery
/// keeps the other from being it.
#[test]
fn objects_that_name_each_other_are_scenery_only_together() {
    let naming = |target: &str| {
        let data = json!([{"class_name": "StreamingPassive", "data": {"target": target}}]);
        with(bush(), &data)
    };
    let near_wall = |x: f64, id: &str, wall: &str| {
        let wall_of = object(wall, x, None, with(block(1.0), &naming(id)));
        [object(id, x, None, naming(wall)), wall_of]
    };
    let mut objects = near_wall(80.0, "lamp", "switch").to_vec();
    objects.push(object("a", 80.0, None, naming("b")));
    objects.push(object("b", 80.0, None, naming("a")));
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.set_scenery_distance(0.5);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["lamp", "switch"]);
}

/// What a player did to a bush is seen from as far with every setting, and is
/// not kept in memory further away than that.
#[test]
fn scenery_that_play_changed_comes_and_goes_as_far_as_the_rest() {
    let bush_at = |id: &str| object(id, 80.0, None, bush());
    let (mut world, cells) = load(vec![bush_at("cut"), bush_at("bush")]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.let_changed_leave(|_| Default::default());
    streaming.set_scenery_distance(0.5);
    go(&mut streaming, &mut world, 80.0);
    assert_eq!(ids(&world), ["bush", "cut"]);
    let cut = world.entity_for("cut").unwrap();
    let mut transform = world.get_mut::<Transform>(cut).unwrap();
    transform.get_mut().position[1] = 0.5;
    drop(transform);
    let height = |world: &World| {
        let cut = world.entity_for("cut")?;
        Some(world.get::<Transform>(cut)?.load().position[1])
    };
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(height(&world), Some(0.5));
    go(&mut streaming, &mut world, 5_000.0);
    assert_eq!(ids(&world).len(), 0);
    for x in [0.0, 80.0, 0.0] {
        go(&mut streaming, &mut world, x);
        assert_eq!(height(&world), Some(0.5), "seen from {x}");
    }
}

/// The distance is made shorter only after the bush was changed and left.
#[test]
fn scenery_that_play_changed_before_is_seen_from_as_far() {
    let (mut world, cells) = load(vec![object("cut", 80.0, None, bush())]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.let_changed_leave(|_| Default::default());
    go(&mut streaming, &mut world, 80.0);
    let cut = world.entity_for("cut").unwrap();
    let mut transform = world.get_mut::<Transform>(cut).unwrap();
    transform.get_mut().position[1] = 0.5;
    drop(transform);
    go(&mut streaming, &mut world, 5_000.0);
    assert_eq!(ids(&world).len(), 0);
    streaming.set_scenery_distance(0.5);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["cut"]);
}
