//! What VR draws in the scene: panels showing UI, pointer lines and cursors.
//!
//! Anything in the engine, an editor or a plugin publishes an
//! [`OverlayFrame`] under [`VR_OVERLAY`]; [`VrOverlayFeature`]'s pass draws it
//! over the final image, so panel text is not tone mapped or smeared by the
//! temporal resolve.

mod frame;
mod geometry;
mod pass;

use helio_feature_api::{pass_node, Feature, FeatureRegistrar};
use helio_frame_api::{FrameNode as _, Slot};

pub use frame::{Follows, OverlayFrame, OverlayLine, OverlayPanel, OverlayRing, VR_OVERLAY};
pub use geometry::{Geometry, Vertex};
pub use pass::{VrOverlayPass, VrOverlayPorts};

pub struct VrOverlayFeature;

impl Feature for VrOverlayFeature {
    fn id(&self) -> &'static str {
        "pulsar.vr_overlay"
    }

    fn register(&self, registrar: &mut FeatureRegistrar<'_>) {
        registrar.swappable::<VrOverlayPass>();
        registrar.node(
            pass_node(
                "vr_overlay",
                "Output: VR Editor Overlay",
                "Passes: Output",
                "The VR editor's panels, pointer lines and cursors over the final image. Editor only.",
                |build| {
                    let pass =
                        VrOverlayPass::new(build.env.device, build.env.frame.surface_format);
                    build.graph.add_pass(Box::new(pass));
                    Ok(())
                },
            )
            // A game has no VR editor: its pipelines leave the node out.
            .editor_only()
            .with_ports::<VrOverlayPorts>()
            // Over the selection outline and editor sprites, under the
            // performance overlay.
            .in_slot(Slot::Display, 18),
        );
    }
}

#[cfg(test)]
mod tests {
    /// The pipeline builds on a real device, with the real prelude: shader,
    /// bind groups and vertex layout agree. Skips without a GPU adapter.
    #[test]
    fn the_overlay_pipeline_builds_on_a_device() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            eprintln!("skipped: no GPU adapter");
            return;
        };
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                ..Default::default()
            }))
            .expect("device");
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _pass = crate::VrOverlayPass::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }

    /// The program is valid WGSL (validated without a device), with the
    /// prelude's camera it names standing in.
    #[test]
    fn the_overlay_shader_validates() {
        let camera =
            "struct Camera { view: mat4x4<f32>, proj: mat4x4<f32>, view_proj: mat4x4<f32>, \
            view_proj_inv: mat4x4<f32>, position_near: vec4<f32>, forward_far: vec4<f32>, \
            jitter_frame: vec4<f32>, prev_view_proj: mat4x4<f32>, clip_plane: vec4<f32> }\n";
        let source = format!("{camera}{}", include_str!("../shaders/vr_overlay.wgsl"));
        let module = naga::front::wgsl::parse_str(&source).expect("parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("valid");
    }
}
