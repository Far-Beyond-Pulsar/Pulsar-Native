//! Preparing the renderer for a frame: rebuilds on changed settings, pipeline
//! swaps, device changes and first-frame initialization.

use super::*;

impl HelioRenderer {
    /// Prepare or rebuild Helio's graph without holding WGPUI's submit guard.
    ///
    /// Graph construction can compile many pipelines. The editor calls this
    /// before taking the surface submit guard so a resize/reconfigure of the
    /// editor window is never held up by first-frame initialization.
    pub fn prepare_for_render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> bool {
        self.adopt_pending_camera_state();
        self.adopt_view_window();
        let graph_settings = self.graph_settings_cache.load();
        self.rebuild_on_graph_settings_change(&graph_settings);
        self.swap_pipeline_if_changed();
        if !self.device_is_usable(device) {
            return false;
        }
        if self.inner.is_none() {
            let surface = SurfaceSpec {
                width,
                height,
                format,
            };
            self.initialize_renderer(device, queue, surface, graph_settings);
        }
        true
    }

    /// Apply a camera pose queued by level loading (a jump) or moved by a host (a step, which keeps the temporal
    /// history), and wake a frame for it.
    ///
    /// Level loading runs on the UI thread while rendering can hold the
    /// engine mutex. Consuming the mailbox before camera input and idle
    /// detection means the saved pose cannot be silently skipped.
    pub(super) fn adopt_pending_camera_state(&mut self) {
        let mailbox = Arc::clone(&self.pending_camera_state);
        let mut pending = mailbox.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(queued) = pending.take() {
            let moved = self.camera_moves.load(Ordering::Acquire);
            if queued.unmoved_since.is_some_and(|mark| mark != moved) {
                return;
            }
            // Under the mailbox's lock: whoever asks where the camera is finds the pose queued or shown.
            match queued.how {
                CameraMove::Flight => self.travel_to(queued.state),
                CameraMove::Jump | CameraMove::Step => self.place_camera(queued.state),
            }
            self.view_changed = true;
            self.reset_taa_next_frame |= queued.how == CameraMove::Jump;
        }
    }

    /// Take the window of a wider view the host asked for ([`HelioEditorMailbox::set_view_window`]). A change wakes a
    /// frame and leaves the temporal history: motion vectors follow the crop's move as they follow any camera change.
    pub(super) fn adopt_view_window(&mut self) {
        let Ok(requested) = self.requested_view_window.lock().map(|window| *window) else {
            return;
        };
        if requested != self.view_window {
            self.view_window = requested;
            self.view_changed = true;
        }
    }

    /// Rebuild the render graph when graph-affecting project settings changed.
    ///
    /// The renderer stays, and with it everything loaded into it: the graph
    /// drawing now is shown until the one built from the new settings replaces
    /// it at a frame boundary.
    pub(super) fn rebuild_on_graph_settings_change(
        &mut self,
        graph_settings: &Arc<ProjectGraphSettings>,
    ) {
        let (Some(inner), Some(applied)) =
            (self.inner.as_mut(), self.applied_graph_settings.as_ref())
        else {
            return;
        };
        if Arc::ptr_eq(applied, graph_settings) || applied.same_graph(graph_settings) {
            return;
        }
        tracing::info!(
            reasons = ?applied.rebuild_reasons(graph_settings),
            "Rebuilding the render graph because graph-affecting project settings changed"
        );
        inner.scene.apply_graph_settings();
        self.applied_graph_settings = Some(Arc::clone(graph_settings));
    }

    /// Swap the pass topology when the level's pipeline changed.
    ///
    /// A different level pipeline, or the same asset saved again, is a
    /// different pass topology: the renderer swaps its pipeline at this frame
    /// boundary (the scene, its GPU mirror and the device stay). Compared as
    /// states, so a pipeline registering after it was requested (a project
    /// graph loading) replaces the status screen of "not found".
    pub(super) fn swap_pipeline_if_changed(&mut self) {
        let wanted_pipeline =
            super::super::pipelines::pipeline_state(self.requested_pipeline.get().as_deref());
        if self.applied_pipeline.as_ref() != Some(&wanted_pipeline) {
            if let Some(inner) = self.inner.as_mut() {
                tracing::info!(
                    previous_pipeline = ?self.applied_pipeline,
                    wanted_pipeline = ?wanted_pipeline,
                    "Swapping the Helio renderer's pipeline"
                );
                inner.scene.set_pipeline_state(wanted_pipeline.clone());
                self.applied_pipeline = Some(wanted_pipeline);
                self.reset_taa_next_frame = true;
            }
        }
    }

