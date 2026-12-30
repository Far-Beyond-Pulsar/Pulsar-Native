//! The picture of the fluid world: the water plugin draws its surface, still,
//! flowing and falling, smooth and as blocks, and the fog plugin its smoke and
//! flames.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::scene::{SceneWorldExt, Transform};
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::rules::BLOCKS;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_component_lifecycle::SessionKind;
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    end_session, set_component_property, tick_live_components, ComponentPayload,
    ComponentRuntimeState,
};
use serde_json::json;
use ui_level_editor::LevelEditorState;

use crate::common::basin;
use crate::common::screen::{self, changed, screen, stage};
use crate::common::session::session;

struct Level {
    editor: LevelEditorState,
    state: ComponentRuntimeState,
    hub: EventHub,
    wall: Entity,
}

/// Gives `object` a grey block of these half extents to be seen as.
fn draw_as_a_block(world: &mut World, object: Entity, half: [f64; 3]) {
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/meshes/primitives/SM_Cube.fbx"
    );
    // The cube is 200 units wide. A collider ignores the scale.
    world.get_mut::<Transform>(object).unwrap().get_mut().scale =
        half.map(|half| (half / 100.0) as f32);
    pulsar_world_registry::place_component(
        world,
        object,
        NewInstance::new("StaticMeshComponent"),
        ComponentPayload::Json(json!({
            "mesh_asset": cube,
            "legacy_material_override": {
                "base_color": [0.5, 0.42, 0.34, 1.0],
                "metallic": 0.0,
                "roughness": 1.0,
                "emissive_color": [0.0, 0.0, 0.0],
                "emissive_intensity": 0.0,
                "alpha": 1.0,
            },
        })),
    )
    .unwrap();
}

impl Level {
    /// The pond with a grey block drawn for each solid one, a sun and a sky.
    fn new(blocks: &[([f64; 3], [f64; 3])], pond: [f64; 3]) -> Self {
        let editor = LevelEditorState::new();
        let wall = {
            let world = &mut *editor.scene.world_mut();
            let wall = basin::build_with(world, blocks, pond);
            for (index, (_, half)) in blocks.iter().enumerate() {
                let block = world.entity_for(&format!("Block {index}")).unwrap();
                draw_as_a_block(world, block, *half);
            }
            // Straight down, in lux.
            let light = [
                ("light_type", json!("Directional")),
                ("intensity", json!(20.0)),
            ];
            basin::place(world, "Sun", [0.0, 500.0, 0.0], "LightComponent", &light);
            basin::place(world, "Sky", [0.0; 3], "AtmosphereComponent", &[]);
            wall
        };
        let mut state = ComponentRuntimeState::default();
        state.scope_mut().set_kind(SessionKind::PlayInEditor);
        Self {
            editor,
            state,
            hub: EventHub::new(),
            wall,
        }
    }

    /// Turns bodies on or off. One that is on shows before play too, at rest.
    fn fill(&mut self, ponds: &[&str], on: bool) {
        let world = &mut *self.editor.scene.world_mut();
        for pond in ponds {
            let object = world.entity_for(pond).unwrap();
            set_component_property(world, object, "FluidBodyComponent", 0, "enabled", json!(on))
                .unwrap();
        }
    }

    /// Ends the play, and starts another with the level's fluids as blocks.
    fn play_again_as_blocks(&mut self) {
        let world = &mut *self.editor.scene.world_mut();
        end_session(world, &self.hub, &mut self.state);
        self.state = ComponentRuntimeState::default();
        self.state.scope_mut().set_kind(SessionKind::PlayInEditor);
        self.state
            .scope_mut()
            .set_settings(json!({ (BLOCKS): true }));
    }

    fn frame(&mut self) {
        tick_live_components(
            &mut self.editor.scene.world_mut(),
            &self.hub,
            1.0 / 60.0,
            1,
            &mut self.state,
        );
        self.hub.flush(FlushPoint::AfterSystems);
        if let Some(session) = self.state.scope().resource::<FluidSession>() {
            session.wait();
        }
        installed_plugins::physics_plugin::wait_idle(&self.state);
    }

    fn play(&mut self, seconds: f64) {
        for _ in 0..(seconds * 60.0) as u32 {
            self.frame();
        }
    }

    /// Frames of 1/60 s until the fluid world `is_so`, and those that bring it
    /// to the picture. Fluids wait for the ground: a fixed number of frames may
    /// not see them.
    fn play_until(&mut self, what: &str, is_so: impl Fn(&fluids_sim::World) -> bool) {
        let mut after = None;
        for _ in 0..60 * 300 {
            self.frame();
            let session = self
                .state
                .scope()
                .resource::<FluidSession>()
                .expect("fluids are in play");
            let is_so = session
                .shared()
                .with(|simulation| is_so(simulation.world()))
                .expect("it runs");
            after = match after {
                Some(30) => return,
                Some(frames) => Some(frames + 1),
                None => is_so.then_some(0),
            };
        }
        panic!("no {what} in five minutes of play");
    }

