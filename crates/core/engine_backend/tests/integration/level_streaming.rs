//! A level that streams: what stays, what comes and goes, and that nothing is
//! lost on the way.

use engine_backend::scene::content::{is_arriving, Content, ContentRegistration};
use engine_backend::scene::level_streaming::{
    cook, cooked_path, heads, layers, layers::LayerState, missed, open_cooked, placeless, sources,
    AreaState, HowFar, KeptGroup, KeptReason, LevelStreaming, PlannedCell, SolidClassRegistration,
    StreamedCells, StreamingBodiesRegistration, StreamingBody, StreamingClassRegistration,
    StreamingRole, StreamingRoleRegistration, StreamingSource,
};
use engine_backend::scene::{
    PreparedLevelFile, RuntimeLevel, SceneWorldExt, Transform, TransformValue, Visibility,
};
use engine_class_derive::{engine_class, register_world_component};
use pulsar_scene_model::attachments;
use pulsar_scenedb::World;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod classes;
mod files;
mod on_the_way;
mod scenery;
mod shared;
mod squares;
mod travel;

mod unload;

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
    /// Loading fills it in where the level says nothing (0).
    #[property]
    #[serde(default)]
    pub from_file: f32,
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
        in_metres: false,
        reach_assets: None,
        scenery: false,
        as_loaded: Some(|now, authored| {
            let now = now.downcast_ref::<StreamingBlock>().unwrap();
            let authored = authored.downcast_mut::<StreamingBlock>().unwrap();
            if authored.from_file == 0.0 {
                authored.from_file = now.from_file;
            }
        }),
    }
}

/// Its radius is read from two assets, or from one.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingMesh {
    #[property]
    pub asset: String,
    #[property]
    #[serde(default)]
    pub skeleton: String,
    /// Changes nothing of how far it goes.
    #[property]
    #[serde(default)]
    pub shade: f32,
}

#[register_world_component]
impl StreamingMesh {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_streaming_test",
        scenery: false,
        class_name: "StreamingMesh",
        reach: |value| files::read(&value.downcast_ref::<StreamingMesh>()?.asset),
        in_metres: false,
        reach_assets: Some(|value| {
            let mesh = value.downcast_ref::<StreamingMesh>().unwrap();
            let mut assets = vec![mesh.asset.clone(), mesh.skeleton.clone()];
            assets.retain(|asset| !asset.is_empty());
            assets
        }),
        as_loaded: None,
    }
}

macro_rules! with_role {
    ($class:ident, $role:ident) => {
        #[engine_class(
            category = "Test",
            default,
            clone,
            debug,
            serialize,
            deserialize,
            no_register
        )]
        pub struct $class {
            #[property]
            pub target: String,
        }

        #[register_world_component]
        impl $class {}

        pulsar_plugins::inventory::submit! {
            StreamingRoleRegistration {
                origin: "engine:level_streaming_test",
                class_name: stringify!($class),
                role: StreamingRole::$role,
            }
        }
    };
}

with_role!(StreamingPassive, Passive);
with_role!(StreamingActor, Behaviour);
with_role!(StreamingKnown, Resident);

/// Something to stand on, `metres` around its object.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingFloor {
    #[property]
    pub metres: f32,
}

#[register_world_component]
impl StreamingFloor {}

pulsar_plugins::inventory::submit! {
    SolidClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingFloor",
        reach: |value| Some(HowFar::Metres(value.downcast_ref::<StreamingFloor>()?.metres)),
        reach_assets: None,
    }
}

/// Solid as far as what its object shows, or with a `reach` in its units.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingHull {
    #[property]
    pub reach: f32,
}

#[register_world_component]
impl StreamingHull {}

pulsar_plugins::inventory::submit! {
    SolidClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingHull",
        reach: |value| {
            let reach = value.downcast_ref::<StreamingHull>()?.reach;
            Some(if reach > 0.0 { HowFar::Scaled(reach) } else { HowFar::Shown })
        },
        reach_assets: None,
    }
}

/// A block is loading while it says -1.
const LOADING: f32 = -1.0;

fn blocks_of(world: &World, object: pulsar_scenedb::Entity) -> Vec<pulsar_scenedb::Entity> {
    let mut all = pulsar_scene_model::attachments::instances(world, object);
    all.retain(|it| world.get::<StreamingBlock>(*it).is_some());
    all
}

pulsar_plugins::inventory::submit! {
    ContentRegistration {
        origin: "engine:level_streaming_test",
        name: "test.blocks",
        of: |world, object| {
            let mut blocks = blocks_of(world, object).into_iter();
            let is_loading = |it| world.get::<StreamingBlock>(it).unwrap().from_file == LOADING;
            if blocks.any(is_loading) {
                Content::Arriving
            } else {
                Content::There(Vec::new())
            }
        },
    }
}

/// What is heard from metres away, however small its object is.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingBell {
    #[property]
    pub metres: f32,
}

#[register_world_component]
impl StreamingBell {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingBell",
        reach: |value| Some(value.downcast_ref::<StreamingBell>()?.metres),
        in_metres: true,
        reach_assets: None,
        scenery: false,
        as_loaded: None,
    }
}

/// A body of the test's own, on an entity that is no object of the level.
#[derive(Clone, Copy)]
struct TestBody(StreamingBody);

pulsar_plugins::inventory::submit! {
    StreamingBodiesRegistration {
        origin: "engine:level_streaming_test",
        name: "test.bodies",
        bodies: |world, out| {
            out.extend(world.query::<&TestBody>().map(|(_, body)| body.0));
        },
    }
}

fn body(x: f64, speed: f64) -> TestBody {
    TestBody(StreamingBody {
        position: [x, 0.0, 0.0],
        velocity: [speed, 0.0, 0.0],
        radius: 1.0,
    })
}

fn floor(metres: f32) -> Value {
    json!([{"class_name": "StreamingFloor", "data": {"metres": metres}}])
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
    prepare_within(100.0, objects)
}

fn prepare_within(load_range: f64, objects: Vec<Value>) -> PreparedLevelFile {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    std::fs::write(&path, level_of(load_range, objects)).unwrap();
    RuntimeLevel::prepare(&path, &pulsar_class::ClassRegistry::default()).unwrap()
}

fn level_of(load_range: f64, objects: Vec<Value>) -> String {
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {"level_streaming": true, "streaming_cell_size": 10.0, "streaming_load_range": load_range},
    });
    level.to_string()
}

/// [`load`], as a packaged game does it: from the split the packager made.
fn load_cooked(objects: Vec<Value>) -> (World, Option<StreamedCells>) {
    let classes = pulsar_class::ClassRegistry::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    let level = level_of(100.0, objects);
    let cooked = cook(level.as_bytes(), &classes).unwrap().unwrap();
    std::fs::write(&path, &level).unwrap();
    std::fs::write(cooked_path(&path), cooked).unwrap();
    let (prepared, cells) = open_cooked(&path, &classes).unwrap().unwrap();
    let mut world = World::new();
    RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
    (world, Some(cells))
}

/// [`load`], with the cells that are out on disk.
fn load_on_disk(objects: Vec<Value>) -> (World, Option<StreamedCells>) {
    let (world, cells) = load(objects);
    let folder = tempfile::tempdir().unwrap();
    let mut cells = cells.unwrap();
    assert!(cells.keep_on_disk(&folder.path().join("cells")).unwrap() > 0);
    (world, Some(cells))
}

#[test]
fn cells_of_a_level_that_changed_and_kept_its_size_are_not_used() {
    let classes = pulsar_class::ClassRegistry::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    let level = level_of(100.0, vec![object("alone", 0.0, None, block(1.0))]);
    let cooked = cook(level.as_bytes(), &classes).unwrap().unwrap();
    std::fs::write(cooked_path(&path), cooked).unwrap();
    std::fs::write(&path, &level).unwrap();
    assert!(open_cooked(&path, &classes).unwrap().is_some());

    std::fs::write(&path, level.replace("alone", "other")).unwrap();
    assert!(open_cooked(&path, &classes).unwrap().is_none());
}

type Load = fn(Vec<Value>) -> (World, Option<StreamedCells>);
/// What a level does is the same wherever its cells wait.
const WAYS: [Load; 3] = [load, load_on_disk, load_cooked];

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

/// `object`, naming `to` in its data.
fn naming(mut object: Value, to: &str) -> Value {
    object["props"] = json!({"link": to});
    object
}

/// What a level keeps, by reason.
fn kept(objects: Vec<Value>) -> Vec<(KeptReason, Vec<String>)> {
    let report = prepare(objects).streaming_report().unwrap();
    let groups = report.kept.into_iter();
    groups.map(|group| (group.reason, group.causes)).collect()
}

#[test]
fn objects_that_name_each_other_come_and_go_together() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            naming(object("a", 0.0, None, block(1.0)), "b"),
            naming(object("b", 3.0, None, block(1.0)), "a_child"),
            object("a_child", 1.0, Some("a"), block(1.0)),
            naming(object("c", 6.0, None, block(1.0)), "b"),
            object("other", 500.0, None, block(1.0)),
        ]);
        let mut streaming = LevelStreaming::new(cells.unwrap());
        let three = ["a", "a_child", "b", "c"];
        for x in 0..600 {
            go(&mut streaming, &mut world, f64::from(x));
            let here = three.iter().filter(|id| has(&world, id)).count();
            assert!(here == 0 || here == 4, "{here} at {x}");
        }
        assert!(!has(&world, "a") && has(&world, "other"));

        go(&mut streaming, &mut world, 0.0);
        let c = world.entity_for("c").unwrap();
        let moved = world
            .shared_view()
            .update::<Transform>(c, |value| value.position[1] = 1.0);
        moved.unwrap();
        go(&mut streaming, &mut world, 500.0);
        assert!(three.iter().all(|id| has(&world, id)), "play moved one");
    }
}