    /// Whether frames can be drawn on `device`; false once it is lost.
    ///
    /// A frame for another device (the old one was lost and a new one
    /// made) rebuilds the renderer there; `ensure_gpu_mirror` moves the
    /// scene's GPU copy along. On a lost device nothing is drawn: every
    /// call would fail.
    pub(super) fn device_is_usable(&mut self, device: &wgpu::Device) -> bool {
        if self
            .inner
            .as_ref()
            .is_some_and(|inner| inner.device != *device)
        {
            tracing::warn!("Viewport device changed; rebuilding the Helio renderer on it");
            self.lost_last_device |= self
                .device_loss
                .as_ref()
                .is_some_and(crate::services::device_loss::DeviceLoss::is_lost);
            self.inner = None;
            self.applied_graph_settings = None;
            self.reset_taa_next_frame = true;
            self.reported_device_loss = false;
        } else if self
            .device_loss
            .as_ref()
            .is_some_and(crate::services::device_loss::DeviceLoss::is_lost)
        {
            if !self.reported_device_loss {
                self.reported_device_loss = true;
                self.lost_last_device = true;
                tracing::error!(
                    pipeline = ?self.applied_pipeline,
                    "GPU device lost; the viewport stops drawing until it has a new one"
                );
            }
            return false;
        }
        true
    }

    /// Build the scene renderer, graph and pipelines on the first frame.
    ///
    /// They are built inline on the render thread, so the task system tracks
    /// and logs them: a hang here is visible in the Tasks window with this
    /// phase, instead of a silently blank viewport.
    pub(super) fn initialize_renderer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: SurfaceSpec,
        graph_settings: Arc<ProjectGraphSettings>,
    ) {
        editor_task_queue::scope(
            editor_task_queue::TaskDescription::foreground("Initialize Helio renderer", "render"),
            |task| {
                task.set_phase("Creating the scene renderer and render graph");
                frame_span!("pulsar: HelioRenderer::lazy_init");
                tracing::info!("Initializing Helio renderer...");
                self.create_inner(device, queue, surface, graph_settings);
                task.set_phase("Renderer ready");
            },
        );
    }

    /// Create `HelioInner` on `device` and record what it was built from.
    pub(super) fn create_inner(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: SurfaceSpec,
        graph_settings: Arc<ProjectGraphSettings>,
    ) {
        let SurfaceSpec {
            width,
            height,
            format,
        } = surface;
        self.device_loss = Some(crate::services::device_loss::DeviceLoss::watch(device));
        // The scene's renderer as the game builds it; the editor adds its
        // background, overlays and debug views.
        let mut scene = SceneRenderer::new(
            Arc::new(device.clone()),
            Arc::new(queue.clone()),
            &self.scene_store,
            width,
            height,
            format,
            SceneRendererOptions {
                editor_mode: true,
                device: DeviceOwner::Host,
                pipeline: self.requested_pipeline.get(),
                construct_pump: self.construct_pump.clone(),
                host_part_setups: self.host_part_setups.clone(),
                pipeline_build: self.pipeline_build,
                build_monitor: self.build_monitor.clone(),
            },
        );
        scene.renderer.set_clear_color([0.15, 0.18, 0.25, 1.0]);
        if std::mem::take(&mut self.lost_last_device) {
            scene.step_after_device_loss();
        }
        let (view, stream) = self.profiler_names.for_build();
        scene.set_profiler_view(view);
        scene.set_profiler_stream(stream);
        self.applied_pipeline = Some(scene.pipeline().clone());

        let inner = HelioInner {
            scene,
            device: device.clone(),
            queue: Arc::new(queue.clone()),
            interaction: SceneInteraction::default(),
            last_scene_revision: 0,
            has_rendered_frame: false,
            applied_postprocess: None,
            applied_debug_mode: 0,
            published_graph_revision: None,
            editor_lines: None,
        };
        self.inner = Some(inner);
        self.applied_graph_settings = Some(graph_settings);
        self.viewport_size = (width, height);

        let (yaw, pitch) = self.cam.local_yaw_pitch();
        tracing::info!(
            width,
            height,
            "[HELIO] Renderer initialized - camera at {:?}, yaw={yaw}, pitch={pitch}",
            self.cam.position,
        );
    }
}
