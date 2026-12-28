//! What a crowd of animated characters costs to look at: thousands of
//! skinned, walking people drawn by the shipped pipeline at 1080p, through
//! the engine's own frame (the game's tick, then the headless
//! `HelioRenderer`), from the street and from a roof. Prints the frame, the
//! CPU's parts of it and the graphics card's by pass.
//!
//! Each person is about 14,000 triangles at their finest with five simpler
//! levels, twenty bones, and runs the animation examples' locomotion graph
//! with a speed of their own; every one of them moves every frame. Then once
//! more "side by side", as a game runs: its tick on a thread of its own.
//!
//! ```text
//! cargo test --release -p installed_plugins --test crowd_frames -- --ignored --nocapture
//! ```
//!
//! The game steps 1/60 s a frame, so every run shows the same people at the
//! same places. Their poses match nearly: animating the far ones is spread
//! over the frames, and which are whose turn depends on the time that takes.
//!
//! `CROWD_FRAMES_COUNTS` (default `0,1000,10000`), `CROWD_FRAMES_DRAWN` (what
//! draws the people, one run each in this order: `levels`, the mesh's levels
//! of detail, the default, or `clusters`, virtual geometry; to compare the
//! two: `levels,clusters,levels,clusters`), `CROWD_FRAMES_FRAMES`
//! (measured in each view after as many to settle, 240), `CROWD_FRAMES_DIR`
//! (where the pictures go; none without it), `CROWD_FRAMES_PICTURES` (how many
//! more to take side by side, ten frames apart: what goes wrong between a tick
//! and a frame shows in one of many), `CROWD_FRAMES_RAYS` (`0`: a card without
//! ray queries, whose sun casts the people into shadow maps, by the same levels
//! or clusters they are drawn from; or `key=value,...`: settings of the "Ray
//! Tracing" group), `CROWD_FRAMES_SPANS` (how many
//! of the profiler's spans to print, the longest first: what the tick and the
//! draw are made of. The profiler costs something itself, so take the totals
//! from a run without it).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::{self, SceneLockExt as _};
use engine_backend::scene::{SceneWorldExt, SharedScene, SpawnObject, Transform};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use glam::Vec3;
use installed_plugins::lights_plugin::lights_component::{LightComponent, LightType};
use installed_plugins::meshes_plugin::helio_mesh_api::PackedVertex;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, SkeletalMeshComponent, StaticMeshComponent,
    StaticMeshMaterialSlot, StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::host_part::virtual_geometry_runtime;
use installed_plugins::meshes_plugin::meshes_component::mesh_cache;
use installed_plugins::skeletal_animation_plugin::animation_component::AnimationComponent;
use pulsar_game::prelude::{TickLoop, TickMode};
use pulsar_reflection::AssetRef;
use pulsar_scenedb::Entity;
use skeletal_assets::skmesh::{MeshLod, MeshSection, SkeletalMeshAsset, SkinnedVertex};

const SIZE: [u32; 2] = [1920, 1080];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Frames submitted but unfinished at most, as a window's swapchain allows.
const IN_FLIGHT: usize = 2;
/// The game's time from a frame to the next.
const STEP: Duration = Duration::from_micros(16_667);
/// Metres between people.
const APART: f64 = 1.5;
/// Where they are looked at from: metres up, and radians down.
const VIEWS: [(&str, f64, f32); 2] = [("street", 1.7, -0.03), ("roof", 14.0, -0.3)];

/// Segments around a body part, by level, finest first.
const LEVELS: [u32; 6] = [18, 12, 8, 6, 4, 3];

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let rays = std::env::var("CROWD_FRAMES_RAYS").map_or(true, |rays| rays.trim() != "0");
    let features =
        helio::required_wgpu_features_with(helio::usable_adapter_features(&adapter), rays);
    println!(
        "{}, ray queries: {}",
        adapter.get_info().name,
        features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
    );
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

