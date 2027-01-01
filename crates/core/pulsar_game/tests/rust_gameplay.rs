//! Runs the example of `rust_gameplay/gameplay.rs`: keys reach the class, it
//! changes its component and spawns, and what it saves loads again.

#![expect(clippy::disallowed_methods)]

// A generated game names this crate `pulsar`.
extern crate pulsar_game as pulsar;

#[path = "rust_gameplay/gameplay.rs"]
mod gameplay;

use std::path::Path;

use gameplay::Wallet;
use pulsar::prelude::Entity;
use pulsar_game::events::builtin::KeyDown;
use pulsar_game::events::keycodes;
use pulsar_game::scene::{attachments, Name, SceneWorldExt, SpawnObject};
use pulsar_game::tick::TickLoop;
use pulsar_game::TickMode;

fn play(project: &Path) -> TickLoop {
    let mut game = TickLoop::new(TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.enable_scripting(project);
    game
}

fn press(game: &mut TickLoop, key: &str) {
    let key = keycodes::info_for_name(key).expect("a key").code;
    game.publish_input(KeyDown { key });
    game.tick_once();
}

fn coins(game: &TickLoop) -> i32 {
    let store = game.scene_store.read();
    let world = &store.world;
    let collector = world.entity_for("collector").expect("the collector");
    attachments::instances(world, collector)
        .into_iter()
        .find_map(|instance| world.get::<Wallet>(instance).map(|wallet| wallet.coins))
        .expect("its wallet")
}

fn markers(game: &TickLoop) -> usize {
    let store = game.scene_store.read();
    store
        .world
        .query::<&Name>()
        .filter(|(_, name)| name.0.starts_with("Coin "))
        .count()
}

#[test]
fn the_example_collects_spawns_saves_and_loads() {
    let project = tempfile::tempdir().unwrap();
    pulsar_game::class::export(project.path()).unwrap();
    let class = pulsar_game::class::classes()
        .into_iter()
        .find(|class| class.name == "Collector")
        .expect("the class is linked");
    let level = serde_json::json!({
        "version": "2.1",
        "objects": [{
            "id": "collector",
            "name": "Collector",
            "object_type": "Empty",
            "transform": { "position": [1, 2, 3], "rotation": [0, 0, 0], "scale": [1, 1, 1] },
            "component_instances": [{
                "index": 0,
                "class_name": "ClassInstance",
                "data": { "class": class.class_id(), "class_name": "Collector" }
            }]
        }],
        "components": {},
        "metadata": { "name": "Test" }
    });
    std::fs::write(project.path().join("test.level"), level.to_string()).unwrap();

    let mut game = play(project.path());
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    game.tick_once();
    press(&mut game, "KeyC");
    press(&mut game, "KeyC");
    assert_eq!((coins(&game), markers(&game)), (2, 2));

    press(&mut game, "F5");
    // The file is written in the background.
    let saves = game.save_store().expect("a place for saves");
    for _ in 0..1000 {
        if saves.read("quick").is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        game.tick_once();
    }
    saves.read("quick").expect("F5 saved");

    let mut loaded = play(project.path());
    loaded.load_game("quick");
    loaded.process_level_requests().unwrap();
    loaded.tick_once();
    assert_eq!((coins(&loaded), markers(&loaded)), (2, 2));
}

/// Keeps a handle to an object it spawned, and something of its own.
#[pulsar::class]
pub struct Keeper {
    pub kept: Option<Entity>,
    /// Whether the last frame found `kept` alive.
    pub found: bool,
    pub held: Option<std::sync::Arc<()>>,
}

impl pulsar::prelude::Class for Keeper {
    fn tick(&mut self, cx: &mut pulsar::prelude::Cx, _delta_seconds: f32) {
        match self.kept {
            Some(kept) => self.found = cx.world.is_alive(kept),
            None => {
                self.kept = cx.world.spawn_object(SpawnObject::new("Kept")).ok();
                self.held = Some(std::sync::Arc::new(()));
            }
        }
    }
}

/// What Rust game code keeps between frames is an entity handle, which names
/// nothing once its object is gone, also after the slot holds another object.
/// What the class holds itself is dropped with its object.
#[test]
fn what_a_rust_class_keeps_does_not_outlive_what_it_names() {
    let project = tempfile::tempdir().unwrap();
    pulsar_game::class::export(project.path()).unwrap();
    let mut game = play(project.path());
    let class = pulsar_game::class::classes()
        .into_iter()
        .find(|class| class.name == "Keeper")
        .expect("the class is linked");
    let level = serde_json::json!({
        "version": "2.1",
        "objects": [{
            "id": "keeper", "name": "keeper", "object_type": "Empty",
            "transform": { "position": [0, 0, 0], "rotation": [0, 0, 0], "scale": [1, 1, 1] },
            "component_instances": [{
                "index": 0,
                "class_name": "ClassInstance",
                "data": { "class": class.class_id(), "class_name": "Keeper" }
            }]
        }],
        "components": {},
        "metadata": { "name": "Test" }
    });
    std::fs::write(project.path().join("keeper.level"), level.to_string()).unwrap();
    game.request_level("keeper.level");
    game.process_level_requests().unwrap();
    game.tick_once();
    game.tick_once();

    let instance = {
        let store = game.scene_store.read();
        let object = store.world.entity_for("keeper").expect("the keeper");
        attachments::instances(&store.world, object)
            .into_iter()
            .find(|instance| store.world.get::<Keeper>(*instance).is_some())
            .expect("its class")
    };
    let read = |game: &TickLoop| {
        let store = game.scene_store.read();
        let keeper = store.world.get::<Keeper>(instance).expect("the keeper");
        (keeper.kept.expect("it spawned"), keeper.found)
    };
    let (kept, found) = read(&game);
    assert!(found);
    let held = {
        let store = game.scene_store.read();
        let keeper = store.world.get::<Keeper>(instance).expect("the keeper");
        std::sync::Arc::downgrade(keeper.held.as_ref().expect("it holds something"))
    };

    let reused = {
        let mut store = game.scene_store.write();
        store.world.despawn(kept);
        store.world.spawn_object(SpawnObject::new("Other")).unwrap()
    };
    assert_ne!(reused, kept);
    game.tick_once();
    assert_eq!(read(&game), (kept, false));

    let object = game.scene_store.read().world.entity_for("keeper").unwrap();
    game.scene_store.write().world.despawn_tree(object);
    game.tick_once();
    assert!(game
        .scene_store
        .read()
        .world
        .get::<Keeper>(instance)
        .is_none());
    game.tick_once();
    assert!(held.upgrade().is_none(), "dropped with its object");
}
