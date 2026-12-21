//! Rust classes (`pulsar_game::class`): the class folder written for the
//! editor instantiates like any class, and the placed object runs the Rust
//! behaviour.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pulsar_class::{ClassInstance, ClassRegistry};
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_game::{Class, Cx};
use pulsar_scenedb::Entity;

#[pulsar_game::class]
pub struct Badge {}

impl Class for Badge {}

#[pulsar_game::class(renamed_from = "OldCounter", requires(Badge))]
pub struct Counter {
    #[property]
    pub step: i64,
    total: i64,
}

static BEGUN: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

impl Class for Counter {
    fn begin_play(&mut self, _: &mut Cx) {
        self.step = self.step.max(2);
        BEGUN.fetch_add(1, Ordering::SeqCst);
    }

    fn tick(&mut self, cx: &mut Cx, _: f32) {
        // The object is reachable, and the value is out of the world.
        assert!(cx.component::<Counter>().is_some());
        self.total += self.step;
        TOTAL.store(self.total as usize, Ordering::SeqCst);
    }
}

#[test]
fn an_exported_class_is_placed_and_runs_its_behaviour() {
    // A packaged game has no class folder: the code is the class.
    let empty = tempfile::tempdir().unwrap();
    assert!(
        ClassRegistry::scan(empty.path())
            .entries()
            .iter()
            .any(|entry| entry.name == "Counter" && entry.load_definition().is_ok())
    );

    let project = tempfile::tempdir().unwrap();
    pulsar_game::class::export(project.path()).unwrap();

    let registry = ClassRegistry::scan(project.path());
    let entry = registry
        .entries()
        .iter()
        .find(|entry| entry.name == "Counter")
        .expect("the exported folder is a class of the project");
    let definition = entry.load_definition().unwrap();
    let info = pulsar_game::class::classes()
        .into_iter()
        .find(|class| class.name == "Counter")
        .unwrap();
    assert_eq!(entry.id, info.class_id());
    let components: Vec<_> = definition
        .prefab
        .components
        .iter()
        .map(|component| component.class_name.as_str())
        .collect();
    assert_eq!(components, ["Counter", "Badge"]);

    let store = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let root: Entity = pulsar_class::world::instantiate_class(
        &mut store.write().world,
        &definition,
        ClassInstance::default(),
        pulsar_scene_model::SpawnObject::new("counter"),
    )
    .unwrap()
    .root();

    let fixed = TickMode::Fixed {
        dt: std::time::Duration::from_millis(20),
    };
    let mut game = TickLoop::with_scene_store(Arc::clone(&store), fixed, 0);
    for _ in 0..3 {
        game.tick_once();
    }

    assert_eq!(BEGUN.load(Ordering::SeqCst), 1);
    assert_eq!(
        TOTAL.load(Ordering::SeqCst),
        6,
        "state is kept between ticks"
    );
    assert!(store.read().world.is_alive(root));
}
