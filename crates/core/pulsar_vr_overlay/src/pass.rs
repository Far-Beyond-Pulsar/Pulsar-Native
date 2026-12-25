//! The overlay pass: editor only, over the final image, and in the graph only
//! while a viewport publishes something for it to draw.

use std::sync::Arc;

use crate::{OverlayFrame, VR_OVERLAY};
use helio_core::graph::ports::{Io, Port, PortDecl, Ports, Texture};
use helio_core::{
    DescriptorContext, PassContext, PortReads, PrepareContext, RenderPass, Result as HelioResult,
};

use crate::geometry::{Geometry, Vertex};

/// The final image, which the overlay draws over.
#[derive(Clone, Copy)]
pub struct VrOverlayPorts {
    target: Port<Texture>,
}

impl Ports for VrOverlayPorts {
    fn declare(io: &mut Io) -> Self {
        Self {
            target: io.host_target("target", helio_core::host::TARGET),
        }
    }
}

pub struct VrOverlayPass {
    decls: Vec<PortDecl>,
    io: VrOverlayPorts,
    pipeline: wgpu::RenderPipeline,
    cameras_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Bound while drawing plain colour, which samples nothing it uses.
    blank: wgpu::BindGroup,
    cameras: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    /// One bind group per panel of the frame, reused while its view is.
    panels: Vec<(Option<wgpu::TextureView>, wgpu::BindGroup)>,
    vertices: Option<wgpu::Buffer>,
    vertex_count: u32,
    panel_count: u32,
    editor: bool,
    frame: Option<Arc<OverlayFrame>>,
    /// What the buffers were built from.
    built: Option<(Arc<OverlayFrame>, [f64; 3])>,
}

const ATTRIBUTES: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
    0 => Float32x3,
    1 => Float32,
    2 => Float32x3,
    3 => Float32,
    4 => Float32x2,
    5 => Float32x4,
    6 => Float32,
    7 => Uint32,
];

fn texture_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("VR Overlay Texture"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

impl VrOverlayPass {
    /// `target_format`: the format of `ctx.target`, the final image.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = helio_core::shader::module_with(
            device,
            "VR Overlay Shader",
            helio_core::include_wgsl!("../shaders/vr_overlay.wgsl"),
            &[],
        );
        let cameras_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("VR Overlay Cameras"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("VR Overlay Texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("VR Overlay Layout"),
            bind_group_layouts: &[Some(&cameras_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let pipeline = helio_core::shader::create_render_pipeline(
            device,
            wgpu::RenderPipelineDescriptor {
                label: Some("VR Overlay Pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &ATTRIBUTES,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            },
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("VR Overlay Sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blank_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("VR Overlay Blank"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        let blank = texture_bind_group(device, &texture_layout, &sampler, &blank_view);
        let (decls, io) = VrOverlayPorts::declared(Vec::new());
        Self {
            decls,
            io,
            pipeline,
            cameras_layout,
            texture_layout,
            sampler,
            blank,
            cameras: None,
            panels: Vec::new(),
            vertices: None,
            vertex_count: 0,
            panel_count: 0,
            editor: false,
            frame: None,
            built: None,
        }
    }
}

impl RenderPass for VrOverlayPass {
    fn name(&self) -> &'static str {
        "VrOverlay"
    }

    fn set_editor_mode(&mut self, enabled: bool) {
        self.editor = enabled;
    }

    fn is_member(&mut self, scene: &mut helio_core::SceneContent<'_>) -> bool {
        self.frame = scene
            .scene_buffers()
            .and_then(|buffers| buffers.payload(&VR_OVERLAY))
            .filter(|frame| !frame.is_empty());
        if self.frame.is_none() {
            // Hold no panel textures while there is nothing to show.
            self.panels.clear();
            self.built = None;
        }
        self.editor && self.frame.is_some()
    }

    fn prepare(&mut self, ctx: &PrepareContext) -> HelioResult<()> {
        let Some(frame) = self.frame.clone() else {
            self.vertex_count = 0;
            return Ok(());
        };
        let origin = ctx.world_origin.to_array();
        if self
            .built
            .as_ref()
            .is_some_and(|(built, at)| Arc::ptr_eq(built, &frame) && *at == origin)
        {
            return Ok(());
        }
        let geometry = Geometry::build(&frame, ctx.world_origin);
        let bytes: &[u8] = bytemuck::cast_slice(&geometry.vertices);
        if !bytes.is_empty() {
            if self
                .vertices
                .as_ref()
                .is_none_or(|buffer| buffer.size() < bytes.len() as u64)
            {
                self.vertices = Some(ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("VR Overlay Vertices"),
                    size: (bytes.len() as u64).next_power_of_two(),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            if let Some(buffer) = &self.vertices {
                ctx.write_buffer(buffer, 0, bytes);
            }
        }
        self.vertex_count = geometry.vertices.len() as u32;
        self.panel_count = geometry.panels.len() as u32;
        let previous = std::mem::take(&mut self.panels);
        self.panels = geometry
            .panels
            .iter()
            .map(|index| &frame.panels[*index])
            .map(|panel| {
                let Some(texture) = &panel.texture else {
                    return (None, self.blank.clone());
                };
                let group = previous
                    .iter()
                    .find(|(view, _)| view.as_ref() == Some(texture))
                    .map_or_else(
                        || {
                            texture_bind_group(
                                ctx.device,
                                &self.texture_layout,
                                &self.sampler,
                                texture,
                            )
                        },
                        |(_, group)| group.clone(),
                    );
                (Some(texture.clone()), group)
            })
            .collect();
        self.built = Some((frame, origin));
        Ok(())
    }

    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }

    fn render_pass_descriptor<'a>(
        &'a self,
        ctx: &DescriptorContext<'a>,
        storage: &'a mut helio_core::RenderFrameStorage,
    ) -> Option<wgpu::RenderPassDescriptor<'a>> {
        if !self.editor || self.vertex_count == 0 {
            return None;
        }
        let target = ctx.ports.view(self.io.target);
        let color_attachments: &'a [Option<wgpu::RenderPassColorAttachment<'a>>] = storage
            .retain_boxed_slice(Box::new([Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })]));
        Some(wgpu::RenderPassDescriptor {
            label: Some("VR Overlay"),
            color_attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        if !self.editor || self.vertex_count == 0 {
            return Ok(());
        }
        let Some(vertices) = self.vertices.clone() else {
            return Ok(());
        };
        if self
            .cameras
            .as_ref()
            .is_none_or(|(buffer, _)| buffer != ctx.camera)
        {
            let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("VR Overlay Cameras"),
                layout: &self.cameras_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ctx.camera.as_entire_binding(),
                }],
            });
            self.cameras = Some((ctx.camera.clone(), group));
        }
        let Some((_, cameras)) = self.cameras.as_ref() else {
            return Ok(());
        };
        let Some(mut pass) = ctx.render_cmds() else {
            return Ok(());
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, cameras, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        for (index, (_, group)) in self.panels.iter().enumerate() {
            let first = index as u32 * 6;
            pass.set_bind_group(1, group, &[]);
            pass.draw(first..first + 6, 0..1);
        }
        let plain = self.panel_count * 6;
        if self.vertex_count > plain {
            pass.set_bind_group(1, &self.blank, &[]);
            pass.draw(plain..self.vertex_count, 0..1);
        }
        Ok(())
    }
}
