//! A scene's renderer: Helio's renderer over a shared SceneDB scene, with
//! what the scene's content publishes and the frame's coordinate space. The one
//! construction the editor viewport (`HelioRenderer`, which adds gizmos,
//! picking, brushes and debug views) and the game (the standalone window and
//! Play-in-Editor) render with, so a played level looks as the editor shows
//! it.
//!
//! Per frame: [`SceneRenderer::step_scene`] advances the scene (and the
//! subsystems plugins add to it), [`SceneRenderer::prepare_frame`] streams
//! virtual geometry, places the camera (at its f64 eye; Helio's frames are
//! camera-relative, their origin following it), clip planes the scene's
//! ground certifies, the live TSR preset) and hands the renderer the CPU
//! payloads the scene's content publishes (`pulsar_world_registry::
//! scene_payloads`), [`SceneRenderer::render`] uploads the scene and draws.

use crate::scene::lock::{SceneLockExt as _, SceneTurn};
use std::sync::Arc;

use glam::{DVec3, Vec3};
use helio::{Camera, Renderer};
use pulsar_scene_model::drawn_view::{self, DrawnView};

use super::camera_ground::{CameraGround, GroundQueries};
use super::host_parts::RenderHostPart;
use crate::scene::{SharedScene, SpaceSync};

/// A change applied to a renderer's host parts when they are made (and to
/// the existing ones): what a test or tool sets on a plugin's part, by key
/// (a later setup with the same key replaces it).
pub type HostPartSetup = (
    &'static str,
    Arc<dyn Fn(&mut dyn RenderHostPart) + Send + Sync>,
);

/// Who owns the renderer's device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceOwner {
    /// The renderer (the standalone game's window device).
    Renderer,
    /// A host sharing it (the editor's device, under the viewport and
    /// Play-in-Editor).
    Host,
}

/// What Helio's status screen says about assigning a pipeline.
const PIPELINE_HINT: &str = "Pick a render pipeline asset in the level's World Settings.";

/// A resolution one view draws at in place of the project's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewResolution {
    Native,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl ViewResolution {
    pub const ALL: [Self; 5] = [
        Self::Native,
        Self::Quality,
        Self::Balanced,
        Self::Performance,
        Self::UltraPerformance,
    ];

    /// What a menu calls it: the share of the view's width and height drawn.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Native => "Resolution: 100%",
            Self::Quality => "Resolution: 75%",
            Self::Balanced => "Resolution: 67%",
            Self::Performance => "Resolution: 50%",
            Self::UltraPerformance => "Resolution: 33%",
        }
    }

    const fn preset(self) -> helio::TsrQuality {
        match self {
            Self::Native => helio::TsrQuality::Native,
            Self::Quality => helio::TsrQuality::Quality,
            Self::Balanced => helio::TsrQuality::Balanced,
            Self::Performance => helio::TsrQuality::Performance,
            Self::UltraPerformance => helio::TsrQuality::UltraPerformance,
        }
    }
}

/// The preset and the render scale of a view that asks for `asked`, in a
/// project with `preset` (`None`: no temporal upscaling) and `scale`. Whether
/// frames resolve temporally stays as the project has it: switching that
/// rebuilds the pipeline.
fn upscaling(
    preset: Option<helio::TsrQuality>,
    scale: f32,
    asked: Option<ViewResolution>,
) -> (Option<helio::TsrQuality>, f32) {
    match asked.map(ViewResolution::preset) {
        None => (preset, scale),
        Some(asked) => (preset.map(|_| asked), asked.render_scale()),
    }
}

/// How a [`SceneRenderer`] is built.
#[derive(Clone)]
pub struct SceneRendererOptions {
    /// Draw the editor's overlays (the editor viewport, a game launched with
    /// them).
    pub editor_mode: bool,
    pub device: DeviceOwner,
    /// The render pipeline asked for (a registered id, see
    /// [`super::pipelines`]). `None`, an id nobody registered or one that does
    /// not compile builds a renderer with no pipeline
    /// ([`super::pipelines::PipelineState`] says why): nothing is chosen for it.
    pub pipeline: Option<String>,
    /// Applied to the plugins' render-host parts when they are made
    /// (tests, tools: a plugin's settings in place of the project's).
    pub host_part_setups: Vec<HostPartSetup>,
    /// The editor's `construct` pump, run each frame before the change
    /// window closes (`crate::scene::construct_pump`). `None` for a game.
    pub construct_pump: Option<crate::scene::EditorConstructPump>,
    /// Where the render pipeline builds: see [`PipelineBuildMode`].
    pub pipeline_build: PipelineBuildMode,
    /// Where the renderer publishes the progress of the pipeline it builds: a
    /// host's handle, so it outlives a renderer replaced after a device loss.
    pub build_monitor: helio_core::shader::BuildMonitor,
}

/// Where a renderer builds its render pipeline when it is assigned or
/// swapped (the build is hundreds of milliseconds of pass construction).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PipelineBuildMode {
    /// At the call that assigns it: the next frame draws the pipeline. For a
    /// host with no loading state to show (tools, tests that read back the
    /// first frame).
    #[default]
    Blocking,
    /// Off the frame thread: frames keep drawing meanwhile, the status screen
    /// saying the pipeline is building, and the renderer swaps it in at the
    /// first frame boundary after it is done. For a game, whose loading phase
    /// must not present a long frame, and the editor viewport, whose first
    /// pipeline of a session took 12 s on the UI thread.
    Background,
}

impl SceneRendererOptions {
    /// While the pipeline builds, a player sees a bar like the loading screen's
    /// and no names of assets; whoever makes the game (`packaged` is off) sees
    /// what is built.
    pub fn for_players(self, packaged: bool) -> Self {
        use helio_core::shader::BuildPresentation;
        self.build_monitor.set_presentation(if packaged {
            BuildPresentation::Bar
        } else {
            BuildPresentation::Details
        });
        self
    }

    /// A game's renderer: no overlays unless `editor_mode`, nobody saving.
    pub fn game(device: DeviceOwner, editor_mode: bool) -> Self {
        Self {
            editor_mode,
            device,
            // The level's pipeline (World Settings).
            pipeline: super::pipelines::level_pipeline(),
            host_part_setups: Vec::new(),
            construct_pump: None,
            pipeline_build: PipelineBuildMode::Blocking,
            build_monitor: Default::default(),
        }
    }
}

/// The camera of a frame.
#[derive(Clone, Copy, Debug)]
pub struct FrameView {
    /// The eye in world space, in f64: a planet's surface is millions of
    /// metres from the origin.
    pub eye: DVec3,
    /// The authored space of a camera traversing space boundaries.
    pub coordinate_space: Option<u32>,
    /// Which scene camera this is; `None` for the host's own. A change of it
    /// is a camera cut, unless the view blends.
    pub identity: Option<crate::scene::CameraIdentity>,
    /// The cameras the view is mixed from while it blends between some.
    pub blend: crate::scene::CameraShares,
    /// The cuts game code asked for (`pulsar_scene_model::camera_cuts`). A
    /// change of it is a camera cut.
    pub cuts: u64,
    pub forward: Vec3,
    pub up: Vec3,
    /// Width over height.
    pub aspect: f32,
    pub projection: FrameProjection,
    /// Optional crop into the full output. `aspect` describes `full_size`,
    /// while the actual render target can be as small as one GPU texture.
    pub crop: Option<FrameCrop>,
}

/// One tile of a full-resolution image being rendered by `SceneRenderer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameCrop {
    pub full_size: [u32; 2],
    pub origin: [u32; 2],
    pub tile_size: [u32; 2],
}

/// A live view whose target is only a window of a wider one: as tall as the view, flush with its left or right edge,
/// with `full_width` pixels across the whole. The frame is the matching part of the wide picture
/// ([`helio::Camera::with_pixel_crop`]), so a host that shows two renderers side by side of a divider draws each
/// only where it is seen. For display views: picking and gizmos project with the target's own size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewWindow {
    pub full_width: u32,
    pub right: bool,
}

