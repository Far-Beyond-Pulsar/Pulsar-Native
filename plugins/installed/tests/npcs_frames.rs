//! What NPCs that look, think and walk make a drawing frame wait for: two teams
//! of guards on a square, who see and chase each other, in a game that ticks on
//! a thread of its own while the shipped pipeline draws it at 1080p. Prints how
//! long a frame and a tick take, where in the code each waited for the scene,
//! and who held it.
//!
//! An NPC is two triangles, so that the graphics card is never what a frame
//! waits for. `crowd_frames` is the other half: people with bodies and
//! animation, who do not think.
//!
//! ```text
//! cargo test --release -p installed_plugins --test npcs_frames -- --ignored --nocapture
//! ```
//!
//! `NPCS_FRAMES_COUNTS` (default `0,500,2000`), `NPCS_FRAMES_FRAMES` (frames
//! measured after as many to settle, 600), `NPCS_FRAMES_SPANS` (how many of the
//! profiler's spans to print, the longest first, from a run of their own: what
//! the holds are made of. The profiler costs something itself), `FRAMES_CARD`
//! (`none`: no graphics card at all, for what the processor takes by itself).

#![expect(clippy::disallowed_methods)]

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt as _, SharedScene};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::meshes_plugin::helio_mesh_api::PackedVertex;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, StaticMeshComponent, StaticMeshMaterialSlot,
    StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::MeshSection;
use npcs_plugin::npcs_component::controller::Brain;
use npcs_plugin::npcs_component::{agent, navigation, AiControllerComponent, NavAgentComponent};
use pulsar_content::ContentRoot;
use pulsar_game::prelude::{TickLoop, TickMode};
use pulsar_scenedb::World;
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
#[path = "common/side_by_side.rs"]
mod side_by_side;
use blueprint_game::{component, level, object, write};
use side_by_side::{device, print_spans, side_by_side, target, InFlight, FORMAT, SIZE, STEP};

/// Metres between NPCs when it begins.
const APART: f64 = 3.0;

/// A project with a level of `count` guards of two teams, and who they are.
fn project(count: usize) -> (tempfile::TempDir, Vec<String>) {
    let project = tempfile::tempdir().expect("a project folder");
    let root = project.path();
    write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
    let guard = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/npcs/assets/behaviors/Guard.behavior"
    );
    std::fs::copy(guard, root.join("Guard.behavior")).expect("the shipped behavior");

    let side = (count as f64).sqrt().ceil().max(1.0) as usize;
    let half = side as f64 * APART * 0.5 + 10.0;
    let (mut objects, mut components) = (Vec::new(), serde_json::Map::new());
    let mut add = |id: &str, at: [f64; 3], all: Vec<Value>| {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!(at);
        objects.push(object);
        components.insert(id.to_owned(), all.into());
    };
    let shape = json!({ "half_extents": [half, 0.5, half] });
    add(
        "floor",
        [0.0, -0.5, 0.0],
        vec![component("ColliderComponent", shape)],
    );
    let size = json!({ "fits_level": false, "size": [2.0 * half, 10.0, 2.0 * half] });
    add(
        "navmesh",
        [0.0; 3],
        vec![component("NavmeshComponent", size)],
    );
    let npcs: Vec<String> = (0..count).map(|one| format!("npc{one}")).collect();
    for (one, id) in npcs.iter().enumerate() {
        let place = |row: usize| (row as f64 + 0.5 - side as f64 * 0.5) * APART;
        let team = ["reds", "blues"][(one % side + one / side) % 2];
        add(
            id,
            [place(one % side), 0.0, place(one / side)],
            vec![
                component("NavAgentComponent", json!({})),
                component("SensesComponent", json!({})),
                component("NoticeableComponent", json!({ "team": team })),
                component(
                    "AiControllerComponent",
                    json!({ "behavior_asset": "Guard.behavior" }),
                ),
            ],
        );
    }
    let text = level(objects, components.into(), json!({}));
    write(&root.join("scene/a.level"), &text);
    (project, npcs)
}

/// Whether the ground is there and every NPC decides.
fn has_begun(world: &World) -> bool {
    let ground = navigation::of(world);
    ground.is_some_and(|ground| !ground.read().is_arriving())
        && attachments::enabled_components::<AiControllerComponent>(world).all(|(mind, ..)| {
            let brain = world.get::<Brain>(mind);
            brain.is_some_and(|brain| brain.runner.is_some())
        })
}

