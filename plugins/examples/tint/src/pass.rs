//! The render pass: reads the picture so far and writes the next one.

use helio_core::graph::ports::{Access, Io, Opt, Port, PortDecl, Ports, Texture, Value};
use helio_core::{
    DescriptorContext, PassContext, PayloadContract, PortReads, RenderFrameStorage, RenderPass,
    Result,
};
use helio_frame_api::color::SCENE_COLOR;

/// The colour, and how much of the picture it is.
pub(crate) struct Tint(pub [f32; 4]);

/// What the scene publishes for the pass ([`crate::rendering`]).
pub(crate) const TINT: PayloadContract<Tint> = PayloadContract::new("example.tint");

/// What the pass reads and writes.
#[derive(Clone, Copy)]
pub(crate) struct TintPorts {
    tint: Opt<Value<Tint>>,
    input: Port<Texture>,
    output: Port<Texture>,
}

impl Ports for TintPorts {
    fn declare(io: &mut Io) -> Self {
        let input = io.read("input", SCENE_COLOR);
        Self {
            tint: io.payload(TINT),
            input,
            // Without a tint the picture passes on as it is, and nothing is drawn.
            output: io.forward("output", SCENE_COLOR, input, Access::ColorAttachment),
        }
    }
}

pub(crate) struct TintPass {
    decls: Vec<PortDecl>,
    io: TintPorts,
    pipeline: wgpu::RenderPipeline,
    tint: wgpu::Buffer,
    /// The bind group and the picture it was made for.
    bound: Option<(wgpu::TextureView, wgpu::BindGroup)>,
}

impl TintPass {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let (decls, io) = TintPorts::declared(Vec::new());
        let shader =
            helio_core::shader::module(device, "Tint", helio_core::include_wgsl!("tint.wgsl"));
        let descriptor = wgpu::RenderPipelineDescriptor {
            label: Some("Tint"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        };
        Self {
            decls,
            io,
            pipeline: helio_core::shader::create_render_pipeline(device, descriptor),
            tint: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Tint"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            bound: None,
        }
    }
}

impl RenderPass for TintPass {
    fn name(&self) -> &'static str {
        "Tint"
    }

    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }

    fn render_pass_descriptor<'a>(
        &'a self,
        _ctx: &DescriptorContext<'a>,
        _storage: &'a mut RenderFrameStorage,
    ) -> Option<wgpu::RenderPassDescriptor<'a>> {
        // It opens its own, because some frames have nothing to draw.
        None
    }

    fn execute(&mut self, ctx: &mut PassContext) -> Result<()> {
        let Some(tint) = ctx.try_value(self.io.tint) else {
            ctx.forward(self.io.output, self.io.input);
            return Ok(());
        };
        let bytes: Vec<u8> = tint.0.iter().flat_map(|part| part.to_le_bytes()).collect();
        ctx.write_buffer(&self.tint, 0, &bytes);

        let input = ctx.view(self.io.input);
        if self.bound.as_ref().is_none_or(|(view, _)| *view != input) {
            let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Tint"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&input),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.tint.as_entire_binding(),
                    },
                ],
            });
            self.bound = Some((input, group));
        }
        let Some((_, group)) = &self.bound else {
            return Ok(());
        };
        let output = ctx.view(self.io.output);
        let descriptor = wgpu::RenderPassDescriptor {
            label: Some("Tint"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        };
        let mut pass = ctx.begin_render_pass(&descriptor);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }

    fn on_resize(&mut self, _device: &wgpu::Device, _size: helio_core::RenderSize) {
        self.bound = None;
    }
}
