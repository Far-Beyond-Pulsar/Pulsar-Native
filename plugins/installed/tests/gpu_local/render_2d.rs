//! The 2D world drawn end to end, headless: every installed plugin, the
//! `world2d` pipeline, the editor's front orthographic view, and the pixels read
//! back. Sprites (placement, colour, sorting layers, flips), painted tilemaps,
//! 2D lights, their occluders, and the plain unlit image when a level has no
//! light.
//!
//! Every scene is drawn at the world origin and again far from it: the rows the
//! 2D passes draw are relative to the frame's origin, which moves with the
//! camera (`helio::Renderer`'s origin rebasing), so a row placed in absolute
//! world space leaves the view.
//!
//! Skips (with a message) when there is no GPU adapter. `RENDER_2D_DUMP_DIR`
//! writes each observed frame as a PNG.

use crate::common::session::session;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer, ViewKind};
use installed_plugins as _;
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::{Value, json};
use sprites_plugin::sprites_component::{TileSet, Tilemap2DComponent, cell_of};
use sprites_plugin::sprites_editor::level2d;
use ui_level_editor::commands::{SceneCommand, execute_command};
use ui_level_editor::scene_edit::components;
use ui_level_editor::scene_edit::{ObjectType, Transform};
use ui_level_editor::{LevelEditorState, SceneObjectData};

const SIZE: u32 = 256;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Enough for uploads and the passes' asynchronous membership readbacks.
const SETTLE_FRAMES: usize = 16;
/// The world the sprites are drawn on, as linear values the canvas writes as
/// they are.
const BACKGROUND: f32 = 0.5;
const BACKGROUND_BYTE: u8 = 128;

/// Half the visible height of the front view as the editor opens it: what a 45
/// degree perspective camera sees at the 20 m pivot distance.
fn half_height() -> f64 {
    20.0 * f64::from(std::f32::consts::FRAC_PI_8.tan())
}

/// Where the scenes are drawn: at the world origin, and past several of the
/// frame origin's 1024 m cells.
const PLACES: [[f64; 2]; 2] = [[0.0, 0.0], [5000.0, -3000.0]];

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
}

fn gpu(test: &str) -> Option<Gpu> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let device = pollster::block_on(instance.request_adapter(&Default::default()))
        .ok()
        .and_then(|adapter| {
            // Lavapipe loses the device compiling ray-query pipelines; nothing
            // here needs them.
            let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: helio::required_wgpu_features(features),
                required_limits: helio::required_wgpu_limits(adapter.limits()),
                experimental_features: helio::required_experimental_features(features),
                ..Default::default()
            }))
            .ok()
        });
    let Some((device, queue)) = device else {
        eprintln!("skipping {test}: no GPU adapter available");
        return None;
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("render-2d-target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    Some(Gpu {
        device,
        queue,
        texture,
    })
}

struct Image {
    pixels: Vec<u8>,
    place: [f64; 2],
}

impl Image {
    /// The colour at the world point `(x, y)` of a scene, relative to where the
    /// scene was drawn.
    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let half = half_height();
        let scale = f64::from(SIZE) / (2.0 * half);
        let column = ((x + half) * scale) as u32;
        let row = ((half - y) * scale) as u32;
        let at = ((row * SIZE + column) * 4) as usize;
        [self.pixels[at], self.pixels[at + 1], self.pixels[at + 2]]
    }

    fn dump(&self, name: &str) {
        let Some(dir) = std::env::var_os("RENDER_2D_DUMP_DIR") else {
            return;
        };
        let at = format!("{name}_{}_{}.png", self.place[0], self.place[1]);
        let path = std::path::Path::new(&dir).join(at);
        image::save_buffer(&path, &self.pixels, SIZE, SIZE, image::ColorType::Rgba8)
            .expect("write dump");
    }
}

/// A 2D level under construction, drawn around `place`.
struct Level {
    state: LevelEditorState,
    place: [f64; 2],
}

