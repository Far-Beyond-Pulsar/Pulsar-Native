//! The picture of a simulated pond: the water plugin draws what the fluid
//! world publishes, still, flowing and falling, smooth and as blocks.
//!
//! `FLUIDS_RENDER_DUMP_DIR` writes each frame it looks at as a PNG.

use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, Transform};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::session::{FluidSession, BLOCKS_SETTING};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::Entity;
use pulsar_world_registry::pulsar_component_lifecycle::SessionKind;
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    end_session, set_component_property, tick_live_components, ComponentPayload,
    ComponentRuntimeState,
};
use serde_json::json;
use ui_level_editor::LevelEditorState;

#[path = "common/basin.rs"]
mod basin;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

struct Level {
    editor: LevelEditorState,
    state: ComponentRuntimeState,
    hub: EventHub,
    wall: Entity,
}

impl Level {
    /// The pond with a grey block drawn for each solid one, a sun and a sky.
    fn new(blocks: &[([f64; 3], [f64; 3])], pond: [f64; 3]) -> Self {
        let editor = LevelEditorState::new();
        let wall = {
            let world = &mut *editor.scene.world_mut();
            let wall = basin::build_with(world, blocks, pond);
            let cube = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/meshes/primitives/SM_Cube.fbx"
            );
            for (index, (_, half)) in blocks.iter().enumerate() {
                let block = world.entity_for(&format!("Block {index}")).unwrap();
                // The cube is 200 units wide. A collider ignores the scale.
                world.get_mut::<Transform>(block).unwrap().get_mut().scale =
                    half.map(|half| (half / 100.0) as f32);
                pulsar_world_registry::place_component(
                    world,
                    block,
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
            .set_settings(json!({ (BLOCKS_SETTING): true }));
    }

    /// Frames of 1/60 s until there is water at `point`, and those that bring
    /// it to the picture. The physics thread keeps its own time, and water
    /// waits for the ground: a fixed number of frames may see neither.
    fn play_until_wet(&mut self, point: [f64; 3]) {
        let mut after = None;
        for _ in 0..60 * 300 {
            tick_live_components(
                &mut self.editor.scene.world_mut(),
                &self.hub,
                1.0 / 60.0,
                1,
                &mut self.state,
            );
            self.hub.flush(FlushPoint::AfterSystems);
            let session = self
                .state
                .scope()
                .resource::<FluidSession>()
                .expect("fluids are in play");
            session.wait();
            let wet = session
                .shared()
                .with(|simulation| simulation.world().sample(to_sim(point)).is_some())
                .expect("it runs");
            after = match after {
                Some(30) => return,
                Some(frames) => Some(frames + 1),
                None => wet.then_some(0),
            };
        }
        panic!("no water at {point:?} in five minutes of play");
    }
}

struct Screen {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
}

impl Screen {
    fn new() -> Option<Self> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Lavapipe (Mesa 25.2) crashes in the water's underwater shaders,
        // which run until the GPU has said the eye is out of the water.
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        let features = helio::usable_adapter_features(&adapter);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features(features),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        }))
        .ok()?;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fluids-render-target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Some(Self {
            device,
            queue,
            target,
        })
    }

    /// The level as it stands. Its assets load and its pipelines compile off
    /// the frame, so the frames that count towards settling come after both.
    fn frame(&self, level: &Level, renderer: &mut HelioRenderer, name: &str) -> image::RgbaImage {
        let view = self.target.create_view(&Default::default());
        let started = Instant::now();
        let mut settled = 0;
        while settled <= renderer.capture_settling_frames() {
            assert!(
                started.elapsed() < Duration::from_secs(600),
                "{name}: still loading or compiling after ten minutes"
            );
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer.render_frame(&self.device, &self.queue, &view, WIDTH, HEIGHT, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let loading = level.editor.scene.world().asset_work_pending();
            settled = if loading || helio_core::compile::in_flight() > 0 {
                0
            } else {
                settled + 1
            };
        }
        let row = (WIDTH * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fluids-render-readback"),
            size: u64::from(row * HEIGHT),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |mapped| mapped.expect("it maps"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes: Vec<u8> = slice
            .get_mapped_range()
            .expect("mapped")
            .chunks_exact(row as usize)
            .flat_map(|line| &line[..WIDTH as usize * 4])
            .copied()
            .collect();
        let image = image::RgbaImage::from_raw(WIDTH, HEIGHT, bytes).expect("a whole frame");
        if let Some(folder) = std::env::var_os("FLUIDS_RENDER_DUMP_DIR") {
            let path = std::path::Path::new(&folder).join(format!("{name}.png"));
            image.save(path).expect("the frame is written");
        }
        image
    }
}

/// The engine as a level needs it, and a renderer that looks at one.
fn stage(level: &Level, camera: EditorCameraState) -> HelioRenderer {
    let mut renderer = HelioRenderer::new(level.editor.scene.shared_scene());
    renderer.set_editor_camera_state(camera);
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
            pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
        )));
    renderer
}

