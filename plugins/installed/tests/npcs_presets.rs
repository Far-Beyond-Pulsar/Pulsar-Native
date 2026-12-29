//! What someone new gets: a guard from the Create menu patrols and chases the
//! player with nothing else set up, and one NPC becomes a group.

#![expect(clippy::disallowed_methods)]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins as _;
use installed_plugins::skeletal_animation_plugin::animation_component::{
    flush_animation_notifies, run_animation_phase, AnimationComponent,
};
use npcs_plugin::npcs_component::build::NavmeshBuilder;
use npcs_plugin::npcs_component::controller::Brain;
use npcs_plugin::npcs_component::navigation::{self, follow};
use npcs_plugin::npcs_component::presets::{self, Preset};
use npcs_plugin::npcs_component::show::{self, Eye};
use npcs_plugin::npcs_component::{
    AiControllerComponent, NavmeshComponent, NoticeableComponent, NpcGroupComponent,
};
use pulsar_game::scripting::{new_runtime, ScriptDriver};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::{self, ComponentOwner, NewInstance};
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_world_registry::{attach_value, place_component, ComponentPayload};
use serde_json::json;
use skeletal_assets::runtime::graph::Value;

const STEP: f32 = 1.0 / 30.0;

fn object(world: &mut World, name: &str, position: [f64; 3]) -> Entity {
    let owner = world
        .spawn_object(SpawnObject::new(name).with_id(name))
        .unwrap();
    let mut transform = world.get::<Transform>(owner).unwrap().load();
    transform.position = position;
    world.insert(owner, Transform::new(transform));
    owner
}

fn floor(world: &mut World, name: &str, position: [f64; 3], half: f32) {
    let floor = object(world, name, position);
    let half = json!({ "half_extents": [half, 0.5, half] });
    let spec = NewInstance::new("ColliderComponent");
    place_component(world, floor, spec, ComponentPayload::Json(half)).unwrap();
}

fn at(world: &World, object: Entity) -> DVec3 {
    let transform = world.get::<Transform>(object).unwrap().load();
    transform.position.into()
}

fn settle(builder: &mut NavmeshBuilder, world: &mut World) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        builder.update(world);
        if builder.is_idle() && navigation::of(world).is_none_or(|n| !n.read().is_settling()) {
            return;
        }
        assert!(Instant::now() < end, "the navmesh never settled");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Game {
    world: World,
    driver: ScriptDriver,
}

impl Game {
    fn frame(&mut self) {
        follow(&mut self.world);
        let report = self.driver.run_frame(&mut self.world, f64::from(STEP));
        assert!(report.failures.is_empty(), "{:?}", report.failures);
    }

    fn until(&mut self, what: &str, seconds: f32, mut holds: impl FnMut(&World) -> bool) {
        for _ in 0..(seconds / STEP) as u32 {
            if holds(&self.world) {
                return;
            }
            self.frame();
        }
        panic!("{what}: not within {seconds} s");
    }

