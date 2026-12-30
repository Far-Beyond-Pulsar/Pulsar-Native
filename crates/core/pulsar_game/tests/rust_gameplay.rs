//! Runs the example of `rust_gameplay/gameplay.rs`: keys reach the class, it
//! changes its component and spawns, and what it saves loads again.

#![expect(clippy::disallowed_methods)]

// A generated game names this crate `pulsar`.
extern crate pulsar_game as pulsar;

#[path = "rust_gameplay/gameplay.rs"]
mod gameplay;

use std::path::Path;

use gameplay::Wallet;
use pulsar_game::events::builtin::KeyDown;
use pulsar_game::events::keycodes;
use pulsar_game::scene::{attachments, Name, SceneWorldExt};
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
