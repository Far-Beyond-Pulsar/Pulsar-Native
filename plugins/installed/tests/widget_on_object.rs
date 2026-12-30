//! Ring progress widgets, paths and widgets that follow an object, on real
//! frames of the game's renderer: a marker is drawn where the frame shows its
//! object, which is also where `game::world_to_screen` says it is. The last frame is
//! kept as a picture (`target/tmp/widget_on_object.png`). Needs a GPU adapter;
//! skips without one.

#![expect(clippy::disallowed_methods)]

// A game built for a project with every plugin links them all.
use installed_plugins as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::{RuntimeLevel, SharedScene};
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use glam::{DVec3, Vec2, Vec3};
use installed_plugins::ui_editor_plugin::model::{Asset, Kind, SlotKind, ValueClass, WidgetAsset};
use pulsar_scenedb::Entity;
use pulsar_script_vm::{Host, NativeRegistry, Obj, ScriptValue};
use serde_json::{json, Value as Json};

const SIZE: [u32; 2] = [1280, 720];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const FILL: [u8; 3] = [0x4a, 0x9e, 0xff];
const TRACK: [u8; 3] = [0x2a, 0x2e, 0x38];

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Lavapipe loses the device compiling ray-query pipelines; nothing here needs them.
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

fn ring(widget: &mut WidgetAsset, offsets: [f32; 4], props: &[(&str, Json)]) {
    place(widget, Kind::RingProgress, offsets, props);
}

fn place(widget: &mut WidgetAsset, kind: Kind, offsets: [f32; 4], props: &[(&str, Json)]) {
    let mut node = widget.new_node(kind);
    for (key, value) in props {
        node.set_prop(key, value.clone());
    }
    let (id, root) = (node.id, widget.root.id);
    widget.add(root, None, node).expect("added");
    let node = widget.node_mut(id).expect("the node");
    node.set_slot(SlotKind::Canvas, "offsets", json!(offsets));
}

fn widget(width: f32, height: f32) -> WidgetAsset {
    let mut widget = WidgetAsset::new();
    widget.design_size.x = width;
    widget.design_size.y = height;
    widget
}

/// One of each look, along the bottom of the screen.
fn looks() -> WidgetAsset {
    let mut w = widget(1280.0, 720.0);
    let looks: [&[(&str, Json)]; 7] = [
        &[("percent", json!(0.7)), ("thickness", json!(12.0))],
        &[
            ("percent", json!(0.7)),
            ("thickness", json!(12.0)),
            ("caps", json!("round")),
        ],
        &[
            ("percent", json!(0.625)),
            ("thickness", json!(14.0)),
            ("segments", json!(4)),
            ("segment_gap", json!(8.0)),
        ],
        &[
            ("percent", json!(0.5)),
            ("thickness", json!(12.0)),
            ("segments", json!(12)),
            ("segment_gap", json!(12.0)),
            ("caps", json!("round")),
            ("fill_color", json!("#ffb020")),
        ],
        &[
            ("percent", json!(0.6)),
            ("thickness", json!(16.0)),
            ("caps", json!("round")),
            ("start_angle", json!(-120.0)),
            ("sweep_angle", json!(240.0)),
            ("fill_color", json!("#44cc66")),
        ],
        &[
            ("percent", json!(0.3)),
            ("thickness", json!(6.0)),
            ("direction", json!("counter_clockwise")),
            ("fill_color", json!("#ff5060")),
        ],
        &[
            ("percent", json!(0.8)),
            ("thickness", json!(64.0)),
            ("fill_color", json!("#ffffffa0")),
            ("back_color", json!("#00000060")),
        ],
    ];
    for (index, look) in looks.iter().enumerate() {
        ring(
            &mut w,
            [60.0 + index as f32 * 170.0, 560.0, 128.0, 128.0],
            look,
        );
    }
    paths(&mut w);
    w
}

/// Paths along the top of the screen, on black.
fn paths(w: &mut WidgetAsset) {
    place(
        w,
        Kind::Border,
        [40.0, 20.0, 700.0, 140.0],
        &[("background", json!("#000000"))],
    );
    // It crosses itself at 110, 90, and one can see through it.
    place(
        w,
        Kind::Path,
        [60.0, 40.0, 100.0, 100.0],
        &[
            ("path", json!("M 0 0 L 100 100 L 100 0 L 0 100")),
            ("stroke_width", json!(16.0)),
            ("color", json!("#ffffff80")),
        ],
    );
    place(
        w,
        Kind::Path,
        [220.0, 90.0, 200.0, 10.0],
        &[
            ("path", json!("M 0 0 L 200 0")),
            ("stroke_width", json!(12.0)),
            ("caps", json!("flat")),
            ("color", json!("#ff0000")),
            ("gradient_to", json!("#0000ff")),
            ("trim_end", json!(0.5)),
        ],
    );
    place(
        w,
        Kind::Path,
        [460.0, 40.0, 240.0, 100.0],
        &[
            ("path", json!("M 0 100 C 0 0 240 0 240 100")),
            ("stroke_width", json!(6.0)),
        ],
    );
    let line = w.root.children.last_mut().expect("the curve");
    line.name = "Curve".into();
    place(
        w,
        Kind::Border,
        [0.0, 0.0, 20.0, 20.0],
        &[
            ("background", json!("#00ff00")),
            ("follow_path", json!("Curve")),
            ("follow_at", json!(0.5)),
        ],
    );
}