/// An ellipsoid in the box from `low` to `high`, following `joint`.
fn part(lod: &mut MeshLod, joint: u16, low: Vec3, high: Vec3, around: u32) {
    let (centre, half) = ((low + high) * 0.5, (high - low) * 0.5 * 1.15);
    let (rings, first) = (around, lod.vertices.len() as u32);
    for ring in 0..=rings {
        let down = std::f32::consts::PI * ring as f32 / rings as f32;
        for side in 0..=around {
            let turn = std::f32::consts::TAU * side as f32 / around as f32;
            let on = Vec3::new(down.sin() * turn.cos(), down.cos(), down.sin() * turn.sin());
            lod.vertices.push(SkinnedVertex {
                position: (centre + on * half).to_array(),
                normal: (on / half.max(Vec3::splat(1e-3))).normalize().to_array(),
                uv: [side as f32 / around as f32, ring as f32 / rings as f32],
                joints: [joint, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            });
        }
    }
    for ring in 0..rings {
        for side in 0..around {
            let a = first + ring * (around + 1) + side;
            let c = a + around + 1;
            lod.indices
                .extend_from_slice(&[a, a + 1, c, a + 1, c + 1, c]);
        }
    }
}

/// The examples' blockout person with a rounded part for each of its boxes,
/// in [`LEVELS`] levels of detail.
fn rounded(blockout: &SkeletalMeshAsset) -> Vec<MeshLod> {
    let boxes = &blockout.lods[0];
    let bounds: Vec<(u16, Vec3, Vec3)> = (0..blockout.joints.len() as u16)
        .filter_map(|joint| {
            let of_joint = boxes.vertices.iter().filter(|v| v.joints[0] == joint);
            let (low, high) = of_joint
                .map(|v| Vec3::from(v.position))
                .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
                    (low.min(p), high.max(p))
                });
            (low.x <= high.x).then_some((joint, low, high))
        })
        .collect();
    let widest = bounds
        .iter()
        .map(|(_, low, high)| (*high - *low).max_element() * 0.5)
        .fold(0.0, f32::max);
    LEVELS
        .iter()
        .enumerate()
        .map(|(level, &around)| {
            // Shown where a straight edge is under a pixel off the curve.
            let off = widest * (1.0 - (std::f32::consts::PI / around as f32).cos());
            let mut lod = MeshLod {
                screen_size_threshold: if level == 0 {
                    1.0
                } else {
                    1.8 / (off * 1080.0)
                },
                vertices: Vec::new(),
                indices: Vec::new(),
                sections: Vec::new(),
            };
            for &(joint, low, high) in &bounds {
                part(&mut lod, joint, low, high, around);
            }
            lod.sections = vec![MeshSection {
                first_index: 0,
                index_count: lod.indices.len() as u32,
                material_slot: 0,
            }];
            lod
        })
        .collect()
}

/// A project with the animation examples and the rounded person: the mesh
/// and the graph to name.
fn project() -> (tempfile::TempDir, String, String) {
    let project = tempfile::tempdir().expect("a project folder");
    let root = project.path().canonicalize().expect("its path");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    let index = engine_fs::open_project_file_index(&root)
        .expect("the project's index")
        .expect("an index");
    let examples =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/skm_editor/examples_assets/examples");
    let add = |file: &str, kind: &str| -> String {
        let from = examples.join(file);
        let to = root.join(from.file_name().expect("a file"));
        std::fs::copy(&from, &to).expect("the example");
        let text = std::fs::read_to_string(&to).expect("its text");
        let json: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let id = json["id"].as_str().expect("an id").to_owned();
        index.refresh_path(&to).expect("listed");
        index
            .record_typed_asset_id(kind, &id, &to)
            .expect("recorded");
        id
    };
    add("skeleton/humanoid.skeleton", "skeleton");
    for clip in ["idle", "walk", "run", "jump"] {
        add(&format!("animations/humanoid_{clip}.animseq"), "animseq");
    }
    add("blend_spaces/humanoid_locomotion.blendspace", "blendspace");
    let graph = add(
        "animation_graphs/humanoid_locomotion.animgraph",
        "anim_graph",
    );

    let blockout = skeletal_assets::skmesh::load_skmesh_asset(
        &examples.join("meshes/humanoid_blockout.skmesh"),
    )
    .expect("the example mesh");
    let mut person = blockout.clone();
    person.id = skeletal_assets::ids::SkeletalMeshId::new();
    person.lods = rounded(&blockout);
    person.material_slots.truncate(1);
    let triangles: Vec<usize> = person.lods.iter().map(|l| l.indices.len() / 3).collect();
    println!("a person's triangles by level: {triangles:?}");
    let path = root.join("person.skmesh");
    skeletal_assets::skmesh::save_skmesh_asset(&path, &person).expect("save the mesh");
    index.refresh_path(&path).expect("listed");
    index
        .record_typed_asset_id("skmesh", person.id.as_str(), &path)
        .expect("recorded");
    let mesh = person.id.as_str().to_owned();
    (project, mesh, graph)
}

