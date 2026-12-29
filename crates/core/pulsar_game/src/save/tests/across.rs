//! What a server knows of what stands just across the edge of its zone.

use pulsar_class::replication::Copied;
use pulsar_script_vm::{ModuleBuilder, NativeRegistry, ReplicateTo, RunsOn};

use super::gateway::{which, x, World, NORTH, SOUTH, WEST};
use super::zones::{change_level, land_project};
use super::*;

const DOOR: &str = "Door-guid";

/// `knock(n)` runs on the server and remembers `n` in `knocked`, which players
/// see.
fn door() -> Module {
    let natives = NativeRegistry::new();
    let mut module = ModuleBuilder::new("Door", &natives);
    let knocked = module.add_variable("knocked", Type::Int, None, None);
    let knocked = knocked.unwrap();
    module.replicate_variable(knocked, ReplicateTo::Everyone);
    let begun = module.add_variable("begun", Type::Int, None, None).unwrap();
    let knock = module
        .declare_function("knock", vec![Type::Int], Type::Unit, true)
        .unwrap();
    let mut f = module.begin_function(knock);
    let opened = module.open_remote(&mut f, knock, RunsOn::Server, true);
    opened.unwrap();
    let argument = f.param_reg(0);
    module.store_var(&mut f, knocked, argument).unwrap();
    f.ret(None);
    module.finish_function(knock, f).unwrap();
    let tick = module
        .declare_function("tick", vec![Type::Float], Type::Unit, true)
        .unwrap();
    let mut f = module.begin_function(tick);
    let (one, _) = module.load_constant(&mut f, Constant::Int(1)).unwrap();
    module.store_var(&mut f, begun, one).unwrap();
    f.ret(None);
    module.finish_function(tick, f).unwrap();
    module.finish().unwrap()
}

/// The land with a door in the north, 10 m from the south.
fn door_project() -> Project {
    let dir = land_project(1);
    write_class(dir.path(), "Door", DOOR, Some(door()), None);
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut object = level["objects"][0].clone();
    object["id"] = json!("door");
    object["transform"]["position"] = json!([90.0, 0.0, -10.0]);
    level["objects"].as_array_mut().unwrap().push(object);
    level["components"]["door"] = json!([placed(DOOR, "Door"), vault(5, None)]);
    std::fs::write(path, level.to_string()).unwrap();
    dir
}

fn is_copy(world: &World, zone: usize, id: &str) -> bool {
    let store = world.zone(zone).scene_store.read();
    let object = store.world.entity_for(id);
    object.is_some_and(|it| store.world.get::<Copied>(it).is_some())
}

fn int(world: &World, zone: usize, name: &str) -> i64 {
    let game = world.zone(zone);
    let has = {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        let id = instance_id_for("door", &DOOR.into());
        driver.runtime().class_of(&id).is_some()
    };
    let value = has.then(|| variable(game, "door", DOOR, name));
    value.and_then(|value| value.as_int()).unwrap_or(-1)
}

fn knock(world: &World, zone: usize, with: i64) {
    let game = world.zone(zone);
    let entity = which(game, "door").unwrap();
    let mut store = game.scene_store.write();
    let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
    driver.call_now(&mut store.world, entity, "knock", &[Value::Int(with)]);
}

#[test]
fn a_zone_knows_what_stands_across_its_edge() {
    let mut world = World::of(door_project());
    world.until("the south sees the door", |w| is_copy(w, SOUTH, "door"));
    assert!(
        which(world.zone(WEST), "door").is_none(),
        "it is far from there"
    );
    // Whole, and it does not run.
    world.until("it has a script", |world| int(world, SOUTH, "begun") == 1);
    set_variable(world.zone(SOUTH), "door", DOOR, "begun", Value::Int(0));
    world.rest();
    assert_eq!(int(&world, SOUTH, "begun"), 0);
    let coins = vaults(&world.zone(SOUTH).scene_store.read().world, "door")[0]
        .1
        .coins;
    assert_eq!(coins, 5);

    // It goes where the door goes, and says what the door says.
    world.put(NORTH, "door", [91.0, 0.0, -11.0]);
    world.until("it moves", |world| {
        x(world.zone(SOUTH), "door") == Some(91.0)
    });
    knock(&world, NORTH, 3);
    world.until("it says so", |world| int(world, SOUTH, "knocked") == 3);

    // Who knocks on the copy knocks on the door.
    knock(&world, SOUTH, 4);
    assert_eq!(int(&world, SOUTH, "knocked"), 3);
    world.until("the door hears it", |world| {
        int(world, NORTH, "knocked") == 4
    });
    world.until("and says so", |world| int(world, SOUTH, "knocked") == 4);

    // It comes over: what was a copy is the door, and the other way round.
    world.put(NORTH, "door", [91.0, 0.0, 11.0]);
    world.until("they change places", |world| {
        world.has("door") == [SOUTH] && is_copy(world, NORTH, "door")
    });
    assert_eq!(int(&world, SOUTH, "knocked"), 4);
    world.until("the copy has a script", |world| {
        int(world, NORTH, "knocked") == 4
    });
    knock(&world, NORTH, 5);
    world.until("the door hears it", |world| {
        int(world, SOUTH, "knocked") == 5
    });

    // Far from the edge there is no copy.
    world.put(SOUTH, "door", [91.0, 0.0, 70.0]);
    world.until("it is gone", |world| {
        which(world.zone(NORTH), "door").is_none()
    });
    world.put(SOUTH, "door", [91.0, 0.0, 20.0]);
    world.until("it is back", |world| is_copy(world, NORTH, "door"));

    // No server keeps another one's: after a restart it is where it was.
    world.rest();
    world.zones[NORTH] = None;
    world.start(NORTH);
    assert_eq!(world.has("door"), [SOUTH]);
    world.until("it is told of again", |world| is_copy(world, NORTH, "door"));
    // Nor does a copy make it one of its own again: the level has the door
    // here, and what is kept says that it is gone.
    let game = world.zones[NORTH].as_mut().unwrap();
    game.forget_last_cut();
    world.rest();
    world.zones[NORTH] = None;
    world.start(NORTH);
    assert_eq!(world.has("door"), [SOUTH]);
    world.until("it is told of again", |world| is_copy(world, NORTH, "door"));
    let doomed = which(world.zone(SOUTH), "door").unwrap();
    let store = &world.zone(SOUTH).scene_store;
    store.write().world.despawn_tree(doomed);
    world.until("it is gone", |world| {
        which(world.zone(NORTH), "door").is_none()
    });
}

