//! Per-renderer state a plugin adds to every scene renderer: a render-host
//! part (the meshes' virtual-geometry host and authored LOD selection).
//!
//! Some content needs state that lives as long as one renderer and is
//! updated once a frame, not a component's rows: a streaming runtime that
//! settings feed and the graph reads, derivations that hold GPU caches. A
//! plugin's root crate submits a [`RenderHostPartRegistration`]; every
//! [`super::SceneRenderer`] makes one part of each enabled registration,
//! lets it configure the renderer, installs its derivations after the
//! object joins and before the row joins, and calls it once a frame. The
//! engine names no kind.
//!
//! How others do it: another engine's `FSceneViewExtension`s and per-scene
//! subsystems (its geometry streaming manager is renderer state the engine
//! module owns); Bevy's render-world resources that plugins insert and
//! update in the extract and prepare stages. Ours is Bevy's line through a
//! registration: the part is the plugin's, the renderer only drives it.

use std::any::Any;
use std::sync::Arc;

use helio_core::SceneDerivation;
use pulsar_scene_model::drawn_view::DrawnView;
use pulsar_scenedb::gpu::GpuMirrorHandle;

use crate::scene::SharedScene;

/// One renderer's part ([`RenderHostPartRegistration`]).
pub trait RenderHostPart: Any + Send {
    /// What the part adds to the renderer's configuration (a runtime the
    /// plugin's passes read), before the renderer is built.
    fn configure(&mut self, config: helio::RendererConfig) -> helio::RendererConfig {
        config
    }

    /// The part's scene derivations, installed after the object joins and
    /// before the row joins, in this order; asked once, when the renderer
    /// is built. `mirror`: the scene's GPU mirror.
    fn derivations(
        &mut self,
        _device: &Arc<wgpu::Device>,
        _mirror: &GpuMirrorHandle,
    ) -> Vec<Box<dyn SceneDerivation>> {
        Vec::new()
    }

    /// The renderer swapped in a pipeline it built (once per pipeline).
    fn pipeline_installed(&mut self) {}

    /// Once a frame, before the frame reads the scene.
    fn prepare_frame(&mut self, _scene: &SharedScene) {}

    /// Once a frame, before [`Self::publish_frame`]: where the frame's picture
    /// shows the points of the world. For what a part places on the picture
    /// itself (a widget over an object); `publish_frame`'s camera may see
    /// wider than the picture (a lens's overscan).
    fn set_view(&mut self, _view: &DrawnView) {}

    /// Whether it is worth calling [`Self::look`] this frame.
    fn looks(&self) -> bool {
        false
    }

    /// In a frame where [`Self::looks`], before [`Self::publish_frame`]: what
    /// that needs to know of the scene alone. It runs beside the scene's flush to
    /// the GPU, on a compute thread, so nothing of the mirror may be read here;
    /// what it finds is the scene that is flushed. `camera`: as
    /// `publish_frame`'s.
    fn look(&mut self, _world: &pulsar_scenedb::World, _camera: Option<&helio::Camera>) {}

    /// Once a frame, after the scene is flushed to the GPU and before the
    /// frame renders: what the part publishes from the uploaded scene for
    /// the frame's passes (`Renderer::set_scene_payload`), such as the
    /// meshes' ray-traced scene, whose acceleration structures read the
    /// mirrored geometry. `camera`: the frame's camera, as
    /// [`super::SceneRenderer::prepare_frame`] placed it (what a part's
    /// per-view choices are made from: which meshes rays see, which skinned
    /// meshes are skinned); `None` before the first prepared frame.
    fn publish_frame(
        &mut self,
        _scene: &SharedScene,
        _renderer: &mut helio::Renderer,
        _camera: Option<&helio::Camera>,
    ) {
    }

    /// Once a frame, after every part's [`Self::publish_frame`]: the work of
    /// publishing that needs no scene (packing rows, recording builds). The
    /// frame's turn with the scene is over, so a game's tick runs beside it.
    fn finish_publishing(&mut self, _renderer: &mut helio::Renderer) {}

    /// Whether `world` holds content of the part's kind the scene's ground
    /// knows nothing about, so a camera keeps its own near plane even where
    /// the ground certifies a farther one (authored meshes near a voxel
    /// world's surface).
    fn keeps_near_plane(&self, _world: &pulsar_scenedb::World) -> bool {
        false
    }

    /// The part as `Any`, for [`super::SceneRenderer::host_part`].
    fn as_any(&self) -> &dyn Any;

    /// The part as `Any`, for [`super::SceneRenderer::host_part_mut`].
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// A plugin's render-host part: `new` makes one for each scene renderer.
pub struct RenderHostPartRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// For diagnostics; parts are made in name order.
    pub name: &'static str,
    pub new: fn() -> Box<dyn RenderHostPart>,
}

impl pulsar_plugins::Contribution for RenderHostPartRegistration {
    const CATEGORY: &'static str = "render.host_part";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(RenderHostPartRegistration);

/// A part of every enabled registration, in name order, with the video-memory
/// owner its allocations are made under (`Renderer host/<name>`,
/// `helio_core::vram`).
pub(super) fn new_parts() -> Vec<(&'static str, Box<dyn RenderHostPart>)> {
    let mut registrations: Vec<_> =
        pulsar_plugins::registered::<RenderHostPartRegistration>().collect();
    registrations.sort_by_key(|registration| registration.name);
    registrations
        .into_iter()
        .map(|registration| {
            let owner = helio_core::vram::intern(&format!("Renderer host/{}", registration.name));
            let _vram_owner = helio_core::vram::root_scope(owner);
            (owner, (registration.new)())
        })
        .collect()
}