    fn play_until_wet(&mut self, point: [f64; 3]) {
        self.play_until(&format!("water at {point:?}"), |world| {
            world.sample(to_sim(point)).is_some()
        });
    }

    /// Until this part of the air at each of `points` is gas.
    fn play_until_smoky(&mut self, points: &[[f64; 3]], part: f32) {
        self.play_until(&format!("smoke at {points:?}"), |world| {
            points.iter().all(|point| {
                let air = world.air_at(to_sim(*point));
                air.is_some_and(|air| air.parts.iter().map(|(_, part)| part).sum::<f32>() > part)
            })
        });
    }
}

/// Inside the basin, and on the floor to its right, as the camera sees them.
const BASIN: [u32; 4] = [44, 44, 56, 54];
const FLOOR: [u32; 4] = [68, 40, 78, 55];

#[test]
fn a_pond_is_drawn_where_it_lies_and_where_it_flows() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let mut level = Level::new(&basin::blocks(), [0.0, 1.5, 0.0]);
    let camera = EditorCameraState {
        position: [0.0, 14.0, 16.0],
        yaw: 0.0,
        pitch: -0.72,
    };
    let mut renderer = stage(&level.editor, camera);

    level.fill(&["Pond"], false);
    let dry = screen.frame(&level.editor, &mut renderer, "dry");
    level.fill(&["Pond"], true);
    level.play_until_wet([0.0, 1.0, 0.0]);
    let still = screen.frame(&level.editor, &mut renderer, "still");
    let wall = level.wall;
    level.editor.scene.world_mut().despawn_tree(wall);
    level.play_until_wet([13.0, 0.05, 0.0]);
    let flowing = screen.frame(&level.editor, &mut renderer, "flowing");

    let [pond, floor] = [BASIN, FLOOR].map(|part| changed(&dry, &still, part));
    assert!(pond > 0.9, "the still pond covers {pond} of the basin");
    assert!(floor < 0.05, "{floor} of the dry floor changed");
    let ran = changed(&still, &flowing, FLOOR);
    assert!(
        ran > 0.5,
        "the water that ran out covers {ran} of the floor"
    );
}

/// The face of the shelf under the pond's open side, and beside it.
const FALL: [u32; 4] = [42, 36, 58, 46];
const FACE: [u32; 4] = [84, 36, 96, 46];

#[test]
fn water_that_falls_is_seen_from_below() {
    let _session = session();
    let Some(screen) = screen() else { return };
    // A shelf 5 m over the floor, and a pond on it that nothing holds in
    // front, towards an eye lower than the shelf.
    let blocks = [
        ([0.0, -0.5, 0.0], [22.0, 0.5, 22.0]),
        ([0.0, 2.5, -6.0], [12.0, 2.5, 6.0]),
        ([0.0, 6.0, -8.5], [5.0, 1.0, 0.5]),
        ([-4.5, 6.0, -4.0], [0.5, 1.0, 4.0]),
        ([4.5, 6.0, -4.0], [0.5, 1.0, 4.0]),
    ];
    let mut level = Level::new(&blocks, [0.0, 6.5, -4.0]);
    let camera = EditorCameraState {
        position: [0.0, 1.5, 9.0],
        yaw: 0.0,
        pitch: 0.0,
    };
    let mut renderer = stage(&level.editor, camera);

    level.fill(&["Pond"], false);
    let dry = screen.frame(&level.editor, &mut renderer, "fall-dry");
    level.fill(&["Pond"], true);
    level.play_until_wet([0.0, 0.05, 2.0]);
    let falling = screen.frame(&level.editor, &mut renderer, "fall");
    let [fall, face] = [FALL, FACE].map(|part| changed(&dry, &falling, part));
    assert!(
        fall > 0.8,
        "the falling water covers {fall} of the shelf's face"
    );
    assert!(face < 0.05, "{face} of the dry face beside it changed");
}

/// Inside the low basin and the high one, on the ground before them, and where
/// the low one runs out.
const LOW: [u32; 4] = [22, 44, 34, 55];
const HIGH: [u32; 4] = [66, 30, 78, 40];
const BEFORE: [u32; 4] = [22, 80, 34, 90];
const MOUTH: [u32; 4] = [22, 72, 34, 80];

