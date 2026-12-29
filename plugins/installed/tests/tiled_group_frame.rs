//! A tiled texture group through the engine path, end to end: the editor's
//! headless `HelioRenderer`, the shipped deferred graph and every installed
//! plugin draw a card textured by a material graph, once with the `color`
//! group whole and once with it tiled. The tiled run must register the
//! texture in the tile pool, read tiles the frames' own feedback asked for,
//! and end up drawing what the whole run draws.
//!
//! The texture is a checker of 8 texel cells, which every level of 64 texels
//! or less (all the tiled path holds before a tile arrives) averages to flat
//! grey: without the tiles the card has no contrast.
//!
//! Skips without an adapter that binds texture arrays; `PULSAR_REQUIRE_GPU=1`
//! makes that a failure. `TILED_FRAME_DUMP_DIR` writes the frames as PNGs.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_state::settings::{global_config, NS_PROJECT};
use glam::Vec3;
use installed_plugins as _;
use installed_plugins::meshes_plugin::helio_mesh_api::PackedVertex;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, StaticMeshComponent, StaticMeshMaterialSlot,
    StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::MeshSection;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use ui_level_editor::LevelEditorState;

#[path = "common/material_graphs.rs"]
mod material_graphs;
use material_graphs::{textured_graph, write_png};

const SIZE: u32 = 512;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const TEXTURE_SIZE: u32 = 1024;
/// The rows and columns of the frame inside the card.
const CARD: std::ops::Range<u32> = 96..416;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let features = helio::required_wgpu_features(helio::usable_adapter_features(&adapter))
        - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    // Without arrays every texture is tiled, so there is no whole run to compare with.
    if !helio_core::texture_table_uses_binding_arrays(features) {
        return None;
    }
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

fn shipped_pipeline() -> String {
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    if engine_state::get_project_path().is_none() {
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    }
    pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string())
}

/// Sets the `color` group's residency and puts `whole` back when dropped.
struct ColorResidency;

impl ColorResidency {
    fn set(value: &str) -> Self {
        engine_state::register_default_settings();
        helio_component::texture_groups::register_settings(global_config());
        global_config()
            .owner_handle(NS_PROJECT, helio_component::texture_groups::OWNER)
            .expect("registered above")
            .set("color_residency", value)
            .expect("a project setting");
        ColorResidency
    }
}

impl Drop for ColorResidency {
    fn drop(&mut self) {
        if let Some(handle) =
            global_config().owner_handle(NS_PROJECT, helio_component::texture_groups::OWNER)
        {
            let _ = handle.set("color_residency", "whole");
        }
    }
}

/// An upright square card of half extent 2 at the origin, facing `+Z`.
fn card(key: u128, material: &str) -> StaticMeshComponent {
    let vertices: Vec<PackedVertex> = [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .into_iter()
        .map(|(a, b)| {
            PackedVertex::from_components(
                [a * 2.0, b * 2.0, 0.0],
                Vec3::Z.to_array(),
                [(a + 1.0) * 0.5, (1.0 - b) * 0.5],
                Vec3::X.to_array(),
                1.0,
            )
        })
        .collect();
    let indices = vec![0u32, 1, 2, 0, 2, 3];
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        geometry_key: MeshGeometryKey(key),
        material_slots: StaticMeshMaterialSlots {
            slots: vec![StaticMeshMaterialSlot {
                material_asset: material.into(),
                ..Default::default()
            }],
        },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: indices.len() as u32,
            material_slot: 0,
        }],
        vertices: vertices.into(),
        indices: indices.into(),
        bounds_local: [0.0, 0.0, 0.0, 8.0f32.sqrt()],
        ..Default::default()
    }
}

/// The level: the card with a checker of its own files (`name`, so the two
/// runs share no asset), lit from behind the eye.
fn level(dir: &Path, name: &str, key: u128) -> LevelEditorState {
    let texture = dir.join(format!("{name}.png"));
    write_png(&texture, TEXTURE_SIZE, |x, y| {
        let value = if (x / 8 + y / 8) % 2 == 0 { 230 } else { 25 };
        [value, value, value, 255]
    });
    let graph = textured_graph(&dir.join(format!("{name}_graph")), &texture, false);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        let object = world
            .spawn_object(engine_backend::scene::SpawnObject::new("card"))
            .expect("spawn");
        pulsar_world_registry::attach_value(&mut world, object, card(key, &graph)).unwrap();
        let sun = world
            .spawn_object(engine_backend::scene::SpawnObject::new("sun"))
            .expect("spawn");
        let mut light =
            installed_plugins::lights_plugin::lights_component::LightComponent::default();
        light.general.light_type =
            installed_plugins::lights_plugin::lights_component::LightType::Directional;
        light.intensity.intensity = 4.0;
        pulsar_world_registry::attach_value(&mut world, sun, light).unwrap();
        world
            .get_mut::<engine_backend::scene::Transform>(sun)
            .unwrap()
            .get_mut()
            .rotation = [-30.0f64, 160.0, 0.0].map(|r| r as _);
    }
    state
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let row = SIZE * 4;
    let padded = row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(padded * SIZE),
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
                bytes_per_row: Some(padded),
                rows_per_image: Some(SIZE),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = slice.get_mapped_range().unwrap();
    data.chunks_exact(padded as usize)
        .flat_map(|line| line[..row as usize].iter().copied())
        .collect()
}