/// One that is gone is gone, and the others still come and go.
#[test]
fn a_destroyed_object_does_not_hold_what_named_it() {
    let (mut world, cells) = load(vec![
        naming(object("a", 0.0, None, block(1.0)), "b"),
        object("b", 5.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    let b = world.entity_for("b").unwrap();
    world.despawn_tree(b);
    go(&mut streaming, &mut world, 500.0);
    assert!(!has(&world, "a"));
    go(&mut streaming, &mut world, 0.0);
    assert!(has(&world, "a") && !has(&world, "b"));
    assert!(!streaming.is_streamed_out("b"));
}

#[test]
fn a_group_that_is_too_large_keeps_what_is_named() {
    // Two far apart, and a pair beside them that streams.
    let apart = vec![
        naming(object("a", 0.0, None, block(1.0)), "b"),
        object("b", 300.0, None, block(1.0)),
        naming(object("c", 0.0, None, block(1.0)), "d"),
        object("d", 2.0, None, block(1.0)),
    ];
    let of = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    assert_eq!(
        kept(apart.clone()),
        [(KeptReason::GroupTooLarge, of(&["b"]))]
    );
    let (world, cells) = load(apart);
    assert_eq!((ids(&world), cells.unwrap().objects()), (of(&["b"]), 3));

    // Too many. They all name the first.
    let crowd = |many: u32| {
        let first = object("n000", 0.0, None, block(1.0));
        let others = (1..many).map(|n| {
            let at = f64::from(n) * 0.01;
            naming(object(&format!("n{n:03}"), at, None, block(1.0)), "n000")
        });
        std::iter::once(first).chain(others).collect::<Vec<_>>()
    };
    assert_eq!(kept(crowd(256)), []);
    assert_eq!(
        kept(crowd(257)),
        [(KeptReason::GroupTooLarge, of(&["n000"]))]
    );
}

#[test]
fn what_stays_keeps_what_it_names_to_the_end() {
    let (world, cells) = load(vec![
        object("stays", 0.0, None, undeclared("a")),
        naming(object("a", 200.0, None, block(1.0)), "b"),
        naming(object("b", 400.0, None, block(1.0)), "c"),
        object("c", 402.0, None, block(1.0)),
        object("free", 402.0, None, block(1.0)),
    ]);
    assert_eq!(ids(&world), ["a", "b", "c", "stays"]);
    assert_eq!(cells.unwrap().objects(), 1);
}

/// Of a class with this role; see the registrations below.
fn role(class: &str) -> Value {
    let mut components = block(1.0);
    let more = json!({"class_name": class, "data": {"target": ""}});
    components.as_array_mut().unwrap().push(more);
    components
}

#[test]
fn a_class_says_whether_its_objects_may_leave() {
    let mut mark = role("StreamingPassive");
    mark.as_array_mut().unwrap().remove(0);
    let of = |id: &str| vec![id.to_owned()];
    assert_eq!(
        kept(vec![
            object("data", 0.0, None, role("StreamingPassive")),
            object("mark", 10.0, None, mark),
            object("actor", 20.0, None, role("StreamingActor")),
            object("known", 30.0, None, role("StreamingKnown")),
        ]),
        [
            (
                KeptReason::BehaviourClass("StreamingActor".into()),
                of("actor")
            ),
            (
                KeptReason::ResidentClass("StreamingKnown".into()),
                of("known")
            ),
            (KeptReason::NoExtent, of("mark")),
        ]
    );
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
    WAYS.into_iter()
        .for_each(a_walk_brings_objects_in_and_out_and_back_as_they_were_with);
}

fn a_walk_brings_objects_in_and_out_and_back_as_they_were_with(load: Load) {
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
    WAYS.into_iter().for_each(what_play_did_is_kept_with);
}

fn what_play_did_is_kept_with(load: Load) {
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

/// Allowed to leave, what play changed comes back as it was left, any number of
/// times, but not what a script holds or what is somewhere else now.
#[test]
fn what_play_changed_leaves_and_comes_back() {
    WAYS.into_iter()
        .for_each(what_play_changed_leaves_and_comes_back_with);
}

fn what_play_changed_leaves_and_comes_back_with(load: Load) {
    let (mut world, cells) = load(vec![
        object("moved", 1.0, None, block(1.0)),
        object("far", 2.0, None, block(1.0)),
        object("held", 3.0, None, block(1.0)),
        object("tree", 4.0, None, block(1.0)),
        object("leaf", 1.0, Some("tree"), block(1.0)),
        object("fruit", 1.0, Some("tree"), block(1.0)),
        object("filled", 5.0, None, block(1.0)),
        object("same", 6.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.let_changed_leave();
    hold(&mut streaming).lock().unwrap().push("held");
    go(&mut streaming, &mut world, 0.0);
    let at = |world: &World, id: &str| world.entity_for(id).unwrap();
    let height = |world: &World, id: &str| {
        let object = world.entity_for(id).unwrap();
        world.get::<Transform>(object).unwrap().load().position[1]
    };
    let lift = |world: &mut World, id: &str, to: f64| {
        let object = world.entity_for(id).unwrap();
        let mut transform = world.get_mut::<Transform>(object).unwrap();
        transform.get_mut().position[1] = to;
    };
    lift(&mut world, "moved", 0.5);
    lift(&mut world, "far", 500.0);
    lift(&mut world, "held", 0.5);
    let leaf = attachments::instances(&world, at(&world, "leaf"))[0];
    world.get_mut::<StreamingBlock>(leaf).unwrap().radius = 1.5;
    let fruit = at(&world, "fruit");
    world.despawn_tree(fruit);
    let filled = at(&world, "filled");
    let more = StreamingBlock {
        radius: 0.5,
        from_file: 2.0,
    };
    pulsar_world_registry::instances::attach_value(&mut world, filled, more).unwrap();

    for turn in 0..3 {
        go(&mut streaming, &mut world, 5000.0);
        assert_eq!(ids(&world), ["far", "held"], "in turn {turn}");
        assert!(streaming.is_streamed_out("moved"));
        assert_eq!(streaming.changed_out().len(), 3, "moved, tree and filled");
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(
            ids(&world),
            ["far", "filled", "held", "leaf", "moved", "same", "tree"],
            "in turn {turn}"
        );
        assert!(streaming.changed_out().is_empty());
        assert_eq!(height(&world, "moved"), 0.5);
        let leaf = attachments::instances(&world, at(&world, "leaf"))[0];
        assert_eq!(world.get::<StreamingBlock>(leaf).unwrap().radius, 1.5);
        let filled = attachments::instances(&world, at(&world, "filled"));
        assert_eq!(filled.len(), 2);
        assert_eq!(
            world.get::<StreamingBlock>(filled[1]).unwrap().from_file,
            2.0
        );
    }
    // Changed again, on top of the first change.
    lift(&mut world, "moved", 1.0);
    go(&mut streaming, &mut world, 5000.0);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(height(&world, "moved"), 1.0);
}

/// The objects that scripts hold from now on, by their ids.
fn hold(streaming: &mut LevelStreaming) -> Arc<Mutex<Vec<&'static str>>> {
    let held: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let asked = Arc::clone(&held);
    streaming.ask_what_is_held(move |world| {
        let ids = asked.lock().unwrap().clone();
        ids.into_iter()
            .filter_map(|id| world.entity_for(id))
            .collect()
    });
    held
}

/// So much game time goes by that what a script held is looked at again.
fn wait_for_a_look(streaming: &mut LevelStreaming, world: &World) {
    streaming.follow_frames(world, Duration::from_secs(5));
}

fn lift(world: &mut World, id: &str, to: f64) {
    let object = world.entity_for(id).unwrap();
    let mut transform = world.get_mut::<Transform>(object).unwrap();
    transform.get_mut().position[1] = to;
}

/// What a script holds stays, whether or not play changed it, and leaves some
/// time after the script let go of it. Meanwhile there is nothing to do.
#[test]
fn what_a_script_holds_stays_until_it_lets_go() {
    WAYS.into_iter()
        .for_each(what_a_script_holds_stays_until_it_lets_go_with);
}

fn what_a_script_holds_stays_until_it_lets_go_with(load: Load) {
    let (mut world, cells) = load(vec![
        object("same", 0.0, None, block(1.0)),
        object("moved", 1.0, None, block(1.0)),
        object("tree", 2.0, None, block(1.0)),
        object("leaf", 1.0, Some("tree"), block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.let_changed_leave();
    let held = hold(&mut streaming);
    held.lock().unwrap().extend(["moved", "leaf"]);
    let far = [[5000.0, 0.0, 0.0]];
    go(&mut streaming, &mut world, 0.0);
    lift(&mut world, "moved", 0.5);

    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["leaf", "moved", "tree"]);
    assert!(!streaming.is_streamed_out("leaf") && !streaming.is_streamed_out("moved"));
    assert!(streaming.is_settled(&far), "it waits, and that is no work");

    wait_for_a_look(&mut streaming, &world);
    assert!(!streaming.is_settled(&far), "it is time to look");
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["leaf", "moved", "tree"], "still held");
    assert!(streaming.is_settled(&far));

    held.lock().unwrap().clear();
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["leaf", "moved", "tree"], "not looked at yet");
    wait_for_a_look(&mut streaming, &world);
    go(&mut streaming, &mut world, 5000.0);
    assert!(ids(&world).is_empty());
    assert!(streaming.is_streamed_out("leaf") && streaming.is_streamed_out("moved"));
    assert!(streaming.is_settled(&far));
    wait_for_a_look(&mut streaming, &world);
    assert!(streaming.is_settled(&far), "nothing waits any more");

    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["leaf", "moved", "same", "tree"]);
    let moved = world.entity_for("moved").unwrap();
    let height = world.get::<Transform>(moved).unwrap().load().position[1];
    assert_eq!(height, 0.5);
}

/// Near again before the script let go of it, it is in like all the others:
/// the same object, once.
#[test]
fn what_was_held_is_there_when_its_cell_comes_back() {
    WAYS.into_iter()
        .for_each(what_was_held_is_there_when_its_cell_comes_back_with);
}

fn what_was_held_is_there_when_its_cell_comes_back_with(load: Load) {
    let (mut world, cells) = load(vec![
        object("held", 0.0, None, block(1.0)),
        object("same", 1.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let held = hold(&mut streaming);
    held.lock().unwrap().push("held");
    go(&mut streaming, &mut world, 0.0);
    let object = world.entity_for("held");
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["held"]);

    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["held", "same"]);
    assert_eq!(world.entity_for("held"), object);
    held.lock().unwrap().clear();
    wait_for_a_look(&mut streaming, &world);
    assert!(streaming.is_settled(&[[0.0; 3]]), "it does not wait");
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["held", "same"]);

    go(&mut streaming, &mut world, 5000.0);
    assert!(ids(&world).is_empty());
}

/// Where what play changed may not leave, everything else still does, and what
/// is only held does later.
#[test]
fn where_changes_stay_the_rest_leaves() {
    let (mut world, cells) = load(vec![
        object("moved", 0.0, None, block(1.0)),
        object("held", 1.0, None, block(1.0)),
        object("both", 2.0, None, block(1.0)),
        object("same", 3.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let held = hold(&mut streaming);
    held.lock().unwrap().extend(["held", "both"]);
    go(&mut streaming, &mut world, 0.0);
    lift(&mut world, "moved", 0.5);
    lift(&mut world, "both", 0.5);
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["both", "held", "moved"]);

    held.lock().unwrap().clear();
    wait_for_a_look(&mut streaming, &world);
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["both", "moved"]);
}

/// A layer that is turned off takes what scripts hold with it, near or far.
#[test]
fn a_layer_that_is_off_goes_whoever_holds_it() {
    WAYS.into_iter()
        .for_each(a_layer_that_is_off_goes_whoever_holds_it_with);
}

fn a_layer_that_is_off_goes_whoever_holds_it_with(load: Load) {
    for viewer in [0.0, 5000.0] {
        let (mut world, cells) = load(vec![
            in_layer(object("tent", 0.0, None, block(1.0)), "quest"),
            object("house", 1.0, None, block(1.0)),
        ]);
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        hold(&mut streaming).lock().unwrap().push("tent");
        go(&mut streaming, &mut world, 0.0);
        go(&mut streaming, &mut world, viewer);
        assert!(has(&world, "tent"), "held, seen from {viewer}");
        layers::set_on(&world, "quest", false);
        go(&mut streaming, &mut world, viewer);
        assert!(!has(&world, "tent"), "off, seen from {viewer}");
        assert!(streaming.is_streamed_out("tent"));

        layers::set_on(&world, "quest", true);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["house", "tent"]);
    }
}

/// What someone set to stay does, with everything under it.
#[test]
fn an_object_can_be_kept_in_the_world() {
    let mut tower = object("tower", 5000.0, None, block(1.0));
    tower["props"]["always_loaded"] = json!(true);
    let mut not = object("not", 5000.0, None, block(1.0));
    not["props"]["always_loaded"] = json!(false);
    let bell = object("bell", 1.0, Some("tower"), block(1.0));
    let (mut world, cells) = load(vec![
        tower,
        not,
        bell,
        object("near", 0.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["bell", "near", "tower"]);
}

fn with_range(mut object: Value, metres: impl Into<Value>) -> Value {
    object["props"]["load_range"] = metres.into();
    object
}

/// Of the level's range, 100 m: 700 m is 800 m in the grid, and 30 m is 50 m.
#[test]
fn an_object_comes_in_from_its_own_range() {
    for load in WAYS {
        let (mut world, cells) = load(vec![
            with_range(object("tower", 0.0, None, block(1.0)), 700.0),
            object("shop", 5.0, None, block(1.0)),
            with_range(object("crate", 8.0, None, block(1.0)), 30),
            // As large as it is, it is seen from further than that.
            with_range(object("hill", 0.0, None, block(20.0)), 30.0),
        ]);
        let mut streaming = LevelStreaming::new(cells.unwrap());
        let walk: [(f64, &[&str]); 8] = [
            (2000.0, &[]),
            (850.0, &[]),
            (780.0, &["hill", "tower"]),
            (90.0, &["hill", "shop", "tower"]),
            (40.0, &["crate", "hill", "shop", "tower"]),
            (70.0, &["hill", "shop", "tower"]),
            (900.0, &["hill", "tower"]),
            (1000.0, &[]),
        ];
        for (x, here) in walk {
            go(&mut streaming, &mut world, x);
            assert_eq!(ids(&world), here, "at {x}");
        }
    }
}

/// A range goes for what is under its object and has none of its own, and what
/// comes and goes together does so from the furthest range in it.
#[test]
fn what_belongs_together_comes_in_from_the_furthest_range() {
    let a = naming(object("a", 60.0, None, block(1.0)), "b");
    let c = naming(object("c", 70.0, None, block(1.0)), "d");
    let (mut world, cells) = load(vec![
        // Its content streams one by one.
        with_range(object("folder", 0.0, None, json!([])), 700.0),
        object("inn", 0.0, Some("folder"), block(1.0)),
        object("barn", 40.0, Some("folder"), block(1.0)),
        with_range(object("lamp", 20.0, Some("folder"), block(1.0)), 30.0),
        object("mill", 50.0, None, block(1.0)),
        with_range(object("sail", 1.0, Some("mill"), block(1.0)), 700.0),
        a,
        with_range(object("b", 63.0, None, block(1.0)), 700.0),
        c,
        with_range(object("d", 73.0, None, block(1.0)), 30.0),
        object("plain", 80.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, -600.0);
    let far = ["a", "b", "barn", "folder", "inn", "mill", "sail"];
    assert_eq!(ids(&world), far);
    // Nobody set one for `c`: it has the level's, and `d` with it.
    go(&mut streaming, &mut world, -25.0);
    assert!(has(&world, "c") && has(&world, "d") && has(&world, "lamp"));
    assert!(!has(&world, "plain"));
}

#[test]
fn a_range_that_makes_no_sense_is_the_levels() {
    let wrong = [json!(-5.0), json!(0), json!(null), json!("700"), json!([])];
    let mut objects: Vec<Value> = wrong
        .into_iter()
        .zip(0..)
        .map(|(range, n)| with_range(object(&format!("wrong{n}"), 0.0, None, block(1.0)), range))
        .collect();
    let endless = object("endless", 0.0, None, block(1.0));
    objects.push(with_range(endless, 1.0e300));
    let mut always = with_range(object("always", 0.0, None, block(1.0)), 30.0);
    always["props"]["always_loaded"] = json!(true);
    objects.push(always);
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    for x in [1.0e6, 150.0] {
        go(&mut streaming, &mut world, x);
        assert_eq!(ids(&world), ["always", "endless"], "at {x}");
    }
    go(&mut streaming, &mut world, 90.0);
    assert_eq!(ids(&world).len(), 7);
}

/// What the packager writes: a range changes the size of the cell and not what
/// is around its objects, and without one all is as it was before there were any.
#[test]
fn a_range_does_not_count_as_size() {
    // The grid level of each cell, and its boxes.
    let cells = |objects| {
        let classes = pulsar_class::ClassRegistry::default();
        let cooked = cook(level_of(100.0, objects).as_bytes(), &classes);
        let cooked = cooked.unwrap().unwrap();
        let length = u64::from_le_bytes(cooked[8..16].try_into().unwrap()) as usize;
        let plan: Value = serde_json::from_slice(&cooked[16..16 + length]).unwrap();
        let cells = plan["cells"].as_array().unwrap().iter();
        let cells = cells.map(|cell| {
            let level = cell["place"][0].as_i64().unwrap();
            (level, cell["bounds"].clone(), cell["solid"].clone())
        });
        cells.collect::<Vec<_>>()
    };
    let bell = json!([{"class_name": "StreamingBell", "data": {"metres": 300.0}}]);
    let none = cells(vec![
        object("small", 0.0, None, block(1.0)),
        object("bell", 0.0, None, bell),
        object("hill", 0.0, None, block(20.0)),
    ]);
    let levels: Vec<i64> = none.iter().map(|cell| cell.0).collect();
    assert_eq!(levels, [0, 2, 3]);

    let of_floor = |range: Option<f64>| {
        let ground = object("floor", 0.0, None, floor(0.1));
        let ground = match range {
            Some(range) => with_range(ground, range),
            None => ground,
        };
        cells(vec![ground]).remove(0)
    };
    let (level, bounds, solid) = of_floor(None);
    assert_eq!(level, 0);
    for (range, level) in [
        (100.0, 0),
        (700.0, 3),
        (30.0, -1),
        (1.0, -3),
        (1.0e300, 100),
    ] {
        assert_eq!(
            of_floor(Some(range)),
            (level, bounds.clone(), solid.clone())
        );
    }
}

fn in_layer(mut object: Value, layer: &str) -> Value {
    object["props"]["layer"] = json!(layer);
    object
}

/// A layer that is off is out wherever the viewer is, with what does not say
/// how far it matters, and comes back with what play changed in it, whoever
/// held it. Everything else streams on.
#[test]
fn a_layer_goes_and_comes_back_as_it_was() {
    WAYS.into_iter()
        .for_each(a_layer_goes_and_comes_back_as_it_was_with);
}

fn a_layer_goes_and_comes_back_as_it_was_with(load: Load) {
    let (mut world, cells) = load(vec![
        object("house", 0.0, None, block(1.0)),
        in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
        // Under a folder of the layer.
        in_layer(object("folder", 2.0, None, json!([])), "quest"),
        object("fire", 0.0, Some("folder"), block(1.0)),
        in_layer(object("snow", 3.0, None, block(1.0)), "winter"),
        in_layer(object("far", 5000.0, None, block(1.0)), "quest"),
        // Whoever names what is in a layer does not keep it.
        object("namer", 0.0, None, undeclared("tent")),
    ]);
    let cells = cells.unwrap();
    assert_eq!(cells.layers(), ["quest", "winter"]);
    layers::begin(
        &world,
        cells.layers(),
        &json!({"layers_off_at_start": "none, winter"}),
        Default::default(),
    );
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["fire", "folder", "house", "namer", "tent"]);
    assert!(layers::is_on(&world, "quest") && !layers::is_on(&world, "winter"));
    assert!(layers::is_ready(&world, "quest") && layers::is_ready(&world, "winter"));

    // Far from where it was, and nothing lets what changed leave.
    let tent = world.entity_for("tent").unwrap();
    let mut transform = world.get_mut::<Transform>(tent).unwrap();
    transform.get_mut().position[1] = 700.0;
    drop(transform);
    assert!(layers::set_on(&world, "quest", false));
    assert!(!layers::set_on(&world, "autumn", false), "there is none");
    assert!(!layers::is_ready(&world, "quest"));
    go(&mut streaming, &mut world, 0.0);
    assert!(layers::is_ready(&world, "quest"));
    assert_eq!(ids(&world), ["house", "namer"]);
    assert!(streaming.is_streamed_out("tent") && streaming.is_streamed_out("fire"));
    assert_eq!(streaming.changed_out().len(), 1);
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["namer"], "far is of the layer");

    layers::set_on(&world, "quest", true);
    layers::set_on(&world, "winter", true);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(
        ids(&world),
        ["fire", "folder", "house", "namer", "snow", "tent"]
    );
    let tent = world.entity_for("tent").unwrap();
    assert_eq!(
        world.get::<Transform>(tent).unwrap().load().position[1],
        700.0
    );
}

/// A layer that is ready is read from disk where it is near, and not in the
/// world.
#[test]
fn a_layer_can_be_loaded_and_not_in_the_world() {
    let (mut world, cells) = load_on_disk(vec![
        object("house", 0.0, None, block(1.0)),
        in_layer(object("tent", 1.0, None, block(1.0)), "quest"),
        in_layer(object("far", 5000.0, None, block(1.0)), "quest"),
    ]);
    let cells = cells.unwrap();
    let settings = json!({"layers_off_at_start": "quest"});
    layers::begin(&world, cells.layers(), &settings, Default::default());
    let mut streaming = LevelStreaming::new(cells);
    // The cells in the world, and those in memory.
    let count = |streaming: &LevelStreaming| (streaming.cells().0, streaming.cells_in_memory());
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(count(&streaming), (1, 1));

    assert!(layers::set(&world, "quest", LayerState::Ready));
    assert!(!layers::set(&world, "autumn", LayerState::Ready));
    assert!(!layers::is_ready(&world, "quest"));
    go(&mut streaming, &mut world, 0.0);
    assert!(layers::is_ready(&world, "quest") && !layers::is_on(&world, "quest"));
    assert_eq!(ids(&world), ["house"]);
    assert!(streaming.is_streamed_out("tent"));
    assert_eq!(count(&streaming), (1, 2));

    layers::set_on(&world, "quest", true);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["house", "tent"]);
    let tent = world.entity_for("tent").unwrap();
    let mut transform = world.get_mut::<Transform>(tent).unwrap();
    transform.get_mut().position[1] = 700.0;
    drop(transform);

    // It goes, whoever holds it, and stays loaded for as long as it is near.
    layers::set(&world, "quest", LayerState::Ready);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["house"]);
    assert_eq!(count(&streaming), (1, 2));
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(count(&streaming), (0, 1), "far is loaded in its place");
    layers::set_on(&world, "quest", false);
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(count(&streaming), (0, 0));

    layers::set_on(&world, "quest", true);
    go(&mut streaming, &mut world, 0.0);
    let tent = world.entity_for("tent").unwrap();
    let height = world.get::<Transform>(tent).unwrap().load().position[1];
    assert_eq!(height, 700.0);
}

/// Its cell was being read when an object of it that had been kept in the world
/// had to go.
#[test]
fn a_layer_made_ready_while_it_is_read_can_be_turned_on() {
    let (mut world, cells) = load_on_disk(vec![
        in_layer(object("tent", 0.0, None, block(1.0)), "quest"),
        object("house", 5000.0, None, block(1.0)),
    ]);
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 5000.0);
    assert!(streaming.keep(&mut world, "tent"));
    // Asks for the cell, and no more.
    assert!(!streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO));
    layers::set(&world, "quest", LayerState::Ready);
    go(&mut streaming, &mut world, 0.0);
    assert!(ids(&world).is_empty());
    layers::set_on(&world, "quest", true);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["tent"]);
}

/// What a tick says when a script found neither an object with the id `id` nor
/// one called `name`.
fn looked_for(streaming: &mut LevelStreaming, world: &World, id: &str, name: &str) -> Vec<String> {
    missed::by_id(world, id);
    missed::by_name(world, name);
    streaming.missed(world)
}

/// A script that looks for what is only streamed out is told so, once for each
/// object; of what is not there for another reason nothing is said.
#[test]
fn a_lookup_of_what_is_out_is_told_of_once() {
    WAYS.into_iter()
        .for_each(a_lookup_of_what_is_out_is_told_of_once_with);
}

fn a_lookup_of_what_is_out_is_told_of_once_with(load: Load) {
    let called = |mut object: Value, name: &str| {
        object["name"] = json!(name);
        object
    };
    let (mut world, cells) = load(vec![
        object("near", 0.0, None, block(1.0)),
        called(object("tower", 5000.0, None, block(1.0)), "Far Tower"),
        // Two of one name, of which play destroys one.
        called(object("mill 1", 5000.0, None, block(1.0)), "Mill"),
        called(object("mill 2", 5000.0, None, block(1.0)), "Mill"),
        object("gone", 5000.0, None, block(1.0)),
        object("barn", 5000.0, None, block(1.0)),
        in_layer(object("tent", 0.0, None, block(1.0)), "quest"),
    ]);
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    layers::set_on(&world, "quest", false);
    go(&mut streaming, &mut world, 0.0);
    streaming.destroy(&world, "gone");
    streaming.destroy(&world, "mill 1");

    // Before a level that streams began, nothing is noted.
    assert!(looked_for(&mut streaming, &world, "tower", "Far Tower").is_empty());
    missed::listen(&world, true);
    for text in ["nowhere", "gone", "tent", "near", ""] {
        let said = looked_for(&mut streaming, &world, text, text);
        assert!(said.is_empty(), "{text}: {said:?}");
    }
    // By its id and by its name it is one object.
    let said = looked_for(&mut streaming, &world, "tower", "Far Tower");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("\"tower\"") && said[0].contains("Always Loaded"));
    assert!(looked_for(&mut streaming, &world, "tower", "Far Tower").is_empty());
    let said = looked_for(&mut streaming, &world, "mill 1", "Mill");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("\"Mill\""));
    assert!(looked_for(&mut streaming, &world, "mill 2", "Mill").is_empty());
    // One that is on its way is not far, and does not hide one that is.
    layers::set_on(&world, "quest", true);
    streaming.follow_layers(&world);
    missed::by_id(&world, "barn");
    assert!(looked_for(&mut streaming, &world, "tent", "tent").is_empty());
    assert!(!ids(&world).contains(&"tent".to_owned()));
    go(&mut streaming, &mut world, 0.0);
    assert!(ids(&world).contains(&"tent".to_owned()));
    let said = streaming.missed(&world);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("\"barn\""));
}