#[test]
fn two_pools_at_two_heights_are_drawn_smooth_and_as_blocks() {
    let _session = session();
    let Some(screen) = screen() else { return };
    // A basin on the floor, and to its right one on a shelf 3 m high.
    let basin = |x: f64, floor: f64| {
        [
            ([x - 4.5, floor + 1.0, 0.0], [0.5, 1.0, 5.0]),
            ([x + 4.5, floor + 1.0, 0.0], [0.5, 1.0, 5.0]),
            ([x, floor + 1.0, -4.5], [5.0, 1.0, 0.5]),
            ([x, floor + 1.0, 4.5], [5.0, 1.0, 0.5]),
        ]
    };
    let mut blocks = vec![
        ([0.0, -0.5, 0.0], [22.0, 0.5, 22.0]),
        ([7.0, 1.5, 0.0], [5.0, 1.5, 5.0]),
    ];
    blocks.extend(basin(7.0, 3.0));
    blocks.extend(basin(-7.0, 0.0));
    let mut level = Level::new(&blocks, [-7.0, 1.5, 0.0]);
    let size = [("size", json!([8.0, 8.0])), ("depth", json!(1.5))];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "High pond",
        [7.0, 4.5, 0.0],
        "FluidBodyComponent",
        &size,
    );
    let ponds = ["Pond", "High pond"];
    let camera = EditorCameraState {
        position: [0.0, 15.0, 17.0],
        yaw: 0.0,
        pitch: -0.72,
    };
    let mut renderer = stage(&level.editor, camera);

    level.fill(&ponds, false);
    let dry = screen.frame(&level.editor, &mut renderer, "pools-dry");
    level.fill(&ponds, true);
    let edited = screen.frame(&level.editor, &mut renderer, "pools-edited");
    level.play_until_wet([7.0, 4.0, 0.0]);
    let smooth = screen.frame(&level.editor, &mut renderer, "pools-smooth");
    level.play_again_as_blocks();
    level.play_until_wet([7.0, 4.0, 0.0]);
    let still = screen.frame(&level.editor, &mut renderer, "pools-blocks");
    for (name, frame) in [("edited", &edited), ("smooth", &smooth), ("blocks", &still)] {
        let [low, high, before] = [LOW, HIGH, BEFORE].map(|part| changed(&dry, frame, part));
        assert!(low > 0.9, "{name}: the low pool covers {low} of its basin");
        assert!(
            high > 0.9,
            "{name}: the high pool covers {high} of its basin"
        );
        assert!(before < 0.05, "{name}: {before} of the dry ground changed");
    }

    let wall = level.wall;
    level.editor.scene.world_mut().despawn_tree(wall);
    level.play_until_wet([-7.0, 0.05, 7.0]);
    let flowing = screen.frame(&level.editor, &mut renderer, "pools-blocks-flowing");
    let ran = changed(&still, &flowing, MOUTH);
    assert!(
        ran > 0.5,
        "the blocks that ran out cover {ran} of the ground"
    );
}

/// The middle of the canal, and the sea before it, as the camera sees them.
const CANAL: [u32; 4] = [46, 36, 54, 56];
const SEA: [u32; 4] = [30, 88, 70, 98];

/// A sea is drawn by whoever placed it, and as the fluid world has it: a pit
/// dug under its level is dry, and a canal to it full.
#[test]
fn a_canal_is_dry_until_it_reaches_the_sea() {
    let _session = session();
    let Some(screen) = screen() else { return };
    // Land 1 m over the sea and a bed 4 m under it. A canal through the land
    // is still full of earth, in two parts.
    let blocks = [
        ([0.0, -4.5, 0.0], [40.0, 0.5, 40.0]),
        ([-11.0, -1.5, -8.0], [9.0, 2.5, 12.0]),
        ([11.0, -1.5, -8.0], [9.0, 2.5, 12.0]),
        ([0.0, -1.5, -19.0], [2.0, 2.5, 1.0]),
        ([0.0, -3.5, -7.0], [2.0, 0.5, 11.0]),
        ([0.0, -1.0, -8.0], [2.0, 2.0, 10.0]),
        ([0.0, -1.0, 3.0], [2.0, 2.0, 1.0]),
    ];
    let mut level = Level::new(&blocks, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    let sea = [
        ("size", json!([100.0, 20.0, 100.0])),
        ("wave_amplitude", json!(0.0)),
    ];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Sea",
        [0.0; 3],
        "WaterVolumeComponent",
        &sea,
    );
    let camera = EditorCameraState {
        position: [0.0, 16.0, 13.0],
        yaw: 0.0,
        pitch: -0.9,
    };
    let mut renderer = stage(&level.editor, camera);
    let remove = |level: &Level, block: usize| {
        let world = &mut *level.editor.scene.world_mut();
        let block = world.entity_for(&format!("Block {block}")).unwrap();
        world.despawn_tree(block);
    };

    // The pit as it is without a sea.
    let show_sea = |level: &Level, on: bool| {
        let world = &mut *level.editor.scene.world_mut();
        let sea = world.entity_for("Sea").unwrap();
        set_component_property(world, sea, "WaterVolumeComponent", 0, "enabled", json!(on))
            .unwrap();
    };
    level.play_until_wet([0.0, -2.0, 10.0]);
    remove(&level, 5);
    level.play(2.0);
    let pit = screen.frame(&level.editor, &mut renderer, "canal-pit");
    show_sea(&level, false);
    let dry = screen.frame(&level.editor, &mut renderer, "canal-dry");
    show_sea(&level, true);
    level.play(0.5);
    remove(&level, 6);
    level.play_until_wet([0.0, -0.5, -16.0]);
    let canal = screen.frame(&level.editor, &mut renderer, "canal");

    let [in_canal, at_sea] = [CANAL, SEA].map(|part| changed(&dry, &pit, part));
    assert!(at_sea > 0.9, "the sea covers {at_sea} of its bed");
    assert!(in_canal < 0.05, "{in_canal} of the dry pit has water in it");
    let filled = changed(&dry, &canal, CANAL);
    assert!(filled > 0.9, "the sea covers {filled} of the canal");
}