fn walking(world: &World) -> usize {
    let agents = attachments::enabled_components::<NavAgentComponent>(world);
    agents
        .filter(|&(agent, ..)| agent::status(world, agent) == agent::Status::Moving)
        .count()
}

/// A person-sized upright rectangle.
fn body() -> StaticMeshComponent {
    let corner = |x: f32, y: f32| {
        PackedVertex::from_components(
            [x * 0.3, y * 1.8, 0.0],
            [0.0, 0.0, 1.0],
            [x * 0.5 + 0.5, y],
            [1.0, 0.0, 0.0],
            1.0,
        )
    };
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        geometry_key: MeshGeometryKey(0xb0d7),
        material_slots: StaticMeshMaterialSlots {
            slots: vec![StaticMeshMaterialSlot::default()],
        },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: 6,
            material_slot: 0,
        }],
        vertices: vec![
            corner(-1.0, 0.0),
            corner(1.0, 0.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ]
        .into(),
        indices: vec![0, 1, 2, 0, 2, 3].into(),
        bounds_local: [0.0, 0.9, 0.0, 1.0],
        ..Default::default()
    }
}

/// The game of the level in `project`, when everyone in it decides.
fn begin(project: &std::path::Path, npcs: &[String]) -> (TickLoop, SharedScene) {
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(project);
    pulsar_content::set_current(Some(ContentRoot::project(project)));
    let mut game = TickLoop::new(TickMode::Fixed { dt: STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_blocking_level_loads(true);
    game.request_level("scene/a.level");
    game.process_level_requests().expect("the level loads");
    let scene = game.scene_store.clone();
    {
        let world = &mut scene.write_traced().world;
        for id in npcs {
            let npc = world.entity_for(id).expect("it is in the level");
            pulsar_world_registry::attach_value(world, npc, body()).expect("attach");
        }
    }
    let end = Instant::now() + Duration::from_secs(120);
    while !has_begun(&scene.read_traced().world) {
        assert!(Instant::now() < end, "the level never got going");
        game.tick_once();
        std::thread::sleep(Duration::from_millis(1));
    }
    (game, scene)
}

#[test]
#[ignore = "a measurement"]
fn what_a_frame_waits_for_beside_npcs_that_think() {
    let Some((device, queue)) = device(true) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let counts = std::env::var("NPCS_FRAMES_COUNTS").unwrap_or_else(|_| "0,500,2000".into());
    let measured: usize = std::env::var("NPCS_FRAMES_FRAMES")
        .map_or(600, |frames| frames.parse().expect("a number of frames"));
    let spans: usize = std::env::var("NPCS_FRAMES_SPANS")
        .map_or(0, |spans| spans.parse().expect("a number of spans"));
    let view = target(&device).create_view(&Default::default());
    for count in counts.split(',') {
        let count: usize = count.trim().parse().expect("a count");
        let (project, npcs) = project(count);
        let (mut game, scene) = begin(project.path(), &npcs);
        let mut renderer = HelioRenderer::new(scene.clone());
        let pipeline =
            pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string());
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(pipeline));
        renderer.set_editor_camera_state(EditorCameraState {
            position: [0.0, 14.0, (count as f64).sqrt() * APART * 0.5 + 8.0],
            yaw: 0.0,
            pitch: -0.3,
        });
        let mut in_flight = InFlight::default();
        println!("{count} NPCs");
        let mut tick = || {
            game.tick_once();
        };
        let mut draw = || {
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            let frame = renderer.render_frame(&device, &queue, &view, SIZE[0], SIZE[1], FORMAT);
            in_flight.submitted(&device, frame);
        };
        side_by_side(measured, &mut tick, &mut draw);
        if spans > 0 {
            println!("{count} NPCs, with the profiler");
            profiling::enable_profiling();
            profiling::clear_events();
            side_by_side(measured, &mut tick, &mut draw);
            print_spans(spans, 2 * measured);
        }
        println!(
            "    {} of them walk at the end",
            walking(&scene.read_traced().world)
        );
        engine_fs::virtual_fs::unmount_project(project.path());
    }
}
