//! A stored layer loaded by distance, as a game loads it, is the picture it is read whole: where
//! the viewer starts, on the way 600 m on and where it arrives, with its shadows. A publish on the
//! way drops none of the plants the ray scene has baked.
//!
//! Skipped (it says so) without a graphics adapter. The ray scene's part needs an adapter whose
//! ray queries Helio uses, which no software one is. `STORED_STREAM_PICTURES`: a folder to write
//! the pictures into.

use installed_plugins as _;

mod common;
use common::impostor_scene::{add_object, add_sun, read_texture, shipped_pipeline, FORMAT};
use common::pictures::device;
use engine_backend::scene::level_streaming::sources::{collect, StreamingSource};
use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use helio_foliage_api::{PlacedInstance, StoredFoliage, StoredType};
use helio_mesh_api::stats::RAY_PLANT_GROUPS;
use helio_mesh_api::{MeshUpload, PackedVertex};
use installed_plugins::foliage_plugin::foliage_component::stored::{
    is_ready, step, PlantDrawDistance,
};
use installed_plugins::foliage_plugin::foliage_component::FoliageVolume;
use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use installed_plugins::meshes_plugin::meshes_component::host_part::impostor_runtime;
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    write_mesh_asset, ImportedSurfaceMaterial, MeshAssetUpload, MeshLocalBounds, MeshMaterialSlot,
    MeshSection,
};
use std::path::Path;
use std::time::{Duration, Instant};
use ui_level_editor::scene_edit::Transform;
use ui_level_editor::LevelEditorState;

const SIZE: [u32; 2] = [640, 360];
const FILE: &str = "plants/forest.foliage";
const TREE: &str = "plants/tree.mesh";
const BUSH: &str = "plants/bush.mesh";
const GROUND: &str = "plants/ground.mesh";
/// Plants to a side of the square kilometre: about 1,500 in all.
const ROWS: u32 = 39;
const DRAWN: f32 = 200.0;
/// The viewer's way, along x.
const WAY: [f64; 2] = [-300.0, 300.0];
const STEP: f64 = 20.0;
/// Frames a still camera is given before its picture is taken.
const SETTLE: usize = 24;

fn camera(x: f64) -> EditorCameraState {
    EditorCameraState {
        position: [x, 40.0, 0.0],
        yaw: 0.0,
        pitch: -0.35,
    }
}

/// Flat triangles, each with its own corners, as a mesh of one colour.
fn write_mesh(project: &Path, file: &str, triangles: &[[[f32; 3]; 3]], colour: [f32; 3]) {
    let (mut vertices, mut low, mut high) = (Vec::new(), [f32::MAX; 3], [f32::MIN; 3]);
    for corners in triangles {
        let [a, b, c] = corners.map(glam::Vec3::from_array);
        let normal = (b - a).cross(c - a).normalize_or(glam::Vec3::Y);
        let tangent = (b - a).normalize_or(glam::Vec3::X);
        for (corner, uv) in [a, b, c]
            .into_iter()
            .zip([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]])
        {
            vertices.push(PackedVertex::from_components(
                corner.into(),
                normal.into(),
                uv,
                tangent.into(),
                1.0,
            ));
            for axis in 0..3 {
                low[axis] = low[axis].min(corner[axis]);
                high[axis] = high[axis].max(corner[axis]);
            }
        }
    }
    let indices: Vec<u32> = (0..vertices.len() as u32).collect();
    let asset = MeshAssetUpload {
        sections: vec![MeshSection {
            first_index: 0,
            index_count: indices.len() as u32,
            material_slot: 0,
        }],
        geometry: MeshUpload { vertices, indices },
        material_slots: vec![MeshMaterialSlot {
            source_material: None,
            name: "surface".into(),
            surface: ImportedSurfaceMaterial {
                base_color: [colour[0], colour[1], colour[2], 1.0],
                roughness: 0.9,
                metallic: 0.0,
                alpha: 1.0,
                ..Default::default()
            },
            material_asset: String::new(),
        }],
        bounds: MeshLocalBounds {
            min: low,
            max: high,
            is_empty: false,
        },
        settings: Default::default(),
    };
    write_mesh_asset(asset, &project.join(file)).expect("the mesh");
}