    /// Frames until every behavior is read: that takes real time.
    fn until_read(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        let runs = |brain: &Brain| brain.runner.is_some();
        while !self.world.query::<&Brain>().any(|(_, brain)| runs(brain)) {
            assert!(Instant::now() < end, "the behavior was never read");
            self.frame();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The project is the process's: one test at a time.
static ONE: Mutex<()> = Mutex::new(());

/// A project of nothing, with the plugins' folders in it.
fn project() -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("Pulsar.toml"),
        "[project]\nname = \"t\"\n",
    )
    .unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(project.path());
    project
}

fn level() -> World {
    let mut world = World::new();
    world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
    world
}

fn play(world: World, project: &std::path::Path) -> Game {
    let (globals, input) = Default::default();
    let driver = ScriptDriver::with_parts(new_runtime(), project, globals, input);
    Game { world, driver }
}

fn player(world: &mut World, position: [f64; 3]) -> Entity {
    let player = object(world, "player", position);
    let input = NewInstance::new("PlayerInputComponent");
    place_component(world, player, input, ComponentPayload::Default).unwrap();
    player
}

#[test]
fn a_new_guard_patrols_and_chases_and_a_group_strolls() {
    let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    let mut world = level();
    let mut builder = NavmeshBuilder::default();
    floor(&mut world, "floor", [0.0, -0.5, 0.0], 60.0);

    // What the Create menu does: the navmesh comes with the first.
    let ids = presets::add(&mut world, Preset::Guard, [0.0; 3]).unwrap();
    let guard = world.entity_for(&ids[0]).unwrap();
    settle(&mut builder, &mut world);
    let more = presets::add(&mut world, Preset::Npc, [40.0, 0.0, 40.0]).unwrap();
    let npc = world.entity_for(&more[0]).unwrap();
    assert_eq!(world.query::<&NavmeshComponent>().count(), 1);
    let ways = |world: &World, to: [f64; 3]| {
        let navigation = navigation::of(world).unwrap();
        let route = navigation.read().route("", DVec3::ZERO, to.into());
        route.is_ok_and(|route| !route.partial)
    };
    assert!(ways(&world, [55.0, 0.0, -55.0]), "to the level's corner");

    // The level grows, and the navmesh with it: only what is new is built.
    settle(&mut builder, &mut world);
    let before = builder.built();
    floor(&mut world, "more", [120.0, -0.5, 0.0], 60.0);
    settle(&mut builder, &mut world);
    assert!(ways(&world, [175.0, 0.0, 55.0]), "to the new corner");
    let built = builder.built() - before;
    assert!(
        built * 10 < before * 14,
        "{built} built again, {before} before"
    );

    let group = NpcGroupComponent {
        count: 20,
        radius: 15.0,
    };
    attach_value(&mut world, npc, group).unwrap();
    let mut game = play(world, project.path());
    game.until_read();

    // Round its route, with nobody there.
    let near = |place: [f64; 3]| move |world: &World| at(world, guard).distance(place.into()) < 0.6;
    for corner in [
        [0.0, 0.0, -4.0],
        [4.0, 0.0, -4.0],
        [4.0, 0.0, 0.0],
        [0.0; 3],
    ] {
        game.until("a corner of its route", 12.0, near(corner));
    }

    // One NPC is twenty, each somewhere of its own and with a body.
    let all = |world: &World| -> Vec<Entity> {
        let all = attachments::enabled_components::<AiControllerComponent>(world);
        all.map(|(_, npc, _)| npc)
            .filter(|&npc| npc != guard)
            .collect()
    };
    let group = all(&game.world);
    assert_eq!(group.len(), 20);
    let places: Vec<DVec3> = group.iter().map(|&npc| at(&game.world, npc)).collect();
    for (index, &npc) in group.iter().enumerate() {
        assert!(places[index].distance(DVec3::new(40.0, 0.0, 40.0)) < 30.0);
        assert_eq!(game.world.children_of(Some(npc)).len(), 1, "its body");
    }
    for _ in 0..200 {
        game.frame();
    }
    let strolled = |(&npc, before): (&Entity, &DVec3)| at(&game.world, npc).distance(*before) > 1.0;
    let count = group
        .iter()
        .zip(&places)
        .filter(|&pair| strolled(pair))
        .count();
    assert!(count > 10, "only {count} of 20 strolled");
    assert_eq!(all(&game.world).len(), 20, "no more are made");

    // Someone plays: nothing says that NPCs should notice them.
    let here = at(&game.world, guard);
    let there = here + DVec3::new(0.0, 0.9, 12.0);
    let player = player(&mut game.world, there.to_array());
    game.until("the guard catches the player", 25.0, |world| {
        at(world, guard).distance(there) < 2.0
    });
    let noticeable = attachments::enabled_components_of::<NoticeableComponent>(&game.world, player);
    assert_eq!(noticeable[0].1.team, "Player");

    // What F9 draws of it.
    let eye = Eye {
        at: there + DVec3::Y * 2.0,
        right: DVec3::X,
        up: DVec3::Y,
    };
    let lines = show::nearest(&game.world, eye, 20.0, 5);
    assert!(
        lines.iter().any(|line| line.to.distance(there) < 0.1),
        "whom it sees"
    );
    let brain = game.world.query::<&Brain>();
    let branches: Vec<String> = brain.map(|(_, brain)| brain.branch()).collect();
    assert!(
        branches.iter().any(|branch| branch.starts_with("Fight")),
        "{branches:?}"
    );
    engine_fs::virtual_fs::unmount_project(project.path());
}

/// Its body is the animation plugin's example person, in a project where
/// nobody opened an animation yet, and walks as fast as the NPC goes.
#[test]
fn a_new_npc_is_a_person_who_walks() {
    let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    // As the editor does when it opens the project; again, there is nothing new.
    let read = pulsar_content::index_asset_ids(project.path()).unwrap();
    assert!(read > 10, "{read} files of the plugins' own");
    assert_eq!(pulsar_content::index_asset_ids(project.path()).unwrap(), 0);
    let mut world = level();
    let mut builder = NavmeshBuilder::default();
    floor(&mut world, "floor", [0.0, -0.5, 0.0], 30.0);
    presets::add(&mut world, Preset::Guard, [0.0; 3]).unwrap();
    settle(&mut builder, &mut world);
    let mut game = play(world, project.path());
    // The mesh, and then the skeleton it says.
    for _ in 0..2 {
        let world = &mut game.world;
        assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
        run_animation_phase(world, 0.0);
    }
    game.until_read();
    let heard = pulsar_events::EventHub::new();
    pulsar_world_registry::register_component_events(&heard).unwrap();
    let mut paces = Vec::new();
    // Where each foot landed and for how many frames it stands (nowhere: it is up),
    // and the furthest one slid before its heel rose.
    let mut landed = [Some((DVec3::ZERO, u32::MAX)); 2];
    let (mut steps, mut slid) = (0, 0.0_f64);
    for _ in 0..(6.0 / STEP) as u32 {
        game.frame();
        run_animation_phase(&mut game.world, STEP);
        flush_animation_notifies(&mut game.world, &heard, |_, _| None);
        let mut players = game.world.query::<(&AnimationComponent, &ComponentOwner)>();
        let (_, (player, body)) = players.next().expect("its body is animated");
        let instance = player.animation().expect("its graph runs");
        match instance.parameter("Speed") {
            Some(Value::Float(speed)) => paces.push(*speed),
            other => panic!("{other:?}"),
        }
        let stands = world_matrix_of(&game.world, body.entity()).unwrap();
        let walks = paces.iter().rev().take(15);
        let steady = paces.len() > 15 && walks.clone().all(|pace| (155.0..165.0).contains(pace));
        for (foot, landed) in ["toe_l", "toe_r"].into_iter().zip(&mut landed) {
            let bone = instance.skeleton().bone(foot).unwrap();
            let toe = glam::Mat4::from_cols_array_2d(&player.animated_pose()[bone]).w_axis;
            let place = stands.transform_point3(toe.truncate().as_dvec3());
            // A toe rests on the ground while its foot is down.
            if !steady {
                *landed = Some((place, u32::MAX));
            } else if place.y > 0.004 {
                *landed = None;
            } else {
                steps += usize::from(landed.is_none());
                let (at, frames) = landed.get_or_insert((place, 0));
                *frames = frames.saturating_add(1);
                if *frames < 10 {
                    slid = slid.max(at.distance(place));
                }
            }
        }
    }
    assert!(steps > 2, "{steps} steps");
    assert!(slid < 0.05, "a foot slides {slid} m on the ground");
    // It walks 1.6 m a second and waits at its corners.
    let fastest = paces.iter().copied().fold(0.0, f32::max);
    assert!((150.0..170.0).contains(&fastest), "{fastest} cm/s");
    let waits = paces.iter().rev().any(|pace| *pace == 0.0);
    assert!(waits, "{paces:?}");
    engine_fs::virtual_fs::unmount_project(project.path());
}

/// An NPC whose behavior is picked from the plugin's list.
fn npc(world: &mut World, behavior: &str) -> Entity {
    let ids = presets::add(world, Preset::Npc, [0.0; 3]).unwrap();
    let npc = world.entity_for(&ids[0]).unwrap();
    let controllers = attachments::enabled_components_of::<AiControllerComponent>(world, npc);
    let controller = controllers[0].0;
    let mut controller = world.get_mut::<AiControllerComponent>(controller).unwrap();
    controller.behavior_asset = format!("plugins/NPCs/behaviors/{behavior}.behavior").into();
    drop(controller);
    npc
}

#[test]
fn one_chases_and_one_flees_out_of_sight() {
    let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    let there = DVec3::new(0.0, 0.9, -9.0);
    for behavior in ["Chase", "Flee"] {
        let mut world = level();
        let mut builder = NavmeshBuilder::default();
        floor(&mut world, "floor", [0.0, -0.5, 0.0], 30.0);
        let wall = object(&mut world, "wall", [6.0, 1.5, 4.0]);
        let half = ComponentPayload::Json(json!({ "half_extents": [3.0, 1.5, 0.3] }));
        place_component(
            &mut world,
            wall,
            NewInstance::new("ColliderComponent"),
            half,
        )
        .unwrap();
        let npc = npc(&mut world, behavior);
        settle(&mut builder, &mut world);
        // In front of it.
        player(&mut world, there.to_array());
        let mut game = play(world, project.path());
        game.until_read();
        if behavior == "Chase" {
            game.until("it catches the player", 20.0, |world| {
                at(world, npc).distance(there) < 2.0
            });
            continue;
        }
        // The wall is between them, or it is far off.
        game.until("it is out of sight or far", 20.0, |world| {
            let place = at(world, npc);
            // Where the line to the player crosses the wall's middle.
            let along = (4.0 - there.z) / (place.z - there.z);
            let crosses = there.x + (place.x - there.x) * along;
            let hidden = place.z > 4.3 && (3.2..8.8).contains(&crosses);
            hidden || place.distance(there) > 20.0
        });
    }
    engine_fs::virtual_fs::unmount_project(project.path());
}
