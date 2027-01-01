//! A dense outdoor scene: a wood on voxel ground with grass, decals, a cable,
//! ground fog, sky, clouds and sun shadows, in a game whose level streams.
//!
//! Each system has tests of its own. This one draws them together and compares
//! the frame only with other frames of the same run, so it needs no stored
//! pictures:
//!
//! - A game that walked to another wood and back shows what a game shows that
//!   had the whole level in the world all the time.
//! - Each system shows in the full scene, does not show through a wall that
//!   stands in front of it, and leaves nothing behind when it is turned off and
//!   on again.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

#![expect(clippy::disallowed_methods)]

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::{set_asset_focus, SceneWorldExt, SharedScene, Visibility};
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use glam::DVec3;
// Every installed plugin registers with the renderer and the game.
use installed_plugins as _;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_world_registry::{get_component_property, set_component_property};
use serde_json::{json, Value};

mod common;

use common::blueprint_game::{component, level, write};
use common::screen::{compared, screen, stage_scene, Screen, HEIGHT, WIDTH};
use common::session::session;

/// Metres between the two places the game is seen from. The first looks along
/// -Z and the second along +Z, so neither sees the other's wood.
const APART: f64 = 600.0;
/// From how far the level's cells come in, in metres: all of the wood in front
/// of the viewer is nearer, and all of the other one further away.
const LOAD_RANGE: f64 = 100.0;
/// The side of the tiles pictures are compared by, in pixels.
const TILE: u32 = 20;
/// How far the mean colour of a tile may be off between two pictures of the
/// same, of 255. What is there in one of them only is off by more: the test
/// checks that for each system, and for one tree of the wood.
const SAME: f64 = 8.0;
/// The ticks in a row without a load after which a game has settled.
const QUIET_TICKS: u32 = 8;
/// The most that the loads of one place may take.
const LOADS_WITHIN: Duration = Duration::from_secs(120);

/// The wall that hides a part of the cable and a decal, its middle and size.
const WALL: ([f64; 3], [f64; 3]) = ([-5.0, 3.75, -14.0], [5.0, 9.5, 0.5]);
const CABLE_HEIGHT: f64 = 9.0;
const CABLE_Z: f64 = -20.0;
/// The middle of the decal that nothing hides.
const DECAL: [f64; 3] = [3.0, 0.0, -9.0];

type Picture = image::RgbaImage;
/// Pixels: left, top, right, bottom.
type Part = [u32; 4];

const ALL: Part = [0, 0, WIDTH, HEIGHT];

// ── The level ───────────────────────────────────────────────────────────────

/// The objects of a level and their components, as its file has them.
struct Objects {
    objects: Vec<Value>,
    components: serde_json::Map<String, Value>,
}

impl Objects {
    fn add(
        &mut self,
        id: &str,
        position: [f64; 3],
        rotation: [f64; 3],
        scale: [f64; 3],
        parts: Vec<Value>,
    ) {
        self.objects.push(json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": { "position": position, "rotation": rotation, "scale": scale },
            "parent": null, "visible": true, "locked": false, "props": {}
        }));
        self.components.insert(id.to_owned(), parts.into());
    }

    /// A box of one colour, its middle and size in metres. It streams: a mesh
    /// from a native file, with nothing else on its object.
    fn block(&mut self, id: &str, middle: [f64; 3], size: [f64; 3], colour: [f32; 3]) {
        let mesh = json!({
            "mesh_asset": "cube.mesh",
            "legacy_material_override": {
                "base_color": [colour[0], colour[1], colour[2], 1.0],
                "metallic": 0.0, "roughness": 1.0,
                "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
            },
        });
        // The cube is 200 units wide.
        let scale = size.map(|metres| metres / 200.0);
        let mesh = component("StaticMeshComponent", mesh);
        self.add(id, middle, [0.0; 3], scale, vec![mesh]);
    }

    /// 153 trees of two blocks each, 30 to 70 m in front of a viewer at `from`
    /// who looks along `towards` on the Z axis.
    fn wood(&mut self, name: &str, from: f64, towards: f64) {
        for row in 0..9u32 {
            for column in 0..17u32 {
                let one = row * 17 + column;
                // Any number that is the same in every run.
                let random = |which: u32| {
                    let mixed = (one * 4 + which).wrapping_mul(2_654_435_761);
                    f64::from((mixed ^ (mixed >> 15)) % 1000) / 1000.0
                };
                let x = f64::from(column) * 5.0 - 40.0 + 3.0 * (random(0) - 0.5);
                let away = f64::from(row) * 5.0 + 31.5 + 3.0 * (random(1) - 0.5);
                let z = from + towards * away;
                let height = 6.0 + 2.5 * random(2);
                let trunk = 0.5 * height;
                self.block(
                    &format!("{name}_trunk_{one}"),
                    [x, 0.5 * trunk - 0.5, z],
                    [0.5, trunk + 1.0, 0.5],
                    [0.12, 0.07, 0.04],
                );
                let green = 0.12 + 0.12 * random(3) as f32;
                self.block(
                    &format!("{name}_crown_{one}"),
                    [x, 0.7 * height, z],
                    [3.5, 0.6 * height, 3.5],
                    [0.04, green, 0.03],
                );
            }
        }
    }

    /// The first component of `class` that the object `id` has.
    fn data(&mut self, id: &str, class: &str) -> &mut Value {
        let parts = self.components[id].as_array_mut().expect("its components");
        let part = parts.iter_mut().find(|part| part["class_name"] == class);
        &mut part.unwrap_or_else(|| panic!("no {class} on {id}"))["data"]
    }
}

