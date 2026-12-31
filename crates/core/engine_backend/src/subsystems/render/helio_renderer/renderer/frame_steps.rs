//! The steps of drawing one frame: scene step, frame preparation, submission.

use super::*;

impl HelioRenderer {
    /// Resize the Helio renderer in place to the new surface size.
    pub(super) fn resize_renderer(
        &mut self,
        inner: &mut HelioInner,
        surface: SurfaceSpec,
        scene_revision: u64,
    ) {
        let SurfaceSpec { width, height, .. } = surface;
        frame_span!("pulsar: HelioRenderer::resize");
        frame_diagnostic!((width, height, scene_revision, self.frame_count));
        profiling::profile_scope!("helio_resize");
        tracing::debug!(
            from = ?self.viewport_size,
            to = ?(width, height),
            "Resizing Helio renderer in place"
        );
        inner.scene.renderer.set_render_size(width, height);
        self.viewport_size = (width, height);
    }

    /// Apply the deselect and gizmo-mode commands the UI queued.
    pub(super) fn apply_pending_editor_commands(&mut self, inner: &mut HelioInner) {
        if self.pending_deselect.swap(false, Ordering::AcqRel) {
            self.scene_store.write_traced().world.select(None);
            inner.interaction.cancel_drag();
            self.gizmo_dirty = true;
        }
        if let Ok(mut pending) = self.pending_gizmo_mode.lock() {
            if let Some(mode) = pending.take() {
                inner.interaction.set_mode(mode);
                self.gizmo_dirty = true;
            }
        }
    }

    /// Finish a frame that draws nothing: idle frames still serve inspector
    /// requests and report their metrics.
    pub(super) fn publish_idle_frame(&mut self, dt: f32) {
        {
            profiling::profile_scope!("helio_idle_publish_inspector_snapshot");
            self.scene_store
                .read_traced()
                .world
                .publish_inspector_snapshot();
        }
        self.update_frame_metrics(dt);
    }

    /// Publish the frame rate and count to the shared metrics.
    pub(super) fn update_frame_metrics(&self, dt: f32) {
        if let Ok(mut m) = self.metrics.lock() {
            m.fps = if dt > 0.0 { 1.0 / dt } else { 0.0 };
            m.frame_time_ms = dt * 1000.0;
            m.frames_rendered = self.frame_count;
        }
    }

    /// Step SceneDB and the plugins' editor line sets when the scene changed.
    /// Returns the time spent in milliseconds.
    ///
    /// SceneDB owns all world state and performs its own GPU-mirror flush.
    /// The renderer only advances that authoritative database at the frame
    /// boundary; it never builds a CPU projection or submits per-object data.
    /// Content still settling steps too: its scene subsystems take what
    /// finished off the thread (a voxel world built, a pick answered).
    pub(super) fn step_scene(
        &mut self,
        inner: &mut HelioInner,
        steps_scene: bool,
        has_pending_scene: bool,
    ) -> f64 {
        let mut sync_ms = 0.0;
        if steps_scene && (has_pending_scene || inner.scene.content_settling()) {
            frame_span!("pulsar: HelioRenderer::scene_db_step");
            profiling::profile_scope!("helio_scene_db_step");
            let t_sync = Instant::now();
            // Exclusive lock: contends with the UI thread (inspector, property
            // edits, hierarchy) for as long as either side holds the scene.
            let mut scene_store = {
                profiling::profile_scope!("helio_scene_store_write_lock_wait");
                self.scene_store.write_traced()
            };
            {
                // The plugins' editor line sets (a spline's curve) are drawn
                // by Helio's editor debug pass in world space, so they follow
                // the camera like the grid; each rebuilds only when what it
                // shows changed.
                profiling::profile_scope!("helio_sync_editor_lines");
                let editor_lines = inner.editor_lines.get_or_insert_with(|| {
                    super::super::render_features::editor_lines(&scene_store.world)
                });
                for (name, lines) in editor_lines.iter_mut() {
                    if let Some(lines) = lines.poll(&scene_store.world) {
                        inner.scene.renderer.debug_set_editor_lines(name, lines);
                    }
                    if let Some(triangles) = lines.poll_triangles(&scene_store.world) {
                        let renderer = &mut inner.scene.renderer;
                        renderer.debug_set_editor_triangles(name, triangles);
                    }
                }
            }
            // SceneDB steps, with the subsystems plugins add to scenes
            // (voxel worlds build and follow their journals).
            inner.scene.step_scene(&mut scene_store);
            sync_ms = t_sync.elapsed().as_secs_f64() * 1000.0;
            inner.last_scene_revision = scene_store.world.revision();
        }
        sync_ms
    }

    /// Read the ground under the camera: its frame follows the ground's local
    /// vertical, and its speed the height above it.
    pub(super) fn track_camera_ground(
        &mut self,
        inner: &mut HelioInner,
        phases: &mut FramePhases,
        seconds: f32,
    ) {
        let ground = inner.scene.camera_ground(self.cam.position);
        self.camera_ground = ground;
        phases.mark("ground");
        if ground.up.is_some() || !self.active_space_traversal {
            self.cam
                .follow_ground(ground.up, flight_freedom(&ground), seconds);
        }
    }