impl Level {
    /// A level whose world is a flat grey with no grid.
    fn new(place: [f64; 2]) -> Self {
        // Pipelines are project files: open this crate as a project.
        if engine_state::get_project_path().is_none() {
            engine_state::EngineContext::new().set_global();
            engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
        }
        let mut level = Self {
            state: LevelEditorState::new(),
            place,
        };
        level.add(
            "World",
            [0.0, 0.0],
            "World2DComponent",
            json!({
                "enabled": true,
                "background": [BACKGROUND, BACKGROUND, BACKGROUND, 1.0],
                "show_grid": false,
            }),
        );
        level
    }

    /// An object at `at` (relative to the level's place) carrying one
    /// component; its id.
    fn add(&mut self, name: &str, at: [f64; 2], class: &str, data: Value) -> String {
        let mut transform = Transform::default();
        transform.position = [self.place[0] + at[0], self.place[1] + at[1], 0.0];
        let result = execute_command(
            &mut self.state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: name.to_string(),
                    object_type: ObjectType::Empty,
                    transform,
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    props: HashMap::new(),
                    scene_path: String::new(),
                    component_instances: None,
                },
                parent_id: None,
            },
        );
        let id = result
            .affected_ids
            .first()
            .cloned()
            .expect("AddObject creates an object");
        let mut world = self.state.scene.world_mut();
        components::add_component(&mut world, &id, class.to_string(), data)
            .unwrap_or_else(|| panic!("{class} was not added"));
        drop(world);
        id
    }

    /// Paint a cell of the tilemap of object `id`, as the Tile Paint mode does.
    fn paint(&mut self, id: &str, at: (i32, i32), tile: u32) {
        {
            let mut world = self.state.scene.world_mut();
            let owner = world.entity_for(id).expect("the tilemap's object");
            let instance = attachments::instances(&world, owner)
                .into_iter()
                .next()
                .expect("the tilemap component");
            let mut tilemap = world
                .get_mut::<Tilemap2DComponent>(instance)
                .expect("a tilemap");
            tilemap.map.set(at.0, at.1, cell_of(tile, false, false));
        }
        self.state.scene.bump_revision(true);
    }

    /// A `width` by `height` sprite of one colour.
    fn sprite(&mut self, at: [f64; 2], size: [f32; 2], tint: [f32; 4], layer: i32, order: i32) {
        self.add(
            "Sprite",
            at,
            "Sprite2DComponent",
            json!({
                "width": size[0],
                "height": size[1],
                "tint": tint,
                "sorting_layer": layer,
                "order_in_layer": order,
            }),
        );
    }

    fn renderer(&self) -> HelioRenderer {
        let mut renderer = HelioRenderer::new(self.state.scene.shared_scene());
        renderer.set_editor_camera_state(EditorCameraState {
            position: [self.place[0], self.place[1], 10.0],
            yaw: 0.0,
            pitch: 0.0,
        });
        let pipeline =
            pipelines::pipeline_for_role("world2d").expect("a plugin ships a 2D pipeline");
        let mailbox = renderer.editor_mailbox();
        mailbox.set_view_kind(ViewKind::Front);
        mailbox.set_render_pipeline(Some(pipeline));
        renderer
    }

    fn frames(&self, gpu: &Gpu, renderer: &mut HelioRenderer, count: usize) -> Image {
        let view = gpu.texture.create_view(&Default::default());
        let mut encoded = false;
        for _ in 0..count {
            // An unchanged scene makes the renderer skip the frame; a pending
            // gizmo-mode change forces one without touching the scene.
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            encoded |= renderer
                .render_frame(&gpu.device, &gpu.queue, &view, SIZE, SIZE, FORMAT)
                .is_some();
            gpu.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        assert!(encoded, "no frame was encoded");
        Image {
            pixels: read_back(gpu),
            place: self.place,
        }
    }

    fn render(&self, gpu: &Gpu, name: &str) -> Image {
        let mut renderer = self.renderer();
        let image = self.frames(gpu, &mut renderer, SETTLE_FRAMES);
        image.dump(name);
        image
    }

    /// Renders until `ready` holds (an image loads in the background), or for
    /// 30 seconds.
    fn render_until(&self, gpu: &Gpu, name: &str, ready: impl Fn(&Image) -> bool) -> Image {
        let mut renderer = self.renderer();
        let start = Instant::now();
        loop {
            let image = self.frames(gpu, &mut renderer, SETTLE_FRAMES);
            if ready(&image) || start.elapsed() > Duration::from_secs(30) {
                image.dump(name);
                return image;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn read_back(gpu: &Gpu) -> Vec<u8> {
    let row = SIZE * 4;
    assert_eq!(row % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("render-2d-readback"),
        size: u64::from(row * SIZE),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        gpu.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(SIZE),
            },
        },
        gpu.texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.expect("map"));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    buffer
        .slice(..)
        .get_mapped_range()
        .expect("mapped")
        .to_vec()
}

#[track_caller]
fn assert_colour(image: &Image, at: [f64; 2], expected: [u8; 3], what: &str) {
    let got = image.at(at[0], at[1]);
    assert!(
        got.iter().zip(expected).all(|(g, e)| g.abs_diff(e) <= 4),
        "{what} at {at:?}, level at {:?}: {got:?}, expected {expected:?}",
        image.place
    );
}

const GREY: [u8; 3] = [BACKGROUND_BYTE; 3];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// A sprite appears where its owner is with its colour, and a level with no
/// light is the plain unlit image.
#[test]
fn a_sprite_appears_at_its_place_and_a_level_without_lights_is_unlit() {
    let _session = session();
    let Some(gpu) = gpu("a_sprite_appears_at_its_place") else {
        return;
    };
    for place in PLACES {
        let mut level = Level::new(place);
        level.sprite([2.0, 1.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0], 0, 0);
        let image = level.render(&gpu, "sprite");
        assert_colour(&image, [2.0, 1.0], RED, "the sprite's centre");
        assert_colour(&image, [3.5, 2.5], RED, "inside its upper right corner");
        assert_colour(&image, [-1.0, 1.0], GREY, "left of the sprite");
        assert_colour(&image, [2.0, -2.0], GREY, "below the sprite");
        assert_colour(&image, [-6.0, 6.0], GREY, "the unlit background");
    }
}

#[test]
fn a_higher_sorting_layer_and_order_draw_over_lower_ones() {
    let _session = session();
    let Some(gpu) = gpu("a_higher_sorting_layer_draws_over") else {
        return;
    };
    for place in PLACES {
        // Added in the order that would put the loser on top without a sort.
        let mut level = Level::new(place);
        level.sprite([1.0, 0.0], [4.0, 4.0], [0.0, 0.0, 1.0, 1.0], 1, -500);
        level.sprite([-1.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0], 0, 500);
        let image = level.render(&gpu, "layers");
        assert_colour(&image, [0.0, 0.0], BLUE, "layer 1 over layer 0");
        assert_colour(&image, [-2.0, 0.0], RED, "the lower sprite beside it");

        let mut level = Level::new(place);
        level.sprite([1.0, 0.0], [4.0, 4.0], [0.0, 0.0, 1.0, 1.0], 0, 2);
        level.sprite([-1.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0], 0, 1);
        let image = level.render(&gpu, "order");
        assert_colour(&image, [0.0, 0.0], BLUE, "order 2 over order 1");
    }
}

/// An 8 by 8 image: left half green, right half blue, top row pair red.
fn test_image() -> String {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("render_2d_flip.png");
    let image = image::RgbaImage::from_fn(8, 8, |x, y| {
        image::Rgba(if y < 2 {
            [255, 0, 0, 255]
        } else if x < 4 {
            [0, 255, 0, 255]
        } else {
            [0, 0, 255, 255]
        })
    });
    image.save(&path).expect("write the test image");
    path.to_string_lossy().replace('\\', "/")
}

#[test]
fn flips_mirror_the_image() {
    let _session = session();
    let Some(gpu) = gpu("flips_mirror_the_image") else {
        return;
    };
    const GREEN: [u8; 3] = [0, 255, 0];
    let texture = test_image();
    // (flip_x, flip_y, lower left, lower right, top, bottom)
    let cases = [
        (false, false, GREEN, BLUE, RED, false),
        (true, false, BLUE, GREEN, RED, false),
        (false, true, GREEN, BLUE, RED, true),
    ];
    for (flip_x, flip_y, left, right, band, band_below) in cases {
        let mut level = Level::new(PLACES[0]);
        level.add(
            "Sprite",
            [0.0, 0.0],
            "Sprite2DComponent",
            json!({
                "texture": texture,
                "texture_compressed": false,
                "width": 8.0,
                "height": 8.0,
                "flip_x": flip_x,
                "flip_y": flip_y,
            }),
        );
        let (middle, band_at) = if band_below { (1.0, -3.0) } else { (-1.0, 3.0) };
        let name = format!("flip_{flip_x}_{flip_y}");
        // Until the image is loaded the sprite is not green or blue.
        let image = level.render_until(&gpu, &name, |image| {
            image.at(-2.0, middle) == left && image.at(2.0, middle) == right
        });
        assert_colour(&image, [-2.0, middle], left, "the left half");
        assert_colour(&image, [2.0, middle], right, "the right half");
        assert_colour(&image, [0.5, band_at], band, "the image's top band");
    }
}

/// A tile set of two 8 by 8 tiles, red then blue.
fn test_tile_set() -> String {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let image = dir.join("render_2d_tiles.png");
    image::RgbaImage::from_fn(16, 8, |x, _| {
        image::Rgba(if x < 8 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        })
    })
    .save(&image)
    .expect("write the tiles");
    let set = TileSet {
        image: image.to_string_lossy().replace('\\', "/"),
        tile_width: 8,
        tile_height: 8,
        ..Default::default()
    };
    let path = dir.join("render_2d.tileset");
    std::fs::write(&path, set.to_json().expect("a tile set")).expect("write the tile set");
    path.to_string_lossy().replace('\\', "/")
}

/// Painted tiles appear: strokes on a tilemap the renderer already shows
/// empty, as in the editor, and again in a renderer made afterwards, as after
/// a restart.
#[test]
fn painted_tiles_appear() {
    let _session = session();
    let Some(gpu) = gpu("painted_tiles_appear") else {
        return;
    };
    let tile_set = test_tile_set();
    for place in PLACES {
        let mut level = Level::new(place);
        let map = level.add(
            "Tilemap",
            [0.0, 0.0],
            "Tilemap2DComponent",
            json!({ "tile_set": tile_set, "cell_size": [2.0, 2.0] }),
        );
        let mut renderer = level.renderer();
        level.frames(&gpu, &mut renderer, SETTLE_FRAMES);

        level.paint(&map, (0, 0), 0);
        level.paint(&map, (1, 0), 1);
        let shown = |image: &Image| image.at(1.0, 1.0) == RED && image.at(3.0, 1.0) == BLUE;
        let start = Instant::now();
        let mut image = level.frames(&gpu, &mut renderer, SETTLE_FRAMES);
        while !shown(&image) && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
            image = level.frames(&gpu, &mut renderer, SETTLE_FRAMES);
        }
        image.dump("tiles");
        assert_colour(&image, [1.0, 1.0], RED, "the first tile");
        assert_colour(&image, [3.0, 1.0], BLUE, "the second tile");
        assert_colour(&image, [-1.0, 1.0], GREY, "no tile left of them");
        assert_colour(&image, [1.0, 3.0], GREY, "no tile above them");

        let image = level.render_until(&gpu, "tiles_reopened", shown);
        assert_colour(&image, [1.0, 1.0], RED, "the first tile, drawn anew");
        assert_colour(&image, [3.0, 1.0], BLUE, "the second tile, drawn anew");
    }
}

