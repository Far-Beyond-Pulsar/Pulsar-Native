//! The editor's custom renderer: the canvas, the timeline, the palette and the
//! animation preview are drawn by one shader into GPU surfaces the window
//! shows, not built from UI elements. A canvas of thousands of cells, a
//! timeline of hundreds of cels and a 256-colour palette are each one draw.
//!
//! Modelled on the profiler timeline (`ui_flamegraph::view::gpu`): a
//! `WgpuSurfaceHandle` made on the window's device, a pipeline of instanced
//! quads, the UI's own glyph rasterisation in an atlas, and the UI's text
//! correction in the shader. The sprite editor adds sprite pictures
//! (nearest-sampled, packed in one texture), a checkerboard, a grid and the
//! selection's marching ants.

mod draw;
mod pictures;
mod text;

pub use draw::{DrawList, Instance, Rect, LINE_HEIGHT};
pub use pictures::{MaskPicture, Pictures};
pub use text::TextCache;

use gpui::{
    canvas, div, prelude::*, Bounds, Hsla, Pixels, Rgba, Stateful, WgpuSurfaceHandle, Window,
};
use std::cell::RefCell;
use std::rc::Rc;

const SHADER: &str = include_str!("shader.wgsl");

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    viewport: [f32; 2],
    contrast: f32,
    pad: f32,
    gamma_ratios: [f32; 4],
}

fn shader_source() -> String {
    format!("{SHADER}\n{}", gpui::TEXT_COVERAGE_WGSL)
}

fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sprite editor instances"),
        size: (capacity * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn upload(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    at: [u32; 2],
    size: (u32, u32),
    bytes_per_pixel: u32,
    bytes: &[u8],
) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: at[0],
                y: at[1],
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size.0 * bytes_per_pixel),
            rows_per_image: Some(size.1),
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// The pipeline, buffers and textures on the surface's device.
struct GpuRenderer {
    surface: WgpuSurfaceHandle,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
    glyphs: wgpu::Texture,
    images: wgpu::Texture,
    images_size: (u32, u32),
    mask: wgpu::Texture,
    mask_size: (u32, u32),
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    capacity: usize,
}