/// A room under the level of the sea is drawn dry, from in it, until its wall to
/// the sea goes.
#[test]
fn a_cave_under_the_sea_is_drawn_dry_until_it_is_open() {
    let _session = session();
    let Some(screen) = screen() else { return };
    // Its bed, and a room on that with a roof, all of it under the level.
    const TO_THE_SEA: &str = "Block 5";
    let blocks = [
        ([0.0, -4.5, 0.0], [40.0, 0.5, 40.0]),
        ([0.0, 0.0, 0.0], [6.0, 1.0, 7.0]),
        ([-5.5, -2.5, 0.0], [0.5, 1.5, 7.0]),
        ([5.5, -2.5, 0.0], [0.5, 1.5, 7.0]),
        ([0.0, -2.5, 6.5], [5.0, 1.5, 0.5]),
        ([0.0, -2.5, -6.5], [5.0, 1.5, 0.5]),
    ];
    let mut level = Level::new(&blocks, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    let camera = EditorCameraState {
        position: [0.0, -2.0, 5.0],
        yaw: 0.0,
        pitch: -0.1,
    };
    {
        let world = &mut *level.editor.scene.world_mut();
        let lamp = [
            ("light_type", json!("Point")),
            ("intensity", json!(2000.0)),
            ("range", json!(30.0)),
        ];
        basin::place(world, "Lamp", [0.0, -1.5, 2.0], "LightComponent", &lamp);
        let calm = [("wave_amplitude", json!(0.0))];
        basin::place(world, "Sea", [0.0; 3], "WaterVolumeComponent", &calm);
        world.set_asset_focus([0.0, -2.0, 5.0]);
    }
    let mut renderer = stage(&level.editor, camera);
    let show_sea = |level: &Level, on: bool| {
        let world = &mut *level.editor.scene.world_mut();
        let sea = world.entity_for("Sea").unwrap();
        set_component_property(world, sea, "WaterVolumeComponent", 0, "enabled", json!(on))
            .unwrap();
    };
    level.play_until("dry cave", |world| world.squares_to_show().count() > 0);
    let closed = screen.frame(&level.editor, &mut renderer, "cave-closed");
    show_sea(&level, false);
    let without = screen.frame(&level.editor, &mut renderer, "cave-without-sea");
    show_sea(&level, true);
    level.play(0.5);
    {
        let world = &mut *level.editor.scene.world_mut();
        let wall = world.entity_for(TO_THE_SEA).unwrap();
        world.despawn_tree(wall);
    }
    // The first wave stands high at the far wall while the middle is shallow.
    level.play_until("full cave", |world| {
        [4.0, 0.0, -4.0].iter().all(|&z| {
            let inside = world.sample(to_sim([0.0, -3.0, z]));
            inside.is_some_and(|sample| sample.under > 1.9)
        })
    });
    level.play(4.0);
    let filled = screen.frame(&level.editor, &mut renderer, "cave-filled");
    // The same cave in a game that begins with it open.
    end_session(
        &mut level.editor.scene.world_mut(),
        &level.hub,
        &mut level.state,
    );
    level.state = ComponentRuntimeState::default();
    level.state.scope_mut().set_kind(SessionKind::PlayInEditor);
    level.play(1.0);
    let open = screen.frame(&level.editor, &mut renderer, "cave-open");

    const ALL: [u32; 4] = [0, 0, 100, 100];
    let wet = changed(&without, &closed, ALL);
    assert!(wet < 0.05, "{wet} of the dry cave has water in it");
    let covered = changed(&without, &filled, ALL);
    assert!(covered > 0.9, "the water covers {covered} of the open cave");
    let other = changed(&open, &filled, ALL);
    assert!(
        other < 0.05,
        "{other} of the cave that filled looks unlike one that was always open"
    );
}

/// The sun in the flat sea, which the boat crosses, and far off to its side.
const WAKE: [u32; 4] = [48, 16, 52, 32];
const ASIDE: [u32; 4] = [2, 76, 14, 94];

/// A flat sea, as the fluid world has it, before a low sun: what waves do to
/// its reflection shows. No light plays on the bed, which moves by itself.
fn a_flat_sea() -> (Level, HelioRenderer) {
    let bed = [([0.0, -8.5, 0.0], [60.0, 0.5, 60.0])];
    let mut level = Level::new(&bed, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Sea",
        [0.0; 3],
        "WaterVolumeComponent",
        &[
            ("wave_amplitude", json!(0.0)),
            ("caustics_enabled", json!(false)),
        ],
    );
    {
        let world = &mut *level.editor.scene.world_mut();
        let sun = world.entity_for("Sun").unwrap();
        let mut sun = world.get_mut::<Transform>(sun).unwrap();
        sun.get_mut().rotation = [-60.0, 0.0, 0.0];
    }
    let camera = EditorCameraState {
        position: [0.0, 14.0, 16.0],
        yaw: 0.0,
        pitch: -0.72,
    };
    let renderer = stage(&level.editor, camera);
    level.play_until_wet([0.0, -1.0, 0.0]);
    (level, renderer)
}

/// Two seconds of a boat half as heavy as water, shot over it from left to
/// right.
fn shoot_a_boat(level: &mut Level) {
    let half = [1.5, 0.5, 0.75];
    {
        let world = &mut *level.editor.scene.world_mut();
        let boat = basin::place(
            world,
            "Boat",
            [-5.0, 0.0, -8.0],
            "ColliderComponent",
            &[("half_extents", json!(half))],
        );
        draw_as_a_block(world, boat, half);
        let body = ComponentPayload::Json(json!({
            "mass": 4000.0 * half.iter().product::<f64>(),
            "linear_velocity": [12.0, 0.0, 0.0],
        }));
        let class = NewInstance::new("RigidBodyComponent");
        pulsar_world_registry::place_component(world, boat, class, body).unwrap();
    }
    level.play(2.0);
}

/// Such a boat leaves waves behind it, and the sea far from it lies as it did.
#[test]
fn a_boat_leaves_a_wake_on_the_sea() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let (mut level, mut renderer) = a_flat_sea();
    let flat = screen.frame(&level.editor, &mut renderer, "wake-flat");
    shoot_a_boat(&mut level);
    let wake = screen.frame(&level.editor, &mut renderer, "wake");
    let [behind, aside] = [WAKE, ASIDE].map(|part| changed(&flat, &wake, part));
    assert!(
        behind > 0.3,
        "waves cover {behind} of the sun in the sea behind the boat"
    );
    assert!(aside < 0.05, "{aside} of the sea far from it changed");
}

