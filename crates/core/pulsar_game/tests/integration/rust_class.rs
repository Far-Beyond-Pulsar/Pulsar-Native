//! Rust classes (`pulsar_game::class`): the class folder written for the
//! editor instantiates like any class, and the placed object runs the Rust
//! behaviour.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use pulsar_class::{ClassInstance, ClassRegistry};
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_game::view_target::{BlendCurve, ViewBlend};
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
    assert!(ClassRegistry::scan(empty.path())
        .entries()
        .iter()
        .any(|entry| entry.name == "Counter" && entry.load_definition().is_ok()));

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

/// Turns the player's view to the object it is on.
#[pulsar_game::class]
pub struct Director {
    refused: bool,
}

impl Class for Director {
    fn begin_play(&mut self, cx: &mut Cx) {
        let gone = cx.world.spawn();
        cx.world.despawn(gone);
        self.refused = !cx.set_view_target(Some(gone), ViewBlend::CUT);
        assert!(self.refused, "a dead target");
        let blend = ViewBlend::over(0.1).with_curve(BlendCurve::Linear);
        assert!(cx.set_view_target(Some(cx.entity), blend));
    }
}

#[test]
fn a_class_blends_the_players_view_and_the_game_moves_it_along() {
    use engine_backend::scene::{Transform, TransformValue};
    use pulsar_scene_model::attachments::{self, NewInstance};
    use pulsar_scene_model::{SceneWorldExt, SpawnObject};

    let store = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let at = |x: f64| {
        Transform::new(TransformValue {
            position: [x, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        })
    };
    let director = {
        use helio_component::components::{CameraComponent, CAMERA_CLASS_NAME};
        let world = &mut store.write().world;
        let mut camera_at = |name: &str, x: f64, priority: i32| {
            let object = world.spawn_object(SpawnObject::new(name)).unwrap();
            world.insert(object, at(x));
            let camera = NewInstance::new(CAMERA_CLASS_NAME);
            let instance = attachments::spawn_instance(world, object, camera).unwrap();
            let camera = CameraComponent {
                priority,
                ..Default::default()
            };
            world.insert(instance, camera);
            object
        };
        camera_at("Shown", 0.0, 1);
        let director = camera_at("Director", 10.0, 0);
        let class = NewInstance::new("Director");
        let instance = attachments::spawn_instance(world, director, class).unwrap();
        world.insert(instance, Director::default());
        director
    };
    let fixed = TickMode::Fixed {
        dt: std::time::Duration::from_millis(20),
    };
    let mut game = TickLoop::with_scene_store(Arc::clone(&store), fixed, 0);
    let mut eyes = Vec::new();
    for _ in 0..8 {
        game.tick_once();
        let view = game.view_targets().local_view();
        let camera = pulsar_game::camera_selection::select_world_camera(&store.read(), view);
        eyes.push(camera.unwrap().position.x.round());
    }
    assert_eq!(game.view_targets().local(), Some(director));
    // A tick is a fifth of the blend.
    let moving = eyes.iter().position(|x| *x > 0.0).expect("it moves");
    assert_eq!(eyes[moving..moving + 5], [2.0, 4.0, 6.0, 8.0, 10.0]);
}
