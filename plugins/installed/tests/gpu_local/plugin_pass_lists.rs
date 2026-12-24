//! The engine's pipelines carry every linked plugin's features: Helio's
//! presets built the way the engine builds them (its plugins' features
//! added, their settings applied) list the same passes as before the leaf
//! kinds (batch 1), the media and placement kinds (batch 2: fog,
//! post-process volumes, water, foliage), the lighting kinds (batch 3:
//! GI, the sky), the meshes (batch 4), the lights (batch 5) and the
//! materials (batch 6) left Helio. Dumps every preset's (Helio's and the
//! lighting models' pipelines) pass declarations for four
//! configs into `PRESET_SNAPSHOT_OUT` (the format of Helio's preset
//! snapshot), to diff against a snapshot of the presets from before the
//! move; skips without the variable. Also checks, always, that the plugins'
//! passes are in the default preset.
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use engine_backend::subsystems::render::helio_renderer::render_features;
use helio::{DebugDrawState, PassBuildContext, RendererConfig};
use helio_core::GpuCameraUniforms;
use helio_presets::Preset;
use pulsar_scenedb::gpu::{EngineGpuContext, GpuMirrorHandle, SceneGpuConfig, SceneGpuStore};

// Every installed plugin, linked for its registrations, as a game built for
// a project with every plugin links them.
use installed_plugins as _;

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    pollster::block_on(async {
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
        let adapter = instance.request_adapter(&Default::default()).await.ok()?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: helio::required_wgpu_features(adapter.features()),
                required_limits: helio::required_wgpu_limits(adapter.limits()),
                experimental_features: helio::required_experimental_features(adapter.features()),
                ..Default::default()
            })
            .await
            .ok()?;
        Some((Arc::new(device), Arc::new(queue)))
    })
}