    /// Build the camera and publish the scene's content for this frame.
    pub(super) fn prepare_scene_frame(
        &mut self,
        inner: &mut HelioInner,
        req: &FrameRequest<'_>,
        ortho_half_height: f32,
    ) -> PreparedFrame {
        let SurfaceSpec { width, height, .. } = req.surface;
        let crop = req
            .crop
            .or_else(|| self.view_window.map(|window| window.crop(width, height)));
        if let Some(view) = self.eye_view {
            return inner.scene.prepare_frame(
                &FrameView {
                    eye: view.eye,
                    coordinate_space: None,
                    identity: None,
                    blend: Default::default(),
                    cuts: 0,
                    forward: view.forward,
                    up: view.up,
                    aspect: width as f32 / height.max(1) as f32,
                    projection: FrameProjection::Eye {
                        projection: view.projection,
                        near: view.near,
                        far: 10_000.0,
                    },
                    crop,
                },
                [width, height],
            );
        }
        let (forward, frame_up) = match self.active_view.axis_basis() {
            Some((forward, _, up)) => (forward, up),
            None => (self.cam.forward(), self.cam.frame_up()),
        };
        frame_span!("pulsar: HelioRenderer::frame_prepare");
        let mut lens = inner.scene.plain_lens();
        (lens.near, lens.far) = self.clip_planes();
        let prepared = inner.scene.prepare_frame(
            &FrameView {
                eye: self.cam.position,
                coordinate_space: (!self.active_view.is_orthographic()
                    && self.active_space_traversal)
                    .then_some(self.camera_space),
                identity: None,
                blend: Default::default(),
                cuts: 0,
                forward,
                up: frame_up,
                aspect: crop.map_or(width as f32 / height.max(1) as f32, |crop| {
                    crop.full_size[0] as f32 / crop.full_size[1].max(1) as f32
                }),
                projection: if self.active_view.is_orthographic() {
                    FrameProjection::Orthographic {
                        half_height: ortho_half_height,
                    }
                } else {
                    FrameProjection::Perspective {
                        fov_y: lens.fov_y,
                        near: lens.near,
                        far: lens.far,
                    }
                },
                crop,
            },
            [width, height],
        );
        // The view's optics (a lens) may set the field of view the frame
        // drew with; picking and the gizmo project with that one.
        self.drawn_fov_y = prepared.fov_y.unwrap_or(lens.fov_y);
        self.drawn_field_of_view = prepared.field_of_view;
        self.drawn_lens = prepared.lens.clone();
        prepared
    }

    /// Clear last frame's debug geometry and draw the gizmo.
    ///
    /// Debug geometry is transient GPU execution state. World content is
    /// read by Helio passes directly from the SceneDB GPU mirror.
    pub(super) fn draw_editor_debug(&self, inner: &mut HelioInner) {
        {
            profiling::profile_scope!("helio_debug_clear");
            inner.scene.renderer.debug_clear();
        }
        let store = {
            profiling::profile_scope!("helio_scene_store_read_lock_wait (gizmo)");
            self.scene_store.read_traced()
        };
        // Before the gizmo, which draws over it.
        self.draw_tool_overlay(inner);
        if !self.capture_view.hide_gizmos {
            profiling::profile_scope!("helio_draw_gizmo");
            inner
                .interaction
                .draw_gizmo(&mut inner.scene.renderer, &store.world);
        }
        self.follow_lens(inner);
    }

    /// Put what was just drawn over the finished picture where the frame's
    /// lens shows the scene under it.
    fn follow_lens(&self, inner: &mut HelioInner) {
        let Some(lens) = &self.drawn_lens else {
            return;
        };
        profiling::profile_scope!("helio_overlay_follows_lens");
        let view = self.lens_view();
        inner
            .scene
            .renderer
            .debug_move_vertices(|position| lens.over_picture(position, &view));
    }

    /// Draw the tool's overlay with this frame's camera: what the scene hides
    /// goes to an editor line layer, the rest to the debug pass over it.
    fn draw_tool_overlay(&self, inner: &mut HelioInner) {
        profiling::profile_scope!("helio_draw_tool_overlay");
        let overlay = self.tool_overlay.take();
        let geometry = if self.capture_view.hide_overlays || overlay.is_empty() {
            Default::default()
        } else {
            self.overlay_view().geometry(&overlay)
        };
        let renderer = &mut inner.scene.renderer;
        renderer.debug_set_editor_lines(TOOL_OVERLAY_LAYER, geometry.tested_lines);
        renderer.debug_set_editor_triangles(TOOL_OVERLAY_LAYER, geometry.tested_triangles);
        if geometry.top_lines.is_empty() && geometry.top_triangles.is_empty() {
            self.tool_overlay.set_labels(geometry.labels);
            return;
        }
        renderer.debug_batch(|batch| {
            for pair in geometry.top_lines.chunks_exact(2) {
                batch.line(pair[0].position, pair[1].position, pair[0].color);
            }
            for tri in geometry.top_triangles.chunks_exact(3) {
                batch.tri(
                    tri[0].position,
                    tri[1].position,
                    tri[2].position,
                    tri[0].color,
                );
            }
        });
        self.tool_overlay.set_labels(geometry.labels);
    }

