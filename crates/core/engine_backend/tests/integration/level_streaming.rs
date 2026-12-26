//! A level that streams: what stays, what comes and goes, and that nothing is
//! lost on the way.

use engine_backend::scene::level_streaming::{
    KeptGroup, KeptReason, LevelStreaming, StreamedCells, StreamingClassRegistration,
};
use engine_backend::scene::{
    PreparedLevelFile, RuntimeLevel, SceneWorldExt, Transform, Visibility,
};
use engine_class_derive::{engine_class, register_world_component};
use pulsar_scene_model::attachments;
use pulsar_scenedb::World;
use serde_json::{json, Value};
use std::time::Duration;

/// Streams, `radius` around its object. A negative one is not known.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingBlock {
    #[property]
    pub radius: f32,
}

#[register_world_component]
impl StreamingBlock {}

/// Nobody said this one may leave.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingUndeclared {
    #[property]
    pub target: String,
}

#[register_world_component]
impl StreamingUndeclared {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingBlock",
        reach: |value| {
            let radius = value.downcast_ref::<StreamingBlock>()?.radius;
            (radius >= 0.0).then_some(radius)
        },
    }
}

fn object(id: &str, x: f64, parent: Option<&str>, components: Value) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty", "parent": parent,
        "transform": {"position": [x, 0.0, 0.0], "rotation": [0.0, 30.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "visible": true, "locked": false, "props": {},
        "component_instances": components,
    })
}

fn block(radius: f32) -> Value {
    json!([{"class_name": "StreamingBlock", "data": {"radius": radius}}])
}

fn undeclared(target: &str) -> Value {
    json!([{"class_name": "StreamingUndeclared", "data": {"target": target}}])
}

/// The level's lasting part in a world, and its cells.
fn load(objects: Vec<Value>) -> (World, Option<StreamedCells>) {
    let mut prepared = prepare(objects);
    prepared.validate().unwrap();
    let cells = prepared.split_for_streaming(&Default::default());
    let mut world = World::new();
    RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
    (world, cells)
}

fn prepare(objects: Vec<Value>) -> PreparedLevelFile {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {"level_streaming": true, "streaming_cell_size": 10.0, "streaming_load_range": 100.0},
    });
    std::fs::write(&path, level.to_string()).unwrap();
    RuntimeLevel::prepare(&path, &pulsar_class::ClassRegistry::default()).unwrap()
}

fn ids(world: &World) -> Vec<String> {
    let mut ids: Vec<String> = world
        .descendants_of(None)
        .into_iter()
        .filter_map(|entity| world.stable_id_of(entity).map(str::to_owned))
        .collect();
    ids.sort();
    ids
}

fn go(streaming: &mut LevelStreaming, world: &mut World, x: f64) {
    assert!(streaming.step(world, &[[x, 0.0, 0.0]], Duration::MAX));
}

#[test]
fn only_what_is_known_to_be_safe_streams() {
    let (world, cells) = load(vec![
        object("alone", 0.0, None, block(1.0)),
        // A tree goes as a whole.
        object("tree", 20.0, None, block(1.0)),
        object("branch", 1.0, Some("tree"), block(1.0)),
        // One undeclared class keeps its whole tree.
        object("mixed", 40.0, None, block(1.0)),
        object("mixed_child", 1.0, Some("mixed"), undeclared("")),
        // Reach not known.
        object("unbounded", 60.0, None, block(-1.0)),
        // Named by an object that stays, through its child.
        object("named", 80.0, None, block(1.0)),
        object("named_child", 1.0, Some("named"), block(1.0)),
        object("namer", 0.0, None, undeclared("named_child")),
        // A mark for a script.
        object("mark", 90.0, None, json!([])),
        // A folder over a wide area: its content streams, one by one.
        object("folder", 0.0, None, json!([])),
        object("near", 5.0, Some("folder"), block(1.0)),
        object("far", 900.0, Some("folder"), block(1.0)),
        object("folder_mark", 5.0, Some("folder"), json!([])),
    ]);
    let cells = cells.expect("it streams");
    assert_eq!(cells.objects(), 5, "alone, tree + branch, near, far");
    assert_eq!(
        ids(&world),
        [
            "folder",
            "folder_mark",
            "mark",
            "mixed",
            "mixed_child",
            "named",
            "named_child",
            "namer",
            "unbounded"
        ]
    );
}