/// Rafts on high waves are drawn on them: as much of each is over the water in a trough
/// as on a crest. One that the waves went over, or that hung over a trough, would show
/// less or more.
#[test]
fn rafts_ride_the_waves_that_are_drawn() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let mut level = Level::new(&[], [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    let half = [2.0, 0.5, 2.0];
    let places = [-9.0, 0.0, 9.0];
    {
        let world = &mut *level.editor.scene.world_mut();
        let sea = [("bounded", json!(false)), ("wave_amplitude", json!(0.15))];
        basin::place(world, "Sea", [0.0; 3], "WaterVolumeComponent", &sea);
        for (index, x) in places.into_iter().enumerate() {
            let size = [("half_extents", json!(half))];
            let at = [x, 0.0, -14.0];
            let raft = basin::place(
                world,
                &format!("Raft {index}"),
                at,
                "ColliderComponent",
                &size,
            );
            draw_as_a_block(world, raft, half);
            let class = NewInstance::new("RigidBodyComponent");
            let body = ComponentPayload::Json(json!({ "mass": 8000.0 }));
            pulsar_world_registry::place_component(world, raft, class, body).unwrap();
        }
        let sun = world.entity_for("Sun").unwrap();
        let mut sun = world.get_mut::<Transform>(sun).unwrap();
        sun.get_mut().rotation = [-40.0, 30.0, 0.0];
    }
    let camera = EditorCameraState {
        position: [0.0, 9.0, 12.0],
        yaw: 0.0,
        pitch: -0.3,
    };
    let mut renderer = stage(&level.editor, camera);
    level.play(10.0);
    let show = |level: &mut Level, scale: f64| {
        let world = &mut *level.editor.scene.world_mut();
        for index in 0..places.len() {
            let raft = world.entity_for(&format!("Raft {index}")).unwrap();
            let mut at = world.get_mut::<Transform>(raft).unwrap();
            at.get_mut().scale = half.map(|half| (half * scale / 100.0) as f32);
        }
    };
    let (mut seen, mut rose) = (Vec::new(), Vec::new());
    for moment in 0..6 {
        level.play(1.7);
        let name = format!("rafts-{moment}");
        let with = screen.frame(&level.editor, &mut renderer, &name);
        show(&mut level, 0.001);
        let without = screen.frame(&level.editor, &mut renderer, &format!("{name}-gone"));
        show(&mut level, 1.0);
        seen.push(changed(&with, &without, [0, 0, 100, 100]));
        let world = level.editor.scene.world();
        let raft = world.entity_for("Raft 1").unwrap();
        rose.push(world.get::<Transform>(raft).unwrap().load().position[1]);
    }
    println!("the rafts cover {seen:?} of the picture, the middle one at {rose:?} m");
    let range = |of: &[f64]| {
        let least = of.iter().copied().fold(f64::MAX, f64::min);
        (least, of.iter().copied().fold(f64::MIN, f64::max))
    };
    let (lowest, highest) = range(&rose);
    assert!(highest - lowest > 1.0, "the sea is high: {rose:?}");
    let (least, most) = range(&seen);
    assert!(least > 0.4 * most, "{seen:?}");
}

/// What a sea costs at 1920x1080, flat and with a wake on it.
#[test]
#[ignore = "diagnostic: prints GPU timings"]
fn what_a_wake_costs() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let (mut level, mut renderer) = a_flat_sea();
    let mut print = |level: &Level, name: &str| {
        let costs = screen.costs(&level.editor, &mut renderer, [1920, 1080]);
        assert!(!costs.is_empty(), "no GPU timings");
        eprintln!("{name}: {:.3} ms in all", costs.values().sum::<f32>());
        for (pass, ms) in costs.iter().filter(|(pass, _)| pass.contains("Water")) {
            eprintln!("    {pass} {ms:.3} ms");
        }
    };
    print(&level, "flat");
    shoot_a_boat(&mut level);
    print(&level, "with a wake");
}