/// The flat grassland the engine ships (ground, sky, clouds, wind, fog, sun and
/// meadow), with this test's things on it.
fn write_project(root: &Path, streams: bool) {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/examples/voxel_blocks/scene/default.level");
    let shipped = std::fs::read_to_string(shipped).expect("the example level");
    let mut shipped: Value = serde_json::from_str(&shipped).expect("it is JSON");
    let Value::Object(components) = shipped["components"].take() else {
        panic!("the example has its components by object");
    };
    let Value::Array(objects) = shipped["objects"].take() else {
        panic!("the example has a list of objects");
    };
    let mut all = Objects {
        objects,
        components,
    };
    // The wood is made of objects that stream, not of the ground's own trees,
    // which would stand in front of what the test looks at.
    all.data("voxel_ground", "VoxelTerrainComponent")["features"] = json!([]);
    // The ground's own air would keep putting back the sky and the fog it
    // makes (`VoxelAir`), over the fog set here and over what the test turns
    // off. With this one both are as the level has them.
    all.data("voxel_ground", "VoxelTerrainComponent")["air"] = json!("Custom");
    // One sees the fog between the trees, and the sky over them.
    let fog = all.data("voxel_ground", "GlobalFogComponent");
    fog["extinction"] = json!(0.01);
    fog["height_falloff"] = json!(0.1);
    // Exposure that follows the picture would change all of it with any part.
    let look = all.data("post_process", "PostProcessVolumeComponent");
    look["exposure_mode"] = json!("Manual");
    // The level takes a stop off an exposure that adds one to four by itself.
    // Without that it is so dark that little is left of any difference.
    look["exposure_compensation"] = json!(1.0);
    // Grass in the ground's colour would not show in a mean of a tile.
    let meadow = all.data("meadow", "FoliageVolume");
    for plant in meadow["plants"].as_array_mut().expect("its plants") {
        plant["rendering"]["ground_colour"] = json!(false);
        plant["rendering"]["base_color"] = json!([0.9, 0.75, 0.1, 1.0]);
    }

    all.wood("near", 0.0, -1.0);
    all.wood("far", APART, 1.0);
    all.block("wall", WALL.0, WALL.1, [0.5, 0.5, 0.5]);

    // Flat on the ground: their boxes' Z points up, as its outward side does.
    let decal = |size: [f64; 3]| {
        let blue = json!({ "size": size, "color": [0.0, 0.1, 1.0] });
        vec![component("DecalComponent", blue)]
    };
    let (flat, one) = ([-90.0, 0.0, 0.0], [1.0; 3]);
    all.add("decal_seen", DECAL, flat, one, decal([3.0, 3.0, 4.0]));
    let behind = [-7.0, 0.0, -22.0];
    all.add("decal_hidden", behind, flat, one, decal([5.0, 12.0, 4.0]));

    // Straight and without wind, so that it is at rest from the start.
    let cable = json!({
        "id": 1, "render_mode": "ThreeD", "surface": "SolidColor",
        "color": [1.0, 0.0, 0.0, 1.0], "radius": 0.15, "droop": 0.0, "wind_strength": 0.0,
    });
    let still = [0.0; 3];
    let cable = vec![component("CableComponent", cable)];
    all.add("cable", still, still, one, cable);
    for (end, x) in [("cable_left", -12.0), ("cable_right", 12.0)] {
        let connector = component("CableConnectorComponent", json!({ "id": 1 }));
        all.add(end, [x, CABLE_HEIGHT, CABLE_Z], still, one, vec![connector]);
    }

    let settings = json!({
        "level_streaming": streams,
        "streaming_cell_size": 32.0,
        "streaming_load_range": LOAD_RANGE,
    });
    let text = level(all.objects, all.components.into(), settings);
    write(&root.join("scene/a.level"), &text);
    write(&root.join("Pulsar.toml"), "[project]\nname = \"outdoor\"\n");
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    std::fs::copy(cube, root.join("cube.mesh")).expect("the shipped cube");
}