fn screen() -> Option<Screen> {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .try_init();
    let screen = Screen::new();
    if screen.is_none() {
        eprintln!("skipping: no hardware GPU");
    }
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    screen
}

/// How many of the pixels in a part of the frame differ. The part is in
/// hundredths of the frame: left, top, right, bottom.
fn changed(a: &image::RgbaImage, b: &image::RgbaImage, part: [u32; 4]) -> f64 {
    let [left, top, right, bottom] = part;
    let (mut differ, mut all) = (0, 0);
    for y in top * HEIGHT / 100..bottom * HEIGHT / 100 {
        for x in left * WIDTH / 100..right * WIDTH / 100 {
            let (a, b) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let apart: u32 = (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum();
            differ += u32::from(apart > 9);
            all += 1;
        }
    }
    f64::from(differ) / f64::from(all)
}

/// Inside the basin, and on the floor to its right, as the camera sees them.
const BASIN: [u32; 4] = [44, 44, 56, 54];
const FLOOR: [u32; 4] = [68, 40, 78, 55];

#[test]
fn a_pond_is_drawn_where_it_lies_and_where_it_flows() {
    let Some(screen) = screen() else { return };
    let mut level = Level::new(&basin::blocks(), [0.0, 1.5, 0.0]);
    let camera = EditorCameraState {
        position: [0.0, 14.0, 16.0],
        yaw: 0.0,
        pitch: -0.72,
    };
    let mut renderer = stage(&level, camera);

    level.fill(&["Pond"], false);
    let dry = screen.frame(&level, &mut renderer, "dry");
    level.fill(&["Pond"], true);
    level.play_until_wet([0.0, 1.0, 0.0]);
    let still = screen.frame(&level, &mut renderer, "still");
    let wall = level.wall;
    level.editor.scene.world_mut().despawn_tree(wall);
    level.play_until_wet([13.0, 0.05, 0.0]);
    let flowing = screen.frame(&level, &mut renderer, "flowing");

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
    let mut renderer = stage(&level, camera);

    level.fill(&["Pond"], false);
    let dry = screen.frame(&level, &mut renderer, "fall-dry");
    level.fill(&["Pond"], true);
    level.play_until_wet([0.0, 0.05, 2.0]);
    let falling = screen.frame(&level, &mut renderer, "fall");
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
    let mut renderer = stage(&level, camera);

    level.fill(&ponds, false);
    let dry = screen.frame(&level, &mut renderer, "pools-dry");
    level.fill(&ponds, true);
    let edited = screen.frame(&level, &mut renderer, "pools-edited");
    level.play_until_wet([7.0, 4.0, 0.0]);
    let smooth = screen.frame(&level, &mut renderer, "pools-smooth");
    level.play_again_as_blocks();
    level.play_until_wet([7.0, 4.0, 0.0]);
    let still = screen.frame(&level, &mut renderer, "pools-blocks");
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
    let flowing = screen.frame(&level, &mut renderer, "pools-blocks-flowing");
    let ran = changed(&still, &flowing, MOUTH);
    assert!(
        ran > 0.5,
        "the blocks that ran out cover {ran} of the ground"
    );
}