/// A lake, a volume in a box, stands in its basin, and runs out over the floor
/// when a side of it goes.
#[test]
fn a_lake_runs_out_where_its_shore_goes() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let mut level = Level::new(&basin::blocks(), [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    let camera = EditorCameraState {
        position: [0.0, 14.0, 16.0],
        yaw: 0.0,
        pitch: -0.72,
    };
    let mut renderer = stage(&level.editor, camera);
    let dry = screen.frame(&level.editor, &mut renderer, "lake-dry");
    let lake = [
        ("size", json!([8.0, 3.0, 8.0])),
        ("surface_height_offset", json!(1.4)),
        ("bounded", json!(true)),
        ("wave_amplitude", json!(0.0)),
    ];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Lake",
        [0.0; 3],
        "WaterVolumeComponent",
        &lake,
    );
    level.play_until_wet([0.0, 1.0, 0.0]);
    let still = screen.frame(&level.editor, &mut renderer, "lake-still");
    let wall = level.wall;
    level.editor.scene.world_mut().despawn_tree(wall);
    level.play_until_wet([13.0, 0.05, 0.0]);
    let flowing = screen.frame(&level.editor, &mut renderer, "lake-flowing");

    let [pond, floor] = [BASIN, FLOOR].map(|part| changed(&dry, &still, part));
    assert!(pond > 0.9, "the still lake covers {pond} of the basin");
    assert!(floor < 0.05, "{floor} of the dry floor changed");
    let ran = changed(&still, &flowing, FLOOR);
    assert!(
        ran > 0.5,
        "the water that ran out covers {ran} of the floor"
    );
}

/// The left room and the right one, as the camera sees them.
const ROOMS: [[u32; 4]; 2] = [[24, 46, 42, 60], [58, 46, 76, 60]];

/// The corners of the room about `x`, near its floor.
fn corners(x: f64) -> [[f64; 3]; 4] {
    [(-2.5, -3.5), (2.5, -3.5), (-2.5, -0.5), (2.5, -0.5)].map(|(dx, z)| [x + dx, 0.5, z])
}

/// Two rooms of 6 x 4 m beside each other, and a camera before them.
fn two_rooms() -> (Level, EditorCameraState) {
    // The last block is the door.
    let blocks = [
        ([0.0, -0.5, 0.0], [22.0, 0.5, 22.0]),
        ([0.0, 1.5, -4.1], [6.2, 1.5, 0.1]),
        ([-6.1, 1.5, -2.0], [0.1, 1.5, 2.0]),
        ([6.1, 1.5, -2.0], [0.1, 1.5, 2.0]),
        ([0.0, 1.5, -2.75], [0.1, 1.5, 1.25]),
        ([0.0, 1.5, -0.75], [0.1, 1.5, 0.75]),
    ];
    let mut level = Level::new(&blocks, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    // The roof and the front are not to be seen, and shut.
    let glass = [
        ([0.0, 3.1, -2.0], [6.2, 0.1, 2.2]),
        ([0.0, 1.5, 0.1], [6.2, 1.5, 0.1]),
    ];
    for (index, (middle, half)) in glass.into_iter().enumerate() {
        basin::place(
            &mut level.editor.scene.world_mut(),
            &format!("Glass {index}"),
            middle,
            "ColliderComponent",
            &[("half_extents", json!(half))],
        );
    }
    let camera = EditorCameraState {
        position: [0.0, 2.0, 9.0],
        yaw: 0.0,
        pitch: -0.05,
    };
    (level, camera)
}

/// Smoke in the left room, until it is in every corner.
fn fill_the_left_room(level: &mut Level) {
    let leak = [
        ("fluid", json!("smoke")),
        ("litres_per_second", json!(1000.0)),
    ];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Leak",
        [-3.0, 0.5, -2.0],
        "FluidPortComponent",
        &leak,
    );
    level.play_until_smoky(&corners(-3.0), 0.1);
}

