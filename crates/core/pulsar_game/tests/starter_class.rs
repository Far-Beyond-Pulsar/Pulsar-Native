//! The class a new `.rs` file starts with compiles as game code does, is a
//! class of the game, and runs.

// A generated game names this crate `pulsar`.
extern crate pulsar_game as pulsar;

#[path = "../src/templates/starter_class.rs"]
mod starter;

use std::sync::Arc;

use engine_backend::scene::{attachments, SceneWorldExt, SpawnObject, Transform};
use pulsar_game::tick::TickLoop;
use pulsar_game::TickMode;
use pulsar_language::StarterSource;

#[test]
fn a_new_rust_file_is_a_class_that_runs() {
    let template = pulsar_plugins::registered::<StarterSource>()
        .find(|starter| starter.extension == "rs")
        .expect("registered for .rs files");
    let new_file = template.for_file("spin_box");
    assert!(new_file.contains("pub struct SpinBox {"), "{new_file}");
    assert!(!new_file.contains(StarterSource::CLASS), "{new_file}");

    assert!(pulsar_game::class::classes()
        .iter()
        .any(|class| class.name == StarterSource::CLASS));

    let store = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let object = {
        let world = &mut store.write().world;
        let object = world.spawn_object(SpawnObject::new("turner")).unwrap();
        let class = attachments::NewInstance::new(StarterSource::CLASS);
        let instance = attachments::spawn_instance(world, object, class).unwrap();
        world.insert(instance, starter::StarterClass::default());
        object
    };
    let fixed = TickMode::Fixed {
        dt: std::time::Duration::from_millis(20),
    };
    let mut game = TickLoop::with_scene_store(Arc::clone(&store), fixed, 0);
    game.tick_once();
    game.tick_once();
    let turned = store
        .read()
        .world
        .get::<Transform>(object)
        .unwrap()
        .load()
        .rotation[1];
    assert!(turned > 0.0, "{turned}");
}