/// The copy of a thing in a folder stands where the thing does in the world,
/// whatever becomes of the folder in either zone.
#[test]
fn a_copy_of_a_thing_in_a_folder_is_in_none() {
    let dir = door_project();
    change_level(&dir, |level| {
        let objects = level["objects"].as_array_mut().unwrap();
        let mut door = objects.pop().unwrap();
        let mut yard = door.clone();
        yard["id"] = json!("yard");
        yard["transform"]["position"] = json!([60.0, 0.0, -5.0]);
        door["parent"] = json!("yard");
        door["transform"]["position"] = json!([30.0, 0.0, -5.0]);
        objects.extend([yard, door]);
    });
    let mut world = World::of(dir);
    world.until("the south sees the door", |w| is_copy(w, SOUTH, "door"));
    assert!(!is_copy(&world, SOUTH, "yard"));
    let store = world.zone(SOUTH).scene_store.read();
    let door = entity(&store.world, "door");
    assert_eq!(store.world.parent_of(door), None);
    drop(store);
    // The yard goes in the north only, and the door in the south with it.
    let stands_at = |world: &World, at: [f64; 3]| {
        let store = world.zone(SOUTH).scene_store.read();
        let door = store.world.entity_for("door");
        let place = door.and_then(|it| hierarchy_transform::world_transform_of(&store.world, it));
        place.is_some_and(|place| (0..3).all(|axis| (place.position[axis] - at[axis]).abs() < 0.01))
    };
    world.put(NORTH, "yard", [50.0, 0.0, -5.0]);
    world.until("the copy follows", |w| stands_at(w, [80.0, 0.0, -10.0]));
    assert_eq!(x(world.zone(SOUTH), "yard"), Some(60.0));
    // In a flat one it can still be followed.
    let store = world.zone(NORTH).scene_store.read();
    let yard = entity(&store.world, "yard");
    let mut flat = store.world.get::<Transform>(yard).unwrap().load();
    flat.scale[1] = 0.0;
    hierarchy_transform::write_transforms(&store.world, &[(yard, flat)]);
    drop(store);
    world.put(NORTH, "door", [31.0, 0.0, -5.0]);
    world.until("the copy follows", |w| stands_at(w, [81.0, 0.0, -10.0]));
    let store = world.zone(SOUTH).scene_store.read();
    let door = entity(&store.world, "door");
    let place = store.world.get::<Transform>(door).unwrap().load();
    assert!(place.rotation.iter().all(|angle| angle.is_finite()));
    drop(store);
    // A copy that is made after that stands there from the start.
    world.put(NORTH, "door", [30.0, 0.0, -75.0]);
    world.until("it is gone", |world| {
        which(world.zone(SOUTH), "door").is_none()
    });
    world.put(NORTH, "door", [30.0, 0.0, -5.0]);
    world.until("it is back", |w| is_copy(w, SOUTH, "door"));
    assert!(stands_at(&world, [80.0, 0.0, -10.0]));
    // Nor does the copy go when the south moves its yard, or destroys it.
    world.put(SOUTH, "yard", [0.0, 0.0, 200.0]);
    world.rest();
    assert!(stands_at(&world, [80.0, 0.0, -10.0]));
    let yard = which(world.zone(SOUTH), "yard").unwrap();
    let store = &world.zone(SOUTH).scene_store;
    store.write().world.despawn_tree(yard);
    world.rest();
    assert!(is_copy(&world, SOUTH, "door") && stands_at(&world, [80.0, 0.0, -10.0]));
    world.put(NORTH, "door", [30.0, 0.0, -75.0]);
    world.until("it is gone", |world| {
        which(world.zone(SOUTH), "door").is_none()
    });
}

#[test]
fn a_zone_has_a_copy_of_a_player_across_its_edge() {
    let mut world = World::of(door_project());
    let ann = world.join();
    world.until("the west sees her", |world| is_copy(world, WEST, &ann));
    world.put(SOUTH, &ann, [-20.0, 0.0, 30.0]);
    world.until("she goes there", |world| {
        world.has(&ann) == [WEST] && is_copy(world, SOUTH, &ann)
    });
    world.until("she is where she went", |world| {
        x(&world.players[0], &ann).is_some_and(|x| (x + 20.0).abs() < 0.01)
    });
    world.players.pop().unwrap().end_net();
    world.until("she left", |world| {
        (0..3).all(|zone| which(world.zone(zone), &ann).is_none())
    });
}