#[test]
fn the_report_says_why_objects_stay() {
    let report = prepare(vec![
        object("alone", 0.0, None, block(1.0)),
        object("mixed", 40.0, None, block(1.0)),
        object("mixed_child", 1.0, Some("mixed"), undeclared("")),
        object("unbounded", 60.0, None, block(-1.0)),
        object("named", 80.0, None, block(1.0)),
        object("named_child", 1.0, Some("named"), block(1.0)),
        object("namer", 0.0, None, undeclared("named_child")),
    ])
    .streaming_report()
    .expect("it streams");

    let group = |reason, cause: &[&str], objects| KeptGroup {
        reason,
        causes: cause.iter().map(|id| id.to_string()).collect(),
        objects,
    };
    let undeclared = KeptReason::UndeclaredClass("StreamingUndeclared".into());
    assert_eq!(report.streaming, 1);
    assert_eq!(
        report.kept,
        [
            // The cause is the object the reason is about, not its tree's top.
            group(undeclared, &["mixed_child", "namer"], 3),
            group(
                KeptReason::UnknownReach("StreamingBlock".into()),
                &["unbounded"],
                1
            ),
            group(
                KeptReason::ReferencedBy("namer".into()),
                &["named_child"],
                2
            ),
        ]
    );
    assert_eq!(report.kept_objects() + report.streaming, 7);
}

#[test]
fn a_level_streams_only_when_it_asks_to() {
    let level = |settings: Value| {
        json!({"version": "2.3", "objects": [object("a", 0.0, None, block(1.0))],
               "components": {}, "metadata": {}, "world_settings": settings})
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    for (settings, streams) in [
        (Value::Null, false),
        (json!({"level_streaming": false}), false),
        (json!({"level_streaming": true}), true),
    ] {
        std::fs::write(&path, level(settings).to_string()).unwrap();
        let mut prepared =
            RuntimeLevel::prepare(&path, &pulsar_class::ClassRegistry::default()).unwrap();
        assert_eq!(
            prepared.split_for_streaming(&Default::default()).is_some(),
            streams
        );
    }
}

#[test]
fn a_walk_brings_objects_in_and_out_and_back_as_they_were() {
    let objects = (0..100)
        .map(|n| object(&format!("o{n:02}"), f64::from(n) * 20.0, None, block(1.0)))
        .collect();
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    assert!(ids(&world).is_empty());
    assert!(!streaming.is_settled(&[[0.0; 3]]), "nothing is in yet");

    go(&mut streaming, &mut world, 0.0);
    // The game takes the world's write lock only when this is false.
    assert!(streaming.is_settled(&[[0.0; 3]]));
    assert!(!streaming.is_settled(&[[1000.0, 0.0, 0.0]]));
    // Within 100 of a cell's box: a radius of 1 around each centre.
    assert_eq!(ids(&world), ["o00", "o01", "o02", "o03", "o04", "o05"]);
    assert!(streaming.is_streamed_out("o50"));
    assert!(!streaming.is_streamed_out("o00"));
    assert!(!streaming.is_streamed_out("not in the level"));

    go(&mut streaming, &mut world, 1000.0);
    assert_eq!(ids(&world).len(), 11, "five to each side and the one here");
    assert!(streaming.is_streamed_out("o00"));

    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["o00", "o01", "o02", "o03", "o04", "o05"]);
    let back = world.entity_for("o03").unwrap();
    let transform = world.get::<Transform>(back).unwrap().load();
    assert_eq!(transform.position, [60.0, 0.0, 0.0]);
    assert_eq!(transform.rotation, [0.0, 30.0, 0.0]);
    let instances = attachments::instances(&world, back);
    assert_eq!(
        world.get::<StreamingBlock>(instances[0]).unwrap().radius,
        1.0
    );

    // An edge case of its own: a small step out does not take the last one.
    go(&mut streaming, &mut world, -10.0);
    assert_eq!(ids(&world).len(), 6);
}

