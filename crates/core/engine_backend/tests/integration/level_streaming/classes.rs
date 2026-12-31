//! Placed classes that say they may leave the world.

use std::collections::HashSet;

use engine_backend::scene::level_streaming::LevelScripts;
use pulsar_class::construction::ConstructionHook;
use pulsar_class::ClassRegistry;
use pulsar_scenedb::Entity;

use super::*;

const LAMP: &str = "77777777-7777-4777-8777-777777777777";

pulsar_plugins::inventory::submit! {
    ConstructionHook {
        applies: |class| class.name == "Shaped",
        run: |_, _, _, _| {},
    }
}

/// The classes `Door`, a `component` with another on an object of its own;
/// `Rock`, which does not say that it leaves; and `Shaped`, which its
/// construction script makes.
struct Classes {
    project: tempfile::TempDir,
    registry: ClassRegistry,
}

impl Classes {
    fn of(component: &str) -> Self {
        let project = tempfile::tempdir().unwrap();
        for name in ["Door", "Rock", "Shaped"] {
            let dir = project.path().join("src").join("classes").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let own = |slot: &str| json!({ "slot_id": slot, "class_name": component, "enabled": true, "data": { "radius": 1.0 } });
            let mut components = vec![own("66666666-6666-4666-8666-666666666666"), own(LAMP)];
            if name != "Rock" {
                components.push(json!({
                    "slot_id": "88888888-8888-4888-8888-888888888888",
                    "class_name": "LevelStreamingComponent", "enabled": true, "data": {},
                }));
            }
            let prefab = json!({ "prefab_version": 1, "name": name, "components": components });
            std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
            let id = json!({ "id": format!("{name}-guid") });
            std::fs::write(dir.join("class.json"), id.to_string()).unwrap();
        }
        let registry = ClassRegistry::scan(project.path());
        assert_eq!(registry.entries().len(), 3);
        Self { project, registry }
    }

    fn prepare(&self, objects: Vec<Value>) -> PreparedLevelFile {
        self.prepare_level(&level_of(100.0, objects))
    }

    fn prepare_level(&self, level: &str) -> PreparedLevelFile {
        let path = self.project.path().join("test.level");
        std::fs::write(&path, level).unwrap();
        RuntimeLevel::prepare(&path, &self.registry).unwrap()
    }
}

fn placed(id: &str, x: f64, class: &str) -> Value {
    let data = json!({ "class": format!("{class}-guid"), "class_name": class });
    let instance = json!([{ "class_name": "ClassInstance", "enabled": true, "data": data }]);
    object(id, x, None, instance)
}

fn lamp(id: &str) -> String {
    pulsar_class::child_stable_id(id, LAMP)
}

fn always_loaded(mut object: Value) -> Value {
    object["props"] = json!({ "always_loaded": true });
    object
}

fn objects() -> Vec<Value> {
    let mut frame = placed("frame", 0.0, "Door");
    frame["props"] = json!({ "rigid_frame": true });
    vec![
        placed("door", 0.0, "Door"),
        always_loaded(placed("kept", 0.0, "Door")),
        placed("rock", 0.0, "Rock"),
        placed("shaped", 0.0, "Shaped"),
        placed("unknown", 0.0, "Nothing"),
        frame,
        object("block", 0.0, None, block(1.0)),
    ]
}

/// What a test's scripts were asked and told.
#[derive(Default)]
struct Asked {
    refuses: bool,
    left: Vec<Vec<String>>,
    there: Vec<Vec<String>>,
    forgotten: HashSet<String>,
}

struct Scripts(Arc<Mutex<Asked>>);

fn names(world: &World, objects: &[Entity]) -> Vec<String> {
    let names = objects.iter().map(|it| world.stable_id_of(*it).unwrap());
    let mut names: Vec<_> = names.map(str::to_owned).collect();
    names.sort_unstable();
    names
}

impl LevelScripts for Scripts {
    fn look_anew(&mut self) {}

    fn may_leave(
        &mut self,
        world: &World,
        objects: &[Entity],
        streams: &dyn Fn(Entity) -> bool,
        _: bool,
    ) -> bool {
        let is_streamed = |id: &str| streams(world.entity_for(id).unwrap());
        assert!(is_streamed("door") && !is_streamed("kept"));
        assert_eq!(names(world, objects), ["door", &lamp("door")]);
        !self.0.lock().unwrap().refuses
    }

    fn leave(&mut self, world: &World, objects: &[Entity]) {
        let mut asked = self.0.lock().unwrap();
        asked.left.push(names(world, objects));
    }

    fn are_there(&mut self, world: &World, objects: &[Entity]) {
        let mut asked = self.0.lock().unwrap();
        asked.there.push(names(world, objects));
    }

    fn forget(&mut self, ids: &HashSet<String>) {
        let mut asked = self.0.lock().unwrap();
        asked.forgotten.extend(ids.iter().cloned());
    }
}