/// Luma of the pixels inside the card.
fn card_luma(rgba: &[u8]) -> Vec<f32> {
    CARD.flat_map(|y| {
        CARD.map(move |x| {
            let at = ((y * SIZE + x) * 4) as usize;
            0.2126 * f32::from(rgba[at])
                + 0.7152 * f32::from(rgba[at + 1])
                + 0.0722 * f32::from(rgba[at + 2])
        })
    })
    .collect()
}

fn contrast(luma: &[f32]) -> f32 {
    let mean = luma.iter().sum::<f32>() / luma.len() as f32;
    (luma.iter().map(|l| (l - mean) * (l - mean)).sum::<f32>() / luma.len() as f32).sqrt()
}

fn mean_difference(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
}

fn dump(name: &str, rgba: &[u8]) {
    if let Ok(dir) = std::env::var("TILED_FRAME_DUMP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        image::save_buffer(
            Path::new(&dir).join(format!("{name}.png")),
            rgba,
            SIZE,
            SIZE,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

/// Draws `state` until `ready` says so of the card's luma (at least 120
/// frames, at most two minutes), then returns the last frame's card.
fn render(
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    state: &LevelEditorState,
    name: &str,
    ready: impl Fn(&[f32]) -> bool,
) -> Vec<f32> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("tiled frame"),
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
    let view = texture.create_view(&Default::default());
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer.set_editor_camera_state(EditorCameraState {
        position: [0.0, 0.0, 4.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    let started = Instant::now();
    loop {
        for _ in 0..120 {
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            let _ = renderer.render_frame(device, queue, &view, SIZE, SIZE, FORMAT);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            while helio_core::compile::in_flight() > 0 {
                std::thread::yield_now();
            }
        }
        let rgba = read(device, queue, &texture);
        let luma = card_luma(&rgba);
        if ready(&luma) || started.elapsed() > Duration::from_secs(120) {
            dump(name, &rgba);
            return luma;
        }
    }
}

#[test]
fn a_tiled_group_draws_what_the_whole_texture_draws() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .try_init();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("tiled_group_frame");
    std::fs::create_dir_all(&dir).unwrap();
    let skip = || {
        assert!(
            std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"),
            "no adapter that binds texture arrays"
        );
        eprintln!("skipped: no adapter that binds texture arrays");
    };

    let whole = {
        let Some((device, queue)) = device() else {
            return skip();
        };
        let _residency = ColorResidency::set("whole");
        let state = level(&dir, "whole", 0x711e_0001);
        // Ready when the whole chain is in and the picture stopped changing.
        let last = std::cell::RefCell::new(Vec::new());
        render((&device, &queue), &state, "whole", |luma| {
            let previous = last.replace(luma.to_vec());
            !previous.is_empty() && contrast(luma) > 10.0 && mean_difference(&previous, luma) < 1.0
        })
    };
    let whole_contrast = contrast(&whole);
    assert!(
        whole_contrast > 10.0,
        "the whole texture's checker does not show: contrast {whole_contrast}"
    );
    assert_eq!(
        helio_component::texture_tiles::stats().textures,
        0,
        "nothing asked to be tiled"
    );

    let Some((device, queue)) = device() else {
        return skip();
    };
    let _residency = ColorResidency::set("tiled");
    let state = level(&dir, "tiled", 0x711e_0002);
    let tiled = render((&device, &queue), &state, "tiled", |luma| {
        !helio_component::texture_tiles::loading()
            && contrast(luma) > whole_contrast * 0.8
            && mean_difference(&whole, luma) < 6.0
    });
    let stats = helio_component::texture_tiles::stats();
    eprintln!(
        "contrast: whole {whole_contrast:.1}, tiled {:.1}; mean difference {:.2}; {stats:?}",
        contrast(&tiled),
        mean_difference(&whole, &tiled)
    );
    assert!(
        stats.textures >= 1,
        "the texture did not take the tiled path"
    );
    assert!(stats.requests > 0, "the frames asked for no tile");
    assert!(stats.tiles_read >= 2, "no tile was read besides the tail");
    assert_eq!(stats.read_failures, 0);
    assert!(
        contrast(&tiled) > whole_contrast * 0.6,
        "the tiles are not drawn: contrast {} (whole {whole_contrast})",
        contrast(&tiled)
    );
    assert!(
        mean_difference(&whole, &tiled) < 10.0,
        "the tiled frame is not the whole one: mean luma difference {}",
        mean_difference(&whole, &tiled)
    );
}