#[test]
fn a_bigger_object_comes_in_from_further() {
    let (mut world, cells) = load(vec![
        object("small", 350.0, None, block(1.0)),
        object("hill", 350.0, None, block(20.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["hill"]);
}

#[test]
fn what_play_did_is_kept() {
    let (mut world, cells) = load(vec![
        object("gone", 0.0, None, block(1.0)),
        object("moved", 1.0, None, block(1.0)),
        object("hidden", 2.0, None, block(1.0)),
        object("given", 3.0, None, block(1.0)),
        object("tree", 4.0, None, block(1.0)),
        object("leaf", 1.0, Some("tree"), block(1.0)),
        object("same", 5.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);

    let at = |world: &World, id: &str| world.entity_for(id).unwrap();
    let gone = at(&world, "gone");
    world.despawn_tree(gone);
    let leaf = at(&world, "leaf");
    world.despawn_tree(leaf);
    let moved = at(&world, "moved");
    world
        .get_mut::<Transform>(moved)
        .unwrap()
        .get_mut()
        .position[1] = 7.0;
    let hidden = at(&world, "hidden");
    world.get_mut::<Visibility>(hidden).unwrap().visible = false;
    let given = at(&world, "given");
    let instance = attachments::instances(&world, given)[0];
    attachments::set_enabled(&mut world, instance, false);

    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(
        ids(&world),
        ["given", "hidden", "moved"],
        "what play changed stays"
    );
    assert!(streaming.is_streamed_out("same") && streaming.is_streamed_out("tree"));
    for not_streamed in ["gone", "leaf", "moved"] {
        assert!(!streaming.is_streamed_out(not_streamed), "{not_streamed}");
    }

    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["given", "hidden", "moved", "same", "tree"]);
    let moved = at(&world, "moved");
    assert_eq!(
        world.get::<Transform>(moved).unwrap().load().position[1],
        7.0
    );

    // Destroyed after it was changed: it does not come back either.
    world.despawn_tree(moved);
    go(&mut streaming, &mut world, 5000.0);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["given", "hidden", "same", "tree"]);
}

#[test]
fn content_of_a_destroyed_folder_does_not_come_back() {
    let (mut world, cells) = load(vec![
        object("folder", 0.0, None, json!([])),
        object("near", 5.0, Some("folder"), block(1.0)),
        object("far", 900.0, Some("folder"), block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["folder", "near"]);
    let folder = world.entity_for("folder").unwrap();
    world.despawn_tree(folder);
    // The folder is turned, and what it holds with it.
    let far = glam::DQuat::from_rotation_y(30f64.to_radians()) * glam::DVec3::X * 900.0;
    assert!(streaming.step(&mut world, &[far.to_array()], Duration::MAX));
    assert!(ids(&world).is_empty());
    assert!(!streaming.is_streamed_out("far"), "it went with its folder");
}

#[test]
fn a_budget_spreads_a_cell_over_ticks() {
    let objects = (0..50)
        .map(|n| object(&format!("o{n}"), f64::from(n) * 0.1, None, block(0.1)))
        .collect();
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let mut steps = 1;
    while !streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO) {
        assert!(!streaming.is_settled(&[[0.0; 3]]), "part of a cell is in");
        steps += 1;
        assert!(steps < 1000);
    }
    assert!(steps > 50, "one unit of work a step: {steps}");
    assert_eq!(ids(&world).len(), 50);
}