// ── The game ────────────────────────────────────────────────────────────────

/// A game of the level, and the renderer that draws its world.
struct Played {
    renderer: HelioRenderer,
    scene: SharedScene,
    game: TickLoop,
    project: tempfile::TempDir,
}

/// Where the game is seen from at the start, or in front of the far wood.
fn camera(far: bool) -> EditorCameraState {
    EditorCameraState {
        position: [0.0, 3.0, if far { APART } else { 0.0 }],
        yaw: if far { std::f32::consts::PI } else { 0.0 },
        pitch: -0.05,
    }
}

impl Played {
    fn begin(streams: bool) -> Self {
        let project = tempfile::tempdir().expect("a project folder");
        write_project(project.path(), streams);
        let content = ContentRoot::project(project.path());
        pulsar_game::standalone::prepare_engine(&content).expect("the engine starts");
        engine_fs::virtual_fs::mount_project(project.path());
        pulsar_content::set_current(Some(content));
        let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
        game.set_blocking_level_loads(true);
        game.request_level("scene/a.level");
        game.process_level_requests().expect("the level loads");
        assert_eq!(game.level_streaming().is_some(), streams);
        let scene = game.scene_store.clone();
        let mut renderer = stage_scene(scene.clone(), camera(false));
        // Grass, clouds and the cable stand still, and a frame is drawn only
        // when there is something new to draw.
        renderer.set_viewport_realtime(false);
        renderer.set_frame_delta_override(Some(1.0 / 60.0));
        renderer.set_camera_jitter_override(Some([0.0, 0.0]));
        Self {
            renderer,
            scene,
            game,
            project,
        }
    }

    fn picture(&mut self, screen: &Screen, name: &str) -> Picture {
        let scene = &self.scene;
        let loading = || scene.read().world.asset_work_pending();
        screen.at_rest(&mut self.renderer, name, loading)
    }

    /// Goes to one of the two places, and what streams with it.
    fn go(&mut self, screen: &Screen, far: bool, name: &str) -> Picture {
        let camera = camera(far);
        self.renderer.set_editor_camera_state(camera);
        set_asset_focus(&self.scene, camera.position);
        self.stream(name);
        self.picture(screen, name)
    }

    /// Ticks until streaming has followed the viewer. A cell that is left stays
    /// until its stand-in for far away has loaded, which takes however long it
    /// takes, not a number of ticks: so until nothing has loaded for
    /// [`QUIET_TICKS`] ticks.
    fn stream(&mut self, name: &str) {
        let begun = Instant::now();
        let mut quiet = 0;
        while quiet < QUIET_TICKS {
            self.game.tick_once();
            if self.scene.read().world.asset_work_pending() {
                quiet = 0;
                let waited = begun.elapsed();
                assert!(
                    waited < LOADS_WITHIN,
                    "{name}: still loading after {waited:?}"
                );
                std::thread::sleep(Duration::from_millis(1));
            } else {
                quiet += 1;
            }
        }
    }

    /// To the far wood and back: the picture there, and the one after.
    fn walk(&mut self, screen: &Screen, name: &str) -> [Picture; 2] {
        self.go(screen, false, &format!("{name}_start"));
        let there = self.go(screen, true, &format!("{name}_far"));
        let near = self.trees("near");
        let back = self.go(screen, false, &format!("{name}_back"));
        let far = self.trees("far");
        // Both woods are 306 blocks.
        let out = if self.game.level_streaming().is_some() {
            0
        } else {
            306
        };
        assert_eq!([near, far], [out; 2], "{name}: of the wood behind");
        assert_eq!(self.trees("near"), 306, "{name}: of the wood in front");
        [there, back]
    }