#[test]
fn smoke_fills_one_room_and_the_next_when_its_door_opens() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let (mut level, camera) = two_rooms();
    let mut renderer = stage(&level.editor, camera);
    let clear = screen.frame(&level.editor, &mut renderer, "smoke-clear");
    fill_the_left_room(&mut level);
    let shut = screen.frame(&level.editor, &mut renderer, "smoke-shut");
    let door = level.wall;
    level.editor.scene.world_mut().despawn_tree(door);
    let doorless = screen.frame(&level.editor, &mut renderer, "smoke-door");
    level.play_until_smoky(&corners(3.0), 0.1);
    let open = screen.frame(&level.editor, &mut renderer, "smoke-open");

    let [left, right] = ROOMS.map(|room| changed(&clear, &shut, room));
    assert!(left > 0.9, "the smoke covers {left} of its room");
    assert!(right < 0.05, "{right} of the room behind the door changed");
    let right = changed(&doorless, &open, ROOMS[1]);
    assert!(right > 0.9, "the smoke covers {right} of the next room");
}

/// What smoke costs at 1920x1080: a room full of it, from outside and from
/// within, where every pixel sees it.
#[test]
#[ignore = "diagnostic: prints GPU timings"]
fn what_smoke_costs() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let (mut level, outside) = two_rooms();
    let within = EditorCameraState {
        position: [-0.5, 1.6, -2.0],
        yaw: -std::f32::consts::FRAC_PI_2,
        pitch: 0.0,
    };
    let print = |level: &Level, name: &str| {
        for (from, camera) in [("outside", outside), ("within", within)] {
            let mut renderer = stage(&level.editor, camera);
            let costs = screen.costs(&level.editor, &mut renderer, [1920, 1080]);
            assert!(!costs.is_empty(), "no GPU timings");
            eprintln!(
                "{name}, from {from}: {:.3} ms in all",
                costs.values().sum::<f32>()
            );
            for (pass, ms) in costs.iter().filter(|(_, ms)| **ms >= 0.01) {
                eprintln!("    {pass} {ms:.3} ms");
            }
        }
    };
    print(&level, "clear");
    fill_the_left_room(&mut level);
    print(&level, "full of smoke");
}

/// Over the burning oil, and as high up beside it.
const FLAMES: [u32; 4] = [46, 48, 54, 56];
const PLUME: [u32; 4] = [46, 22, 54, 34];
const BESIDE: [u32; 4] = [10, 22, 22, 34];

#[test]
fn a_fire_glows_under_its_smoke() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let ground = [([0.0, -0.5, 0.0], [22.0, 0.5, 22.0])];
    let mut level = Level::new(&ground, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    let camera = EditorCameraState {
        position: [0.0, 2.5, 14.0],
        yaw: 0.0,
        pitch: 0.05,
    };
    let mut renderer = stage(&level.editor, camera);
    let before = screen.frame(&level.editor, &mut renderer, "fire-before");
    let oil = [
        ("fluid", json!("oil")),
        ("size", json!([2.0, 2.0])),
        ("depth", json!(0.02)),
    ];
    let torch = [("radius", json!(1.5))];
    for (name, height, class, properties) in [
        ("Oil", 0.02, "FluidBodyComponent", &oil[..]),
        ("Torch", 0.1, "FluidFireComponent", &torch[..]),
    ] {
        let world = &mut level.editor.scene.world_mut();
        basin::place(world, name, [0.0, height, 0.0], class, properties);
    }
    level.play_until_smoky(&[[0.0, 6.0, 0.0]], 0.05);
    let burning = screen.frame(&level.editor, &mut renderer, "fire-burning");

    let [plume, beside] = [PLUME, BESIDE].map(|part| changed(&before, &burning, part));
    assert!(plume > 0.7, "the smoke covers {plume} of the sky over it");
    assert!(beside < 0.1, "{beside} of the sky beside it changed");
    let [red, _, blue] = screen::mean(&burning, FLAMES);
    assert!(
        red > blue + 40.0,
        "a flame is orange: {red} of red, {blue} of blue"
    );
}

/// On the wall behind the fire: where a pillar stands before it, and as far to
/// the other side. A fire of 5 m across is a wide light, so the pillar is
/// wide and near the wall: less than a tenth of its light comes past it to here.
const SHADED: [u32; 4] = [24, 45, 25, 60];
const LIT: [u32; 4] = [75, 45, 76, 60];