/// What may leave is in the cells with all it is made of, and what stays is
/// still named by its class: the level makes it.
#[test]
fn only_classes_that_say_so_are_in_cells() {
    let classes = Classes::of("StreamingBlock");
    let mut level = classes.prepare(objects());
    let before = level.component_records(&|_| true);
    let cells = level.split_for_streaming(&Default::default()).unwrap();
    assert_eq!(cells.objects(), 3, "the block, the door and its lamp");
    assert!(cells.has_classes());
    let after = level.component_records(&|_| true);
    let mut left: Vec<&str> = after.keys().map(String::as_str).collect();
    left.sort_unstable();
    assert_eq!(left, ["frame", "kept", "rock", "shaped", "unknown"]);
    for (id, records) in &after {
        assert_eq!(json!(records), json!(before[id]), "{id}");
    }
    let mut world = World::new();
    RuntimeLevel::apply_prepared(level, &mut world).unwrap();
    assert!(world.entity_for(&lamp("kept")).is_some());

    // Nothing of it leaves: it is the level it was.
    let mut whole = classes.prepare(vec![always_loaded(placed("kept", 0.0, "Door"))]);
    let before = whole.component_records(&|_| true);
    assert!(whole.split_for_streaming(&Default::default()).is_none());
    assert_eq!(json!(whole.component_records(&|_| true)), json!(before));

    let mut level = classes.prepare(objects());
    level.keep_classes_loaded();
    let cells = level.split_for_streaming(&Default::default()).unwrap();
    assert!(cells.objects() == 1 && !cells.has_classes());
}

/// A door leaves with the word of whoever runs its script, and not without one.
#[test]
fn a_class_leaves_with_its_script() {
    let classes = Classes::of("StreamingBlock");
    let load = || {
        let mut level = classes.prepare(objects());
        let cells = level.split_for_streaming(&Default::default());
        let mut world = World::new();
        RuntimeLevel::apply_prepared(level, &mut world).unwrap();
        (world, LevelStreaming::new(cells.unwrap()))
    };
    let is_there = |world: &World| world.entity_for("door").is_some();

    let (mut world, mut streaming) = load();
    go(&mut streaming, &mut world, 0.0);
    go(&mut streaming, &mut world, 500.0);
    assert!(is_there(&world) && world.entity_for("block").is_none());

    let (mut world, mut streaming) = load();
    let asked = Arc::new(Mutex::new(Asked::default()));
    streaming.leave_with_scripts(Scripts(Arc::clone(&asked)));
    let unit = vec!["door".to_owned(), lamp("door")];
    go(&mut streaming, &mut world, 0.0);
    let there = std::mem::take(&mut asked.lock().unwrap().there);
    assert_eq!(
        there,
        [["block".to_owned(), "door".to_owned(), lamp("door")]]
    );
    asked.lock().unwrap().refuses = true;
    go(&mut streaming, &mut world, 500.0);
    assert!(is_there(&world) && asked.lock().unwrap().left.is_empty());
    asked.lock().unwrap().refuses = false;
    streaming.follow_frames(&world, Duration::from_secs(5));
    go(&mut streaming, &mut world, 500.0);
    assert!(!is_there(&world) && world.entity_for(&lamp("door")).is_none());
    assert_eq!(asked.lock().unwrap().left, [unit]);

    assert!(asked.lock().unwrap().forgotten.is_empty());
    streaming.destroy(&world, "door");
    assert!(asked.lock().unwrap().forgotten.contains("door"));
}

/// A door acts, so no setting of the graphics takes it out, whatever it is made
/// of.
#[test]
fn a_class_is_no_scenery() {
    let classes = Classes::of("StreamingBush");
    let mut level = classes.prepare(vec![placed("door", 80.0, "Door")]);
    let cells = level.split_for_streaming(&Default::default()).unwrap();
    let (mut world, mut streaming) = (World::new(), LevelStreaming::new(cells));
    streaming.set_scenery_distance(0.1);
    go(&mut streaming, &mut world, 0.0);
    assert!(world.entity_for("door").is_some());
}

/// A field of doors, too dense for the largest cells, has the same cells in a
/// new game and in a saved one.
#[test]
fn a_saved_game_has_the_sizes_of_a_new_one_with_classes() {
    let classes = Classes::of("StreamingBlock");
    let doors = (0..40 * 40).map(|n| {
        let mut door = placed(&format!("door_{n}"), f64::from(n / 40) * 25.0, "Door");
        door["transform"]["position"][2] = json!(f64::from(n % 40) * 25.0);
        door
    });
    let mut level: Value = serde_json::from_str(&level_of(100.0, doors.collect())).unwrap();
    level["world_settings"]["streaming_cell_size"] = json!("auto");
    level["world_settings"]["streaming_load_range"] = json!("auto");
    let mut level = classes.prepare_level(&level.to_string());
    let mut saved = level.clone();
    saved.settle_streaming_sizes();
    let new = level.split_for_streaming(&Default::default()).unwrap();
    assert_eq!(
        saved.world_settings()["streaming_cell_size"],
        json!(new.settings().cell_size)
    );
    assert!(new.settings().cell_size < 256.0, "{:?}", new.settings());
}