/// A script that looks for everything does not fill the log.
#[test]
fn only_so_many_missed_objects_are_told_of() {
    let far = |n: i32| object(&format!("far {n}"), 5000.0, None, block(1.0));
    let (mut world, cells) = load((0..100).map(far).collect());
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    missed::listen(&world, true);
    (0..100).for_each(|n| missed::by_id(&world, &format!("far {n}")));
    let said = streaming.missed(&world);
    assert_eq!(said.len(), 64);
    let last = said.iter().filter(|it| it.contains("tells of no others"));
    assert_eq!(last.count(), 1);
    (0..100).for_each(|n| missed::by_id(&world, &format!("far {n}")));
    assert!(streaming.missed(&world).is_empty());
}

/// In a level that does not stream, layers come and go and nothing else does.
#[test]
fn a_level_that_does_not_stream_has_layers() {
    let level = level_of(
        100.0,
        vec![
            object("far", 5000.0, None, block(1.0)),
            in_layer(object("tent", 5000.0, None, block(1.0)), "quest"),
            in_layer(object("kept", 0.0, None, undeclared("")), "quest"),
        ],
    );
    let level = level.replace("\"level_streaming\":true", "\"level_streaming\":false");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    std::fs::write(&path, level).unwrap();
    let registry = pulsar_class::ClassRegistry::default();
    let mut prepared = RuntimeLevel::prepare(&path, &registry).unwrap();
    let cells = prepared.split_for_streaming(&Default::default()).unwrap();
    let mut world = World::new();
    RuntimeLevel::apply_prepared(prepared, &mut world).unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["far", "kept", "tent"]);
    layers::set_on(&world, "quest", false);
    go(&mut streaming, &mut world, 0.0);
    // Nothing says that a class nobody declared may leave.
    assert_eq!(ids(&world), ["far", "kept"]);
    // Its layer is on and it is not in yet. That is not because nothing is near.
    missed::listen(&world, true);
    layers::set_on(&world, "quest", true);
    streaming.follow_layers(&world);
    assert_eq!(ids(&world), ["far", "kept"]);
    let said = looked_for(&mut streaming, &world, "tent", "tent");
    assert!(said.is_empty(), "{said:?}");
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["far", "kept", "tent"]);
}