struct Person {
    object: Entity,
    animator: Entity,
    /// Where they started, metres.
    from: [f64; 3],
    /// Metres a second along -Z or +Z.
    speed: f64,
}

/// 400 m of flat ground.
fn ground_mesh() -> StaticMeshComponent {
    let corner = |x: f32, z: f32| {
        PackedVertex::from_components(
            [x * 200.0, 0.0, z * 200.0],
            [0.0, 1.0, 0.0],
            [x, z],
            [1.0, 0.0, 0.0],
            1.0,
        )
    };
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        geometry_key: MeshGeometryKey(0xc20d),
        material_slots: StaticMeshMaterialSlots {
            slots: vec![StaticMeshMaterialSlot::default()],
        },
        mesh_sections: vec![mesh_cache::MeshSection {
            first_index: 0,
            index_count: 6,
            material_slot: 0,
        }],
        vertices: vec![
            corner(-1.0, -1.0),
            corner(-1.0, 1.0),
            corner(1.0, 1.0),
            corner(1.0, -1.0),
        ]
        .into(),
        indices: vec![0, 1, 2, 0, 2, 3].into(),
        bounds_local: [0.0, 0.0, 0.0, 283.0],
        ..Default::default()
    }
}

/// A sun, ground and `count` people in a square block in front of the camera,
/// drawn by virtual geometry with `clusters`.
fn people(
    scene: &SharedScene,
    mesh: &str,
    graph: &str,
    count: usize,
    clusters: bool,
) -> Vec<Person> {
    let mut scene = scene.write();
    let world = &mut scene.world;
    let sun = world.spawn_object(SpawnObject::new("sun")).expect("spawn");
    let mut light = LightComponent::default();
    light.general.light_type = LightType::Directional;
    light.intensity.intensity = 6.0;
    pulsar_world_registry::attach_value(world, sun, light).expect("attach");
    let mut transform = world.get_mut::<Transform>(sun).expect("a transform");
    transform.get_mut().rotation = [-35.0, 215.0, 0.0];
    drop(transform);
    let ground = world
        .spawn_object(SpawnObject::new("ground"))
        .expect("spawn");
    pulsar_world_registry::attach_value(world, ground, ground_mesh()).expect("attach");

    let side = (count as f64).sqrt().ceil().max(1.0) as usize;
    (0..count)
        .map(|i| {
            let object = world
                .spawn_object(SpawnObject::new("person"))
                .expect("spawn");
            let (across, away) = ((i % side) as f64, (i / side) as f64);
            let from = [
                (across - side as f64 * 0.5) * APART,
                0.0,
                -12.0 - away * APART,
            ];
            // Eight walks, half of them towards the camera.
            let pace = 1.2 + 0.15 * ((i * 7) % 8) as f64;
            let speed = if i % 2 == 0 { pace } else { -pace };
            let mut transform = world.get_mut::<Transform>(object).expect("a transform");
            transform.get_mut().position = from;
            transform.get_mut().rotation = [0.0, if speed > 0.0 { 0.0 } else { 180.0 }, 0.0];
            drop(transform);
            let mut body = SkeletalMeshComponent::default();
            body.mesh = AssetRef::parse(mesh);
            body.virtual_geometry = clusters;
            body.attach_assets();
            pulsar_world_registry::attach_value(world, object, body).expect("attach");
            let mut animator = AnimationComponent::default();
            animator.animation_graph = AssetRef::parse(graph);
            animator.playing = true;
            // Until everyone is loaded, which takes no fixed number of ticks.
            animator.playback_rate = 0.0;
            let animator =
                pulsar_world_registry::attach_value(world, object, animator).expect("attach");
            Person {
                object,
                animator,
                from,
                speed,
            }
        })
        .collect()
}

/// Everyone walks to where they are after `seconds`. Each has 30 m of their
/// own to walk and starts again at its beginning, so the block stays whole.
/// In a turn with the scene, as a tick's phases are.
fn walk(scene: &SharedScene, people: &[Person], seconds: f64) {
    let world = &mut scene.write_in_turn().world;
    for person in people {
        let mut transform = world.get_mut::<Transform>(person.object).expect("alive");
        transform.get_mut().position[2] =
            person.from[2] + (person.speed * seconds).rem_euclid(20.0 * APART) - 10.0 * APART;
    }
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    // 7680 bytes a row: aligned as the copy asks.
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE[0] * SIZE[1] * 4),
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
                bytes_per_row: Some(SIZE[0] * 4),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    slice.get_mapped_range().expect("mapped").to_vec()
}