/// A wall and a pillar before it, at night, so that nothing else lights them.
fn a_wall_at_night() -> (Level, EditorCameraState) {
    let blocks = [
        ([0.0, -0.5, 0.0], [22.0, 0.5, 22.0]),
        ([0.0, 3.0, -5.0], [12.0, 3.0, 0.5]),
        ([-4.0, 1.5, -3.5], [0.8, 1.5, 0.4]),
    ];
    let mut level = Level::new(&blocks, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    {
        let world = &mut *level.editor.scene.world_mut();
        let sun = world.entity_for("Sun").unwrap();
        set_component_property(world, sun, "LightComponent", 0, "intensity", json!(0.02)).unwrap();
    }
    let camera = EditorCameraState {
        position: [0.0, 3.0, 12.0],
        yaw: 0.0,
        pitch: -0.05,
    };
    (level, camera)
}

#[test]
fn a_fire_lights_the_wall_and_a_pillar_shades_it() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let (mut level, camera) = a_wall_at_night();
    let oil = [
        ("fluid", json!("oil")),
        ("size", json!([3.0, 3.0])),
        ("depth", json!(0.02)),
    ];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Oil",
        [0.0, 0.02, 0.0],
        "FluidBodyComponent",
        &oil,
    );
    let mut renderer = stage(&level.editor, camera);
    let before = screen.frame(&level.editor, &mut renderer, "night-before");
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Torch",
        [0.0, 0.1, 0.0],
        "FluidFireComponent",
        &[("radius", json!(2.0))],
    );
    level.play_until_smoky(&[[0.0, 6.0, 0.0]], 0.05);
    let burning = screen.frame(&level.editor, &mut renderer, "night-burning");

    let [lit, _, blue] = screen::mean(&burning, LIT);
    let [dark, ..] = screen::mean(&before, LIT);
    let [shaded, ..] = screen::mean(&burning, SHADED);
    assert!(
        lit > dark + 40.0 && lit > blue + 20.0,
        "the wall goes from {dark} to {lit} of red, {blue} of blue"
    );
    assert!(
        shaded < 0.6 * lit,
        "behind the pillar it is {shaded}, beside it {lit}"
    );
}

/// In the lava.
const LAVA: [u32; 4] = [45, 66, 55, 72];

#[test]
fn lava_glows_and_lights_the_wall() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let (mut level, camera) = a_wall_at_night();
    let mut renderer = stage(&level.editor, camera);
    let before = screen.frame(&level.editor, &mut renderer, "lava-before");
    let lava = [
        ("fluid", json!("lava")),
        ("size", json!([4.0, 4.0])),
        ("depth", json!(0.3)),
    ];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Lava",
        [0.0, 0.3, 0.0],
        "FluidBodyComponent",
        &lava,
    );
    level.play_until_wet([0.0, 0.1, 0.0]);
    // Until most of it lies still, under its crust.
    level.play(4.0);
    let after = screen.frame(&level.editor, &mut renderer, "lava-after");

    let [dark, ..] = screen::mean(&before, LIT);
    let [lit, _, blue] = screen::mean(&after, LIT);
    let [red, _, less] = screen::mean(&after, LAVA);
    assert!(
        red > 90.0 && red > less + 60.0,
        "lava is {red} of red, {less} of blue"
    );
    assert!(
        lit > dark + 15.0 && lit > blue + 10.0,
        "the wall goes from {dark} to {lit} of red, {blue} of blue"
    );
    let [shaded, ..] = screen::mean(&after, SHADED);
    assert!(
        shaded < 0.6 * lit,
        "behind the pillar it is {shaded}, beside it {lit}"
    );
}

/// On the ground under the smoke, and as far away beside it.
const UNDER: [u32; 4] = [48, 71, 56, 75];
const SUNNY: [u32; 4] = [8, 71, 16, 75];

#[test]
fn smoke_shades_the_ground_under_it() {
    let _session = session();
    let Some(screen) = screen() else { return };
    let ground = [([0.0, -0.5, 0.0], [22.0, 0.5, 22.0])];
    let mut level = Level::new(&ground, [0.0, 50.0, 0.0]);
    level.fill(&["Pond"], false);
    let camera = EditorCameraState {
        position: [0.0, 4.0, 17.0],
        yaw: 0.0,
        pitch: -0.05,
    };
    let mut renderer = stage(&level.editor, camera);
    let clear = screen.frame(&level.editor, &mut renderer, "shade-clear");
    let leak = [
        ("fluid", json!("smoke")),
        ("litres_per_second", json!(4000.0)),
    ];
    basin::place(
        &mut level.editor.scene.world_mut(),
        "Leak",
        [0.0, 5.0, 0.0],
        "FluidPortComponent",
        &leak,
    );
    level.play_until_smoky(&[[0.0, 9.0, 0.0]], 0.2);
    let smoky = screen.frame(&level.editor, &mut renderer, "shade-smoky");

    let left = |part| screen::mean(&smoky, part)[1] / screen::mean(&clear, part)[1];
    let [under, aside] = [UNDER, SUNNY].map(left);
    println!("{under} of the light is left under the smoke, {aside} beside it");
    assert!(
        aside > 0.95,
        "{aside} of the light is left beside the smoke"
    );
    assert!(under < 0.75, "{under} of the light is left under the smoke");
}
