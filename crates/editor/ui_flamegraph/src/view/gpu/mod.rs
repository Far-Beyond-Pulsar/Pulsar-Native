//! The timeline drawn by its own shader into a GPU surface the window shows.
//!
//! Panning and zooming redraw only the surface and ask the window to show its
//! last UI again (`refresh_buffers`): no layout, no element paint. Drawn
//! through UI elements, a frame of the whole window cost tens of milliseconds
//! and every zoomed-out span was another layered primitive.

mod atlas;
mod list;

pub use atlas::TextCache;
pub use list::{DrawList, Instance};

use gpui::{Hsla, Rgba, WgpuSurfaceHandle};

const SHADER: &str = include_str!("graph.wgsl");

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    viewport: [f32; 2],
    contrast: f32,
    pad: f32,
    gamma_ratios: [f32; 4],
}

/// The pipeline and buffers on the surface's device.
pub struct GraphRenderer {
    surface: WgpuSurfaceHandle,
    pipeline: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    atlas: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    capacity: usize,
}

fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("profiler timeline instances"),
        size: (capacity * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn shader_source() -> String {
    format!("{SHADER}\n{}", gpui::TEXT_COVERAGE_WGSL)
}

fn pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("profiler timeline"),
        source: wgpu::ShaderSource::Wgsl(shader_source().into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("profiler timeline"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    let attributes = wgpu::vertex_attr_array![
        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("profiler timeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl GraphRenderer {
    pub fn new(surface: WgpuSurfaceHandle) -> Self {
        let device = surface.device();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("profiler timeline"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline = pipeline(device, surface.format(), &layout);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("profiler timeline globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("profiler glyphs"),
            size: wgpu::Extent3d {
                width: atlas::SIZE,
                height: atlas::SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = atlas.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("profiler timeline"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        let capacity = 4096;
        let instances = instance_buffer(device, capacity);
        Self {
            pipeline,
            globals,
            atlas,
            bind_group,
            instances,
            capacity,
            surface,
        }
    }

    pub fn surface(&self) -> &WgpuSurfaceHandle {
        &self.surface
    }

    /// Draw `shapes` over `background` and hand the picture to the window.
    /// `false` when it could not draw now (the surface is resizing).
    pub fn draw(&mut self, shapes: &[Instance], text: &mut TextCache, background: Hsla) -> bool {
        // Held across encoding and submitting: the window must see an idle
        // queue to resize its swapchain. Never waited for: this runs while the
        // window paints, where waiting on that resize can deadlock it.
        let Some(_permission) = self.surface.try_submit_guard() else {
            return false;
        };
        let Some((view, (width, height))) = self.surface.back_view_with_size() else {
            return false;
        };
        let (device, queue) = (self.surface.device(), self.surface.queue());
        if shapes.len() > self.capacity {
            self.capacity = shapes.len().next_power_of_two();
            self.instances = instance_buffer(device, self.capacity);
        }
        for upload in text.uploads.drain(..) {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: upload.texel.0,
                        y: upload.texel.1,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &upload.alpha,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(upload.size.0),
                    rows_per_image: Some(upload.size.1),
                },
                wgpu::Extent3d {
                    width: upload.size.0,
                    height: upload.size.1,
                    depth_or_array_layers: 1,
                },
            );
        }
        let correction = gpui::text_coverage_correction();
        queue.write_buffer(
            &self.globals,
            0,
            bytemuck::bytes_of(&Globals {
                viewport: [width as f32, height as f32],
                contrast: correction.enhanced_contrast,
                pad: 0.0,
                gamma_ratios: correction.gamma_ratios,
            }),
        );
        queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(shapes));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("profiler timeline"),
        });
        {
            // The window shows these bytes as they are, so the colour is
            // written as authored.
            let clear: Rgba = background.into();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("profiler timeline"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(clear.r),
                            g: f64::from(clear.g),
                            b: f64::from(clear.b),
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            pass.draw(0..4, 0..shapes.len() as u32);
        }
        queue.submit([encoder.finish()]);
        drop(view);
        self.surface.swap_buffers();
        true
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::shader_source;

    #[test]
    fn the_shader_with_the_ui_text_correction_is_valid() {
        let source = shader_source();
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("the shader validates");
    }
}
