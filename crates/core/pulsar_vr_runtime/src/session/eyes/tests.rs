//! Both eyes drawn without a headset, into images made as a swapchain's are:
//! two layers of one texture, each only a render target. Skips without a GPU.

use engine_backend::services::render_runtimes;

use super::*;

const SIZE: u32 = 256;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// A headset eye's field of view, wider outward than inward.
fn view(at: f32, outward: f32) -> openxr::View {
    openxr::View {
        pose: openxr::Posef {
            orientation: openxr::Quaternionf {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 1.0,
            },
            position: openxr::Vector3f {
                x: at,
                y: 1.7,
                z: 0.0,
            },
        },
        fov: openxr::Fovf {
            angle_left: -0.8 + outward.min(0.0),
            angle_right: 0.8 + outward.max(0.0),
            angle_up: 0.85,
            angle_down: -0.95,
        },
    }
}

/// Each layer's pixels.
fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> [Vec<u8>; 2] {
    let row = SIZE * 4;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("eye readback"),
        size: u64::from(row * SIZE * 2),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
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
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 2,
        },
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let bytes = buffer.slice(..).get_mapped_range().expect("mapped");
    let layer = (row * SIZE) as usize;
    [bytes[..layer].to_vec(), bytes[layer..].to_vec()]
}

fn read_mirror(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    picture: &engine_backend::services::render_runtimes::Picture,
) -> Vec<u8> {
    let [width, height] = picture.size;
    let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mirror readback"),
        size: u64::from(row * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        picture.view.texture().as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    buffer
        .slice(..)
        .get_mapped_range()
        .expect("mapped")
        .to_vec()
}

#[test]
fn both_eyes_draw_into_the_layers_of_one_image() {
    let Some((device, queue)) = render_runtimes::global().device() else {
        eprintln!("skipped: no GPU adapter");
        return;
    };
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = errors.clone();
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        seen.lock().unwrap().push(error.to_string());
    }));
    let image = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("stand-in headset image"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        // A swapchain's usages, and COPY_SRC for this test to read it.
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let layers = [0, 1].map(|layer| {
        image.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: layer,
            array_layer_count: Some(1),
            ..Default::default()
        })
    });
    let viewport = Arc::new(Mutex::new(GpuRendererBuilder::new(1, 1).build()));
    let gpu = Gpu {
        device: &device,
        queue: &queue,
    };
    let mut eyes = Eyes::new(&viewport, gpu, [SIZE, SIZE], FORMAT).expect("eyes");
    let views = [view(-0.032, -0.1), view(0.032, 0.1)];
    let rig = Rig::default();
    let targets = Targets {
        eyes: [&layers[0], &layers[1]],
        size: [SIZE, SIZE],
        format: FORMAT,
    };
    // The desktop's copy, as the session makes it.
    let mut mirror = crate::session::mirror::Mirror::new(
        render_runtimes::global().claim_for_headset(&viewport),
        gpu,
        [SIZE, SIZE],
    );
    // A few frames: the first may still be building.
    for _ in 0..8 {
        eyes.draw(gpu, targets, &views, &rig, Some(OverlayFrame::default()));
        // Copying reads the eye and hands it back to be drawn into.
        mirror.update(gpu, targets);
        std::thread::sleep(std::time::Duration::from_millis(40));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
    }
    let drawn = read(&device, &queue, &image);
    for (eye, pixels) in drawn.iter().enumerate() {
        assert!(
            pixels.chunks(4).any(|pixel| pixel[..3] != [0, 0, 0]),
            "eye {eye} drew nothing"
        );
    }
    let copied = read_mirror(&device, &queue, mirror.picture());
    assert!(
        copied.chunks(4).any(|pixel| pixel[..3] != [0, 0, 0]),
        "the desktop's copy of the left eye is empty"
    );
    let errors = errors.lock().unwrap();
    assert!(errors.is_empty(), "GPU errors: {errors:#?}");
}