/// The editor says tiles are not drawn exactly where they are not: a level
/// whose pipeline is not the 2D world's.
#[test]
fn only_the_2d_world_pipeline_draws_tilemaps() {
    let _session = session();
    let mut state = LevelEditorState::new();
    let mut draws = |pipeline: String| {
        state.scene.world_settings.render_pipeline = Some(pipeline);
        level2d::draws_2d_world(&state)
    };
    assert!(draws(
        pipelines::pipeline_for_role("world2d").expect("a plugin ships a 2D pipeline")
    ));
    assert!(!draws(
        pipelines::fallback_pipeline().expect("a plugin ships a 3D pipeline")
    ));
}

/// The level's own lighting, so the test does not depend on the project's.
fn environment(level: &mut Level) {
    level.add(
        "Environment",
        [0.0, 0.0],
        "Light2DEnvironmentComponent",
        json!({ "ambient": [0.2, 0.2, 0.2], "exposure": 4.0 }),
    );
}

fn light(level: &mut Level, at: [f64; 2]) {
    level.add(
        "Light",
        at,
        "Light2DComponent",
        json!({
            "color": [1.0, 1.0, 1.0],
            "intensity": 1.0,
            "radius": 12.0,
            "source_radius": 1.5,
        }),
    );
}

fn brightness(image: &Image, at: [f64; 2]) -> i32 {
    image
        .at(at[0], at[1])
        .iter()
        .map(|c| i32::from(*c))
        .sum::<i32>()
        / 3
}