/// Each path is where it was put, and even where it crosses itself.
fn check_paths(picture: &image::RgbaImage) {
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0.map(i32::from);
    let line = at(75, 55);
    assert!(
        (100..220).contains(&line[0]),
        "half white on black: {line:?}"
    );
    for (x, y) in [(110, 90), (145, 125), (160, 90), (152, 48)] {
        let here = at(x, y);
        assert!(
            (here[0] - line[0]).abs() <= 1,
            "{x}, {y}: {here:?}, not {line:?}"
        );
    }
    assert_eq!(at(110, 60)[..3], [0, 0, 0], "between the lines");
    let (first, last) = (at(222, 90), at(318, 90));
    assert!(first[0] > 240 && first[2] < 60, "{first:?}");
    assert!(
        last[2] > 100 && last[0] < first[0],
        "half way along: {last:?}"
    );
    assert_eq!(at(324, 90)[..3], [0, 0, 0], "past where it is cut");
    // The middle of the curve is three quarters of the way up its control points.
    assert_eq!(at(580, 65)[..3], [0, 255, 0], "what follows the curve");
}

/// An 80 by 80 ring, filled by its parameter `done`.
fn marker() -> WidgetAsset {
    let mut w = widget(80.0, 80.0);
    ring(
        &mut w,
        [0.0, 0.0, 80.0, 80.0],
        &[("thickness", json!(12.0))],
    );
    let id = w.add_parameter("done", ValueClass::Float);
    let node = w.root.children[0].id;
    w.link_parameter(id, node, "percent").expect("linked");
    w
}

/// Cubes at `places`, each with a marker centred on it, and the looks.
fn level(places: &[[f64; 3]]) -> Json {
    let object = |id: &str, position: [f64; 3]| {
        json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": { "position": position, "rotation": [0.0, 25.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "parent": null, "visible": true, "locked": false, "props": {}
        })
    };
    let mut objects = vec![object("hud", [0.0; 3])];
    let mut components = serde_json::Map::new();
    components.insert(
        "hud".into(),
        json!([{ "index": 0, "class_name": "WidgetComponent", "enabled": true, "data": {
            "enabled": true, "widget_asset": "ui/Looks.widget"
        } }]),
    );
    for (index, place) in places.iter().enumerate() {
        let id = format!("cube{index}");
        objects.push(object(&id, *place));
        components.insert(
            id,
            json!([
                { "index": 0, "class_name": "StaticMeshComponent", "enabled": true, "data": {
                    "mesh_asset": "assets/meshes/cube.fbx",
                    "legacy_material_override": {
                        "base_color": [0.5, 0.3, 0.2, 1.0], "metallic": 0.0, "roughness": 0.7,
                        "emissive_color": [0.5, 0.25, 0.1], "emissive_intensity": 1.0, "alpha": 1.0
                    }
                } },
                { "index": 1, "class_name": "WidgetComponent", "enabled": true, "data": {
                    "enabled": true, "widget_asset": "ui/Marker.widget", "z_order": 1,
                    "follow_object": true, "keep_on_screen": index == 3,
                    "screen_anchor": [0.5, 0.5], "screen_size": [80.0, 80.0],
                    "screen_scale": 80.0 / 720.0,
                    "parameters": { "done": 0.5 }
                } }
            ]),
        );
    }
    json!({ "version": "2.1", "objects": objects, "components": components, "metadata": {} })
}

type Seen = (Obj<Vec2>, Obj<Vec2>, bool, bool);