impl GpuRenderer {
    fn new(surface: WgpuSurfaceHandle) -> Self {
        let device = surface.device();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite editor"),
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
                texture_entry(1),
                texture_entry(2),
                texture_entry(3),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sprite editor"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite editor"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sprite editor"),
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
                    format: surface.format(),
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sprite editor globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glyphs = texture(
            device,
            "sprite editor glyphs",
            (text::SIZE, text::SIZE),
            wgpu::TextureFormat::R8Unorm,
        );
        let images = texture(
            device,
            "sprite editor pictures",
            (1, 1),
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let mask = texture(
            device,
            "sprite editor mask",
            (1, 1),
            wgpu::TextureFormat::R8Unorm,
        );
        let bind_group = Self::bind(device, &layout, &globals, &glyphs, &images, &mask);
        let capacity = 4096;
        Self {
            instances: instance_buffer(device, capacity),
            capacity,
            pipeline,
            layout,
            globals,
            glyphs,
            images,
            images_size: (1, 1),
            mask,
            mask_size: (1, 1),
            bind_group,
            surface,
        }
    }

    fn bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        glyphs: &wgpu::Texture,
        images: &wgpu::Texture,
        mask: &wgpu::Texture,
    ) -> wgpu::BindGroup {
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let (g, i, m) = (view(glyphs), view(images), view(mask));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sprite editor"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&g),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&i),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&m),
                },
            ],
        })
    }

    /// Draw `shapes` over `background` and hand the picture to the window.
    /// `false` when it could not draw now (the surface is resizing).
    fn draw(
        &mut self,
        shapes: &[Instance],
        text: &mut TextCache,
        pictures: &mut Pictures,
        mask: &mut MaskPicture,
        background: Hsla,
    ) -> bool {
        // Held across encoding and submitting: the window must see an idle
        // queue to resize its swapchain. Never waited for.
        let Some(_permission) = self.surface.try_submit_guard() else {
            return false;
        };
        let Some((view, (width, height))) = self.surface.back_view_with_size() else {
            return false;
        };
        let (device, queue) = (self.surface.device().clone(), self.surface.queue().clone());
        if shapes.len() > self.capacity {
            self.capacity = shapes.len().next_power_of_two();
            self.instances = instance_buffer(&device, self.capacity);
        }
        // The textures the shapes read: new ones when a size changed.
        let wanted_images = pictures.size();
        let wanted_mask = mask.size();
        let mut rebind = false;
        if wanted_images != self.images_size {
            self.images = texture(
                &device,
                "sprite editor pictures",
                wanted_images,
                wgpu::TextureFormat::Rgba8Unorm,
            );
            self.images_size = wanted_images;
            pictures.invalidate();
            rebind = true;
        }
        if wanted_mask != self.mask_size {
            self.mask = texture(
                &device,
                "sprite editor mask",
                wanted_mask,
                wgpu::TextureFormat::R8Unorm,
            );
            self.mask_size = wanted_mask;
            mask.invalidate();
            rebind = true;
        }
        if rebind {
            self.bind_group = Self::bind(
                &device,
                &self.layout,
                &self.globals,
                &self.glyphs,
                &self.images,
                &self.mask,
            );
        }
        for (slot, at, w, h) in pictures.take_dirty() {
            if let Some(bytes) = pictures.bytes(slot) {
                upload(&queue, &self.images, at, (w, h), 4, bytes);
            }
        }
        if let Some((bytes, size)) = mask.take_dirty() {
            upload(&queue, &self.mask, [0, 0], size, 1, bytes);
        }
        for glyph in text.uploads.drain(..) {
            upload(
                &queue,
                &self.glyphs,
                [glyph.texel.0, glyph.texel.1],
                glyph.size,
                1,
                &glyph.alpha,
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
            label: Some("sprite editor"),
        });
        {
            // The window shows these bytes as they are, so the colour is
            // written as authored.
            let clear: Rgba = background.into();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sprite editor"),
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

/// One surface and everything that draws into it. The owner keeps it in an
/// `Rc<RefCell<..>>` so the paint callback (which runs while the window
/// paints) and the event handlers share it.
pub struct GpuView {
    renderer: Option<GpuRenderer>,
    text: TextCache,
    shapes: Vec<Instance>,
    /// Where the window last put the surface.
    bounds: Option<Bounds<Pixels>>,
    pub pictures: Pictures,
    pub mask: MaskPicture,
}

impl Default for GpuView {
    fn default() -> Self {
        let mut text = TextCache::default();
        text.size = 11.0;
        Self {
            renderer: None,
            text,
            shapes: Vec::new(),
            bounds: None,
            pictures: Pictures::default(),
            mask: MaskPicture::default(),
        }
    }
}

impl GpuView {
    pub fn shared() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self::default()))
    }

    /// The surface to show, made on the window's device and made anew after
    /// that device is lost.
    pub fn surface(&mut self, window: &mut Window) -> Option<WgpuSurfaceHandle> {
        if self
            .renderer
            .as_ref()
            .is_some_and(|r| r.surface.is_device_lost())
        {
            self.renderer = None;
            // The glyphs and pictures were in the lost device's textures.
            self.text.forget_glyphs();
            self.pictures.invalidate();
            self.mask.invalidate();
        }
        if self.renderer.is_none() {
            let scale = window.scale_factor();
            let (width, height) = self.bounds.map_or((640.0, 360.0), |b| {
                (f32::from(b.size.width), f32::from(b.size.height))
            });
            // The window composites these bytes as they are: no sRGB encoding.
            let surface = window
                .create_wgpu_surface(
                    (width * scale).round().max(1.0) as u32,
                    (height * scale).round().max(1.0) as u32,
                    wgpu::TextureFormat::Bgra8Unorm,
                )
                .filter(|s| !s.is_device_lost())?;
            self.renderer = Some(GpuRenderer::new(surface));
            self.text.forget_glyphs();
            self.pictures.invalidate();
            self.mask.invalidate();
        }
        self.renderer.as_ref().map(|r| r.surface.clone())
    }

    /// Take what only a paint of the window knows.
    pub fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.bounds = Some(bounds);
        self.text
            .prepare(window.text_style().font(), window.scale_factor());
    }

    /// The surface's size in logical pixels, once painted.
    pub fn size(&self) -> Option<(f32, f32)> {
        self.bounds
            .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
    }

    /// Draw what `scene` puts in the list over `background`. `true` when the
    /// picture is final: the surface has the size of its place.
    pub fn draw(
        &mut self,
        window: &Window,
        background: Hsla,
        mut scene: impl FnMut(&mut DrawList, &Pictures, &MaskPicture),
    ) -> bool {
        let (Some(bounds), Some(_)) = (self.bounds, self.renderer.as_ref()) else {
            return false;
        };
        let scale = window.scale_factor();
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let mut attempts = 0;
        loop {
            let mut list = DrawList::new(window, &mut self.text, &mut self.shapes, w, h, scale);
            scene(&mut list, &self.pictures, &self.mask);
            attempts += 1;
            // A full glyph texture starts over, with only what this view needs.
            if !self.text.full || attempts > 1 {
                break;
            }
            self.text.forget_glyphs();
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return false;
        };
        let drawn = renderer.draw(
            &self.shapes,
            &mut self.text,
            &mut self.pictures,
            &mut self.mask,
            background,
        );
        let wanted = ((w * scale).round() as u32, (h * scale).round() as u32);
        drawn && renderer.surface.size() == wanted
    }
}

/// The element that shows a `GpuView`: its surface, and a canvas whose paint
/// runs `paint` with the view and its place. `paint` returns whether the
/// picture it drew is final; otherwise the window asks for another frame
/// (the surface is being resized).
pub fn surface_element(
    id: impl Into<gpui::ElementId>,
    view: &Rc<RefCell<GpuView>>,
    window: &mut Window,
    paint: impl Fn(&mut GpuView, Bounds<Pixels>, &mut Window, &mut gpui::App) -> bool + 'static,
) -> Stateful<gpui::Div> {
    let surface = view.borrow_mut().surface(window);
    let view = Rc::clone(view);
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .children(surface.map(|surface| gpui::wgpu_surface(surface).absolute().size_full()))
        .child(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    let mut view = view.borrow_mut();
                    view.prepare(bounds, window);
                    if !paint(&mut view, bounds, window, cx) {
                        window.request_animation_frame();
                    }
                },
            )
            .absolute()
            .size_full(),
        )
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

/// The editor's surfaces: one each for the canvas, the timeline, the
/// palette and the animation preview.
#[derive(Default)]
pub struct Surfaces {
    pub canvas: Rc<RefCell<GpuView>>,
    pub timeline: Rc<RefCell<GpuView>>,
    pub palette: Rc<RefCell<GpuView>>,
    pub preview: Rc<RefCell<GpuView>>,
}