#[test]
fn a_light_brightens_its_surroundings() {
    let _session = session();
    let Some(gpu) = gpu("a_light_brightens_its_surroundings") else {
        return;
    };
    for place in PLACES {
        let mut level = Level::new(place);
        environment(&mut level);
        let dark = level.render(&gpu, "no_light");

        let mut level = Level::new(place);
        environment(&mut level);
        light(&mut level, [-4.0, 0.0]);
        let lit = level.render(&gpu, "light");

        let near = [-1.5, 0.0];
        let far = [7.0, 7.0];
        assert!(
            brightness(&dark, near) < i32::from(BACKGROUND_BYTE) / 2,
            "the environment's ambient darkens the world: {:?}",
            dark.at(near[0], near[1])
        );
        assert!(
            brightness(&lit, near) > brightness(&dark, near) + 30,
            "the light brightens what is near it at {place:?}: {} against {}",
            brightness(&lit, near),
            brightness(&dark, near)
        );
        assert!(
            brightness(&lit, near) > brightness(&lit, far) + 20,
            "and more than what is far from it at {place:?}: {} against {}",
            brightness(&lit, near),
            brightness(&lit, far)
        );
    }
}

#[test]
fn an_occluder_casts_a_shadow() {
    let _session = session();
    let Some(gpu) = gpu("an_occluder_casts_a_shadow") else {
        return;
    };
    for place in PLACES {
        let mut level = Level::new(place);
        environment(&mut level);
        light(&mut level, [-4.0, 0.0]);
        let open = level.render(&gpu, "open");
        level.add(
            "Occluder",
            [0.0, 0.0],
            "Occluder2DComponent",
            json!({ "shape": "Box", "half_extents": [0.4, 3.0] }),
        );
        let shadowed = level.render(&gpu, "occluder");

        let behind = [4.0, 0.0];
        assert!(
            brightness(&shadowed, behind) + 12 < brightness(&open, behind),
            "the occluder shades what is behind it at {place:?}: {} against {}",
            brightness(&shadowed, behind),
            brightness(&open, behind)
        );
        // Between the light and the occluder nothing is in the way.
        let before = [-1.5, 0.0];
        assert!(
            brightness(&shadowed, before) > brightness(&shadowed, behind) + 20,
            "lit side {} against shadow {}",
            brightness(&shadowed, before),
            brightness(&shadowed, behind)
        );
    }
}