/// What a script is told of a point of the world.
fn world_to_screen(scene: &SharedScene, natives: &NativeRegistry, point: [f64; 3]) -> Seen {
    let native = natives.get("game::world_to_screen").expect("the native");
    let mut scene = scene.write();
    let mut host = Host::new(&mut scene.world, Entity::DANGLING);
    let point = Obj(DVec3::from(point).as_vec3()).into_value();
    let value = native.call(&mut host, &mut [point]).expect("answers");
    Seen::from_value(&value).expect("its outputs")
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> image::RgbaImage {
    let row = (SIZE[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * SIZE[1]),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(SIZE[1]),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let mut pixels = Vec::with_capacity((SIZE[0] * SIZE[1] * 4) as usize);
    for line in data.chunks_exact(row as usize) {
        pixels.extend_from_slice(&line[..(SIZE[0] * 4) as usize]);
    }
    image::RgbaImage::from_raw(SIZE[0], SIZE[1], pixels).expect("the frame")
}

#[test]
fn a_marker_is_drawn_where_the_frame_shows_its_object() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    let write = |name: &str, content: &str| {
        let path = project.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    };
    write("Pulsar.toml", "");
    write("ui/Looks.widget", &looks().to_text());
    write("ui/Marker.widget", &marker().to_text());
    std::fs::create_dir_all(project.path().join("assets/meshes")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx"),
        project.path().join("assets/meshes/cube.fbx"),
    )
    .unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());

    // In view, near and far; behind, hidden; far left, kept at the edge.
    let places = [
        [-4.0, 1.0, 0.0],
        [6.0, 3.0, -15.0],
        [0.0, 0.0, 40.0],
        [-80.0, 1.0, 0.0],
    ];
    let path = write("ui.level", &level(&places).to_string());
    let scene = RuntimeLevel::load(&path).expect("the level loads").scene();
    let natives = NativeRegistry::with_engine_natives();
    let before = world_to_screen(&scene, &natives, places[0]);
    assert!(!before.2 && !before.3, "nothing is drawn yet");

    use engine_backend::subsystems::render::helio_renderer::pipelines;
    let pipeline = pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string());
    let mut renderer = SceneRenderer::new(
        Arc::clone(&device),
        Arc::clone(&queue),
        &scene,
        SIZE[0],
        SIZE[1],
        FORMAT,
        SceneRendererOptions {
            pipeline: Some(pipeline),
            ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
        },
    );
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("widget-on-object"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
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
    let output = texture.create_view(&Default::default());
    let mut frame = |eye: DVec3| {
        engine_backend::scene::pump_assets(&scene);
        renderer.step_scene(&mut scene.write());
        let view = FrameView {
            coordinate_space: None,
            identity: None,
            blend: Default::default(),
            cuts: 0,
            eye,
            forward: Vec3::NEG_Z,
            up: Vec3::Y,
            aspect: SIZE[0] as f32 / SIZE[1] as f32,
            projection: FrameProjection::Perspective {
                fov_y: std::f32::consts::FRAC_PI_4,
                near: 0.1,
                far: 1000.0,
            },
            crop: None,
        };
        let prepared = renderer.prepare_frame(&view, SIZE);
        renderer.render(prepared, &output).expect("renders");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        while helio_core::compile::in_flight() > 0 {
            std::thread::yield_now();
        }
    };
    // Until the widgets and the meshes loaded.
    for _ in 0..30 {
        frame(DVec3::new(0.0, 1.0, 14.0));
        std::thread::sleep(Duration::from_millis(10));
    }

    let check = |label: &str| {
        let picture = read(&device, &queue, &texture);
        let near = |x: f32, y: f32, wanted: [u8; 3]| {
            let found = picture.get_pixel(x as u32, y as u32).0;
            (0..3).all(|i| found[i].abs_diff(wanted[i]) <= 3)
        };
        // The marker's ring is 34 pixels round its centre, its right half filled.
        let is_at = |at: Vec2| near(at.x + 34.0, at.y, FILL) && near(at.x - 34.0, at.y, TRACK);
        for place in &places[..2] {
            let (position, pixels, on_screen, in_front) = world_to_screen(&scene, &natives, *place);
            assert!(
                on_screen && in_front,
                "{label}: {place:?} at {}",
                position.0
            );
            assert!(is_at(pixels.0), "{label}: no marker at {}", pixels.0);
        }
        let behind = world_to_screen(&scene, &natives, places[2]);
        assert!(!behind.2 && !behind.3);
        check_paths(&picture);
        let left = world_to_screen(&scene, &natives, places[3]);
        assert!(!left.2 && left.3 && left.0 .0.x < 0.0);
        assert!(
            is_at(Vec2::new(40.0, left.1 .0.y)),
            "{label}: kept at the edge"
        );
        picture
    };
    let first = check("still");
    // The camera moves and one frame is drawn: the markers moved with it.
    frame(DVec3::new(1.5, 0.5, 14.0));
    let moved = check("moved");
    assert!(first != moved);

    let kept = Path::new(env!("CARGO_TARGET_TMPDIR")).join("widget_on_object.png");
    first.save(&kept).expect("the picture is kept");
    println!("{}", kept.display());
}