/// A value play wrote is there when its cell was left and entered again; one a
/// system touched and left as it was does not keep its object.
#[test]
fn a_value_play_wrote_is_kept() {
    let (mut world, cells) = load(vec![
        object("written", 0.0, None, block(1.0)),
        object("touched", 1.0, None, block(1.0)),
        object("tree", 2.0, None, block(1.0)),
        object("leaf", 1.0, Some("tree"), block(1.0)),
        object("same", 3.0, None, block(1.0)),
        object("there", 5000.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let write = |world: &mut World, id: &str, radius: f32| {
        let instance = attachments::instances(world, world.entity_for(id).unwrap())[0];
        world.get_mut::<StreamingBlock>(instance).unwrap().radius = radius;
    };
    let radius = |world: &World, id: &str| {
        let instance = attachments::instances(world, world.entity_for(id).unwrap())[0];
        world.get::<StreamingBlock>(instance).unwrap().radius
    };
    go(&mut streaming, &mut world, 0.0);
    write(&mut world, "written", 7.0);
    // Read on another tick than the one that takes the cell out.
    streaming.follow(&world);
    write(&mut world, "touched", 1.0);
    write(&mut world, "leaf", 8.0);

    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["leaf", "there", "tree", "written"]);
    write(&mut world, "there", 9.0);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(
        ids(&world),
        ["leaf", "same", "there", "touched", "tree", "written"]
    );
    for (id, expected) in [
        ("written", 7.0),
        ("leaf", 8.0),
        ("there", 9.0),
        ("tree", 1.0),
        ("touched", 1.0),
        ("same", 1.0),
    ] {
        assert_eq!(radius(&world, id), expected, "{id}");
    }
}

/// What a class's own loading fills in is nothing play changed, and does not
/// hide what play did.
#[test]
fn what_loading_filled_in_keeps_nothing() {
    let (mut world, cells) = load(vec![
        object("loaded", 0.0, None, block(1.0)),
        object("written", 1.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    for (id, radius) in [("loaded", 1.0), ("written", 7.0)] {
        let instance = attachments::instances(&world, world.entity_for(id).unwrap())[0];
        let mut block = world.get_mut::<StreamingBlock>(instance).unwrap();
        block.from_file = 3.0;
        block.radius = radius;
    }
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["written"]);
}

/// More writes than a journal holds: which instances they were is not known,
/// so each is compared.
#[test]
fn a_value_is_kept_when_the_journal_ran_over() {
    let (mut world, cells) = load(vec![
        object("written", 0.0, None, block(1.0)),
        object("busy", 1.0, None, block(1.0)),
        object("same", 2.0, None, block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    let instance =
        |world: &World, id: &str| attachments::instances(world, world.entity_for(id).unwrap())[0];
    let (written, busy) = (instance(&world, "written"), instance(&world, "busy"));
    let mut journal = world.open_change_cursor::<StreamingBlock>();
    world.get_mut::<StreamingBlock>(written).unwrap().radius = 7.0;
    for _ in 0..70_000 {
        world.get_mut::<StreamingBlock>(busy).unwrap().radius = 1.0;
    }
    assert_eq!(
        world.read_changes(&mut journal, &mut Vec::new()),
        pulsar_scenedb::ChangeRead::Overflowed
    );

    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["written"]);
    assert_eq!(world.get::<StreamingBlock>(written).unwrap().radius, 7.0);
}

/// Another component of the same class in place of the level's.
#[test]
fn a_replaced_component_is_kept() {
    let (mut world, cells) = load(vec![object("given", 0.0, None, block(1.0))]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    go(&mut streaming, &mut world, 0.0);
    let given = world.entity_for("given").unwrap();
    let records = [pulsar_scene_model::ComponentInstance {
        class_name: "StreamingBlock".into(),
        enabled: true,
        data: json!({"radius": 3.0}),
    }];
    pulsar_world_registry::replace_records(&mut world, given, &records).unwrap();
    go(&mut streaming, &mut world, 5000.0);
    assert_eq!(ids(&world), ["given"]);
}

/// What a value check costs a cell that leaves. `cargo test --release ... --
/// --ignored --nocapture what_leaving_costs`
#[test]
#[ignore = "a measurement"]
fn what_leaving_costs() {
    const OBJECTS: u32 = 20_000;
    let objects = (0..OBJECTS)
        .map(|n| object(&format!("o{n}"), f64::from(n % 100) * 0.1, None, block(0.1)))
        .collect();
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let mut times = [Vec::new(), Vec::new()];
    for round in 0..20 {
        go(&mut streaming, &mut world, 0.0);
        let touched = round % 2;
        if touched == 1 {
            for object in world.descendants_of(None) {
                let instance = attachments::instances(&world, object)[0];
                world.get_mut::<StreamingBlock>(instance).unwrap().radius = 0.1;
            }
        }
        let started = std::time::Instant::now();
        go(&mut streaming, &mut world, 5000.0);
        times[touched].push(started.elapsed());
        assert!(ids(&world).is_empty());
    }
    for (what, times) in ["untouched", "every value written"].iter().zip(&mut times) {
        times.sort();
        let each = |time: Duration| time / OBJECTS;
        println!(
            "{what}: median {:?} an object, {:?} to {:?}",
            each(times[times.len() / 2]),
            each(times[0]),
            each(times[times.len() - 1])
        );
    }
}

/// How long a tick is while a whole level comes in and goes out again, and the
/// slowest single units of work with how many objects were in the world then.
/// `just test-crate-release engine_backend --test integration
/// what_a_streaming_tick_costs -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn what_a_streaming_tick_costs() {
    const HERE: [f64; 3] = [0.0; 3];
    const AWAY: [f64; 3] = [1.0e9, 0.0, 0.0];
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    for count in [10_000_u32, 50_000, 200_000] {
        // 100 objects a cell.
        let objects = (0..count)
            .map(|n| object(&format!("o{n}"), f64::from(n) * 0.1, None, block(0.1)))
            .collect();
        let level = prepare_within(1.0e6, objects);
        for (what, budget) in [("tick", Duration::from_millis(2)), ("unit", Duration::ZERO)] {
            let cells = level.clone().split_for_streaming(&Default::default());
            let mut world = World::new();
            let mut streaming = LevelStreaming::new(cells.unwrap());
            for round in 1..=3 {
                for (way, source) in [("load", HERE), ("unload", AWAY)] {
                    let mut times = Vec::new();
                    // Those over the budget of a tick, and the objects then.
                    let mut slow = Vec::new();
                    loop {
                        let started = std::time::Instant::now();
                        let settled = streaming.step(&mut world, &[source], budget);
                        let took = started.elapsed();
                        times.push(took);
                        if took > budget + Duration::from_micros(500) {
                            slow.push((took, world.query::<&StreamingBlock>().count()));
                        }
                        if settled {
                            break;
                        }
                    }
                    times.sort();
                    slow.sort_by(|a, b| b.cmp(a));
                    let slowest: Vec<String> = slow
                        .iter()
                        .take(8)
                        .map(|(took, objects)| format!("{:.2} at {objects}", ms(*took)))
                        .collect();
                    println!(
                        "{count} objects, {way} {round}: {} {what}s, median {:.4} ms, worst {:.2} ms, {} slow [{}]",
                        times.len(),
                        ms(times[times.len() / 2]),
                        ms(times[times.len() - 1]),
                        slow.len(),
                        slowest.join(", ")
                    );
                }
            }
        }
    }
}

/// `just test-crate-release engine_backend --test integration what_bodies_cost
/// -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn what_bodies_cost() {
    use std::time::Instant;
    let show = |what: &str, mut times: Vec<Duration>| {
        times.sort();
        let (middle, worst) = (times[times.len() / 2], times[times.len() - 1]);
        println!("{what}: median {middle:?}, worst {worst:?}");
    };
    // 10 km of ground with ten solid objects every 10 m.
    const PLACES: u32 = 1_000;
    let objects = (0..PLACES * 10)
        .map(|n| object(&format!("f{n}"), f64::from(n / 10) * 10.0, None, floor(4.0)))
        .collect();
    let (mut world, cells) = load(objects);
    let mut cells = cells.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let bytes = cells.keep_on_disk(&folder.path().join("cells")).unwrap();
    println!(
        "{} objects to disk: {bytes} bytes in {:?}",
        PLACES * 10,
        started.elapsed()
    );
    let mut streaming = LevelStreaming::new(cells);
    let place = |n: u32| f64::from(n % PLACES) * 10.0;

    let traveller = world.spawn();
    let mut times = Vec::new();
    for n in 1..200 {
        world.insert(traveller, body(place(n * 137), 0.0));
        let started = Instant::now();
        tick(&mut streaming, &mut world, Duration::ZERO);
        times.push(started.elapsed());
        while !streaming.step(&mut world, &[[0.0; 3]], Duration::MAX) {}
    }
    show("a body put on ground that is on disk", times);

    for count in [100, 1_000, 10_000] {
        let bodies: Vec<_> = (0..count).map(|_| world.spawn()).collect();
        for speed in [0.0, 30.0] {
            for (n, entity) in bodies.iter().enumerate() {
                world.insert(*entity, body(place(n as u32 * 7), speed));
            }
            tick(&mut streaming, &mut world, Duration::MAX);
            let mut times = Vec::new();
            for step in 1..100 {
                for (n, entity) in bodies.iter().enumerate().filter(|_| speed > 0.0) {
                    let x = place(n as u32 * 7) + speed * f64::from(step) / 60.0;
                    world.insert(*entity, body(x, speed));
                }
                let started = Instant::now();
                streaming.follow_bodies(&world);
                times.push(started.elapsed());
            }
            show(&format!("{count} bodies at {speed} m/s, a tick"), times);
        }
        for entity in bodies {
            world.despawn(entity);
        }
    }
}

#[test]
fn content_of_a_destroyed_folder_does_not_come_back() {
    WAYS.into_iter()
        .for_each(content_of_a_destroyed_folder_does_not_come_back_with);
}

fn content_of_a_destroyed_folder_does_not_come_back_with(load: Load) {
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

/// What a step writes it also reads into the indexes of the scene, so no later
/// one pays for the cells before it.
#[test]
fn no_step_leaves_the_indexes_behind() {
    let objects = (0..50)
        .flat_map(|n| {
            let (id, x) = (format!("o{n}"), f64::from(n) * 5.0);
            let child = object(&format!("{id}c"), 0.1, Some(&id), block(0.1));
            [object(&id, x, None, block(0.1)), child]
        })
        .collect();
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    for source in [0.0, 5000.0, 0.0] {
        while !streaming.step(&mut world, &[[source, 0.0, 0.0]], Duration::ZERO) {
            assert!(!pulsar_scene_model::follow_indexes(&world));
        }
        assert!(!pulsar_scene_model::follow_indexes(&world));
    }
    assert!(!ids(&world).is_empty());
    let o0 = world.entity_for("o0").unwrap();
    world.despawn_tree(o0);
    assert!(
        pulsar_scene_model::follow_indexes(&world),
        "what others write is behind until it is read"
    );
}

/// `f000` to `f499`, solid, 10 m apart; and as many blocks that are not.
fn long_floor() -> (World, LevelStreaming) {
    let floors =
        (0..500).map(|n| object(&format!("f{n:03}"), f64::from(n) * 10.0, None, floor(4.0)));
    let blocks =
        (0..500).map(|n| object(&format!("b{n:03}"), f64::from(n) * 10.0, None, block(1.0)));
    let (world, cells) = load(floors.chain(blocks).collect());
    (world, LevelStreaming::new(cells.unwrap()))
}

fn has(world: &World, id: &str) -> bool {
    world.entity_for(id).is_some()
}

/// As a tick does: the viewer is at the start of the level.
fn tick(streaming: &mut LevelStreaming, world: &mut World, budget: Duration) {
    streaming.follow_bodies(world);
    streaming.secure_bodies(world);
    streaming.step(world, &[[0.0; 3]], budget);
}

#[test]
fn a_body_at_rest_far_away_keeps_its_floor() {
    let (mut world, mut streaming) = long_floor();
    let crate_ = world.spawn();
    world.insert(crate_, body(3000.0, 0.0));
    tick(&mut streaming, &mut world, Duration::MAX);
    assert!(has(&world, "f300"), "under the body");
    assert!(!has(&world, "b300"), "nothing a body needs");
    assert!(!has(&world, "f200") && !has(&world, "f400"));
    assert!(has(&world, "f000") && has(&world, "b000"), "at the viewer");
    assert!(streaming.is_settled(&[[0.0; 3]]));
    streaming.follow_bodies(&world);
    assert!(streaming.is_settled(&[[0.0; 3]]), "it lies still");

    world.despawn(crate_);
    tick(&mut streaming, &mut world, Duration::MAX);
    assert!(!has(&world, "f300"), "nobody needs it any more");
}

#[test]
fn a_fast_body_finds_ground_whatever_the_budget() {
    let (mut world, mut streaming) = long_floor();
    let runner = world.spawn();
    const DT: f64 = 1.0 / 60.0;
    for speed in [30.0, 300.0] {
        let mut x = 1000.0;
        while x < 4000.0 {
            world.insert(runner, body(x, speed));
            tick(&mut streaming, &mut world, Duration::ZERO);
            // Until what the next tick brings in is solid.
            for ahead in [0.0, DT, 2.0 * DT, 0.5] {
                let under = format!("f{:03}", ((x + speed * ahead) / 10.0).round());
                assert!(has(&world, &under), "{under} at {x} and {speed} m/s");
            }
            x += speed * DT;
        }
    }
    // It leaves nothing behind.
    while !streaming.step(&mut world, &[[0.0; 3]], Duration::MAX) {}
    assert!(!has(&world, "f200") && has(&world, "f400"));
}

#[test]
fn a_body_put_somewhere_else_finds_ground_there() {
    let (mut world, mut streaming) = long_floor();
    let traveller = world.spawn();
    for x in [2000.0, 4000.0, 1000.0, 2000.0] {
        world.insert(traveller, body(x, 0.0));
        tick(&mut streaming, &mut world, Duration::ZERO);
        assert!(has(&world, &format!("f{:03}", x / 10.0)), "at {x}");
    }
    // Nowhere, and faster than there is world: it needs nothing, or a lot.
    for (x, speed) in [(f64::NAN, 0.0), (1.0e300, 1.0e300), (2000.0, 1.0e12)] {
        world.insert(traveller, body(x, speed));
        streaming.follow_bodies(&world);
    }
}

/// Metres are metres: what is solid does not shrink with its object.
#[test]
fn a_scaled_object_is_as_solid_as_it_was() {
    let mut small = object("small", 1000.0, None, floor(40.0));
    small["transform"]["scale"] = json!([0.01, 0.01, 0.01]);
    let (mut world, cells) = load(vec![small]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let edge = world.spawn();
    world.insert(edge, body(962.0, 0.0));
    tick(&mut streaming, &mut world, Duration::MAX);
    assert!(has(&world, "small"));
}

fn hull(reach: f32) -> Value {
    json!([{"class_name": "StreamingHull", "data": {"reach": reach}}])
}

#[test]
fn what_is_solid_in_its_own_units_grows_with_its_object() {
    let mut large = object("large", 5000.0, None, hull(4.0));
    large["transform"]["scale"] = json!([1.0, 10.0, 1.0]);
    for load in WAYS {
        let (mut world, cells) = load(vec![large.clone()]);
        let mut streaming = LevelStreaming::new(cells.unwrap());
        let edge = world.spawn();
        world.insert(edge, body(4962.0, 0.0));
        while !has(&world, "large") {
            tick(&mut streaming, &mut world, Duration::MAX);
        }
        world.insert(edge, body(1000.0, 0.0));
        tick(&mut streaming, &mut world, Duration::MAX);
        assert!(!has(&world, "large"));
    }
}

/// What is made of what its object shows is as large as that, and bodies wait
/// for it until it is loaded, as nobody else does.
#[test]
fn bodies_wait_for_what_a_solid_is_made_of() {
    let shows = |from_file: f32| {
        let data = json!({"radius": 20.0, "from_file": from_file});
        json!([{"class_name": "StreamingBlock", "data": data}])
    };
    let house = |id: &str, x: f64, from_file: f32| {
        let wall = object(&format!("{id} wall"), 30.0, Some(id), shows(from_file));
        [object(id, x, None, hull(0.0)), wall]
    };
    let objects = [
        house("house", 1000.0, LOADING),
        house("ready", 2000.0, 0.0),
        // It only shows: nobody waits for it.
        [
            object("picture", 1000.0, None, shows(LOADING)),
            object("empty", 0.0, None, hull(0.0)),
        ],
    ]
    .concat();
    for load in WAYS {
        let (mut world, cells) = load(objects.clone());
        assert!(has(&world, "empty"), "nothing says how far it goes");
        let mut streaming = LevelStreaming::new(cells.unwrap());
        let visitor = world.spawn();
        // In what the wall shows, further than the hull's own object.
        world.insert(visitor, body(1045.0, 0.0));
        while !has(&world, "house wall") {
            tick(&mut streaming, &mut world, Duration::ZERO);
            streaming.hold_bodies(&world);
            assert!(waits_at(&world, 1045.0), "until all of it is there");
        }
        for _ in 0..3 {
            tick(&mut streaming, &mut world, Duration::MAX);
            streaming.hold_bodies(&world);
            assert!(waits_at(&world, 1045.0) && !waits_at(&world, 1100.0));
        }
        let wall = world.entity_for("house wall").unwrap();
        let block = blocks_of(&world, wall)[0];
        world.get_mut::<StreamingBlock>(block).unwrap().from_file = 1.0;
        streaming.hold_bodies(&world);
        assert!(!waits_at(&world, 1045.0), "it is there");

        world.insert(visitor, body(2000.0, 0.0));
        while !has(&world, "ready") {
            tick(&mut streaming, &mut world, Duration::MAX);
        }
        streaming.hold_bodies(&world);
        assert!(!waits_at(&world, 2000.0), "it came with all it needs");
    }
}

/// While a cell comes in a little at a time, what is in the world of a hull is
/// not all that it is made of.
#[test]
fn half_an_object_is_still_arriving() {
    let parts = (0..30).map(|n| object(&format!("part{n}"), 0.0, Some("house"), block(1.0)));
    let house = [object("house", 0.0, None, hull(0.0))];
    let (mut world, cells) = load(house.into_iter().chain(parts).collect());
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let mut was_partly_there = false;
    while !streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO) {
        let Some(house) = world.entity_for("house") else {
            continue;
        };
        let all = world.descendants_of(Some(house));
        let is_whole =
            all.len() == 30 && all.iter().all(|part| !blocks_of(&world, *part).is_empty());
        was_partly_there |= !is_whole;
        assert!(is_whole || is_arriving(&world, house));
    }
    assert!(was_partly_there, "it came in one step");
    assert!(!is_arriving(&world, world.entity_for("house").unwrap()));
}

#[test]
fn a_reach_in_metres_is_the_same_at_any_scale() {
    let bell = |id: &str, scale: f64| {
        let heard = json!([{"class_name": "StreamingBell", "data": {"metres": 300.0}}]);
        let mut bell = object(id, 350.0, None, heard);
        bell["transform"]["scale"] = json!([scale, scale, scale]);
        bell
    };
    let far = object("far", 350.0, None, block(1.0));
    let (mut world, cells) = load(vec![bell("small", 0.1), bell("large", 10.0), far]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    tick(&mut streaming, &mut world, Duration::MAX);
    assert!(has(&world, "small") && has(&world, "large") && !has(&world, "far"));
    // Nobody hears it from here. It would still be there if it were as large as
    // it is loud, or its reach grew with its object.
    go(&mut streaming, &mut world, -250.0);
    assert!(!has(&world, "small") && !has(&world, "large"));
}

/// Whether a body at `x` is to stay where it is.
fn waits_at(world: &World, x: f64) -> bool {
    let at = pulsar_solids::Region::around(glam::DVec3::X * x, glam::DVec3::ONE);
    let mut coming = Vec::new();
    for (_, placed) in pulsar_solids::sources(world) {
        placed.source.all_coming(&mut coming);
    }
    coming.iter().any(|ground| ground.meets(&at))
}

/// A body has its ground or waits for it, and goes on once it is read.
#[test]
fn a_body_finds_ground_that_is_on_disk() {
    let floors = (0..500)
        .map(|n| object(&format!("f{n:03}"), f64::from(n) * 10.0, None, floor(4.0)))
        .collect();
    let (mut world, cells) = load_on_disk(floors);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    // Leaves the cells around the viewer still being read.
    let _ = streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO);
    let traveller = world.spawn();
    for x in [2000.0, 4000.0, 1000.0, 2000.0] {
        world.insert(traveller, body(x, 0.0));
        streaming.follow_bodies(&world);
        assert!(!streaming.is_reading(), "there is more to do than wait");
        let under = format!("f{:03}", x / 10.0);
        let started = std::time::Instant::now();
        loop {
            streaming.secure_bodies(&mut world);
            streaming.hold_bodies(&world);
            assert_ne!(has(&world, &under), waits_at(&world, x), "at {x}");
            let _ = streaming.step(&mut world, &[[0.0; 3]], Duration::ZERO);
            if !waits_at(&world, x) {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "at {x}");
            std::thread::yield_now();
            streaming.follow_bodies(&world);
        }
    }
}

#[test]
fn cells_on_disk_are_in_memory_only_while_they_are_needed() {
    let row = |count: u32| {
        (0..count)
            .map(|n| object(&format!("o{n:02}"), f64::from(n) * 20.0, None, block(1.0)))
            .collect()
    };
    let (mut world, cells) = load_on_disk(row(100));
    let mut streaming = LevelStreaming::new(cells.unwrap());
    assert_eq!(streaming.cells_in_memory(), 0);
    assert!(streaming.is_streamed_out("o50"), "known without its cell");
    for x in [0.0, 1000.0, 1980.0, 0.0] {
        go(&mut streaming, &mut world, x);
        let (loaded, all) = streaming.cells();
        assert_eq!(streaming.cells_in_memory(), loaded, "at {x}");
        assert!(loaded < 12 && all == 100, "{loaded} of {all} at {x}");
    }
}

/// A viewer that flies back and forth faster than the disk may answer, with a
/// frame's budget: what is in memory stays bounded, and wherever it stops all
/// that is near comes in, lap after lap.
#[test]
fn a_fast_viewer_leaves_no_holes_and_no_pile_in_memory() {
    let objects = (0..100)
        .map(|n| object(&format!("o{n:02}"), f64::from(n) * 20.0, None, block(1.0)))
        .collect();
    let (mut world, cells) = load_on_disk(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let stops = [0.0, 1000.0, 1980.0];
    let mut first = Vec::new();
    for lap in 0..20 {
        // 10 m a tick: 600 m/s at 60 ticks a second.
        for tick in 0..=396 {
            let x = 1980.0 - f64::from(tick - 198).abs() * 10.0;
            let _ = streaming.step(&mut world, &[[x, 0.0, 0.0]], Duration::from_micros(200));
            let held = streaming.cells_in_memory();
            assert!(held < 50, "{held} cells in memory at {x}, lap {lap}");
        }
        for (stop, x) in stops.into_iter().enumerate() {
            let started = std::time::Instant::now();
            while !streaming.step(&mut world, &[[x, 0.0, 0.0]], Duration::from_micros(200)) {
                assert!(started.elapsed() < Duration::from_secs(20), "lap {lap}, at {x}");
                std::thread::yield_now();
            }
            // What one stopping there for the first time gets.
            let near = (0..100).filter(|n| (f64::from(*n) * 20.0 - x).abs() <= 100.0);
            let there = ids(&world);
            for n in near {
                assert!(there.contains(&format!("o{n:02}")), "a hole: o{n:02}, lap {lap}");
            }
            if lap == 0 {
                first.push((there.len(), streaming.cells_in_memory()));
            }
            let (objects, held) = first[stop];
            assert!(there.len() <= objects + 4, "lap {lap}, at {x}: {there:?}");
            let now = streaming.cells_in_memory();
            assert!(now <= held + 4, "lap {lap}, at {x}: {now} cells, {held} at first");
        }
    }
}

#[test]
fn a_split_that_is_not_of_this_level_is_not_used() {
    let classes = pulsar_class::ClassRegistry::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    let level = level_of(100.0, vec![object("a", 0.0, None, block(1.0))]);
    std::fs::write(&path, &level).unwrap();
    assert!(
        open_cooked(&path, &classes).unwrap().is_none(),
        "none there"
    );

    let cooked = cook(level.as_bytes(), &classes).unwrap().unwrap();
    std::fs::write(cooked_path(&path), &cooked).unwrap();
    assert!(open_cooked(&path, &classes).unwrap().is_some());
    // In the plan, and in the last cell.
    for length in [40, cooked.len() - 1] {
        std::fs::write(cooked_path(&path), &cooked[..length]).unwrap();
        assert!(open_cooked(&path, &classes).is_err(), "cut to {length}");
    }
    std::fs::write(cooked_path(&path), &cooked).unwrap();
    std::fs::write(&path, format!("{level} ")).unwrap();
    assert!(open_cooked(&path, &classes).unwrap().is_none(), "changed");

    let whole = level.replace("\"level_streaming\":true", "\"level_streaming\":false");
    assert!(cook(whole.as_bytes(), &classes).unwrap().is_none());
}

/// With a frame's budget a step never waits for the disk: it says so, and the
/// cells come in once they are read.
#[test]
fn a_step_does_not_wait_for_the_disk() {
    let objects = (0..30)
        .map(|n| object(&format!("o{n:02}"), f64::from(n) * 20.0, None, block(1.0)))
        .collect();
    let (mut world, cells) = load_on_disk(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let mut step = |world: &mut World, x: f64| {
        let started = std::time::Instant::now();
        while !streaming.step(world, &[[x, 0.0, 0.0]], Duration::from_micros(200)) {
            assert!(!streaming.is_settled(&[[x, 0.0, 0.0]]));
            while streaming.is_reading() {
                assert!(started.elapsed() < Duration::from_secs(20), "it never came");
                std::thread::yield_now();
            }
        }
    };
    step(&mut world, 0.0);
    assert_eq!(ids(&world), ["o00", "o01", "o02", "o03", "o04", "o05"]);
    // There and back before all of it was read.
    let _ = streaming.step(&mut world, &[[500.0, 0.0, 0.0]], Duration::ZERO);
    let _ = streaming.step(&mut world, &[[500.0, 0.0, 0.0]], Duration::ZERO);
    let mut step = |world: &mut World, x: f64| {
        while !streaming.step(world, &[[x, 0.0, 0.0]], Duration::from_micros(200)) {}
    };
    step(&mut world, 0.0);
    assert_eq!(ids(&world), ["o00", "o01", "o02", "o03", "o04", "o05"]);
}

#[test]
fn the_file_of_the_cells_leaves_nothing_behind() {
    let folder = tempfile::tempdir().unwrap();
    let (mut world, cells) = load(vec![object("a", 0.0, None, block(1.0))]);
    let mut cells = cells.unwrap();
    cells.keep_on_disk(folder.path()).unwrap();
    let mut streaming = LevelStreaming::new(cells);
    go(&mut streaming, &mut world, 0.0);
    assert_eq!(ids(&world), ["a"]);
    drop(streaming);
    // Its thread ends by itself.
    let started = std::time::Instant::now();
    while std::fs::read_dir(folder.path()).unwrap().count() > 0 {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::yield_now();
    }
}

/// No room, no folder: the level streams from memory.
#[test]
fn cells_that_cannot_be_written_stay_in_memory() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a file");
    std::fs::write(&file, "x").unwrap();
    let (mut world, cells) = load(vec![object("a", 0.0, None, block(1.0))]);
    let mut cells = cells.unwrap();
    assert!(cells.keep_on_disk(&file).is_err());
    go(&mut LevelStreaming::new(cells), &mut world, 0.0);
    assert_eq!(ids(&world), ["a"]);
}

/// `n000` to `n499`, solid, 10 m apart on `planet`, which is `x` from the
/// middle of the world; and `still`, a block at the middle.
fn planet(x: f64) -> (World, LevelStreaming) {
    let mut ground = object("planet", x, None, undeclared(""));
    ground["props"] = json!({"rigid_frame": true});
    let mut objects = vec![ground, object("still", 0.0, None, block(1.0))];
    objects.extend((0..500).map(|n| {
        let at = f64::from(n) * 10.0;
        object(&format!("n{n:03}"), at, Some("planet"), floor(4.0))
    }));
    let (world, cells) = load(objects);
    let cells = cells.unwrap();
    assert_eq!(cells.objects(), 501, "the planet itself stays");
    (world, LevelStreaming::new(cells))
}

/// Put the planet `x` from the middle of the world, and say where `on` of its
/// axis is there.
fn carry(world: &mut World, x: f64, on: f64) -> [f64; 3] {
    let planet = world.entity_for("planet").unwrap();
    let moved = world
        .shared_view()
        .update::<Transform>(planet, |value| value.position[0] = x);
    moved.unwrap();
    let matrix = engine_backend::scene::hierarchy_transform::world_matrix_of(world, planet);
    let at = matrix.unwrap() * glam::DVec4::new(on, 0.0, 0.0, 1.0);
    [at.x, at.y, at.z]
}

#[test]
fn what_is_on_a_moving_planet_streams_there() {
    const DT: Duration = Duration::from_millis(16);
    const FAR: f64 = 2.0e10;
    let (mut world, mut streaming) = planet(FAR);
    let viewer = carry(&mut world, FAR, 1000.0);
    streaming.follow_frames(&world, Duration::ZERO);
    assert!(streaming.step(&mut world, &[viewer], Duration::MAX));
    assert!(has(&world, "n100") && !has(&world, "n200"));
    assert!(!has(&world, "still"), "nobody is at the middle");

    // It goes at 30 km/s and the viewer with it: nothing comes or goes.
    let before = ids(&world);
    for tick in 1..100 {
        let viewer = carry(&mut world, FAR + f64::from(tick) * 480.0, 1000.0);
        streaming.follow_frames(&world, DT);
        assert!(streaming.is_settled(&[viewer]), "in tick {tick}");
        streaming.step(&mut world, &[viewer], Duration::MAX);
        assert_eq!(ids(&world), before, "in tick {tick}");
    }
    // The viewer walks on it.
    let viewer = carry(&mut world, FAR, 2000.0);
    streaming.follow_frames(&world, DT);
    assert!(streaming.step(&mut world, &[viewer], Duration::MAX));
    assert!(!has(&world, "n100") && has(&world, "n200"));
    // It goes away from under the viewer.
    carry(&mut world, 3.0 * FAR, 0.0);
    streaming.follow_frames(&world, DT);
    assert!(streaming.step(&mut world, &[viewer], Duration::MAX));
    assert!(!has(&world, "n200"));
}

/// Nobody writes its transform: it goes by its pose alone, and spins.
#[test]
fn what_is_on_a_planet_that_goes_by_itself_streams_there() {
    use engine_backend::scene::frames;
    const DT: Duration = Duration::from_millis(16);
    const FAR: f64 = 1.496e11;
    let (mut world, mut streaming) = planet(FAR);
    let owner = world.entity_for("planet").unwrap();
    let pose = frames::FramePose {
        position: glam::DVec3::new(FAR, 0.0, 0.0),
        velocity: glam::DVec3::new(0.0, 0.0, 30_000.0),
        spin: glam::DVec3::new(0.0, 1.0, 0.0),
        ..Default::default()
    };
    frames::set_pose(&mut world, owner, pose).unwrap();
    let viewer = |world: &World, on: f64| {
        let on = frames::Place {
            frame: frames::frame_key("planet"),
            at: glam::DVec3::new(on, 0.0, 0.0),
        };
        let time = frames::frame_time(world);
        let place = frames::convert(world, on, frames::LEVEL_FRAME, time).unwrap();
        place.at.to_array()
    };
    streaming.follow_frames(&world, Duration::ZERO);
    let start = viewer(&world, 1000.0);
    assert!(streaming.step(&mut world, &[start], Duration::MAX));
    assert!(has(&world, "n100") && !has(&world, "n200"));
    let before = ids(&world);
    for tick in 1..100 {
        frames::pass_time(&mut world, DT);
        let viewer = viewer(&world, 1000.0);
        streaming.follow_frames(&world, DT);
        assert!(streaming.is_settled(&[viewer]), "in tick {tick}");
        streaming.step(&mut world, &[viewer], Duration::MAX);
        assert_eq!(ids(&world), before, "in tick {tick}");
    }
    let went = glam::DVec3::from_array(viewer(&world, 0.0)).z;
    assert!((went - 30_000.0 * 99.0 * 0.016).abs() < 1e-3, "{went}");
}

#[test]
fn a_range_holds_on_a_moving_planet() {
    const DT: Duration = Duration::from_millis(16);
    const FAR: f64 = 2.0e10;
    let mut ground = object("planet", FAR, None, undeclared(""));
    ground["props"] = json!({"rigid_frame": true});
    let (mut world, cells) = load(vec![
        ground,
        with_range(object("tower", 0.0, Some("planet"), block(1.0)), 700.0),
        object("shop", 5.0, Some("planet"), block(1.0)),
    ]);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    let there: [(f64, f64, &[&str]); 4] = [
        (FAR, 600.0, &["planet", "tower"]),
        (3.0 * FAR, 600.0, &["planet", "tower"]),
        (3.0 * FAR, 50.0, &["planet", "shop", "tower"]),
        (FAR, 2000.0, &["planet"]),
    ];
    for (x, on, here) in there {
        let viewer = carry(&mut world, x, on);
        streaming.follow_frames(&world, DT);
        assert!(streaming.step(&mut world, &[viewer], Duration::MAX));
        assert_eq!(ids(&world), here, "{on} m from it, at {x}");
    }
}

#[test]
fn a_body_on_a_moving_planet_has_only_its_ground() {
    const DT: Duration = Duration::from_millis(16);
    const SPEED: f64 = 30_000.0;
    let (mut world, mut streaming) = planet(1.0e9);
    let rider = world.spawn();
    // What it says of its speed: in the world, and over the ground.
    for said in [SPEED, 0.0] {
        for tick in 1..60 {
            let x = 1.0e9 + f64::from(tick) * SPEED * DT.as_secs_f64();
            let position = carry(&mut world, x, 3000.0);
            world.insert(
                rider,
                TestBody(StreamingBody {
                    position,
                    velocity: [said, 0.0, 0.0],
                    radius: 1.0,
                }),
            );
            // The first look at it knows nothing of how the planet goes.
            let step = if tick == 1 { Duration::ZERO } else { DT };
            streaming.follow_frames(&world, step);
            streaming.follow_bodies(&world);
            streaming.secure_bodies(&mut world);
            streaming.step(&mut world, &[[0.0; 3]], Duration::MAX);
            assert!(has(&world, "n300"), "under it in tick {tick}");
            if tick > 1 {
                assert!(!has(&world, "n000") && !has(&world, "n499"), "far from it");
            }
        }
    }
}

/// The level, a ship, a lift in it and another ship have something at the same
/// place, each in its own axes, and a room of another content does too. A region
/// is of one of them only, by the frame it is in, and is the same one in the
/// editor and in a package.
#[test]
fn regions_of_several_spaces_are_told_apart_in_a_package_too() {
    use engine_backend::scene::{frames, partitions};
    let frame = |id: &str, x: f64, parent: Option<&str>| {
        let mut frame = object(id, x, parent, undeclared(""));
        frame["props"] = json!({ "rigid_frame": true });
        frame["transform"]["rotation"] = json!([0.0, 0.0, 0.0]);
        frame
    };
    let level = || {
        let mut room = object("room", 0.0, None, block(1.0));
        room["props"] = json!({ "content_space": 4 });
        let mut objects = vec![
            frame("ship", 1000.0, None),
            frame("lift", 5000.0, Some("ship")),
            frame("other ship", -3000.0, None),
            room,
        ];
        for space in [None, Some("ship"), Some("lift"), Some("other ship")] {
            let id = format!("in {}", space.unwrap_or("the level"));
            objects.push(object(&id, 0.0, space, block(1.0)));
        }
        objects
    };
    let stays = ["lift", "other ship", "room", "ship"];
    let mut seen = Vec::new();
    for load in WAYS {
        let (mut world, cells) = load(level());
        let mut streaming = LevelStreaming::new(cells.unwrap());
        assert_eq!(streaming.cells().1, 4, "one region for each space");
        let room = world.entity_for("room").unwrap();
        assert_eq!(partitions::space_of(&world, room), 4, "it has its tag");

        let mut regions = Vec::new();
        for (x, space) in [
            (0.0, None),
            (1000.0, Some("ship")),
            (6000.0, Some("lift")),
            (-3000.0, Some("other ship")),
        ] {
            go(&mut streaming, &mut world, x);
            let inside = format!("in {}", space.unwrap_or("the level"));
            let mut here: Vec<&str> = stays.to_vec();
            here.push(&inside);
            here.sort_unstable();
            assert_eq!(ids(&world), here, "at {x}");

            let object = world.entity_for(&inside).unwrap();
            let above = world.parent_of(object);
            assert_eq!(above, space.and_then(|space| world.entity_for(space)));
            let key = above.and_then(|above| frames::frame_key_of(&world, above));
            assert_eq!(key, space.map(frames::frame_key), "the same key everywhere");

            let reports = streaming.cell_reports();
            let [region] = &reports[..] else {
                panic!("at {x}: {reports:?}");
            };
            assert_eq!(region.cell.frame.as_deref(), space);
            regions.push(region.cell.clone());
        }
        let mut distinct: Vec<_> = regions.iter().map(|region| region.id).collect();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), 4, "at one place, and still four regions");
        seen.push(regions);
    }
    assert_eq!(seen[0], seen[1], "with its regions on disk");
    assert_eq!(seen[0], seen[2], "in a package");
}

/// Two rooms 1 km apart, 10 m cells.
fn two_places() -> (World, LevelStreaming) {
    let (world, cells) = load(vec![
        object("here", 0.0, None, block(1.0)),
        object("there", 1000.0, None, block(1.0)),
    ]);
    (world, LevelStreaming::new(cells.unwrap()))
}

/// As a tick does, with what running code asked for.
fn tick_with_sources(streaming: &mut LevelStreaming, world: &mut World) {
    let wanted = sources::collect(world, vec![StreamingSource::at([0.0; 3])]);
    streaming.step(world, &wanted, Duration::MAX);
    sources::tell_areas(world, |id| streaming.area(id));
}

#[test]
fn a_source_brings_a_place_in_and_says_when_it_is_there() {
    let (mut world, mut streaming) = two_places();
    tick_with_sources(&mut streaming, &mut world);
    assert!(has(&world, "here") && !has(&world, "there"));

    let id = sources::add(&world, StreamingSource::at([1000.0, 0.0, 0.0]));
    let loading = AreaState::Loading { left: 0 };
    assert_eq!(sources::area_state(&world, id), loading, "nobody looked");
    tick_with_sources(&mut streaming, &mut world);
    assert!(has(&world, "here") && has(&world, "there"));
    assert_eq!(sources::area_state(&world, id), AreaState::Ready);
    assert_eq!(sources::streaming_sources(&world).len(), 2);

    // Where it is now nobody has looked yet.
    assert!(sources::set(
        &world,
        id,
        StreamingSource::at([500.0, 0.0, 0.0])
    ));
    assert_eq!(sources::area_state(&world, id), loading);
    tick_with_sources(&mut streaming, &mut world);
    assert!(!has(&world, "there"));
    assert_eq!(sources::area_state(&world, id), AreaState::Ready, "nothing");

    assert!(sources::remove(&world, id) && !sources::remove(&world, id));
    assert_eq!(sources::area_state(&world, id), AreaState::Unknown);
    sources::clear(&world);
    let next = sources::add(&world, StreamingSource::at([0.0; 3]));
    assert_ne!(next, id, "an old id is never another source");
}

/// Two plugins with a say in areas, neither of them ready while a test says so.
#[derive(Default)]
struct Waiting {
    not_ready: AtomicBool,
    asked: AtomicUsize,
}

fn is_ready(world: &World, _: &StreamingSource) -> bool {
    let waiting = world.extension::<Waiting>();
    waiting.asked.fetch_add(1, Ordering::Relaxed);
    !waiting.not_ready.load(Ordering::Relaxed)
}

pulsar_plugins::inventory::submit! {
    sources::AreaReadyRegistration {
        origin: "engine:level_streaming_test",
        name: "test.first",
        is_ready,
    }
}

pulsar_plugins::inventory::submit! {
    sources::AreaReadyRegistration {
        origin: "engine:level_streaming_test",
        name: "test.second",
        is_ready,
    }
}

/// A plugin may begin its part when it is asked, so none waits for another.
#[test]
fn every_plugin_is_asked_about_an_area_also_after_one_that_is_not_ready() {
    let (mut world, mut streaming) = two_places();
    let id = sources::add(&world, StreamingSource::at([1000.0, 0.0, 0.0]));
    tick_with_sources(&mut streaming, &mut world);
    let waiting = world.extension::<Waiting>();
    waiting.not_ready.store(true, Ordering::Relaxed);
    let loading = AreaState::Loading { left: 0 };
    assert_eq!(sources::area_state(&world, id), loading);
    assert_eq!(waiting.asked.swap(0, Ordering::Relaxed), 2);
    waiting.not_ready.store(false, Ordering::Relaxed);
    assert_eq!(sources::area_state(&world, id), AreaState::Ready);
    assert_eq!(waiting.asked.load(Ordering::Relaxed), 2);
}

#[test]
fn every_cell_is_told_once_each_way() {
    let (mut world, mut streaming) = long_floor();
    let mut here = std::collections::HashSet::new();
    let mut told = 0;
    for x in (0..=1000).step_by(50).chain((0..=1000).rev().step_by(50)) {
        go(&mut streaming, &mut world, f64::from(x));
        let changes = streaming.changes();
        assert!(changes.failed.is_empty());
        for cell in &changes.loaded {
            assert!(here.insert(cell.id), "in already");
            assert!(cell.min[0] <= cell.max[0]);
        }
        for cell in &changes.unloaded {
            assert!(here.remove(&cell.id), "was not in");
        }
        told += changes.loaded.len();
        let now: std::collections::HashSet<_> = streaming
            .loaded_cells()
            .iter()
            .map(|cell| cell.id)
            .collect();
        assert_eq!(here, now);
    }
    assert!(told > here.len() && !here.is_empty());
    assert!(streaming.changes().is_empty(), "nothing happened since");
    assert_eq!(streaming.end().unloaded.len(), here.len());
    assert!(streaming.end().is_empty());
}

/// The sun has no place, wherever it stands; what says how far it matters has
/// one, and so has what is under it or over it.
#[test]
fn what_says_no_reach_has_no_place() {
    let level = json!({
        "objects": [
            {"id": "sun"}, {"id": "script"}, {"id": "house"}, {"id": "player"}, {"id": "mark"},
            {"id": "folder"}, {"id": "lamp", "parent": "folder"}, {"id": "note", "parent": "folder"},
            {"id": "sky"}, {"id": "cloud", "parent": "sky"},
        ],
        "components": {
            "sun": block(-1.0), "script": undeclared(""), "house": block(2.0),
            // In whichever order they are.
            "player": [undeclared("")[0], floor(1.0)[0]],
            "note": undeclared(""), "lamp": block(3.0),
            "cloud": undeclared(""),
        },
    });
    let found: std::collections::BTreeSet<String> = placeless(&level).into_iter().collect();
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        ["script", "sky", "sun"]
    );
}

/// What is at the head of an object's file: enough to plan with, and to tell
/// that it is old.
#[test]
fn a_head_says_what_the_plan_reads() {
    let folder = tempfile::tempdir().unwrap();
    let asset = folder.path().join("house.mesh");
    let name = asset.to_string_lossy().into_owned();
    std::fs::write(&asset, "a").unwrap();
    let of_asset = |asset: &str| json!([{"class_name": "StreamingMesh", "data": {"asset": asset}}]);
    let level = json!({
        "objects": [
            {"id": "house", "props": {"layer": "Town", "always_loaded": true, "load_range": 700.0, "note": 1}},
            {"id": "two"}, {"id": "one of two"}, {"id": "gone"}, {"id": "sun"}, {"id": "mark"},
        ],
        "components": {
            "house": of_asset(&name),
            "two": [block(2.0)[0], block(1.7320508)[0], floor(3.0)[0], undeclared("")[0]],
            "one of two": [block(2.0)[0], block(-1.0)[0], floor(3.0)[0]],
            "gone": of_asset("no such.mesh"), "sun": block(-1.0),
        },
    });
    let more = |id: &str| {
        let mut objects = level["objects"].as_array().unwrap().iter();
        let object = objects.find(|it| it["id"] == id).unwrap();
        Value::Object((heads(&level).more)(object))
    };
    let house = |stamp: &str| {
        json!({
            "assets": {"StreamingMesh": {name.as_str(): stamp}},
            "props": {"always_loaded": true, "layer": "Town", "load_range": 700.0},
            // Not 0.10000000149011612, which is how an f64 has it.
            "reach": {"StreamingMesh": 0.1},
        })
    };
    assert_eq!(more("house"), house("ca978112ca1bbdca"));
    std::fs::write(&asset, "b").unwrap();
    assert_eq!(more("house"), house("3e23e8160039594a"));
    let two = json!({"reach": {"StreamingBlock": 2.0, "StreamingFloor": 3.0}});
    assert_eq!(more("two"), two);
    assert_eq!(
        more("one of two"),
        json!({"reach": {"StreamingFloor": 3.0}})
    );
    for nothing in ["gone", "sun", "mark"] {
        assert_eq!(more(nothing), json!({}), "{nothing}");
    }
    assert_eq!(heads(&level).placeless, placeless(&level));
}

/// Every asset a reach comes from is named with its version, or the reach is not
/// there: a file that changed must not be missed.
#[test]
fn a_head_names_every_asset_of_a_reach() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
    let [house, bones, gone] = ["house.mesh", "house.skeleton", "gone.skeleton"].map(file);
    // Long enough ago for the second save not to read it again.
    let write = |path: &str, text: &str, seconds: u64| {
        std::fs::write(path, text).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    };
    write(&house, "a", 100);
    write(&bones, "a", 100);
    let mesh = |skeleton: &str| {
        json!({
            "class_name": "StreamingMesh",
            "data": {"asset": house.as_str(), "skeleton": skeleton},
        })
    };
    let level = json!({
        "objects": [{"id": "hero"}, {"id": "two"}, {"id": "one is gone"}],
        "components": {
            "hero": [mesh(&bones)],
            "two": [mesh(""), mesh(&bones), block(2.0)[0]],
            "one is gone": [mesh(&bones), mesh(&gone), block(2.0)[0]],
        },
    });
    let more = |at: usize| Value::Object((heads(&level).more)(&level["objects"][at]));
    let (a, b) = ("ca978112ca1bbdca", "3e23e8160039594a");
    let both =
        |bones_now: &str| json!({"StreamingMesh": {house.as_str(): a, bones.as_str(): bones_now}});
    for _ in 0..2 {
        assert_eq!(more(0)["assets"], both(a));
    }
    write(&bones, "b", 50);
    assert_eq!(more(0)["assets"], both(b));
    assert_eq!(more(1)["assets"], both(b));
    assert_eq!(more(2), json!({"reach": {"StreamingBlock": 2.0}}));
}

#[test]
fn the_planned_cells_are_where_the_objects_are() {
    let mut prepared = prepare(vec![
        object("near", 0.0, None, block(1.0)),
        object("far", 4096.0, None, block(1.0)),
    ]);
    prepared.validate().unwrap();
    let cells = prepared
        .split_for_streaming(&Default::default())
        .expect("the level streams")
        .planned_cells();
    assert_eq!(cells.iter().map(|cell| cell.objects).sum::<usize>(), 2);
    for x in [0.0, 4096.0] {
        let holds = |cell: &&PlannedCell| cell.min[0] <= x && x <= cell.max[0];
        let cell = cells.iter().find(holds).expect("a cell around each");
        assert_eq!((cell.frame.as_deref(), cell.layer.as_deref()), (None, None));
        assert!(!cell.scenery);
    }
}