/// A four-sided solid: a ring of `radius` at height `middle`, closed to a point at `top` and at
/// `bottom`.
fn spindle(radius: f32, bottom: f32, middle: f32, top: f32) -> Vec<[[f32; 3]; 3]> {
    let ring = [
        [radius, middle, 0.0],
        [0.0, middle, -radius],
        [-radius, middle, 0.0],
        [0.0, middle, radius],
    ];
    (0..4)
        .flat_map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % 4]);
            [[a, b, [0.0, top, 0.0]], [b, a, [0.0, bottom, 0.0]]]
        })
        .collect()
}

fn write_project(project: &Path) {
    write_mesh(
        project,
        TREE,
        &spindle(3.5, 0.0, 3.0, 12.0),
        [0.05, 0.25, 0.05],
    );
    write_mesh(
        project,
        BUSH,
        &spindle(2.5, 0.0, 1.5, 4.0),
        [0.3, 0.3, 0.03],
    );
    let half = 600.0;
    let [a, b, c, d] =
        [[-half, -half], [half, -half], [half, half], [-half, half]].map(|[x, z]| [x, 0.0, z]);
    write_mesh(project, GROUND, &[[a, c, b], [a, d, c]], [0.4, 0.35, 0.3]);
    let kind = |mesh: &str, radius, height| StoredType {
        mesh: mesh.into(),
        materials: String::new(),
        radius,
        height,
    };
    let apart = 1000.0 / f64::from(ROWS);
    let plants = (0..ROWS * ROWS).map(|i| {
        // A grid, each plant off its corner by up to half a space.
        let jitter = |seed: u32| f64::from(i.wrapping_mul(seed) % 97) / 194.0;
        let at = [
            (f64::from(i % ROWS) + jitter(31)) * apart - 500.0,
            0.0,
            (f64::from(i / ROWS) + jitter(57)) * apart - 500.0,
        ];
        PlacedInstance::upright(u16::from(i % 3 == 0), at, (i % 360) as f32, 1.0)
    });
    let kinds = vec![kind(TREE, 3.5, 12.0), kind(BUSH, 2.5, 4.0)];
    let layer = StoredFoliage::build(helio_foliage_api::DEFAULT_CELL_EDGE, kinds, plants);
    engine_fs::virtual_fs::write_file(&project.join(FILE), &layer.encode()).expect("the layer");
}

/// What a level holds of the layer.
#[derive(Clone, Copy, PartialEq)]
enum Plants {
    None,
    Shadowless,
    Whole,
}

fn level(plants: Plants) -> LevelEditorState {
    let mut state = LevelEditorState::new();
    let id = add_object(&mut state, "ground");
    let stand = add_object(&mut state, "stand");
    {
        let mut world = state.scene.world_mut();
        let ground = world.entity_for(&id).expect("the object");
        let mesh = StaticMeshComponent::for_mesh_asset(GROUND);
        pulsar_world_registry::attach_value(&mut world, ground, mesh).expect("the ground");
        if plants != Plants::None {
            let object = world.entity_for(&stand).expect("the object");
            let mut layer = FoliageVolume::naming(FILE.into());
            layer.casts_shadows = plants == Plants::Whole;
            layer.draw_distances = vec![PlantDrawDistance {
                mesh: String::new(),
                fade_start: DRAWN,
                draw_distance: DRAWN,
            }];
            pulsar_world_registry::attach_value(&mut world, object, layer).expect("the volume");
        }
    }
    let mut sun = Transform::default();
    sun.rotation = [-45.0, 35.0, 0.0];
    add_sun(&mut state, sun);
    state
}

struct Held {
    key: u128,
    slots: usize,
    plants: u32,
    by_distance: bool,
}

/// A level and the renderer that draws it.
struct View<'a> {
    gpu: &'a (wgpu::Device, wgpu::Queue),
    texture: wgpu::Texture,
    state: LevelEditorState,
    renderer: HelioRenderer,
}