fn quantile(values: &mut [f32], q: f32) -> f32 {
    values.sort_by(f32::total_cmp);
    values[((values.len() - 1) as f32 * q) as usize]
}

fn ms(since: Instant) -> f32 {
    since.elapsed().as_secs_f32() * 1e3
}

/// The longest `count` spans the profiler took in `frames` frames, and how often each ran in a frame.
fn print_spans(count: usize, frames: usize) {
    let mut spans = std::collections::HashMap::<String, (u64, u64)>::new();
    for event in profiling::collect_events() {
        let (took, times) = spans.entry(event.name).or_default();
        *took += event.duration_ns;
        *times += 1;
    }
    profiling::disable_profiling();
    let mut spans: Vec<_> = spans.into_iter().collect();
    spans.sort_by_key(|(_, (took, _))| std::cmp::Reverse(*took));
    for (name, (took, times)) in spans.iter().take(count) {
        println!(
            "    {:9.3} ms {:8.1} times {name}",
            *took as f64 / 1e6 / frames as f64,
            *times as f64 / frames as f64
        );
    }
}

/// As a game runs: its tick on a thread of its own, 60 times a second at
/// most, while `draw` draws frame after frame. Prints how long a frame, and
/// where in the code, the two waited for the scene.
fn side_by_side(
    game: &mut TickLoop,
    scene: &SharedScene,
    people: &[Person],
    measured: usize,
    mut draw: impl FnMut(),
) {
    let done = std::sync::atomic::AtomicBool::new(false);
    let earlier = lock::sites();
    let (mut frames, mut ticks) = (Vec::new(), Vec::new());
    std::thread::scope(|threads| {
        let ticking = threads.spawn(|| {
            let mut ticks = Vec::new();
            let began = Instant::now();
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let at = Instant::now();
                walk(scene, people, began.elapsed().as_secs_f64());
                game.tick_once();
                std::thread::sleep(STEP.saturating_sub(at.elapsed()));
                ticks.push(ms(at));
            }
            ticks
        });
        for frame in 0..2 * measured {
            let at = Instant::now();
            draw();
            if frame >= measured {
                frames.push(ms(at));
            }
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        ticks = ticking.join().expect("the game ticks");
    });
    println!(
        "    side by side: a frame every {:.2} ms (95% {:.2}), a tick every {:.2} ms (95% {:.2})",
        quantile(&mut frames, 0.5),
        quantile(&mut frames, 0.95),
        quantile(&mut ticks, 0.5),
        quantile(&mut ticks, 0.95),
    );
    let before = |site: &lock::SceneLockSite| {
        let same = |s: &&lock::SceneLockSite| {
            (s.file, s.line, s.write) == (site.file, site.line, site.write)
        };
        earlier.iter().find(same).cloned().unwrap_or_default()
    };
    let mut waits: Vec<_> = (lock::sites().iter())
        .map(|site| site.since(&before(site)))
        .collect();
    waits.sort_by_key(|site| std::cmp::Reverse(site.wait));
    for site in waits.iter().take(8).filter(|site| site.waits > 0) {
        println!(
            "    {:9.3} ms {:8.1} times waited to {} at {}:{}",
            site.wait.as_secs_f64() * 1e3 / (2 * measured) as f64,
            site.waits as f64 / (2 * measured) as f64,
            if site.write { "write" } else { "read" },
            site.file,
            site.line
        );
    }
}

/// What a frame's stats say of the people's ray structures.
const COUNTED: [&str; 4] = [
    "rays.blas_refits",
    "rays.blas_builds",
    "meshes.ray_poses_late",
    "meshes.ray_poses_late_nearest_cm",
];

fn stat(renderer: &HelioRenderer, what: &str) -> u64 {
    let stats = renderer.frame_stats();
    stats.and_then(|stats| stats.get(what)).unwrap_or(0)
}