    /// How many blocks of a wood are in the world.
    fn trees(&self, wood: &str) -> usize {
        let store = self.scene.read();
        let ids = (0..153).flat_map(|one| {
            ["trunk", "crown"].map(|part| store.world.entity_for(&format!("{wood}_{part}_{one}")))
        });
        ids.flatten().count()
    }

    fn turn(&self, system: &System, on: bool) {
        let world = &mut self.scene.write().world;
        for id in system.objects {
            let object = world.entity_for(id).expect("it is in the level");
            set_component_property(world, object, system.class, 0, system.property, json!(on))
                .expect("it can be turned off");
        }
    }

    /// Whether all of it still is as [`Self::turn`] left it: something else in
    /// the level may put a setting back.
    fn is_turned(&self, system: &System, on: bool) -> bool {
        let world = &self.scene.read().world;
        system.objects.iter().all(|id| {
            let object = world.entity_for(id).expect("it is in the level");
            get_component_property(world, object, system.class, 0, system.property)
                .expect("it can be read")
                == json!(on)
        })
    }

    fn show(&self, id: &str, visible: bool) {
        let world = &mut self.scene.write().world;
        let object = world.entity_for(id).expect("it is in the world");
        world.get_mut::<Visibility>(object).unwrap().visible = visible;
    }

    /// The part of the picture between two points in the world.
    fn part(&self, a: [f64; 3], b: [f64; 3]) -> Part {
        let [a, b] = [a, b].map(|point| {
            let at = self.renderer.project_world_point(DVec3::from_array(point));
            at.expect("it is in front of the camera")
        });
        let pixel = |part: f32, all: u32| (part.clamp(0.0, 1.0) * all as f32) as u32;
        let part = [
            pixel(a[0].min(b[0]), WIDTH),
            pixel(a[1].min(b[1]), HEIGHT),
            pixel(a[0].max(b[0]), WIDTH),
            pixel(a[1].max(b[1]), HEIGHT),
        ];
        let [left, top, right, bottom] = part;
        assert!(
            right >= left + TILE && bottom >= top + TILE,
            "{part:?} is less than a tile"
        );
        part
    }
}

impl Drop for Played {
    fn drop(&mut self) {
        engine_fs::virtual_fs::unmount_project(self.project.path());
    }
}

/// The most the mean colour of a tile in `part` differs between two pictures,
/// of 255. A mean, as the light of single pixels is never quite the same.
fn off(a: &Picture, b: &Picture, [left, top, right, bottom]: Part) -> f64 {
    let mut most = 0.0f64;
    for y in (top..=bottom - TILE).step_by(TILE as usize) {
        for x in (left..=right - TILE).step_by(TILE as usize) {
            let mut sum = [0i64; 3];
            for (y, x) in (y..y + TILE).flat_map(|y| (x..x + TILE).map(move |x| (y, x))) {
                let (a, b) = (a.get_pixel(x, y), b.get_pixel(x, y));
                for (channel, sum) in sum.iter_mut().enumerate() {
                    *sum += i64::from(a[channel]) - i64::from(b[channel]);
                }
            }
            let pixels = f64::from(TILE * TILE);
            let tile = sum.map(|sum| sum.abs() as f64 / pixels);
            most = tile.into_iter().fold(most, f64::max);
        }
    }
    most
}

// ── What is in it ───────────────────────────────────────────────────────────

/// One of the systems that draw the scene, and how to turn it off.
struct System {
    name: &'static str,
    objects: &'static [&'static str],
    class: &'static str,
    property: &'static str,
    /// Whether some of it is behind the wall.
    behind_wall: bool,
}

const fn system(
    name: &'static str,
    objects: &'static [&'static str],
    class: &'static str,
    property: &'static str,
) -> System {
    System {
        name,
        objects,
        class,
        property,
        behind_wall: false,
    }
}

const fn hidden(system: System) -> System {
    System {
        behind_wall: true,
        ..system
    }
}

