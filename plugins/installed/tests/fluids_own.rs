//! A game with fluids of its own, `.fluid` files of its project: packaged with
//! what names them, played, saved and loaded.

#![expect(clippy::disallowed_methods)]

use std::any::Any;
use std::path::Path;

use installed_plugins as _;

use engine_backend::scene::SceneWorldExt;
use installed_plugins::fluids_plugin::fluids_component::fluids;
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use installed_plugins::physics_plugin::wait_idle;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::json;

#[path = "common/basin.rs"]
mod basin;
#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write};

const SLIME: &str = "fluids/slime.fluid";
const REEK: &str = "fluids/reek.fluid";
const GOO: &str = "fluids/goo.fluid";

/// The basin full of slime, and a tank with goo.
fn package(out: &Path) -> ContentRoot {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Own Fluids\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    let slime = json!({ "density": 1400.0, "viscosity": 0.001, "burns": { "into": REEK } });
    write(&root.join(SLIME), &slime.to_string());
    write(&root.join(REEK), r#"{ "gas": true, "density": 1.3 }"#);
    let goo = json!({ "tags": ["sticky"], "values": { "heals": 4, "gives": "Glue" } });
    write(&root.join(GOO), &goo.to_string());
    write(&root.join("fluids/unused.fluid"), "{}");

    let placed = |id: &str, position: [f64; 3]| {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!(position);
        object
    };
    let mut objects = vec![
        placed("pond", [0.0, 1.5, 0.0]),
        placed("tank", [0.0, 9.0, 0.0]),
    ];
    let pond = json!({ "fluid": SLIME, "size": [8.0, 8.0], "depth": 3.0 });
    let tank = json!({ "fluid": GOO, "capacity_litres": 50.0, "start_litres": 20.0 });
    let mut components = json!({
        "pond": [component("FluidBodyComponent", pond)],
        "tank": [component("FluidContainerComponent", tank)],
    });
    for (index, (middle, half_extents)) in basin::blocks().into_iter().enumerate() {
        let id = format!("block-{index}");
        objects.push(placed(&id, middle));
        let collider = json!({ "half_extents": half_extents });
        components[&id] = json!([component("ColliderComponent", collider)]);
    }
    write(
        &root.join("scene/a.level"),
        &level(objects, components, json!({})),
    );
    package_loose(root, out);
    let content = ContentRoot::open(out.join("Content")).unwrap();
    content.install();
    content
}

/// The file of the fluid in the basin.
fn in_the_basin(game: &TickLoop) -> Option<String> {
    let session = game.session().scope().resource::<FluidSession>()?;
    session.wait();
    let sample = session.shared().with(|simulation| {
        let point = to_sim([0.0, 1.0, 0.0]);
        simulation.world().sample(point).map(|sample| sample.fluid)
    });
    Some(fluids::reference(sample??))
}

/// What a script is told by the tank.
fn ask<T: 'static>(game: &mut TickLoop, method: &str, mut args: Vec<Box<dyn Any>>) -> T {
    const CLASS: &str = "FluidContainerComponent";
    let mut store = game.scene_store.write();
    let tank = store.world.entity_for("tank").expect("it is in the level");
    let is_it = |instance: &_| {
        attachments::meta(&store.world, *instance).is_some_and(|meta| meta.class_name == CLASS)
    };
    let instances = attachments::instances(&store.world, tank);
    let instance = instances.into_iter().find(is_it).expect("it has one");
    let class = pulsar_world_registry::component_id_for_class(CLASS).expect("registered");
    let answer = store
        .world
        .call_component_method(instance, class, method, &mut args);
    *answer.unwrap().expect("a value").downcast().expect("so")
}

/// To the millilitre: amounts are counted in smaller parts of a cube.
fn litres(game: &mut TickLoop, of: &str) -> f64 {
    let litres: f64 = ask(game, "litres_of", vec![Box::new(of.to_owned())]);
    (litres * 1000.0).round() / 1000.0
}

#[test]
fn a_games_own_fluids_ship_flow_and_are_saved() {
    let out = tempfile::tempdir().unwrap();
    let content = package(out.path());
    // What the level names and what that burns to, and nothing else.
    let ships = |file: &str| {
        let place = out.path().join("Content");
        [place.join(file), place.join("assets").join(file)]
            .iter()
            .any(|path| path.exists())
    };
    assert!(ships(SLIME) && ships(REEK) && ships(GOO));
    assert!(!ships("fluids/unused.fluid"));

    let saves = tempfile::tempdir().unwrap();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_save_dir(saves.path());
    let mut seen = Vec::new();
    let each = |game: &mut TickLoop, frame| {
        wait_idle(game.session());
        match frame {
            60 => {
                assert_eq!(litres(game, "sticky"), 20.0);
                assert_eq!(litres(game, "goo"), 20.0);
                assert_eq!(litres(game, "water"), 0.0);
                let heals: f64 = ask(game, "fluid_number", vec![Box::new("heals".to_owned())]);
                let gives: String = ask(game, "fluid_text", vec![Box::new("gives".to_owned())]);
                assert_eq!((heals, gives.as_str()), (4.0, "Glue"));
                game.save_game("own");
            }
            90 => game.load_game("own"),
            125 => assert_eq!(litres(game, "sticky"), 20.0),
            _ => {}
        }
        seen.push(in_the_basin(game));
    };
    let hooks = HeadlessHooks {
        after_load: None,
        after_tick: Some(Box::new(each)),
    };
    let report = standalone::run_headless_with(&mut game, &content, 130, hooks);
    let report = report.expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    for frame in [60, 125] {
        let fluid = seen[frame].as_deref().expect("the basin is full");
        assert!(fluid.ends_with(SLIME), "{fluid} at frame {frame}");
    }
    let slime = fluids::named("slime").expect("it was read");
    let all = fluids::all();
    let burns = all.get(slime).and_then(|slime| slime.burns.clone());
    let burns = burns.expect("it burns");
    assert!(fluids::is_gas(burns.into));
}