    /// Tell the renderer about a jump of the editor's camera (a camera cut),
    /// and reset the upscaler alone where the shot goes on but its pixels do
    /// not: another tile of a capture, a camera carried through an aperture.
    /// The frames of one tile keep the history they build: without it, a
    /// capture shows one frame's jagged edges.
    pub(super) fn apply_history_resets(&mut self, inner: &mut HelioInner, crop: Option<FrameCrop>) {
        if std::mem::take(&mut self.cut_next_frame) {
            inner.scene.renderer.cut();
        }
        let another_tile = std::mem::replace(&mut self.drawn_crop, crop) != crop;
        if std::mem::take(&mut self.reset_upscaler_next_frame) || another_tile {
            if let Some(upscaler) = inner
                .scene
                .renderer
                .offered(helio_frame_api::upscale::CONTROL)
            {
                upscaler.reset_history();
            }
        }
    }

    /// Log the periodic `VOXEL_STATS` line when stats logging is on.
    pub(super) fn log_voxel_stats(&mut self, inner: &HelioInner, width: u32, height: u32) {
        if self.stats_log && self.last_stats_log.elapsed().as_secs_f32() >= 0.5 {
            let fps = self.stats_frames.0 as f32 / self.last_stats_log.elapsed().as_secs_f32();
            let slowest = self.stats_frames.1;
            self.stats_frames = (0, 0.0);
            self.last_stats_log = Instant::now();
            let (forward, _, up) = self.cam.basis();
            for line in inner.scene.diagnostics() {
                tracing::info!(
                    "VOXEL_STATS fps={fps:.1} slowest_frame_ms={slowest:.1} altitude={:.1} speed_scale={:.1} {line} eye={:?} forward={:?} up={:?} viewport={}x{} configured_render_scale={:.2} graph_gpu_ms={:?}",
                    self.camera_ground.altitude.unwrap_or(f64::NAN),
                    altitude_speed_scale(&self.camera_ground),
                    self.cam.position.to_array(),
                    forward.to_array(),
                    up.to_array(),
                    width,
                    height,
                    inner.scene.renderer.render_scale(),
                    inner.scene.renderer.gpu_frame_ms(),
                );
            }
        }
    }

    /// Upload, render the graph into the target and return its submission
    /// plus whether the render succeeded.
    pub(super) fn submit_frame(
        &mut self,
        inner: &mut HelioInner,
        req: &FrameRequest<'_>,
        camera: &helio::Camera,
        turn: crate::scene::lock::SceneTurn,
        realtime: bool,
        phases: &mut FramePhases,
    ) -> (Option<wgpu::SubmissionIndex>, bool) {
        let crop = req.crop;
        let mut render_succeeded = false;
        frame_span!("pulsar: HelioRenderer::render_submit");
        profiling::profile_scope!("helio_render_submit");
        {
            profiling::profile_scope!("helio_upload");
            inner.scene.upload(turn);
        }
        // Separates a wait on the scene lock (the UI thread editing)
        // from the graph's own work in VOXEL_FRAME_PHASES.
        phases.mark("flush");
        {
            profiling::profile_scope!("helio_renderer_render");
            let renderer = &mut inner.scene.renderer;
            // Keep temporal-filter weights deterministic across tiles.
            // Animation time is frozen independently through the frame
            // clock override below; Helio requires a positive delta for
            // temporal filters even while that clock is paused.
            // A crop is a tile of a capture: the frames repeat one moment.
            renderer.set_still_capture(crop.is_some());
            renderer.set_frame_delta_override(if crop.is_some() {
                Some(1.0 / 60.0)
            } else {
                self.frame_delta_override
            });
            // A capture's frames move within the pixel as a viewport's do: the
            // upscaler smooths edges from where each of them sampled.
            renderer.set_camera_jitter_override(self.camera_jitter_override);
            renderer.set_frame_clock_delta(if realtime { None } else { Some(0.0) });
            let submitting = profiling::current_scope_id();
            match renderer.render(camera, req.view) {
                Ok(()) => render_succeeded = true,
                Err(e) => tracing::error!("Helio render error: {:?}", e),
            }
            inner.scene.note_gpu_submit(submitting);
        }
        // The graph's own submission carries the frame. Only when Helio
        // submitted nothing (an error) fall back to an empty submit, which
        // takes the queue lock and can drain pending work.
        let submission = inner.scene.renderer.last_submission().or_else(|| {
            profiling::profile_scope!("helio_queue_submit (fence)");
            inner
                .queue
                .submit(std::iter::empty::<wgpu::CommandBuffer>())
        });
        (submission, render_succeeded)
    }
}