/// `CROWD_FRAMES_RAYS`' settings of the project's "Ray Tracing" group.
fn set_rays() {
    let Ok(rays) = std::env::var("CROWD_FRAMES_RAYS") else {
        return;
    };
    let config = engine_state::settings::global_config();
    pulsar_settings::project::rendering::register(config);
    for (key, value) in rays.split(',').filter_map(|pair| pair.split_once('=')) {
        let group = config
            .owner_handle(engine_state::settings::NS_PROJECT, "ray_tracing")
            .expect("the meshes register it");
        let set = match value.parse::<i64>() {
            Ok(value) => group.set(key, value),
            Err(_) => group.set(key, value.parse::<f64>().expect("a number")),
        };
        set.unwrap_or_else(|error| panic!("{key}: {error:?}"));
        println!("{key} = {value}");
    }
}

#[test]
#[ignore = "a measurement"]
fn the_cost_of_looking_at_a_crowd() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (_project, mesh, graph) = project();
    let pictures = std::env::var("CROWD_FRAMES_DIR").ok().map(PathBuf::from);
    if let Some(dir) = &pictures {
        std::fs::create_dir_all(dir).expect("the pictures' folder");
    }
    let counts = std::env::var("CROWD_FRAMES_COUNTS").unwrap_or_else(|_| "0,1000,10000".into());
    let measured: usize = std::env::var("CROWD_FRAMES_FRAMES")
        .map_or(240, |frames| frames.parse().expect("a number of frames"));
    let spans: usize = std::env::var("CROWD_FRAMES_SPANS")
        .map_or(0, |spans| spans.parse().expect("a number of spans"));
    let more: usize = std::env::var("CROWD_FRAMES_PICTURES")
        .map_or(0, |more| more.parse().expect("a number of pictures"));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("crowd"),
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
    let view = texture.create_view(&Default::default());

    let save = |file: std::path::PathBuf| {
        image::RgbaImage::from_raw(SIZE[0], SIZE[1], read(&device, &queue, &texture))
            .expect("a whole picture")
            .save(file)
            .expect("saved");
    };

    let drawn = std::env::var("CROWD_FRAMES_DRAWN").unwrap_or_else(|_| "levels".into());
    let drawn: Vec<bool> = (drawn.split(','))
        .map(|by| match by.trim() {
            "levels" => false,
            "clusters" => true,
            other => panic!("CROWD_FRAMES_DRAWN: `{other}` is neither `levels` nor `clusters`"),
        })
        .collect();

    let counts = (counts.split(',')).map(|c| c.trim().parse().expect("a count"));
    let runs = counts.flat_map(|count: usize| drawn.iter().map(move |&clusters| (count, clusters)));
    for (count, clusters) in runs {
        let by = if clusters { "clusters" } else { "levels" };
        let mut game = TickLoop::new(TickMode::Fixed { dt: STEP }, 1);
        let scene = game.scene_store.clone();
        let people = people(&scene, &mesh, &graph, count, clusters);
        let started = Instant::now();
        loop {
            game.tick_once();
            let world = &mut scene.write().world;
            let ready = people.iter().all(|p| {
                world
                    .get::<AnimationComponent>(p.animator)
                    .is_some_and(|a| a.loaded_graph.is_some() && a.animation().is_some())
            });
            if ready {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "never loaded");
            std::thread::yield_now();
        }
        {
            let world = &mut scene.write().world;
            for (i, person) in people.iter().enumerate() {
                let mut animator = world
                    .get_mut::<AnimationComponent>(person.animator)
                    .expect("alive");
                animator.playback_rate = 1.0;
                animator.advance((i as f32 * 0.618_034).fract() * 2.0);
            }
        }
        let mut renderer = HelioRenderer::new(scene.clone());
        let pipeline =
            pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string());
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(pipeline));
        set_rays();
        if clusters && count > 0 {
            let preparing = Instant::now();
            while !virtual_geometry_runtime(&renderer).is_some_and(|clusters| clusters.any_ready())
            {
                assert!(
                    preparing.elapsed() < Duration::from_secs(600),
                    "the clusters never came"
                );
                renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
                renderer.render_frame(&device, &queue, &view, SIZE[0], SIZE[1], FORMAT);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let mut steps = 0u32;

        for (name, height, pitch) in VIEWS {
            renderer.set_editor_camera_state(EditorCameraState {
                position: [0.0, height, 8.0],
                yaw: 0.0,
                pitch,
            });
            let mut in_flight = VecDeque::new();
            let [mut ticks, mut draws, mut frames, mut cards] = [const { Vec::new() }; 4];
            let mut passes = std::collections::HashMap::<&'static str, f32>::new();
            let mut counted = [const { Vec::new() }; COUNTED.len()];
            for frame in 0..2 * measured {
                if frame == measured && spans > 0 {
                    profiling::enable_profiling();
                    profiling::clear_events();
                }
                let at = Instant::now();
                walk(&scene, &people, (STEP * steps).as_secs_f64());
                steps += 1;
                let ticking = Instant::now();
                game.tick_once();
                let tick = ms(ticking);
                renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
                let drawing = Instant::now();
                let submitted =
                    renderer.render_frame(&device, &queue, &view, SIZE[0], SIZE[1], FORMAT);
                let draw = ms(drawing);
                in_flight.extend(submitted);
                while in_flight.len() > IN_FLIGHT {
                    device
                        .poll(wgpu::PollType::Wait {
                            submission_index: in_flight.pop_front(),
                            timeout: Some(Duration::from_secs(20)),
                        })
                        .expect("the GPU finishes the frame");
                }
                if frame < measured {
                    continue;
                }
                ticks.push(tick);
                draws.push(draw);
                frames.push(ms(at));
                for (values, what) in counted.iter_mut().zip(COUNTED) {
                    values.push(stat(&renderer, what) as f32);
                }
                if let Some((total, by_pass)) = renderer.gpu_timings() {
                    cards.push(total);
                    for (pass, took) in by_pass {
                        *passes.entry(pass).or_default() += took;
                    }
                }
            }
            let sharing = {
                let world = &mut scene.write().world;
                let shares = |p: &&Person| {
                    world
                        .get::<AnimationComponent>(p.animator)
                        .is_some_and(|a| a.shares_pose())
                };
                people.iter().filter(shares).count()
            };
            println!(
                "{count} people by {by} from the {name} ({sharing} share a pose): frame {:.2} ms (95% {:.2}), tick {:.2}, draw {:.2}, graphics card {:.2} (95% {:.2})",
                quantile(&mut frames, 0.5),
                quantile(&mut frames, 0.95),
                quantile(&mut ticks, 0.5),
                quantile(&mut draws, 0.5),
                if cards.is_empty() { f32::NAN } else { quantile(&mut cards, 0.5) },
                if cards.is_empty() { f32::NAN } else { quantile(&mut cards, 0.95) },
            );
            let mut passes: Vec<_> = passes.into_iter().collect();
            passes.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (pass, sum) in passes.iter().take(14) {
                println!("    {:6.3} ms {pass}", sum / cards.len().max(1) as f32);
            }
            for (values, what) in counted.iter_mut().zip(COUNTED) {
                let (half, most) = (quantile(values, 0.5), quantile(values, 0.95));
                println!("    {what}: {half:.0} (95% {most:.0})");
            }
            if spans > 0 {
                print_spans(spans, measured);
            }
            if let Some(dir) = &pictures {
                save(dir.join(format!("crowd_{count}_{name}_{by}.png")));
            }
        }
        // Last: the clock decides how many ticks it makes.
        for (name, height, pitch) in VIEWS {
            renderer.set_editor_camera_state(EditorCameraState {
                position: [0.0, height, 8.0],
                yaw: 0.0,
                pitch,
            });
            let mut in_flight = VecDeque::new();
            println!("{count} people by {by} from the {name}");
            let mut draw = || {
                renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
                in_flight.extend(
                    renderer.render_frame(&device, &queue, &view, SIZE[0], SIZE[1], FORMAT),
                );
                while in_flight.len() > IN_FLIGHT {
                    device
                        .poll(wgpu::PollType::Wait {
                            submission_index: in_flight.pop_front(),
                            timeout: Some(Duration::from_secs(20)),
                        })
                        .expect("the GPU finishes the frame");
                }
            };
            side_by_side(&mut game, &scene, &people, measured, &mut draw);
            let Some(dir) = pictures.as_ref().filter(|_| more > 0) else {
                continue;
            };
            let mut drawn = 0;
            side_by_side(&mut game, &scene, &people, 5 * more, || {
                draw();
                drawn += 1;
                if drawn % 10 == 0 {
                    save(dir.join(format!("crowd_{count}_{name}_{by}_{:03}.png", drawn / 10)));
                }
            });
        }
    }
}