impl<'a> View<'a> {
    fn new(gpu: &'a (wgpu::Device, wgpu::Queue), plants: Plants) -> Self {
        let state = level(plants);
        let mut renderer = HelioRenderer::new(state.scene.shared_scene());
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(shipped_pipeline()));
        renderer.editor_mailbox().set_viewport_realtime(false);
        renderer.set_camera_jitter_override(Some([0.0, 0.0]));
        renderer.set_frame_delta_override(Some(1.0 / 60.0));
        let texture = gpu.0.create_texture(&wgpu::TextureDescriptor {
            label: Some("stored-foliage-streams"),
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
        Self {
            gpu,
            texture,
            state,
            renderer,
        }
    }

    fn frames(&mut self, camera: EditorCameraState, frames: usize) {
        let (device, queue) = self.gpu;
        let view = self.texture.create_view(&Default::default());
        for frame in 0..frames {
            // A still camera lets the renderer skip frames.
            let yaw = camera.yaw + if frame % 2 == 0 { 1e-5 } else { 0.0 };
            self.renderer
                .set_editor_camera_state(EditorCameraState { yaw, ..camera });
            self.renderer
                .queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            self.renderer
                .render_frame(device, queue, &view, SIZE[0], SIZE[1], FORMAT);
            let loaded = self
                .state
                .scene
                .world_mut()
                .resolve_assets_blocking(Duration::from_secs(60));
            assert!(loaded, "the level's assets did not load");
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the device is alive");
        }
    }

    /// Draws until the atlases of both kinds of plant are resident.
    fn land(&mut self) {
        let started = Instant::now();
        loop {
            self.frames(camera(WAY[0]), 4);
            let ready = impostor_runtime(&self.renderer).map_or(0, |r| r.ready().len());
            if ready >= 2 {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(240),
                "the atlases were not resident: {ready}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn picture(&mut self, x: f64, name: &str) -> Vec<u8> {
        self.frames(camera(x), SETTLE);
        let pixels = self.read();
        if let Some(folder) = std::env::var_os("STORED_STREAM_PICTURES") {
            image::RgbaImage::from_raw(SIZE[0], SIZE[1], pixels.clone())
                .expect("a whole frame")
                .save(Path::new(&folder).join(format!("{name}.png")))
                .expect("the picture");
        }
        pixels
    }

    fn read(&self) -> Vec<u8> {
        let (device, queue) = self.gpu;
        read_texture(device, queue, &self.texture, wgpu::TextureAspect::All)
    }

    /// The volume's key, the record slots it holds, the plants in them and whether it loads by
    /// distance.
    fn held(&self) -> Held {
        let world = self.state.scene.world_mut();
        let (_, layer) = world
            .query::<&FoliageVolume>()
            .next()
            .expect("the level's volume");
        Held {
            key: layer.key.0,
            slots: layer.instances.len(),
            plants: layer.cells.iter().map(|cell| cell.count).sum(),
            by_distance: layer.stream.is_some(),
        }
    }

    /// One tick of the game's streaming with the viewer at `x`.
    fn tick(&mut self, x: f64) {
        let mut world = self.state.scene.world_mut();
        collect(&world, vec![StreamingSource::at(camera(x).position)]);
        step(&mut world);
    }

    /// Ticks until the plants round `x` are in.
    fn arrive(&mut self, x: f64) {
        let here = StreamingSource::at(camera(x).position);
        let started = Instant::now();
        loop {
            self.tick(x);
            if is_ready(&self.state.scene.world_mut(), &here) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "never ready");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn ray_groups(&self) -> u64 {
        self.renderer
            .frame_stats()
            .and_then(|stats| stats.get(RAY_PLANT_GROUPS))
            .unwrap_or(0)
    }
}

/// The share of pixels that differ clearly.
fn apart(a: &[u8], b: &[u8]) -> f64 {
    let pixels = a.chunks_exact(4).zip(b.chunks_exact(4));
    let off = pixels
        .filter(|(p, q)| (0..3).any(|i| p[i].abs_diff(q[i]) > 24))
        .count();
    off as f64 / (a.len() / 4) as f64
}

#[test]
fn a_layer_loaded_by_distance_is_the_picture_of_the_whole_one() {
    let Some(gpu) = device() else {
        eprintln!("skipped: no graphics adapter");
        return;
    };
    let folder = tempfile::tempdir().expect("a project folder");
    let project = folder.path();
    engine_state::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(engine_state::global_config());
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    write_project(project);
    let middle = (WAY[0] + WAY[1]) / 2.0;
    let places = [("start", WAY[0]), ("middle", middle), ("end", WAY[1])];

    // Read whole, against itself, without the plants and without their shadows.
    let mut whole = View::new(&gpu, Plants::Whole);
    whole.land();
    let wholes = places.map(|(name, x)| whole.picture(x, &format!("whole_{name}")));
    let again = places.map(|(name, x)| whole.picture(x, &format!("again_{name}")));
    let noise = (0..3)
        .map(|i| apart(&wholes[i], &again[i]))
        .fold(0.0, f64::max);
    let all = whole.held();
    drop(whole);
    for (what, plants, least) in [
        ("plants", Plants::None, 0.01),
        ("shadows", Plants::Shadowless, 0.002),
    ] {
        let mut without = View::new(&gpu, plants);
        if plants != Plants::None {
            without.land();
        }
        for (i, (name, x)) in places.into_iter().enumerate() {
            let picture = without.picture(x, &format!("no_{what}_{name}"));
            let shown = apart(&wholes[i], &picture);
            println!("{name}: {what} change {shown:.4} of the picture, noise {noise:.4}");
            assert!(shown > noise + least, "no {what} to speak of at the {name}");
        }
    }

    // By distance, along the way.
    let mut streamed = View::new(&gpu, Plants::Whole);
    streamed.land();
    {
        let mut world = streamed.state.scene.world_mut();
        let (volume, _) = world.query::<&FoliageVolume>().next().expect("the volume");
        let path = project.join(FILE);
        world
            .get_mut::<FoliageVolume>(volume)
            .expect("the volume")
            .load_cells_by_distance(&path.to_string_lossy())
            .expect("a head");
    }
    let mut x = WAY[0];
    let mut most_plants = 0;
    for (i, (name, place)) in places.into_iter().enumerate() {
        while x < place {
            x += STEP;
            for _ in 0..3 {
                streamed.tick(x);
                std::thread::sleep(Duration::from_millis(2));
            }
            streamed.frames(camera(x), 1);
        }
        streamed.arrive(place);
        let picture = streamed.picture(place, &format!("streamed_{name}"));
        let held = streamed.held();
        most_plants = most_plants.max(held.plants);
        let differs = apart(&picture, &wholes[i]);
        println!(
            "{name}: {} plants in {} slots by distance, {} in {} read whole; {differs:.4} apart, \
             noise {noise:.4}",
            held.plants, held.slots, all.plants, all.slots
        );
        assert!(held.by_distance, "the layer was read whole again");
        assert!(differs <= noise + 0.002, "the {name} is another picture");
    }
    // The array never shrinks under 4096 slots, so it is the plants that tell.
    assert!(most_plants < all.plants, "as much held as read whole");

    // A publish under a still camera: what the ray scene baked stays.
    let end = WAY[1];
    if streamed.ray_groups() == 0 {
        println!("rays: no plant is traced here, not checked");
        return;
    }
    // One group a frame, so a scene that dropped its groups could not have them back at once.
    engine_state::settings::global_config()
        .owner_handle(engine_state::settings::NS_PROJECT, "ray_tracing")
        .expect("the meshes register it")
        .set("build_triangles", 1i64)
        .expect("set");
    streamed.frames(camera(end), SETTLE);
    let (before, key) = (streamed.ray_groups(), streamed.held().key);
    // The streaming viewer moves alone: cells come ahead of it, and those in view stay in.
    let ahead = end + 40.0;
    streamed.arrive(ahead);
    let started = Instant::now();
    while streamed.held().key == key {
        streamed.tick(ahead);
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "nothing published"
        );
    }
    // Few frames: the statistic may lag one, and a scene that dropped its groups has few back yet.
    streamed.frames(camera(end), 3);
    let after = streamed.ray_groups();
    println!("rays: {before} groups of plants before a publish, {after} after");
    assert!(after >= before, "baked plants were dropped");
}
