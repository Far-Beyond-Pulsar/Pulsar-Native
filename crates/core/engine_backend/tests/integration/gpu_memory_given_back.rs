//! Closing a level or a window gives its video memory back: what a device still
//! holds afterwards does not grow from one time to the next, by owner and label.

use std::collections::BTreeMap;
use std::sync::Arc;

use engine_backend::scene::{new_scene, SceneWorldExt, SharedScene, SpawnObject};
use engine_backend::services::vram;
use engine_backend::subsystems::render::HelioRenderer;

const SIZE: u32 = 320;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

type Gpu = (wgpu::Device, wgpu::Queue);

fn gpu() -> Option<Gpu> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Without ray queries: lavapipe loses the device with them.
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

fn level(objects: usize) -> SharedScene {
    let mut scene = new_scene();
    for i in 0..objects {
        let object = SpawnObject::new(format!("object {i}"));
        scene.world.spawn_object(object).expect("spawned");
    }
    Arc::new(parking_lot::RwLock::new(scene))
}

fn draw(renderer: &mut HelioRenderer, (device, queue): &Gpu) {
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("the test's target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = target.create_view(&Default::default());
    renderer.render_frame(device, queue, &view, SIZE, SIZE, FORMAT);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the GPU answers");
}

/// Bytes by owner and label, once the GPU is done with what was let go of. `None`
/// where the backend does not report them.
fn held(device: &wgpu::Device) -> Option<BTreeMap<String, u64>> {
    vram::release_idle_gpu_caches();
    // A resource dropped while a poll runs is freed by the next.
    for _ in 0..2 {
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the GPU answers");
    }
    let report = device.generate_allocator_report()?;
    let mut held = BTreeMap::new();
    let blocks = vram::device_from_report(0, &report).blocks;
    for allocation in blocks.into_iter().flat_map(|block| block.allocations) {
        let owner = allocation.owner.as_deref().unwrap_or(vram::UNSCOPED);
        *held
            .entry(format!("{owner}: {}", allocation.name))
            .or_default() += allocation.size;
    }
    Some(held)
}

/// What `now` holds more than `before`.
fn grown(before: &BTreeMap<String, u64>, now: &BTreeMap<String, u64>) -> Vec<String> {
    let more = now.iter().filter_map(|(name, bytes)| {
        let old = before.get(name).copied().unwrap_or(0);
        (*bytes > old).then(|| format!("{name}: {old} to {bytes} bytes"))
    });
    more.collect()
}

#[test]
fn a_closed_window_gives_its_video_memory_back() {
    let Some(gpu) = gpu() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let window = |objects| {
        let scene = level(objects);
        let mut renderer = HelioRenderer::new(scene.clone());
        for _ in 0..3 {
            draw(&mut renderer, &gpu);
        }
        let open = held(&gpu.0);
        drop((renderer, scene));
        (open, held(&gpu.0))
    };
    // The first makes what every window of the device shares.
    let (Some(open), Some(first)) = window(50) else {
        eprintln!("skipping: no report of video memory");
        return;
    };
    let (_, second) = window(50);
    let sum = |held: &BTreeMap<String, u64>| held.values().sum::<u64>();
    eprintln!(
        "open {} bytes, closed {}: {first:#?}",
        sum(&open),
        sum(&first)
    );
    assert_eq!(grown(&first, &second.expect("a report")), [""; 0]);
    assert!(sum(&first) * 4 < sum(&open), "most of it is given back");
}

#[test]
fn a_level_that_was_left_gives_its_video_memory_back() {
    let Some(gpu) = gpu() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let scene = level(0);
    let mut renderer = HelioRenderer::new(scene.clone());
    let mut visit = |objects: usize| {
        for i in 0..objects {
            let object = SpawnObject::new(format!("object {i}")).with_id(format!("visit {i}"));
            scene.write().world.spawn_object(object).expect("spawned");
        }
        for _ in 0..3 {
            draw(&mut renderer, &gpu);
        }
        for i in 0..objects {
            let mut scene = scene.write();
            let object = scene.world.entity_for(&format!("visit {i}"));
            scene.world.despawn_tree(object.expect("is there"));
        }
        for _ in 0..3 {
            draw(&mut renderer, &gpu);
        }
        held(&gpu.0)
    };
    let Some(first) = visit(2000) else {
        eprintln!("skipping: no report of video memory");
        return;
    };
    visit(2000);
    let third = visit(2000).expect("a report");
    assert_eq!(grown(&first, &third), [""; 0]);
}