const GROUND: &[&str] = &["voxel_ground"];
const SYSTEMS: [System; 7] = [
    system("terrain", GROUND, "VoxelTerrainComponent", "enabled"),
    hidden(system("grass", &["meadow"], "FoliageVolume", "enabled")),
    hidden(system(
        "decals",
        &["decal_seen", "decal_hidden"],
        "DecalComponent",
        "enabled",
    )),
    hidden(system("cable", &["cable"], "CableComponent", "enabled")),
    system("shadows", &["voxel_sun"], "LightComponent", "cast_shadows"),
    system("fog", GROUND, "GlobalFogComponent", "enabled"),
    system("sky", GROUND, "AtmosphereComponent", "enabled"),
];

impl System {
    /// Where one has to see it.
    fn seen_in(&self, played: &Played) -> Part {
        let [x, y, z] = DECAL;
        match self.name {
            // Before the wall and the trees.
            "terrain" | "grass" => played.part([-4.0, 0.0, -11.0], [4.0, 0.0, -8.0]),
            "decals" => played.part([x - 1.5, y, z - 1.5], [x + 1.5, y, z + 1.5]),
            // Right of the wall, over the trees.
            "cable" => {
                let [low, high] = [-1.0, 1.0].map(|by| CABLE_HEIGHT + by);
                played.part([1.0, low, CABLE_Z], [9.0, high, CABLE_Z])
            }
            "sky" => played.part([1.0, 12.0, -50.0], [30.0, 18.0, -50.0]),
            _ => ALL,
        }
    }
}

#[test]
fn a_dense_outdoor_scene_streams_and_layers_as_one() {
    let _session = session();
    let Some(screen) = screen() else {
        return;
    };
    let streamed = Played::begin(true).walk(&screen, "streamed");
    let mut whole = Played::begin(false);
    let kept = whole.walk(&screen, "whole");
    let mut wrong = Vec::new();
    let mut check = |what: String, off: f64, same: bool| {
        eprintln!("{what}: {off:.2}");
        if (off <= SAME) != same {
            let side = if same { "at most" } else { "more than" };
            wrong.push(format!("{what}: {off:.2}, not {side} {SAME}"));
        }
    };

    for (place, (streamed, kept)) in ["far wood", "way back"]
        .into_iter()
        .zip(streamed.iter().zip(&kept))
    {
        let off = off(streamed, kept, ALL);
        check(format!("streamed and whole level, {place}"), off, true);
    }

    let [_, full] = &kept;
    // That would have found a tree that did not come back.
    whole.show("near_crown_8", false);
    let felled = whole.picture(&screen, "felled");
    whole.show("near_crown_8", true);
    check("without one tree".into(), off(full, &felled, ALL), false);

    // Over the grass that stands before it, its face towards the camera.
    let ([x, _, z], [width, _, depth]) = WALL;
    let (side, face) = (0.5 * width - 0.2, z + 0.5 * depth);
    let wall = whole.part([x - side, 1.2, face], [x + side, 7.5, face]);
    for system in &SYSTEMS {
        let name = system.name;
        let part = system.seen_in(&whole);
        whole.turn(system, false);
        let without = whole.picture(&screen, &format!("without_{name}"));
        assert!(whole.is_turned(system, false), "{name} was turned on again");
        whole.turn(system, true);
        let again = whole.picture(&screen, &format!("with_{name}_again"));
        check(format!("without {name}"), off(full, &without, part), false);
        if system.behind_wall {
            let through = off(full, &without, wall);
            check(format!("{name} through the wall"), through, true);
        }
        check(format!("{name} back"), off(full, &again, ALL), true);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
#[ignore = "a measurement: run it on the graphics card it is for"]
fn what_a_dense_outdoor_scene_costs() {
    let _session = session();
    let Some(screen) = screen() else {
        return;
    };
    let mut played = Played::begin(true);
    played.go(&screen, false, "costs");
    played.renderer.set_keep_rendering(true);
    let first = screen.costs_now(&mut played.renderer, [1920, 1080]);
    eprintln!("everything: {}", compared(&first, &first));
    for system in &SYSTEMS {
        played.turn(system, false);
        let without = screen.costs_now(&mut played.renderer, [1920, 1080]);
        played.turn(system, true);
        eprintln!("without {}: {}", system.name, compared(&without, &first));
    }
    // What it differs by at the end is noise.
    let last = screen.costs_now(&mut played.renderer, [1920, 1080]);
    eprintln!("everything again: {}", compared(&last, &first));
}