fn mirror(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> GpuMirrorHandle {
    let gpu_context = EngineGpuContext::new(Arc::clone(device), Arc::clone(queue));
    let gpu_store = SceneGpuStore::new(
        &gpu_context,
        SceneGpuConfig {
            classes: Vec::new(),
            tombstone_headroom: 0,
            max_cells_metadata: 0,
        },
    );
    GpuMirrorHandle::new(Arc::new(gpu_store), Arc::clone(queue))
}

fn uniform_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::UNIFORM
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The snapshot's configs, with the plugins' settings applied as the
/// engine applies them (`render_features::configure`).
/// The config with the texture feedback off.
const FEEDBACK_OFF: &str = "feedback_off";

fn configs() -> Vec<(&'static str, RendererConfig)> {
    let base = render_features::configure(RendererConfig::new(
        320,
        180,
        wgpu::TextureFormat::Rgba8Unorm,
    ));
    let tsr = base.clone().with_tsr_quality(helio::TsrQuality::Quality);
    let mut reflections = base.clone();
    reflections.enable_ssr = true;
    reflections.enable_planar_reflections = true;
    let mut lean = base
        .clone()
        .with_feature(helio_pass_portal_cull::PortalSettings {
            enabled: false,
            ..Default::default()
        });
    lean.features
        .edit::<helio_pass_foliage_place::FoliageSettings>()
        .enabled = false;
    // The feedback switched off (`texture_feedback.enabled`): the kinds register no
    // feedback pass, which is what the setting promises.
    let feedback_off = base.clone().with_feature(helio_mats::FeedbackLayout::new(
        false,
        helio_mats::feedback::DECIMATE,
    ));
    let no_rq = base.clone().with_hardware_ray_queries(false);
    let analytic = base.clone().with_feature(helio_light_api::DirectSettings {
        quality: helio_light_api::DirectQuality::Analytic,
        ..Default::default()
    });
    vec![
        ("default", base),
        ("tsr", tsr),
        ("reflections", reflections),
        ("no_portals_foliage", lean),
        (FEEDBACK_OFF, feedback_off),
        ("no_rq", no_rq),
        ("analytic", analytic),
    ]
}

#[test]
fn the_engines_presets_carry_the_plugins_passes() {
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: plugin pass lists");
        return;
    };
    let camera = uniform_buffer(
        &device,
        "Scene Camera Buffer",
        (std::mem::size_of::<GpuCameraUniforms>() * 2) as u64,
    );
    let debug_camera = uniform_buffer(&device, "Debug Camera Buffer", 64);
    let stats = helio::FrameStats::new(&device);
    let scene_db = mirror(&device, &queue);
    let features = render_features::plugin_features();
    // Helio's shipped presets, then the pipelines the plugins' lighting
    // models bring (none of the installed plugins brings one today).
    let registry = helio_presets::graphs::registry_with(&features);
    let presets: Vec<Preset> = Preset::ALL
        .into_iter()
        .chain(
            helio_frame_api::lighting::registered_models(&registry)
                .into_iter()
                .flat_map(|model| model.pipelines.iter().copied().map(Preset::Model)),
        )
        .collect();
    let mut text = String::new();
    for (config_name, config) in configs() {
        for &preset in &presets {
            let graph = preset.with_features(&features).build(PassBuildContext {
                device: &device,
                queue: &queue,
                config: config.clone(),
                debug_state: Arc::new(Mutex::new(DebugDrawState::default())),
                camera_buffer: &camera,
                debug_camera_buffer: &debug_camera,
                stats: &stats,
                owns_device: false,
                scene_db: scene_db.clone(),
            });
            let passes: Vec<_> = graph.build_order_declarations();
            // Every shipped preset runs the frame's feedback slot: the kinds'
            // texture feedback passes (`Slot::Feedback`) are in it, whichever
            // shading model it has, unless the feedback is off. A preset that dropped
            // the slot would silently end all texture demand; no preset documents an
            // exception, because none has one.
            let has_feedback = passes
                .iter()
                .any(|(pass, _)| pass.pass.contains("Feedback"));
            if config_name == FEEDBACK_OFF {
                // The meshes' passes are gone (the other kinds' are theirs to take the layout: plan H-1).
                let meshes = passes.iter().any(|(pass, _)| {
                    pass.pass.contains("Feedback")
                        && ["GBuffer", "ForwardLit", "Transparent"]
                            .iter()
                            .any(|kind| pass.pass.starts_with(kind))
                });
                assert!(
                    !meshes,
                    "{} / {config_name} still has a mesh feedback pass",
                    preset.name()
                );
            } else {
                assert!(
                    has_feedback,
                    "{} / {config_name} has no texture feedback pass",
                    preset.name()
                );
            }
            if matches!(preset, Preset::Deferred) && config_name == "default" {
                let has = |name: &str| passes.iter().any(|(pass, _)| pass.pass == name);
                let ray_queries = device
                    .features()
                    .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
                    && device.limits().max_tlas_instance_count > 0;
                for name in [
                    "Corona",
                    "SpriteCull",
                    "SpriteBatch",
                    "Lens",
                    "LensFlare",
                    "DecalApply",
                    "PortalChains",
                    "PortalMask",
                    "PortalOccurrences",
                    "GBufferPortalOccurrences",
                    "PortalEditorOverlay",
                    "VolumetricFogPass",
                    "MediaComposite",
                    "PostProcessVolumeBlendPass",
                    "WaterSim",
                    "WaterTransmission",
                    "FoliagePlace",
                    "FoliageGBuffer",
                    "Atmosphere",
                    "CloudTrace",
                    "AtmosphereComposite",
                    "ObjectBatch",
                    "IndirectDispatch",
                    "OcclusionCull",
                    "GBuffer",
                    "GBufferFeedback",
                    "TransparentPass",
                    "TransparentFeedbackPass",
                    "LightCull",
                    "DeferredLight",
                ] {
                    assert!(
                        has(name),
                        "{name} is missing from the engine's deferred preset"
                    );
                }
                // Step 10 conditional membership: on the ray tier with default
                // `DirectQuality::Resampled` and no captures demanding `SHADOW_ATLAS`,
                // the shadow atlas passes do NOT build unused.
                let atlas_passes = [
                    "ShadowMatrix",
                    "ShadowAtlas",
                    "ShadowDirty",
                    "MeshShadow",
                    "ShadowAtlasRetire",
                ];
                if ray_queries {
                    for name in atlas_passes {
                        assert!(
                            !has(name),
                            "{name} must NOT be scheduled unused on the ray tier with Resampled direct lighting"
                        );
                    }
                } else {
                    for name in atlas_passes {
                        assert!(
                            has(name),
                            "{name} must be scheduled on hardware without ray queries"
                        );
                    }
                }
                // GI builds where some kind's tracer answers ray streams
                // (`helio_frame_api::rays::stream::traced`): the installed
                // meshes trace with hardware ray queries, so a device with
                // them has GI. Its update comes whole: the probe stream's
                // generator, the hits' light, the integration, the resolve.
                let gi = ["GI", "GILight", "GIIntegrate", "GIResolve"];
                if ray_queries || has("GI") {
                    for name in gi {
                        assert!(
                            has(name),
                            "{name} is missing from the engine's deferred preset"
                        );
                    }
                    assert!(
                        has("LightSample"),
                        "LightSample is missing from the engine's deferred preset"
                    );
                }
                assert!(graph
                    .external_input_names()
                    .iter()
                    .any(|input| *input == "corona_emitters"));
                // The materials supply the material texture table every
                // drawer binds (a frame input, no pass).
                assert!(graph
                    .external_input_names()
                    .iter()
                    .any(|input| *input == helio_mats::MATERIAL_TEXTURES));
                // The lights' lighting model resolves the G-buffer: the
                // spine's unlit stand-in builds only without one.
                assert!(passes.iter().all(|(pass, _)| pass.pass != "Unlit"));
            }
            if matches!(preset, Preset::Deferred)
                && matches!(config_name, "no_rq" | "analytic" | "reflections")
            {
                let has = |name: &str| passes.iter().any(|(pass, _)| pass.pass == name);
                for name in [
                    "ShadowMatrix",
                    "ShadowAtlas",
                    "ShadowDirty",
                    "MeshShadow",
                    "ShadowAtlasRetire",
                ] {
                    assert!(
                        has(name),
                        "{name} must be scheduled in deferred / {config_name}"
                    );
                }
                if config_name == "no_rq" {
                    // The terrain draws no shadow map: the sun's visibility
                    // trace is what puts its shadow in the picture.
                    assert!(
                        has("DirectInfinitePack") && !has("DirectCandidates"),
                        "no_rq deferred graph must trace the sun's visibility and resample no light"
                    );
                    assert!(
                        passes
                            .iter()
                            .any(|(pass, _)| pass.pass.starts_with("AtlasOcclusion ")),
                        "no_rq deferred graph must schedule AtlasOcclusion tracer passes"
                    );
                    assert!(
                        !passes
                            .iter()
                            .any(|(pass, _)| pass.pass.starts_with("MeshRays ")),
                        "no_rq deferred graph must not schedule hardware MeshRays passes"
                    );
                }
                if config_name == "analytic" {
                    assert!(
                        !has("DirectCandidates"),
                        "analytic deferred graph must not schedule ReSTIR DI candidates"
                    );
                }
            }
            // With no emitter in the scene, the emissive meshes' sampler adds
            // no pass to the frame (its passes dormant); with no light a ray
            // can meet (a shaped light, a sun's disc), neither does the
            // lights' tracer (`helio_pass_light_sampler::tracer`). A scene
            // with point and spot lights alone keeps it dormant: the lights'
            // tracer test checks that on a device (`light_rays_gpu`). With no
            // light of any kind, the lights' direct pass (off by default
            // until the lighting reads it) is dormant too
            // (`light_samples::content`).
            for (pass, member) in &passes {
                let name = pass.pass;
                if name.starts_with("MeshEmitter")
                    || matches!(
                        name,
                        "DirectCandidates" | "DirectReuse" | "DirectCombine" | "DirectShade"
                    )
                    || name.starts_with("LightRays ")
                    || name.starts_with("LightRaySurfaces ")
                    || name.starts_with("LightRayDensities ")
                {
                    assert!(
                        !member,
                        "{} / {config_name}: {name} is scheduled without content",
                        preset.name()
                    );
                }
            }
            writeln!(text, "### {} / {config_name}", preset.name()).unwrap();
            let mut inputs = graph.external_input_names();
            inputs.sort_unstable();
            writeln!(text, "inputs: {inputs:?}").unwrap();
            for (pass, member) in passes {
                let dormant = if member { "" } else { " [dormant]" };
                writeln!(text, "- {} ({}){dormant}", pass.pass, pass.type_name).unwrap();
                let mut reads: Vec<_> = pass.reads.iter().map(|r| r.name).collect();
                reads.sort_unstable();
                writeln!(text, "    reads: {reads:?}").unwrap();
                let mut writes: Vec<_> = pass
                    .writes
                    .iter()
                    .map(|w| format!("{}:{:?}:{:?}", w.name, w.kind, w.format))
                    .collect();
                writes.sort_unstable();
                writeln!(text, "    writes: {writes:?}").unwrap();
                let mut scene = pass.scene_buffers.clone();
                scene.sort_unstable();
                writeln!(text, "    scene: {scene:?}").unwrap();
            }
        }
    }
    if let Ok(out) = std::env::var("PRESET_SNAPSHOT_OUT") {
        std::fs::write(&out, text).expect("write the snapshot");
    }
}