impl ViewWindow {
    /// The crop a target of this size is: all of it when it is as wide as the view.
    pub fn crop(self, width: u32, height: u32) -> FrameCrop {
        let full = self.full_width.max(width);
        FrameCrop {
            full_size: [full, height],
            origin: [if self.right { full - width } else { 0 }, 0],
            tile_size: [width, height],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FrameProjection {
    /// `fov_y` radians vertically. `near` and `far` are the camera's own clip
    /// planes; over ground that certifies planes (a voxel world) those
    /// replace them.
    Perspective { fov_y: f32, near: f32, far: f32 },
    /// Looking at the eye from both sides, `half_height` up and down
    /// ([`ortho_camera`]).
    Orthographic { half_height: f32 },
    /// A projection of the host's own: a headset eye's, off centre.
    Eye {
        projection: glam::Mat4,
        near: f32,
        far: f32,
    },
}

/// The perspective of a view with no camera of its own
/// ([`SceneRenderer::plain_lens`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlainLens {
    /// Vertical field of view, radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

/// A frame placed by [`SceneRenderer::prepare_frame`].
pub struct PreparedFrame {
    pub camera: Camera,
    /// The vertical field of view, radians, a perspective frame drew with,
    /// before any overscan widening: the view's own, or the one its optics
    /// set (`ViewFieldOfViewRegistration`). What picking and screen-space
    /// tools project with. `None` for an orthographic or XR eye frame.
    pub fov_y: Option<f32>,
    /// [`Self::fov_y`] with what set it.
    pub field_of_view: Option<super::DrawnFieldOfView>,
    /// How the view's optics bend the picture (`None`: it is straight).
    pub lens: Option<super::DrawnLens>,
    /// The problems the scene's content reports (a voxel world that does
    /// not build), when they changed this frame (an empty list: they were
    /// fixed). Already logged.
    pub new_errors: Option<Vec<String>>,
    /// The frame's turn with the scene, from its first look until it is
    /// uploaded (`crate::scene::lock`, "Turns"): [`SceneRenderer::upload`]
    /// takes it, or a game's next tick waits for the drawing too.
    pub turn: SceneTurn,
}

/// `config` with what the plugins set from the project's settings: their host
/// parts' and their features', which join whichever pipeline the level runs.
fn configure_plugins(
    config: helio::RendererConfig,
    host_parts: &mut [Box<dyn RenderHostPart>],
) -> helio::RendererConfig {
    super::render_features::configure(
        host_parts
            .iter_mut()
            .fold(config, |config, part| part.configure(config)),
    )
}

/// One line set of a running game and the vertices it last gave.
type GameLines = (
    Box<dyn super::render_features::EditorLines>,
    Vec<helio::WorldVertex>,
);

pub struct SceneRenderer {
    pub renderer: Renderer,
    /// The resolution this view asks for in place of the project's.
    pub(super) view_resolution: Option<ViewResolution>,
    /// Draws a game (not an editor's viewport): scripts ask for its view.
    draws_game: bool,
    /// The plugins' line sets for a running game ([`EditorLines::in_game`]),
    /// each with what it last gave; made with the first frame.
    game_lines: Option<Vec<GameLines>>,
    /// The project's settings, and those the graph was built from.
    project_settings: super::project_settings::GraphSettingsRecord,
    /// Whether a changed setting still waits for this renderer's rebuild.
    rebuilding: pulsar_settings::project::rendering::Rebuilding,
    scene: SharedScene,
    queue: Arc<wgpu::Queue>,
    /// The rigid-frame table last handed to the renderer (slot 0 is the
    /// world), so it is re-uploaded only when a frame moved.
    spaces: SpaceSync,
    /// What the frame reads from the scene, and the world revision it was
    /// read at: camera-only frames reuse it.
    read: Option<(u64, Arc<SceneRead>)>,
    last_errors: Vec<String>,
    /// The camera of the frame [`Self::prepare_frame`] placed.
    camera: Option<Camera>,
    /// Starts the world's dissolves ([`super::view_transition`]).
    outgoing: super::view_transition::OutgoingView,
    /// Whether the world's fade and dissolve are drawn.
    pub(super) view_transitions: bool,
    /// The object of the scene camera it looked through, if one.
    view_object: Option<pulsar_scenedb::Entity>,
    /// The cuts between the cameras of its frames.
    shots: crate::scene::Shots,
    /// Where that camera was and what it saw, for ranking loads and texture
    /// uploads ([`crate::scene::set_asset_view`]).
    asset_view: Option<pulsar_scenedb::AssetViewer>,
    /// The ground under cameras, as the scene's content reports it.
    ground: GroundQueries,
    /// The plugins' per-renderer state (`RenderHostPartRegistration`).
    host_parts: Vec<Box<dyn RenderHostPart>>,
    /// The video-memory owner of each of `host_parts` (`helio_core::vram`).
    host_part_owners: Vec<&'static str>,
    /// What the graph was built from: a registered pipeline, or why none runs.
    pipeline: super::pipelines::PipelineState,
    pipeline_build: PipelineBuildMode,
    /// Whether the outcome of [`Self::pipeline`] was reported ([`Self::follow_pipeline`]).
    pipeline_reported: bool,
    /// What the host publishes for this view's passes besides the scene's
    /// payloads ([`Self::set_view_payload`]).
    view_payloads: Vec<(&'static str, super::ViewPayload)>,
    /// The post-process baseline last published, and whether this host shows
    /// bloom ([`Self::show_bloom`]).
    post_baseline: Option<crate::scene::PostBaseline>,
    bloom_shown: bool,
    display_headroom: f32,
    /// The editor's construct pump ([`SceneRendererOptions::construct_pump`]).
    construct_pump: Option<crate::scene::EditorConstructPump>,
    /// The last GPU timings read, and the (renderer, GPU frame) already
    /// published to the profiler (`Self::report_gpu_passes`).
    gpu_profile: super::core::GpuProfilerData,
    gpu_reported: Option<(u64, u64)>,
    /// The device the renderer draws on, for its clock's calibration.
    gpu_device: Arc<wgpu::Device>,
    /// The frames submitted while recording, until their GPU timings arrive.
    gpu_submits: super::gpu_trace_calibrated::SubmittedFrames,
    /// The profiler frame stream this renderer's work is part of
    /// ([`Self::set_profiler_stream`]).
    profiler_stream: Option<String>,
    /// Which view this renderer draws, in profiler recordings ([`Self::set_profiler_view`]).
    profiler_view: Option<String>,
    /// Whether the newest frame ran with GPU pass stepping
    /// (`gpu_pass_stepping`), see [`Self::pass_stepping`].
    pass_stepping: bool,
    /// Pass stepping for the first frames after a device loss
    /// ([`Self::step_after_device_loss`]).
    loss_stepping: LossStepping,
}

/// How many drawn frames a renderer rebuilt after a device loss runs with GPU
/// pass stepping: past the first-frame builds and bakes, where the editor's
/// losses have been (#2142).
const DEVICE_LOSS_STEPPING_FRAMES: u32 = 120;

/// The breadcrumbs of a device loss. A lost device says nothing about which
/// pass it was running, and a frame's passes go to the GPU in one submission,
/// so the replacement's first frames are submitted pass by pass: one that
/// hangs is named in the log (`GPU pass stepping: ...`).
#[derive(Default)]
struct LossStepping {
    frames_left: u32,
}

impl LossStepping {
    fn arm(&mut self) {
        self.frames_left = DEVICE_LOSS_STEPPING_FRAMES;
    }

    /// Whether this frame steps its passes. `setting` is the user's
    /// `gpu_pass_stepping`; only a frame that `draws` the pipeline counts.
    fn frame(&mut self, setting: bool, draws: bool) -> bool {
        let after_loss = self.frames_left > 0;
        if after_loss && draws {
            self.frames_left -= 1;
        }
        setting || after_loss
    }
}

impl SceneRenderer {
    pub fn camera_traversal_enabled(&self) -> bool {
        self.spaces.camera_traversal_enabled()
    }

    /// Travel through coordinate-space connections supplied by the scene's plugins.
    pub fn traverse_camera(
        &self,
        start: DVec3,
        end: DVec3,
        space: u32,
    ) -> Option<(DVec3, glam::DQuat, u32)> {
        self.spaces.traverse_camera(start, end, space)
    }

    /// A renderer over `scene` with the project's settings. SceneDB's GPU
    /// mirror is attached first (idempotent: renderers on one scene share
    /// it, and on a new device it moves there); Helio's derivations make the
    /// drawn rows from it on the GPU.
    pub fn new(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        scene: &SharedScene,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        options: SceneRendererOptions,
    ) -> Self {
        // What building the renderer allocates (its scene derivations, before
        // they run under their own names) is Helio's (`helio_core::vram`); the
        // host parts open their own owners below.
        let _vram_owner = helio_core::vram::helio();
        // The derivations below make pipelines before the renderer has a graph
        // to keep the driver cache loaded.
        let _driver_cache = helio_core::graph::DriverCacheHold::new(&device);
        // What the graph is built from, to notice a later change.
        let project_settings = super::project_settings::GraphSettingsRecord::new();
        // Every renderer setting comes from the project, through Helio's
        // description of them.
        let settings = super::project_settings::renderer();
        let (host_part_owners, mut host_parts): (Vec<_>, Vec<_>) =
            super::host_parts::new_parts().into_iter().unzip();
        for part in &mut host_parts {
            for (_, setup) in &options.host_part_setups {
                setup(part.as_mut());
            }
        }
        let config = super::project_settings::renderer_config(width, height, format, &settings);
        let config = configure_plugins(config, &mut host_parts);

        let clock_device = Arc::clone(&device);
        let scene_db = crate::scene::ensure_gpu_mirror(
            &mut scene.write_traced(),
            device.clone(),
            queue.clone(),
        );
        let spaces = SpaceSync::default();
        let mut builder = helio::RendererBuilder::new(config, scene_db.clone())
            .with_editor_mode(options.editor_mode)
            // Parent-relative transforms become world-space first, under the
            // same key, so the joins below read them unchanged.
            .with_scene_derivation(crate::scene::hierarchy_resolve(&device))
            // Every plugin's object join (the meshes', the lights'): the
            // authored rows joined on the GPU.
            .with_scene_derivation(crate::scene::scene_join(&device, options.editor_mode));
        // The plugins' host parts' derivations (the meshes' virtual
        // geometry and authored LOD), between the object and row joins.
        for (part, owner) in host_parts.iter_mut().zip(&host_part_owners) {
            let _vram_owner = helio_core::vram::root_scope(*owner);
            for derivation in part.derivations(&device, &scene_db) {
                builder = builder.with_scene_derivation(derivation);
            }
        }
        let mut builder = builder.with_scene_derivation(crate::scene::environment_join(&device));
        // What the plugins' space producers project each frame (`spaces`).
        for derivation in spaces.derivations(&device) {
            builder = builder.with_scene_derivation(derivation);
        }
        let mut builder = builder
            // No default ambient: all illumination comes from the scene.
            .with_feature(helio::AmbientLight {
                color: [0.0; 3],
                intensity: 0.0,
            });
        if options.device == DeviceOwner::Host {
            builder = builder.with_external_device();
        }
        // The renderer is built with no pipeline; the level's is assigned below.
        // There is no default: none, a missing or an invalid one shows Helio's
        // status screen with the reason.
        let mut renderer = builder.with_status_hint(PIPELINE_HINT).build(
            device,
            queue.clone(),
            width,
            height,
            format,
        );
        // A host that shows a loading state for pipelines shows it for a
        // rebuild from a changed configuration too, instead of holding the
        // frame.
        renderer.set_blocking_builds(options.pipeline_build == PipelineBuildMode::Blocking);
        renderer.set_build_monitor(options.build_monitor.clone());
        let mut this = Self {
            renderer,
            draws_game: !options.editor_mode,
            game_lines: None,
            project_settings,
            rebuilding: Default::default(),
            scene: scene.clone(),
            queue,
            spaces,
            read: None,
            last_errors: Vec::new(),
            camera: None,
            outgoing: Default::default(),
            view_transitions: true,
            view_resolution: None,
            view_object: None,
            shots: Default::default(),
            asset_view: None,
            ground: GroundQueries::default(),
            host_parts,
            host_part_owners,
            pipeline: super::pipelines::PipelineState::Unassigned,
            pipeline_reported: true,
            pipeline_build: options.pipeline_build,
            view_payloads: Vec::new(),
            post_baseline: None,
            bloom_shown: true,
            display_headroom: 1.0,
            construct_pump: options.construct_pump.clone(),
            gpu_profile: super::core::GpuProfilerData::default(),
            gpu_reported: None,
            gpu_device: Arc::clone(&clock_device),
            gpu_submits: Default::default(),
            profiler_view: None,
            profiler_stream: None,
            pass_stepping: false,
            loss_stepping: Default::default(),
        };
        this.set_pipeline_state(super::pipelines::pipeline_state(
            options.pipeline.as_deref(),
        ));
        this
    }

    /// Rebuilds the graph when a project setting it is built from changed.
    /// [`Self::prepare_frame`] does it, so every host follows the settings; a
    /// host that must build outside a lock of its own calls it before that.
    pub(super) fn follow_graph_settings(&mut self) {
        if let Some(reasons) = self.project_settings.take_rebuild() {
            tracing::info!(
                ?reasons,
                "Rebuilding the render graph because graph-affecting project settings changed"
            );
            self.apply_graph_settings();
        }
    }

    /// Takes the project's settings as they are now, for those the graph is
    /// built from. The renderer, its host parts, its scene derivations and the
    /// loaded content stay; where the graph builds, and whether the one that
    /// renders draws on meanwhile, is the host's [`PipelineBuildMode`].
    fn apply_graph_settings(&mut self) {
        let _vram_owner = helio_core::vram::helio();
        let settings = super::project_settings::renderer();
        let config = super::project_settings::configure(self.renderer.renderer_config(), &settings);
        let config = configure_plugins(config, &mut self.host_parts);
        self.renderer.reconfigure(config);
        // Reported again when built, so the host parts hear of the new graph.
        self.pipeline_reported = false;
    }

    /// Runs the pipeline `state` names: the renderer builds it off the frame
    /// thread (the frame keeps drawing, the status screen saying it is
    /// loading) and swaps it in at the first frame boundary after it is done,
    /// or Helio's status screen shows why none runs. Nothing is substituted for
    /// a pipeline that is missing or does not build.
    pub fn set_pipeline_state(&mut self, state: super::pipelines::PipelineState) {
        use super::pipelines;
        match &state {
            pipelines::PipelineState::Assigned { id, .. } => {
                match pipelines::create_pipeline(Some(id)) {
                    Some(graph) => self
                        .renderer
                        .set_pipeline(Some(helio::NamedPipeline::boxed(id.clone(), graph))),
                    None => self.renderer.fail_pipeline(
                        id.clone(),
                        helio::PipelineFailure::new(format!(
                            "Render pipeline `{id}` is no longer registered"
                        )),
                    ),
                }
            }
            pipelines::PipelineState::Awaited | pipelines::PipelineState::Unassigned => {
                self.renderer.set_pipeline(None)
            }
            missing => {
                if let Some((id, failure)) = missing.failure() {
                    self.renderer.fail_pipeline(id, failure);
                }
            }
        }
        // The renderer builds the pipeline off the frame thread at its next frame
        // boundary; [`Self::follow_pipeline`] reports how it went.
        self.pipeline = state;
        self.pipeline_reported = false;
        if self.pipeline_build == PipelineBuildMode::Blocking {
            self.renderer.apply_pending_pipeline();
            self.follow_pipeline();
        }
    }

    /// Run the pipeline the game's loaded level asks for
    /// (`pipelines::set_level_pipeline`) when it differs from the one running:
    /// a game's host calls it when its level changes. The same pipeline is
    /// not built again.
    pub fn follow_level_pipeline(&mut self) {
        use super::pipelines;
        let state = pipelines::pipeline_state(pipelines::level_pipeline().as_deref());
        if state != self.pipeline {
            tracing::info!(pipeline = ?state.id(), "Switching the game's render pipeline");
            self.set_pipeline_state(state);
        }
    }

    /// Reports how the pipeline change [`Self::set_pipeline_state`] asked for
    /// went, once, when the renderer is done with it: the state could not run
    /// (said as the reason), the pipeline did not build, or it did (the host
    /// parts hear it). Called each frame, it does nothing while the pipeline
    /// builds.
    fn follow_pipeline(&mut self) {
        if self.pipeline_reported || self.renderer.pipeline_change_pending() {
            return;
        }
        self.pipeline_reported = true;
        match (self.pipeline.reason(), self.renderer.pipeline_status()) {
            (Some(reason), _) => tracing::error!("{reason}; the renderer runs no pipeline"),
            (None, helio::PipelineStatus::Invalid { id, reason, .. }) => {
                tracing::error!("Render pipeline `{id}` does not build: {reason}")
            }
            (None, _) if self.pipeline == super::pipelines::PipelineState::Awaited => {}
            (None, _) => {
                for part in &mut self.host_parts {
                    part.pipeline_installed();
                }
            }
        }
    }

    /// Publish `payload` for this view's passes under a feature's payload
    /// contract key, every frame until replaced (`None` withdraws it):
    /// editor-only data a plugin's overlay draws, beside what the scene
    /// publishes.
    ///
    /// Whether the viewport's content changed: withdrawing what was never
    /// published, or publishing the very payload already shown, changes
    /// nothing and must not wake the frame policy (an overlay that is hidden
    /// withdraws its payloads on every UI frame).
    pub fn set_view_payload(
        &mut self,
        key: &'static str,
        payload: Option<super::ViewPayload>,
    ) -> bool {
        let shown = self
            .view_payloads
            .iter()
            .find(|(existing, _)| *existing == key)
            .map(|(_, payload)| payload.clone());
        let changed = match (&shown, &payload) {
            (None, None) => false,
            (Some(shown), Some(payload)) => !std::sync::Arc::ptr_eq(shown, payload),
            _ => true,
        };
        self.view_payloads.retain(|(existing, _)| *existing != key);
        if let Some(payload) = payload {
            self.view_payloads.push((key, payload));
        }
        changed
    }

    /// Whether this view shows bloom where the project enables it (it does
    /// unless told otherwise: the editor's Bloom toggle).
    pub fn show_bloom(&mut self, shown: bool) {
        self.bloom_shown = shown;
    }

    /// How far above white the display this view is shown on goes, for a host
    /// whose target holds that light (`helio::HDR_TARGET`); 1 otherwise.
    pub fn set_display_headroom(&mut self, headroom: f32) {
        self.display_headroom = headroom;
    }

    /// Keep the post-process baseline in step with the project's graphics
    /// settings ([`crate::scene::PostBaseline`]), published as the frame's
    /// `helio_pass_postprocess::POST_BASELINE`; nothing is written into the
    /// scene. Every frame does it; returns whether it changed, for a host
    /// that asks before deciding whether to draw one.
    pub fn sync_post_baseline(&mut self) -> bool {
        let desired = crate::scene::PostBaseline {
            display_headroom: self.display_headroom,
            ..crate::scene::PostBaseline::from_project_settings(self.bloom_shown)
        };
        if self.post_baseline == Some(desired) {
            return false;
        }
        self.set_view_payload(
            helio_pass_postprocess::POST_BASELINE.key(),
            Some(Arc::new(desired.settings())),
        );
        self.post_baseline = Some(desired);
        tracing::info!(
            bloom = desired.bloom_enabled,
            intensity = desired.bloom_intensity,
            display_headroom = desired.display_headroom,
            "Post-process baseline updated"
        );
        true
    }

    /// The post-process baseline published last.
    pub fn post_baseline(&self) -> Option<helio_pass_postprocess::PostProcessSettings> {
        self.post_baseline.map(|baseline| baseline.settings())
    }

    /// What the renderer was told to run; [`PipelineState::reason`] says why
    /// none does. Whether the pipeline built is `renderer.pipeline_status()`.
    ///
    /// [`PipelineState::reason`]: super::pipelines::PipelineState::reason
    pub fn pipeline(&self) -> &super::pipelines::PipelineState {
        &self.pipeline
    }

    /// This renderer's host part of type `T` (a plugin's), if one was made.
    pub fn host_part<T: RenderHostPart>(&self) -> Option<&T> {
        self.host_parts
            .iter()
            .find_map(|part| part.as_any().downcast_ref::<T>())
    }

    /// This renderer's host part of type `T` (a plugin's), if one was made.
    pub fn host_part_mut<T: RenderHostPart>(&mut self) -> Option<&mut T> {
        self.host_parts
            .iter_mut()
            .find_map(|part| part.as_any_mut().downcast_mut::<T>())
    }

    /// Apply `setup` to every host part now.
    pub fn set_up_host_parts(&mut self, setup: &(dyn Fn(&mut dyn RenderHostPart) + Send + Sync)) {
        for part in &mut self.host_parts {
            setup(part.as_mut());
        }
    }

    /// Whether the renderer or the scene's content needs more frames to
    /// finish what it shows (content streaming in or building, a request
    /// the renderer answers a few frames later).
    pub fn needs_frame(&self) -> bool {
        self.content_settling()
            || self.renderer.needs_frame()
            || self.project_settings.needs_frame()
            // Tiles on their way from the loader thread.
            || helio_textures::texture_tiles::loading()
            // Textures that arrived coarse and still grow.
            || crate::scene::textures_settling(&self.scene.read_traced())
    }

    /// What keeps the last drawn frame from showing the scene whole: whether the
    /// pipeline is still building (a pipeline that is missing or does not
    /// build is not), and whether the renderer, its shaders or the scene's
    /// content still finish what they show.
    pub fn picture_pending(&self) -> (bool, bool) {
        let is_building = self.renderer.pipeline_change_pending()
            || matches!(
                self.renderer.pipeline_status(),
                helio::PipelineStatus::Building { .. }
            );
        let is_settling = helio_core::compile::in_flight() > 0 || self.needs_frame();
        (is_building, is_settling)
    }

    /// Whether the scene's content said it is still settling (a world
    /// building, requests waiting on the renderer): its scene subsystems
    /// need steps to take what finished.
    pub fn content_settling(&self) -> bool {
        pulsar_world_registry::scene_settling(&self.scene.read_traced().world)
    }

    /// The renderer's diagnostics lines (`PULSAR_SCENE_STATS`).
    pub fn diagnostics(&self) -> Vec<String> {
        self.renderer.diagnostics()
    }

    /// Whether the pipeline built, and why the last shader edit was
    /// rejected (if it was): what the Problems panel reports.
    pub fn health(&self) -> (helio::PipelineStatus, Option<String>) {
        // A browser has no shader files to edit: Helio leaves hot reload out.
        #[cfg(not(target_arch = "wasm32"))]
        let rejected_edit = self.renderer.shader_reload_status().last_error;
        #[cfg(target_arch = "wasm32")]
        let rejected_edit = None;
        (self.renderer.pipeline_status().clone(), rejected_edit)
    }

    /// Whether the newest frame ran with GPU pass stepping on: every pass
    /// submitted on its own and waited for, so the frame is much slower than
    /// its passes' times add up to. What the Problems panel and the viewport
    /// stats report while the setting is left on.
    pub fn pass_stepping(&self) -> bool {
        self.pass_stepping
    }

    /// Draws the first frames with GPU pass stepping whatever the setting
    /// says, for a renderer replacing one whose device was lost: a pass that
    /// hangs again is then named in the log. Those frames are slow.
    pub fn step_after_device_loss(&mut self) {
        tracing::warn!(
            "The GPU device was lost: drawing the next {DEVICE_LOSS_STEPPING_FRAMES} frames pass \
             by pass (slowly), so a pass that hangs is named in the log"
        );
        self.loss_stepping.arm();
    }

    /// Advance `scene` (this renderer's) a frame: SceneDB steps the
    /// subsystems plugins added to every scene. The GPU mirror is not flushed
    /// here: [`Self::upload`] (which [`Self::render`] runs) does that, under a
    /// shared lock, so call one of them after this.
    pub fn step_scene(&mut self, scene: &mut pulsar_scenedb::SceneDb) {
        profiling::profile_scope!("helio_scene_store_step");
        // Not `SceneDb::step`: that also flushes the GPU mirror, with the
        // caller's exclusive lock held. `upload` flushes it under a shared one.
        crate::scene::step_subsystems(scene);
    }

    /// What the frame reads from the scene, read once per world revision.
    fn scene_read(&mut self) -> Arc<SceneRead> {
        let store = self.scene.read_traced();
        let revision = store.world.revision();
        match &self.read {
            Some((read_at, read)) if *read_at == revision => read.clone(),
            _ => {
                let read = Arc::new(SceneRead::of(&store.world, &self.host_parts));
                self.read = Some((revision, read.clone()));
                read
            }
        }
    }

    /// The ground under `eye`, as the scene's content reports it
    /// ([`super::camera_ground`]): a camera's local vertical and altitude.
    pub fn camera_ground(&mut self, eye: DVec3) -> CameraGround {
        if !self.ground.reports(&self.scene.read_traced().world) {
            return CameraGround::default();
        }
        let mut scene = self.scene.write_traced();
        self.ground.ground(&mut scene.world, eye)
    }

    /// Where a camera at `eye` should be instead when `eye` is inside solid
    /// ground: just above it.
    pub fn lift_out_of_ground(&mut self, eye: DVec3) -> Option<DVec3> {
        if !self.ground.reports(&self.scene.read_traced().world) {
            return None;
        }
        let mut scene = self.scene.write_traced();
        self.ground.lift_out_of_ground(&mut scene.world, eye)
    }

    /// The lens of a view with no camera of its own, the editor's viewport and
    /// a game's free camera alike, so that both show a level the same way. The
    /// field of view is the project setting `rendering.camera_fov_y_degrees`
    /// (live, default 45).
    pub fn plain_lens(&mut self) -> PlainLens {
        PlainLens {
            fov_y: (self
                .project_settings
                .load()
                .renderer
                .number("camera_fov_y_degrees") as f32)
                .to_radians(),
            near: 0.1,
            far: 10_000.0,
        }
    }

    /// The setting the plugins' optics replace in the view of the last
    /// frame, which drew with `drawn` (see `view_field_of_view_override`).
    pub fn field_of_view_override(
        &self,
        drawn: super::DrawnFieldOfView,
    ) -> Option<pulsar_settings::overrides::SettingOverride> {
        // The view's own field of view overrides nothing: no scene read.
        drawn.set_by?;
        let view = super::render_features::ViewCamera {
            view_id: self.camera.as_ref()?.view_id,
            object: self.view_object,
            // Which optics drive a view does not follow its shape or place.
            aspect: 1.0,
            eye: glam::DVec3::ZERO,
            forward: glam::Vec3::NEG_Z,
            shares: Default::default(),
        };
        let store = self.scene.read_traced();
        super::render_features::view_field_of_view_override(&store.world, &view, drawn)
    }

    /// Take this frame's turn with the scene (`crate::scene::lock`, "Turns"):
    /// before the first look at it, the step included. Let go of it once
    /// [`Self::prepare_frame`] returned, which has taken it for the rest.
    #[track_caller]
    pub fn begin_frame(&self) -> SceneTurn {
        self.scene.turn()
    }

    /// Hand the renderer the lines the running game shows of itself, when
    /// one of the sets changed. They stay until the next change.
    fn draw_game_lines(&mut self) {
        let store = self.scene.read_traced();
        let sets = self.game_lines.get_or_insert_with(|| {
            super::render_features::editor_lines(&store.world)
                .into_iter()
                .filter(|(_, set)| set.in_game())
                .map(|(_, set)| (set, Vec::new()))
                .collect()
        });
        let mut changed = false;
        for (set, lines) in sets.iter_mut() {
            if let Some(new) = set.poll(&store.world) {
                *lines = new;
                changed = true;
            }
        }
        if !changed {
            return;
        }
        self.renderer.debug_clear();
        self.renderer.debug_batch(|batch| {
            for (_, lines) in sets.iter() {
                for pair in lines.chunks_exact(2) {
                    batch.line(pair[0].position, pair[1].position, pair[0].color);
                }
            }
        });
    }

    /// Place this frame's camera and hand the renderer what the scene's
    /// content publishes. `size` is the frame's in pixels. The frame has its
    /// turn with the scene from here on, or since [`Self::begin_frame`].
    pub fn prepare_frame(&mut self, view: &FrameView, size: [u32; 2]) -> PreparedFrame {
        profiling::profile_scope!("helio_frame_prepare");
        {
            profiling::profile_scope!("helio_follow_pipeline");
            self.follow_pipeline();
        }
        self.follow_graph_settings();
        let turn = self.begin_frame();
        // The plugins' per-renderer state (the virtual-geometry assets the
        // scene asks for, built and streamed).
        for (part, owner) in self.host_parts.iter_mut().zip(&self.host_part_owners) {
            let _vram_owner = helio_core::vram::root_scope(*owner);
            // One scope a part, named by its video-memory owner.
            let _part_scope = profiling::ProfileScope::new_static(owner);
            part.prepare_frame(&self.scene);
        }
        if self.draws_game {
            self.draw_game_lines();
        }
        let read = {
            profiling::profile_scope!("helio_scene_read");
            self.scene_read()
        };
        // The CPU payloads the scene's content publishes for the features
        // (a voxel world's volumes), by contract key.
        let published = {
            profiling::profile_scope!("helio_scene_payloads");
            let store = self.scene.read_traced();
            pulsar_world_registry::scene_payloads(&store.world)
        };
        let mut payloads = helio_core::ScenePayloads::default();
        for (key, payload) in published.payloads {
            payloads.insert_any(key, payload);
        }
        self.sync_post_baseline();
        for (key, payload) in &self.view_payloads {
            payloads.insert_any(key, payload.clone());
        }
        // The world's fade and dissolve. The first frame of a dissolve draws
        // the view shown before.
        let transition = if self.view_transitions {
            pulsar_scene_model::view_transition::view_transition(&self.scene.read_traced().world)
        } else {
            Default::default()
        };
        let (view, transition) = self.outgoing.frame(transition, *view);
        let view = &view;
        if transition.fade > 0.0 || transition.dissolve > 0.0 {
            payloads.insert_any(
                helio_frame_api::view::VIEW_TRANSITION.key(),
                std::sync::Arc::new(transition),
            );
        }

        // The live settings: the TSR preset, the render scale while TSR is off
        // (the renderer decides which applies) and the pass-by-pass
        // diagnostic. Each setter acts only on a change.
        let project_settings = self.project_settings.load_for_frame();
        let settings = &project_settings.renderer;
        {
            profiling::profile_scope!("helio_apply_render_settings");
            let (quality, scale) = upscaling(
                helio::TsrQuality::of(settings),
                settings.number("render_scale") as f32,
                self.view_resolution,
            );
            self.renderer.set_render_scale(scale);
            self.renderer.set_tsr_quality(quality);
            self.pass_stepping = settings.bool("gpu_pass_stepping");
            let draws = self.renderer.pipeline_status().is_ready();
            let step = self.loss_stepping.frame(self.pass_stepping, draws);
            self.renderer.set_pass_stepping(step);
            self.renderer.set_cpu_options(helio::CpuOptions {
                encode_workers: settings.number("encode_workers") as usize,
                finish_segment_budget: std::time::Duration::from_micros(
                    settings.number("finish_segment_budget_us") as u64,
                ),
                split_submissions: settings.bool("split_gpu_submissions"),
            });
            self.renderer.set_upscale_options(helio::UpscaleOptions {
                texture_sharpening: settings.number("upscale_texture_sharpening") as f32,
                history_frames: settings.number("upscale_history_frames") as f32,
                moving_history_frames: settings.number("upscale_moving_history_frames") as f32,
                filter_sigma: settings.number("upscale_filter_width") as f32,
                sharpening: settings.number("upscale_sharpening") as f32,
            });
            // The first build of a pipeline shows its own status instead.
            let drawing = self.renderer.pipeline_status().is_ready();
            self.rebuilding
                .set(drawing && self.renderer.pipeline_change_pending());
        }

        // Every frame is camera-relative: its world origin follows the eye
        // (Helio's `Renderer::origin_for`), and the rows the joins derive are
        // relative to it. Voxel coordinates stay global.
        let origin = self.renderer.origin_for(view.eye);
        let mut camera = match view.projection {
            FrameProjection::Perspective { fov_y, near, far } => {
                // The planes the scene's ground certifies (a voxel world's
                // empty space around the eye): they say nothing about other
                // content (authored meshes), whose close plane is kept.
                let certified = {
                    profiling::profile_scope!("helio_ground_clip_range");
                    // The write lock only when some content has planes to give.
                    let reports = self.ground.reports(&self.scene.read_traced().world);
                    reports
                        .then(|| {
                            let mut scene = self.scene.write_traced();
                            self.ground.clip_range(&mut scene.world, view.eye)
                        })
                        .flatten()
                };
                let (near, far) = match certified {
                    Some((ground_near, far)) if read.keeps_near_plane => {
                        (ground_near.min(near), far)
                    }
                    Some(range) => range,
                    None => (near, far),
                };
                Camera::perspective_look_to(
                    view.eye,
                    view.forward,
                    view.up,
                    fov_y,
                    view.aspect,
                    near,
                    far,
                )
            }
            FrameProjection::Orthographic { half_height } => {
                ortho_camera(view.eye, view.forward, view.up, view.aspect, half_height)
            }
            FrameProjection::Eye {
                projection,
                near,
                far,
            } => Camera::new(
                view.eye,
                glam::camera::rh::view::look_to_mat4(Vec3::ZERO, view.forward.normalize(), view.up),
                projection,
                near,
                far,
            ),
        };
        // The world is not separate content: the ships in it are seen too.
        camera.coordinate_space = view.coordinate_space.filter(|space| *space != 0);
        // To the renderer's history a camera is its shot: a blend that arrives
        // at another camera is no cut.
        let shot = self
            .shots
            .follow(view.identity, !view.blend.is_empty(), view.cuts);
        camera.identity = Some([shot, 0]);
        // What the plugins match to this view: the camera's own object first.
        let view_camera = super::render_features::ViewCamera {
            view_id: camera.view_id,
            object: view.identity.map(|identity| identity.object),
            aspect: view.aspect,
            eye: view.eye,
            forward: view.forward,
            shares: view.blend,
        };
        self.view_object = view_camera.object;
        super::render_features::view_selections(
            &self.scene.read_traced().world,
            &view_camera,
            &mut payloads,
        );
        // A perspective view whose optics set its field of view (a lens: the
        // field of view of its focal length on its sensor) renders that one,
        // as a physical camera would (`ViewFieldOfViewRegistration`).
        let field_of_view = match view.projection {
            FrameProjection::Perspective { fov_y, .. } => {
                let optics = {
                    profiling::profile_scope!("helio_view_field_of_view");
                    let scene = self.scene.read_traced();
                    let optics_of = |object| {
                        let camera = super::render_features::ViewCamera {
                            object,
                            ..view_camera
                        };
                        super::render_features::view_optics_field_of_view(&scene.world, &camera)
                    };
                    let nearest = optics_of(view_camera.object);
                    if view.blend.is_empty() {
                        nearest
                    } else {
                        // Between cameras, also between their optics.
                        let radians = view.blend.with_optics(fov_y, |object| {
                            optics_of(object).map(|optics| optics.radians)
                        });
                        (radians != fov_y).then_some(super::DrawnFieldOfView {
                            radians,
                            set_by: nearest.and_then(|optics| optics.set_by),
                        })
                    }
                };
                if let Some(optics) = optics {
                    camera.proj =
                        helio_core::depth::perspective(optics.radians, view.aspect, camera.near);
                }
                Some(optics.unwrap_or(super::DrawnFieldOfView {
                    radians: fov_y,
                    set_by: None,
                }))
            }
            FrameProjection::Orthographic { .. } | FrameProjection::Eye { .. } => None,
        };
        let fov_y = field_of_view.map(|drawn| drawn.radians);
        self.publish_view(&camera, view, size);
        // A view that maps past the frame (a fisheye or barrel-distorted
        // lens) needs a wider render than the frame, which it then crops
        // back; whatever owns the camera's optics says how much
        // (`ViewOverscanRegistration`).
        let (overscan, lens) = {
            profiling::profile_scope!("helio_view_overscan");
            let world = &self.scene.read_traced().world;
            let overscan = super::render_features::view_overscan(world, &view_camera);
            let map = super::render_features::view_ray_map(world, &view_camera);
            (overscan, map.map(|map| super::DrawnLens { map, overscan }))
        };
        let camera = camera.with_overscan(overscan);
        let camera = view.crop.map_or(camera.clone(), |crop| {
            camera.with_pixel_crop(crop.full_size, crop.origin, crop.tile_size)
        });
        // Rigid frames: one matrix each, relative to the same origin. Their
        // members' rows never change when a frame moves; this table does.
        // Producers publish what their passes read about the frame (the
        // portals' openings; each pass culls what its own view sees).
        {
            profiling::profile_scope!("helio_coordinate_spaces_sync");
            self.spaces
                .sync(&self.scene, origin, &mut self.renderer, &mut payloads);
        }
        // Which way is up where the view is, for what comes from above.
        {
            let gravity = pulsar_gravity::Gravity {
                wells: pulsar_gravity::wells(&self.scene.read_traced().world),
                ..Default::default()
            };
            if let Some(up) = gravity.up(view.eye) {
                payloads.insert(&helio_frame_api::shelter::UP, Arc::new(up));
            }
        }
        self.renderer.set_scene_payloads(payloads);

        let errors = published.problems;
        let new_errors = (errors != self.last_errors).then(|| {
            for error in &errors {
                tracing::warn!("Scene: {error}");
            }
            self.last_errors = errors.clone();
            errors
        });
        self.asset_view = Some(pulsar_scenedb::AssetViewer {
            eye: view.eye.to_array(),
            forward: view.forward.normalize_or_zero().to_array(),
            tan_half_fov: match view.projection {
                FrameProjection::Perspective {
                    fov_y: authored, ..
                } => {
                    let up = (fov_y.unwrap_or(authored) * 0.5).tan();
                    [up * view.aspect, up]
                }
                // An orthographic view sees a slab, not a cone: ranking by
                // distance alone is right for it.
                FrameProjection::Orthographic { .. } => [f32::INFINITY; 2],
                // The wider side of the off-centre cone each way.
                FrameProjection::Eye { projection, .. } => {
                    let side = |scale: f32, shift: f32| (1.0 + shift.abs()) / scale.abs();
                    [
                        side(projection.x_axis.x, projection.z_axis.x),
                        side(projection.y_axis.y, projection.z_axis.y),
                    ]
                }
            },
        });
        self.camera = Some(camera.clone());
        PreparedFrame {
            camera,
            fov_y,
            field_of_view,
            lens,
            new_errors,
            turn,
        }
    }

    /// Tell the host parts, and a game's scripts, where the picture shows the
    /// points of the world. `camera` is the frame's before its overscan.
    fn publish_view(&mut self, camera: &Camera, view: &FrameView, size: [u32; 2]) {
        let drawn = match &view.crop {
            Some(crop) => drawn_view_of(
                &camera
                    .clone()
                    .with_pixel_crop(crop.full_size, crop.origin, crop.tile_size),
                size,
            ),
            None => drawn_view_of(camera, size),
        };
        for part in &mut self.host_parts {
            part.set_view(&drawn);
        }
        // The game's own picture: not an editor's viewport, a part of a
        // picture, or one eye of a headset.
        let whole = view.crop.is_none() && !matches!(view.projection, FrameProjection::Eye { .. });
        if self.draws_game && whole {
            let placed = drawn_view::publish(&self.scene.read_traced().world, drawn);
            if !placed {
                let mut scene = self.scene.write_traced();
                drawn_view::prepare(&mut scene.world);
                drawn_view::publish(&scene.world, drawn);
            }
        }
    }

    /// Bring the GPU up to date with the scene: bind the assets that
    /// finished loading, flush the GPU mirror and close the frame's change
    /// window. [`Self::render`] does it first. `turn` ([`PreparedFrame::turn`])
    /// ends after the last read of the scene, before the work that reads none.
    pub fn upload(&mut self, turn: SceneTurn) {
        self.upload_scene();
        drop(turn);
        self.finish_publishing();
    }

    /// The part of [`Self::upload`] that reads the scene, in the turn of the
    /// frame that calls it. [`Self::draw_uploaded`] does the rest.
    pub fn upload_scene(&mut self) {
        // Loads start nearest the viewer first (the previous frame's camera).
        if let Some(view) = self.asset_view {
            crate::scene::set_asset_view(&self.scene, view);
        } else if let Some(camera) = &self.camera {
            crate::scene::set_asset_focus(&self.scene, camera.eye.to_array());
        }
        crate::scene::pump_assets(&self.scene);
        // The editor's `construct`s for what this frame wrote, before the
        // change window closes below (`scene::construct_pump`).
        if let Some(pump) = &self.construct_pump {
            pump.pump(&self.scene);
        }
        // Objects hidden, shown or moved in the tree since the last frame:
        // mark what that leaves hidden, so the flush carries it. The write
        // lock is taken only when there is something to mark.
        if pulsar_scene_model::shown::unpublished(&self.scene.read_traced().world) {
            pulsar_scene_model::shown::publish(&mut self.scene.write_traced().world);
        }
        // The frame's one flush: everything written since the last one (the
        // step, a gizmo drag, a script, a tool) reaches the GPU before the
        // frame reads it.
        profiling::profile_scope!("helio_flush_gpu_mirror");
        {
            let store = self.scene.read_traced();
            let (world, camera) = (&store.world, self.camera.as_ref());
            let looking = self.host_parts.iter_mut().zip(&self.host_part_owners);
            let looking = looking.filter(|(part, _)| part.looks());
            // Reading who is where takes as long as sending it.
            let flushed = rayon::in_place_scope(|beside| {
                for (part, owner) in looking {
                    beside.spawn(move |_| {
                        let _part = profiling::ProfileScope::new_static(owner);
                        part.look(world, camera);
                    });
                }
                world.flush_gpu_mirror(&self.queue)
            });
            if let Some(flushed) = flushed {
                use crate::scene::lock::record_counter;
                record_counter("GPU mirror flush ranges", f64::from(flushed.ranges), "");
                record_counter("GPU mirror flush", flushed.bytes as f64 / 1024.0, "KiB");
            }
        }
        crate::scene::lock::publish_counters();
        // What the plugins publish from the uploaded scene (the meshes'
        // ray-traced scene).
        profiling::profile_scope!("helio_publish_host_parts");
        // Host work a frame that never drew left behind goes first.
        self.renderer.flush_host_work();
        for (part, owner) in self.host_parts.iter_mut().zip(&self.host_part_owners) {
            // One scope a plugin, under its name.
            let _part = profiling::ProfileScope::new_static(owner);
            let _vram_owner = helio_core::vram::root_scope(*owner);
            part.publish_frame(&self.scene, &mut self.renderer, self.camera.as_ref());
        }
    }

    /// What the plugins do with what they read of the scene.
    fn finish_publishing(&mut self) {
        profiling::profile_scope!("helio_finish_publishing");
        for (part, owner) in self.host_parts.iter_mut().zip(&self.host_part_owners) {
            let _part = profiling::ProfileScope::new_static(owner);
            let _vram_owner = helio_core::vram::root_scope(*owner);
            part.finish_publishing(&mut self.renderer);
        }
    }

    /// Upload the scene and draw `frame` into `target`.
    pub fn render(
        &mut self,
        frame: PreparedFrame,
        target: &wgpu::TextureView,
    ) -> helio::Result<()> {
        let PreparedFrame { camera, turn, .. } = frame;
        self.upload_scene();
        drop(turn);
        self.draw_uploaded(&camera, target)
    }

    /// Draw `camera`'s frame of what [`Self::upload_scene`] left, into `target`:
    /// for a host that ends the frame's turn with the scene itself, between the
    /// two.
    pub fn draw_uploaded(
        &mut self,
        camera: &Camera,
        target: &wgpu::TextureView,
    ) -> helio::Result<()> {
        self.finish_publishing();
        let rendered = {
            profiling::profile_scope!("helio_renderer_render");
            let submitting = profiling::current_scope_id();
            let rendered = self.renderer.render(camera, target);
            self.note_gpu_submit(submitting);
            rendered
        };
        self.report_gpu_passes();
        rendered
    }

    /// While a profiler records, publish the GPU pass timings the renderer
    /// read back (timestamp queries, a frame or two late) as events on the
    /// `GPU` track, as the editor viewport does (`gpu_trace`). Nothing runs
    /// while nobody records.
    fn report_gpu_passes(&mut self) {
        if !profiling::is_profiling_enabled() {
            return;
        }
        profiling::profile_scope!("helio_emit_gpu_passes");
        self.publish_gpu_frames();
    }

    /// Name the view this renderer draws (`Viewport 2`, `Left eye`), so its
    /// GPU passes get a lane of their own in profiler recordings.
    pub fn set_profiler_view(&mut self, view: impl Into<String>) {
        self.profiler_view = Some(view.into());
    }

    /// Name the profiler frame stream (`Viewport`, `VR headset`) whose marked
    /// frames this renderer draws in, so each frame's bounds cover its GPU
    /// work too. Several renderers may share a stream (two eyes).
    pub fn set_profiler_stream(&mut self, stream: impl Into<String>) {
        self.profiler_stream = Some(stream.into());
    }

    /// Remember the submission of the frame just rendered; `scope` is the CPU
    /// scope open around the render call.
    pub(super) fn note_gpu_submit(&mut self, scope: Option<u64>) {
        if !profiling::is_profiling_enabled() {
            return;
        }
        let frame = self.renderer.timing_snapshot().cpu_frame_index;
        self.gpu_submits.submitted(
            self.renderer.profiling_instance_id(),
            frame,
            super::gpu_trace_calibrated::Submit {
                scope,
                at_ns: profiling::now_ns(),
            },
        );
    }

    /// Publish every GPU frame read back since the last call that was
    /// submitted while recording: its passes, a recorded link from the scope
    /// that submitted it, and the interval of GPU work its stream's frame
    /// covers.
    pub(super) fn publish_gpu_frames(&mut self) {
        let renderer_id = self.renderer.profiling_instance_id();
        self.gpu_profile
            .update_from_snapshot(self.renderer.timing_snapshot());
        let Some(calibration) =
            crate::services::gpu_clock::calibrate(&self.gpu_device, &self.queue)
        else {
            self.publish_estimated_gpu_frame(renderer_id);
            return;
        };
        let period_ns = self.renderer.gpu_timestamp_period_ns();
        for frame in self.renderer.completed_gpu_frames() {
            let Some(submit) = self.gpu_submits.take(renderer_id, frame.frame_index) else {
                continue;
            };
            let placement = super::gpu_trace_calibrated::Placement {
                spans: &frame.spans,
                period_ns,
                calibration,
            };
            let Some(placed) = super::gpu_trace::emit_calibrated_frame(
                &self.gpu_profile,
                frame.frame_index,
                renderer_id,
                self.profiler_view.as_deref(),
                &placement,
            ) else {
                continue;
            };
            if let Some(scope) = submit.scope {
                profiling::record_link(scope, placed.root, "submit");
            }
            if let Some(stream) = &self.profiler_stream {
                profiling::submit_record(profiling::Record::FrameGpu(
                    profiling::records::FrameGpuWork {
                        stream: stream.clone(),
                        process_id: std::process::id(),
                        submitted_ns: submit.at_ns,
                        start_ns: placed.start_ns,
                        end_ns: placed.end_ns,
                    },
                ));
            }
        }
    }

    /// Without calibration only the newest frame's durations can be shown,
    /// once. Its position is an estimate, so it bounds no frame.
    fn publish_estimated_gpu_frame(&mut self, renderer_id: u64) {
        let Some(frame) = self.gpu_profile.gpu_frame_count else {
            return;
        };
        if self.gpu_reported == Some((renderer_id, frame)) {
            return;
        }
        self.gpu_reported = Some((renderer_id, frame));
        let root = super::gpu_trace::emit_estimated_frame(
            &self.gpu_profile,
            renderer_id,
            self.profiler_view.as_deref(),
        );
        if let Some(root) = root {
            let submit = self.gpu_submits.take(renderer_id, frame);
            if let Some(scope) = submit.and_then(|s| s.scope) {
                profiling::record_link(scope, root, "submit");
            }
        }
    }
}

/// Where `camera`'s picture of `size` pixels shows the points of the world.
pub(super) fn drawn_view_of(camera: &Camera, size: [u32; 2]) -> DrawnView {
    DrawnView {
        eye: camera.eye,
        view_proj: camera.view_proj_in(camera.eye),
        size,
    }
}

/// An orthographic camera looking at `focus` along `forward`. The eye is the
/// focus itself and the view volume reaches [`ortho_depth_range`] to both
/// sides of it (a near plane behind the eye).
///
/// The eye must stay at the focus: depth-based effects (volumetric fog,
/// atmosphere) integrate along the distance from the eye, so an eye held far
/// back would bury the scene in haze.
pub(super) fn ortho_camera(
    focus: DVec3,
    forward: Vec3,
    up: Vec3,
    aspect: f32,
    half_height: f32,
) -> Camera {
    let range = ortho_depth_range(half_height);
    let half_width = half_height * aspect;
    // The engine's reversed-Z convention (`helio_core::depth::orthographic`):
    // the near plane at depth 1, the far plane at depth 0.
    let proj = glam::camera::rh::proj::directx::orthographic(
        -half_width,
        half_width,
        -half_height,
        half_height,
        range,
        -range,
    );
    let rotation = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, forward, up);
    // `near` and `far` are for the passes that read them as distances from the
    // eye (effect ranges, shadow splits), not the clip planes above.
    Camera::new(focus, rotation, proj, 0.1, range)
}

/// How far an orthographic view reaches ahead of and behind its focus.
pub(super) fn ortho_depth_range(half_height: f32) -> f32 {
    (half_height * 200.0).max(ORTHO_STANDOFF)
}

/// How far behind its focus point an orthographic camera sits, so geometry
/// on both sides of the focus is in front of the near plane.
const ORTHO_STANDOFF: f32 = 4096.0;

/// What the frame reads from the scene: whether it holds content the
/// ground's certified planes say nothing about (a host part's:
/// [`RenderHostPart::keeps_near_plane`]). Read once per world revision.
#[derive(Clone)]
struct SceneRead {
    keeps_near_plane: bool,
}

impl SceneRead {
    fn of(world: &pulsar_scenedb::World, parts: &[Box<dyn RenderHostPart>]) -> Self {
        Self {
            keeps_near_plane: parts.iter().any(|part| part.keeps_near_plane(world)),
        }
    }
}

#[cfg(test)]
mod view_window_tests {
    use super::*;
    use glam::Vec4;

    /// Where a world point lands in a frame of `size` pixels.
    fn pixel(camera: &Camera, point: Vec3, size: [u32; 2]) -> [f32; 2] {
        let clip = camera.view_proj_in(DVec3::ZERO) * Vec4::new(point.x, point.y, point.z, 1.0);
        [
            (clip.x / clip.w * 0.5 + 0.5) * size[0] as f32,
            (0.5 - clip.y / clip.w * 0.5) * size[1] as f32,
        ]
    }

    #[test]
    fn a_window_at_either_edge_shows_the_same_picture_as_the_whole_view() {
        let whole = [1600, 900];
        let camera = Camera::perspective_look_to(
            DVec3::ZERO,
            Vec3::NEG_Z,
            Vec3::Y,
            0.8,
            1600.0 / 900.0,
            0.1,
            1000.0,
        );
        for (width, right) in [
            (600, false),
            (600, true),
            (1000, true),
            (1600, false),
            (1600, true),
        ] {
            let crop = ViewWindow {
                full_width: whole[0],
                right,
            }
            .crop(width, whole[1]);
            assert_eq!(crop.full_size, whole);
            let window =
                camera
                    .clone()
                    .with_pixel_crop(crop.full_size, crop.origin, crop.tile_size);
            for point in [
                Vec3::new(-3.0, 2.0, -9.0),
                Vec3::new(0.0, 0.0, -5.0),
                Vec3::new(4.0, -1.0, -12.0),
            ] {
                let full = pixel(&camera, point, whole);
                let part = pixel(&window, point, [width, whole[1]]);
                assert!(
                    (part[0] + crop.origin[0] as f32 - full[0]).abs() < 0.01
                        && (part[1] - full[1]).abs() < 0.01,
                    "{width} {right}: {part:?} in the window, {full:?} in the view"
                );
            }
        }
    }

    #[test]
    fn a_target_wider_than_the_view_is_the_view() {
        let crop = ViewWindow {
            full_width: 500,
            right: true,
        }
        .crop(600, 400);
        assert_eq!(
            (crop.full_size, crop.origin, crop.tile_size),
            ([600, 400], [0, 0], [600, 400])
        );
    }
}

#[cfg(test)]
mod loss_stepping_tests {
    use super::*;

    #[test]
    fn a_renderer_that_lost_no_device_steps_only_with_the_setting() {
        let mut stepping = LossStepping::default();
        assert!(!stepping.frame(false, true));
        assert!(stepping.frame(true, true));
        assert!(!stepping.frame(false, true));
    }

    #[test]
    fn after_a_loss_the_first_drawn_frames_step_and_then_no_more() {
        let mut stepping = LossStepping::default();
        stepping.arm();
        // Frames showing the status screen while the pipeline builds do not count.
        for _ in 0..DEVICE_LOSS_STEPPING_FRAMES * 2 {
            assert!(stepping.frame(false, false));
        }
        for _ in 0..DEVICE_LOSS_STEPPING_FRAMES {
            assert!(stepping.frame(false, true));
        }
        assert!(!stepping.frame(false, true));
    }
}

#[cfg(test)]
mod view_resolution_tests {
    use super::{upscaling, ViewResolution};
    use helio::TsrQuality;

    #[test]
    fn a_view_takes_its_own_resolution_and_keeps_the_projects_kind_of_upscaling() {
        let half = Some(ViewResolution::Performance);
        assert_eq!(
            upscaling(Some(TsrQuality::Quality), 1.0, None),
            (Some(TsrQuality::Quality), 1.0)
        );
        assert_eq!(
            upscaling(Some(TsrQuality::Quality), 1.0, half),
            (Some(TsrQuality::Performance), 0.5)
        );
        assert_eq!(upscaling(None, 1.0, half), (None, 0.5));
    }
}
