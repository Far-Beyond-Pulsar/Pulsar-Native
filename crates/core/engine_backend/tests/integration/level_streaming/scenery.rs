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
        object("near", 30.0, None, bush()),
    ]
}

/// Those of [`at_80_metres`] that any choice brings in.
const OTHERS: [&str; 7] = [
    "block",
    "floor",
    "its_floor",
    "near",
    "over_floor",
    "solid_bush",
    "with_data",
];

#[test]
fn a_shorter_distance_leaves_out_scenery_and_nothing_else() {
    for load in WAYS {
        let (mut world, cells) = load(at_80_metres());
        let mut streaming = LevelStreaming::new(cells.unwrap());
        streaming.set_scenery_distance(0.5);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), OTHERS);
        go(&mut streaming, &mut world, 50.0);
        assert_eq!(ids(&world).len(), 10, "nearer, all of it is there");
    }
}

#[test]
fn a_level_starts_with_scenery_as_far_as_the_rest() {
    let (mut world, cells) = load(at_80_metres());
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world).len(), 10);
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
    assert_eq!(ids(&world).len(), 10);
    // Never none of it, nor further than the level says.
    streaming.set_scenery_distance(0.0);
    go(&mut streaming, &mut world, 75.0);
    assert!(has(&world, "bush"));
    streaming.set_scenery_distance(f64::NAN);
    go(&mut streaming, &mut world, 0.0);
    assert!(has(&world, "bush"));
}

/// Two machines that chose differently speak of the same cells.
#[test]
fn a_level_is_divided_the_same_whatever_is_chosen() {
    let loaded = |part: f64| {
        let (mut world, cells) = load(at_80_metres());
        let mut streaming = LevelStreaming::new(cells.unwrap());
        streaming.set_scenery_distance(part);
        go(&mut streaming, &mut world, 75.0);
        let mut cells: Vec<_> = streaming.changes().loaded;
        cells.sort_by_key(|cell| cell.id);
        let all = streaming.cells().1;
        (
            all,
            cells.into_iter().map(|cell| cell.id).collect::<Vec<_>>(),
        )
    };
    assert_eq!(loaded(0.5), loaded(1.0));
}
