use super::autosave;
use super::startup_level;
use super::*;
use crate::hand_over;
use crate::ui::viewport::components::camera_selector::CameraSpeedControl;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::subsystems::render::ViewportEdit;

/// How long the loader holds the scene's write lock before it lets readers in.
const HYDRATION_SLICE: std::time::Duration = std::time::Duration::from_millis(8);

impl LevelEditorPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_startup(Box::new(|| None), window, cx)
    }

    /// The panel a project opens with ([`startup_level`]). `saved_level` reads
    /// the level the saved layout shows; it runs on a worker.
    pub fn new_startup(
        saved_level: Box<dyn FnOnce() -> Option<std::path::PathBuf> + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panel = Self::new_internal(window, cx);
        let launched = Self::take_launch_level();
        // The tab is the launched or the default level's until the level is
        // chosen: opening that file before the first frame, while it is
        // prepared or while it is loaded must find this tab.
        {
            let mut state = panel.shared_state.write();
            match launched.clone() {
                // Chosen already: a restored layout does not change it.
                Some(level) => state.scene.begin_opening(Some(level)),
                None => state.scene.expect_opening(Self::default_level_path()),
            }
        }
        Self::spawn_level_load(launched, saved_level, window, cx);
        panel
    }

    /// The restored layout shows `level`, so this panel is about to choose it
    /// ([`startup_level`]): be its tab from now on. Nothing if the panel has its
    /// level already.
    pub fn expect_level(&mut self, level: &std::path::Path, cx: &mut Context<Self>) {
        if hand_over::has_new_level() {
            return;
        }
        let mut state = self.shared_state.write();
        if state.scene.is_choosing() {
            state.scene.expect_opening(Some(level.to_path_buf()));
            cx.notify();
        }
    }

    /// The level the process was launched for (`--level`), for the first
    /// level editor to ask; `None` when no project is open.
    fn take_launch_level() -> Option<std::path::PathBuf> {
        let project = std::path::PathBuf::from(engine_state::get_project_path()?);
        let level = engine_state::EngineContext::global()?
            .store
            .get_or_init::<engine_state::LaunchContext>()
            .update(|launch| launch.level.take())?;
        Some(project.join(level))
    }

    /// `<project>/scene/default.level`; `None` when no project is open.
    fn default_level_path() -> Option<std::path::PathBuf> {
        let project = engine_state::get_project_path()?;
        Some(
            std::path::PathBuf::from(project)
                .join("scene")
                .join("default.level"),
        )
    }

    /// Defers opening `launched`, or else the level [`startup_level`] chooses,
    /// until the editor window has painted its first frame, so the loading bar
    /// is on screen while the level loads (a load that starts and ends before
    /// that frame never shows it). File preparation and scene hydration then
    /// run in the background.
    pub(super) fn spawn_level_load(
        launched: Option<std::path::PathBuf>,
        saved_level: Box<dyn FnOnce() -> Option<std::path::PathBuf> + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            _ = this.update(cx, |panel, cx| match launched {
                Some(path) => panel.begin_scene_load(path, cx),
                None => panel.begin_default_level_load(saved_level, cx),
            });
        });
    }

    /// If no project is open, do nothing. Otherwise choose the level
    /// ([`startup_level`]) in the background and start normal scene hydration
    /// once its file exists.
    pub(super) fn begin_default_level_load(
        &self,
        saved_level: Box<dyn FnOnce() -> Option<std::path::PathBuf> + Send>,
        cx: &mut Context<Self>,
    ) {
        let Some(default_path) = Self::default_level_path() else {
            return;
        };
        if hand_over::has_new_level() {
            self.begin_scene_load_from(None, None, cx);
            return;
        }
        let default_map = engine_state::global_config()
            .get(engine_state::NS_PROJECT, "project", "default_map")
            .ok()
            .and_then(|value| value.as_str().ok().map(str::to_owned));
        let scene_db = self.shared_state.read().scene.shared_scene();
        let camera_state = self.current_editor_camera_state();
        let starter = engine_state::EngineContext::global()
            .map(|ctx| {
                ctx.store
                    .get_or_init::<engine_state::NewProjectContent>()
                    .read()
                    .clone()
            })
            .unwrap_or_default();

        cx.spawn(async move |this, cx| {
            let fallback = default_path;
            let result = cx
                .background_executor()
                .spawn(async move {
                    // `<project>/scene/default.level`, two levels below the root.
                    let prepare_path = match fallback.parent().and_then(|p| p.parent()) {
                        Some(root) => {
                            let kinds: Vec<&str> = crate::extend::level_kinds()
                                .into_iter()
                                .map(|kind| kind.extension)
                                .collect();
                            startup_level::choose(
                                root,
                                saved_level(),
                                startup_level::of_project(root).as_deref(),
                                default_map.as_deref(),
                                &kinds,
                                |path| engine_fs::virtual_fs::is_file(path),
                            )
                        }
                        None => fallback.clone(),
                    };
                    if let Some(parent) = prepare_path.parent() {
                        engine_fs::virtual_fs::create_dir_all(parent).map_err(|e| {
                            format!("Could not create default level directory: {e}")
                        })?;
                    }

                    if !engine_fs::virtual_fs::exists(&prepare_path).unwrap_or(false) {
                        // The assets the starter level references first,
                        // so it loads complete.
                        if let Some(root) = prepare_path.parent().and_then(|p| p.parent()) {
                            starter.install_assets(root);
                        }
                        if let Some(bytes) = starter.level.as_deref() {
                            engine_fs::virtual_fs::save_file(&prepare_path, bytes).map_err(
                                |e| format!("Failed to write embedded default level: {e}"),
                            )?;
                        } else {
                            let world = scene_db.read_traced();
                            crate::scene_edit::level_io::save_to_file_with_editor_camera(
                                &world.world,
                                &prepare_path,
                                camera_state,
                            )?;
                        }
                        tracing::info!("Default level seeded at {:?}", prepare_path);
                    }
                    tracing::info!("Opening the startup level {:?}", prepare_path);
                    Ok::<_, String>(prepare_path)
                })
                .await;

            cx.update(|cx| {
                let _ = this.update(cx, |panel, cx| match result {
                    Ok(path) => panel.begin_scene_load(path, cx),
                    Err(error) => {
                        tracing::warn!("Could not prepare default level: {error}");
                        panel.shared_state.write().scene.stop_choosing();
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    /// Create the editor and start loading a level file in the background.
    ///
    /// The scene is cleared and reloaded into the existing shared `Arc<SceneDb>`
    /// so the renderer stays in sync. The panel appears immediately with a
    /// viewport hydration overlay while the file is loaded and applied. Load
    /// failures are logged after panel creation.
    pub fn new_with_path(
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let panel = Self::new_internal(window, cx);
        panel
            .shared_state
            .write()
            .scene
            .begin_opening(Some(path.clone()));
        // Not now: the caller may still have synchronous construction to do
        // before the window paints, and a load that starts (and can finish)
        // before the first frame never shows its progress bar.
        let this = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            _ = this.update(cx, |panel, cx| panel.begin_scene_load(path, cx));
        });
        Ok(panel)
    }

    /// Start a level load without blocking panel creation or the UI executor.
    pub(super) fn begin_scene_load(&self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        self.begin_scene_load_from(Some(path), None, cx);
    }

    /// File opens and untitled scenes share the same worker and loading overlay.
    pub(super) fn begin_scene_load_from(
        &self,
        path: Option<std::path::PathBuf>,
        embedded: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        let state_arc = self.shared_state.clone();
        let scene_db = {
            let mut state = state_arc.write();
            state.scene.begin_opening(path.clone());
            state.scene.shared_scene()
        };
        let loading = state_arc.read().editor_loading.begin("Loading scene…");
        cx.notify();
        let loading_state = state_arc.clone();
        let camera_mark = self.helio_mailbox.as_ref().map_or(0, |m| m.camera_mark());

        cx.spawn(async move |this, cx| {
            let load_path = path.clone();
            let executor = cx.background_executor().clone();
            let result: Result<
                (
                    crate::scene_edit::LevelEditorFileState,
                    crate::world_settings_data::WorldSettingsData,
                    Option<hand_over::Level>,
                    Option<plugin_editor_api::undo::DocumentId>,
                ),
                String,
            > = cx
                .background_executor()
                .spawn(async move {
                    use crate::scene_edit::level_io;

                    // Before the files are read: it may be the same level.
                    crate::ui::save::saves_done(&loading_state).await;

                    // What undo knows the level by: it asks the disk.
                    let document = load_path
                        .as_deref()
                        .map(plugin_editor_api::undo::DocumentId::for_path);

                    // Parse and migrate outside SceneDB's lock, then apply in
                    // short writes so readers can proceed between them.
                    let continued = match &embedded {
                        Some(_) => None,
                        None => hand_over::take(load_path.as_deref()),
                    };
                    let unsaved = match &continued {
                        Some(level) => level.unsaved()?,
                        None => None,
                    };
                    let known = match &continued {
                        Some(level) => level.known()?,
                        None => None,
                    };
                    let known_file = continued.as_ref().and_then(|level| level.file.clone());
                    // What is closed in its sublevels, before any of them shows.
                    let sublevels = engine_state::get_project_path()
                        .zip(load_path.as_ref())
                        .map(|(project, path)| {
                            crate::state::regions::remembered_sublevels(project.as_ref(), path)
                        })
                        .unwrap_or_default();
                    let mut prepared = match (load_path, unsaved) {
                        (Some(path), Some(contents)) => {
                            let mut prepared =
                                level_io::prepare_level_contents_for_hydration(contents, &path)?;
                            if let Some(known) = known {
                                prepared.compare_with(known);
                            }
                            if let Some(known) = known_file {
                                prepared.compare_with_file(known);
                            }
                            if let Some(level) = &continued {
                                prepared.deleted.clone_from(&level.deleted);
                            }
                            prepared
                        }
                        (Some(path), None) => {
                            use crate::state::{level_cameras, regions};
                            let project = engine_state::get_project_path();
                            let project = project.as_ref().map(std::path::Path::new);
                            let closed = project.and_then(|it| regions::remembered(it, &path));
                            let heads = project.and_then(|it| regions::heads_cache(it, &path));
                            let mut prepared = level_io::prepare_level_in_part(
                                &path,
                                closed.as_ref(),
                                heads.as_deref(),
                            )?;
                            // The files of a split level have no camera.
                            if prepared.editor.camera.is_none() {
                                prepared.editor.camera =
                                    project.and_then(|it| level_cameras::remembered(it, &path));
                            }
                            prepared
                        }
                        (None, unsaved) => {
                            // What another window hands over is not new.
                            let split = unsaved.is_none() && new_levels_are_split();
                            level_io::prepare_new_level_for_hydration(embedded.or(unsaved), split)?
                        }
                    };
                    // Here, on the worker and before the scene is locked.
                    prepared.read_classes();
                    let ahead = prepared.ahead.clone();
                    let total = prepared.total_work() as f32;
                    let mut completed = 0usize;
                    let set_progress = |value: f32| loading.set_progress(value);
                    set_progress(0.02);
                    // The renderer needs the level's pipeline to draw it. Given
                    // only at the end, the viewport reports that it has none
                    // for the whole load.
                    loading_state.write().scene.world_settings = prepared.world_settings.clone();
                    {
                        let mut scene = scene_db.write_traced();
                        level_io::clear_for_hydration(&mut scene.world);
                        engine_backend::scene::sublevel_display::set_choices(
                            &scene.world,
                            sublevels,
                        );
                    }

                    let mut objects = std::mem::take(&mut prepared.objects).into_iter().peekable();
                    while objects.peek().is_some() {
                        let mut scene = scene_db.write_traced();
                        let slice = std::time::Instant::now();
                        while slice.elapsed() < HYDRATION_SLICE {
                            let Some(object) = objects.next() else { break };
                            ahead.during(|| {
                                level_io::add_hydrated_object(&mut scene.world, object)
                            });
                            completed += 1;
                        }
                        engine_backend::scene::lock::SceneWriteGuard::unlock_fair(scene);
                        set_progress(0.05 + 0.78 * completed as f32 / total);
                    }
                    {
                        let mut scene = scene_db.write_traced();
                        level_io::convert_legacy_transforms(&mut scene.world, &prepared.version);
                    }
                    let mut records = std::mem::take(&mut prepared.components)
                        .into_iter()
                        .peekable();
                    while records.peek().is_some() {
                        let mut scene = scene_db.write_traced();
                        let slice = std::time::Instant::now();
                        while slice.elapsed() < HYDRATION_SLICE {
                            let Some((object_id, components)) = records.next() else {
                                break;
                            };
                            ahead.during(|| {
                                level_io::add_hydrated_components(
                                    &mut scene.world,
                                    &object_id,
                                    &components,
                                )
                            });
                            completed += components.len();
                        }
                        engine_backend::scene::lock::SceneWriteGuard::unlock_fair(scene);
                        set_progress(0.05 + 0.78 * completed as f32 / total);
                    }
                    set_progress(0.86);
                    {
                        let mut scene = scene_db.write_traced();
                        level_io::finish_prepared_hydration(&mut scene.world, &prepared);
                    }
                    // Asset workers compile shaders and decode meshes/textures.
                    // Waiting for them while holding SceneDB's write lock also
                    // freezes every UI panel that reads the world. Only bind
                    // completed work under the lock, then release it before
                    // yielding. Keep the loading token alive across the wait.
                    let deadline = std::time::Instant::now()
                        + engine_backend::scene::LEVEL_ASSET_WAIT;
                    loop {
                        // A bounded share per tick, so the lock is held briefly and
                        // the UI keeps answering while a big level binds. This
                        // also copies staged textures to the GPU: they count as
                        // pending work, and an idle renderer draws no frame
                        // that would copy them. So do textures that arrived
                        // coarse behind a full upload queue and still grow.
                        engine_backend::scene::pump_assets(&scene_db);
                        if !engine_backend::scene::assets_settling(&scene_db) {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            tracing::warn!(
                                "Scene assets are still loading; the renderer will continue loading them"
                            );
                            break;
                        }
                        executor.timer(std::time::Duration::from_millis(16)).await;
                    }
                    // After the files: what they hold is what the edits go over.
                    if let Some(level) = &continued {
                        level.restore_edits(&scene_db);
                    }
                    set_progress(0.98);
                    tracing::info!(
                        "Scene loaded from: {} (version: {})",
                        prepared.path.display(),
                        prepared.version
                    );
                    Ok((prepared.editor, prepared.world_settings, continued, document))
                })
                .await;

            cx.update(|cx| {
                let _ = this.update(cx, |panel, cx| {
                    let requested = path.clone();
                    match result {
                        Ok((editor_state, world_settings, continued, document)) => {
                            let camera = continued.as_ref().and_then(|level| level.camera.as_ref());
                            panel.apply_saved_camera_state(
                                camera.or(editor_state.camera.as_ref()),
                                camera_mark,
                            );
                            // What this editor hands over, or a copy that is
                            // being restored, is not asked about again.
                            if continued.is_none() {
                                panel.pending_recovery = autosave::offer_for(path.as_deref());
                            }
                            let mut state = state_arc.write();
                            // A plugin's kind of level opens in its own view
                            // (a 2D world: looking straight along -Z).
                            if let Some(kind) = path
                                .as_deref()
                                .and_then(crate::extend::level_kind_for_path)
                            {
                                state.editor.set_camera_mode((kind.camera_mode)());
                            }
                            state.scene.set_current_scene_as(path, document, false);
                            state.scene.world_settings = world_settings;
                            crate::extend::load_editor_data(&mut state, Some(&editor_state));
                            state.scene.has_unsaved_changes =
                                continued.as_ref().is_some_and(|level| level.is_unsaved());
                            state
                                .scene
                                .select_objects(&continued.map(|level| level.selection).unwrap_or_default());
                            state.scene.bump_revision(false);
                        }
                        Err(error) => tracing::error!("Open scene failed: {}", error),
                    }
                    let again = {
                        let mut state = state_arc.write();
                        state.scene.finish_opening(requested.as_deref());
                        state.scene.to_open_again(requested.as_deref())
                    };
                    if let Some(path) = again {
                        panel.begin_scene_load(path, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn new_internal(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _horizontal_resizable_state = ResizableState::new(cx);
        let _vertical_resizable_state = ResizableState::new(cx);

        // Load engine settings for frame pacing configuration
        let settings = EngineSettings::default_path()
            .map(|path| EngineSettings::load(&path))
            .unwrap_or_default();

        let _max_viewport_fps = settings.advanced.max_viewport_fps;

        // Construct editor state first: its scene owns the SceneDB-backed
        // store, and the renderer receives only its shared access handle.
        let state = LevelEditorState::new();
        let scene_store = state.scene.shared_scene();

        // Create the GPU render engine sharing the scene store Arc.
        let renderer_builder = GpuRendererBuilder::new(1600, 900)
            .scene_db(scene_store.clone())
            .construct_pump(state.scene.construct_pump.clone());
        let gpu_engine = Arc::new(Mutex::new(renderer_builder.build()));
        let render_enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));

        // The scene and HelioRenderer share the same store `Arc`, so every
        // add/remove/update made through the scene is visible to the
        // renderer's next sync pass without a separate write-through call.

        let shared_state = Arc::new(parking_lot::RwLock::new(state));
        // Reachable by the AI tools for as long as this panel lives (unregistered
        // in `Drop`), whatever level it shows or whether that was ever saved.
        crate::ai_sessions::register_editor(&shared_state);
        // Listed for the scene tools (the SceneDB Inspector) while this panel
        // lives, under whatever level it shows at the time.
        let published_scene = {
            let state = Arc::downgrade(&shared_state);
            engine_backend::services::scene_directory::publish(
                &scene_store,
                Box::new(move || {
                    let file = state.upgrade().and_then(|state| {
                        let state = state.try_read()?;
                        let file = state.scene.current_scene.as_ref()?.file_name()?;
                        Some(file.to_string_lossy().into_owned())
                    });
                    match file {
                        Some(file) => format!("Level: {file}"),
                        None => "Level editor".to_string(),
                    }
                }),
            )
        };

        // Temporary debug toggle: replace viewport with a solid yellow panel to
        // verify layout/overlap issues independently of GPU rendering.
        let debug_replace_with_yellow = false;

        // Create HelioViewport — renders via WgpuSurfaceHandle every GPUI frame.
        // It receives shared_state so viewport drop actions mutate the scene
        // through the same command path as the rest of the editor.
        let viewport = cx.new(|cx| {
            HelioViewport::new(
                gpu_engine.clone(),
                shared_state.clone(),
                debug_replace_with_yellow,
                "Level viewport",
                10,
                cx,
            )
        });

        // Poll for changes to the inputs this panel itself displays, at
        // 50 ms intervals. Sub-panels do NOT ride on this loop — each has
        // its own frame pump watching its own signature, so a scene edit
        // invalidates only the views that actually render scene data.
        //
        // This loop covers exactly three things:
        // - Play-In-Editor state (set by the build thread / GameViewport):
        //   `sync_game_tab` opens/closes the Game tab. Applied on the next
        //   render, guarded by `applied_pie_signature`.
        // - Title inputs (`current_scene`, `has_unsaved_changes`): re-render
        //   so the dock's tab title/icon/unsaved marker update.
        // - Selection + tool: pushed to Helio here rather than in `render`,
        //   which used to take a renderer lock several times a second for a
        //   change that happens once per click.
        // Fetched once here, not re-acquired via `gpu_engine.lock()` per
        // command -- see `HelioEditorMailbox`'s doc. `GpuRendererBuilder::build`
        // always sets `helio_renderer: Some(...)` synchronously, so this is
        // `Some` immediately after construction; `None` only if `gpu_engine`
        // somehow arrived pre-torn-down, which the `if let` call sites below
        // degrade out of harmlessly (same "skip this one tick" shape the old
        // `gpu_engine.lock()` sites already had on any lock failure).
        let helio_mailbox = gpu_engine
            .lock()
            .ok()
            .and_then(|engine| engine.editor_mailbox());

        Self::spawn_autosave(window, cx);

        let playback_host_id = engine_state::playback::new_playback_host_id();
        let poll_state = Arc::clone(&shared_state);
        // Text fields show the other participants' carets of a shared session.
        crate::core::collab::carets::SessionCarets::install(&shared_state, cx);
        let poll_gpu = gpu_engine.clone();
        let poll_mailbox = helio_mailbox.clone();
        let viewport_input_state = Arc::new(InputState::new());
        let poll_input = viewport_input_state.clone();
        let extra_viewports = split_viewports::ExtraViewports::default();
        let poll_extras = extra_viewports.clone();
        // A shared editing session runs on its own net thread; this only takes
        // what it left for the editor (flags, no I/O, no waiting). The net thread
        // wakes it when there is something, and it sleeps otherwise (a slow
        // fallback tick notices a session being opened or closed). It never waits for
        // the state lock: a busy frame is retried in 2 ms. Detached: it ends
        // with the panel.
        let collab_state = Arc::clone(&shared_state);
        cx.spawn(async move |this, cx| {
            loop {
                let open = collab_state.read().scene.collab.is_some();
                let wake = crate::core::collab::wake_channel().1.clone();
                {
                    let timer = cx
                        .background_executor()
                        .timer(std::time::Duration::from_millis(if open {
                            100
                        } else {
                            250
                        }));
                    smol::future::or(
                        async {
                            let _ = wake.recv().await;
                        },
                        timer,
                    )
                    .await;
                }
                let (notify, refresh, reload) = loop {
                    let project = project_session::current();
                    let drained = collab_state.try_write().map(|mut s| {
                        // Inside the closure: a scope held over the await below would
                        // swallow whatever else the UI thread ran meanwhile.
                        profiling::profile_scope!("collab::ui::drain_tick");
                        let driven = crate::core::collab::session::drive(&mut s, project.clone());
                        let selection = s.scene.selected_objects();
                        let (notify, refresh) = match s.scene.pump_collab(&selection) {
                            Some(pump) => (
                                pump.remote_changed || pump.presence_changed || pump.views_changed,
                                pump.presence_changed || (pump.remote_changed && !pump.moves_only),
                            ),
                            None => (false, false),
                        };
                        (
                            notify || driven.changed,
                            refresh || driven.changed,
                            driven.reload,
                        )
                    });
                    match drained {
                        Some(r) => break r,
                        None => {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(2))
                                .await;
                        }
                    }
                };
                if let Some(path) = reload {
                    let _ = cx
                        .update(|cx| this.update(cx, |panel, cx| panel.begin_scene_load(path, cx)));
                }
                if notify {
                    let alive = cx.update(|cx| {
                        let alive = this.update(cx, |_, cx| cx.notify()).is_ok();
                        // The others' carets are drawn by text fields in other panels.
                        if refresh {
                            cx.refresh_windows();
                        }
                        alive
                    });
                    if !alive {
                        break;
                    }
                } else if this.update(cx, |_, _| ()).is_err() {
                    break;
                }
            }
            // The tab is closed. The state outlives it while a task still holds
            // it (this one does), so the level is given up here for the others
            // to take over.
            let mut state = collab_state.write();
            state.scene.shared_level = Default::default();
            if state.scene.collab.is_some() {
                state.scene.stop_collab();
            }
        })
        .detach();
        let poller = cx.spawn(async move |this, cx| {
            let mut last: Option<(
                (bool, bool, bool, bool, u64),
                (Option<std::path::PathBuf>, bool),
                (Option<String>, TransformTool),
                Option<(u64, bool)>,
            )> = None;
            let mut shown_levels = engine_backend::scene::sublevel_display::applied_generation();
            let mut streaming = crate::ui::streaming_findings::StreamingFindings::default();
            let mut missing = crate::ui::missing_files::MissingFiles::default();
            let mut outside = crate::ui::outside_changes::OutsideChanges::default();
            loop {
                // A shared session moves presence (carets, cameras, selections)
                // through this loop: a frame, not three, between a key press
                // and the other editor drawing it. Alone, 50 ms is plenty.
                let tick = if poll_state.read().scene.collab.is_some() {
                    16
                } else {
                    50
                };
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(tick))
                    .await;
                // A sublevel's file is read by a worker and lands in some
                // frame's sync: the hierarchy shows it from the next revision.
                let applied = engine_backend::scene::sublevel_display::applied_generation();
                if applied != shown_levels {
                    shown_levels = applied;
                    poll_state.write().scene.bump_revision(false);
                }
                // Report Play-In-Editor status to the engine-global playback state.
                super::playback_host::publish_playback_status(playback_host_id, &poll_state.read());
                // A plugin's interaction that ended (a released sculpt
                // stroke) becomes one undo step once the render thread
                // applied its last samples.
                if crate::extend::interaction_in_progress(&poll_state.read()) {
                    let mut s = poll_state.write();
                    crate::extend::finish_interactions(&mut s, false);
                }
                // A Stop the Game viewport did not process in time still
                // restores the editor world.
                if poll_state.read().play.pie.restore_after_stop {
                    let mut s = poll_state.write();
                    crate::ui::panel::pie::finish_stop(&mut s, false);
                }
                // An edit asked for the camera elsewhere (a new voxel
                // world's view of its ground).
                let asked = poll_state.read().editor.camera_request.is_some();
                let camera = asked
                    .then(|| poll_state.write().editor.camera_request.take())
                    .flatten();
                if let (Some(camera), Some(mailbox)) = (camera, &poll_mailbox) {
                    mailbox.queue_camera(EditorCameraState {
                        position: camera.position,
                        yaw: camera.yaw,
                        pitch: camera.pitch,
                    });
                }
                // The fly speed belongs to the viewport's controls: apply one
                // asked for without them, and mirror theirs back.
                let asked_speed = poll_state.read().editor.camera_speed_request;
                let speed = poll_input.get_move_speed();
                if let Some(asked) = asked_speed {
                    poll_state.write().editor.camera_speed_request = None;
                    poll_input.adjust_move_speed(asked - speed);
                } else if poll_state.read().editor.camera_move_speed != speed {
                    poll_state.write().editor.camera_move_speed = speed;
                }
                // What a streaming level keeps loaded, and a finding's
                // "Select these objects".
                if let Some(ids) = streaming.follow(&poll_state) {
                    let mut s = poll_state.write();
                    s.scene.select_objects(&ids);
                    s.scene.pending_selection_sync = true;
                    s.scene.bump_revision(false);
                    drop(s);
                    cx.update(|cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
                // Files that its objects name and that are not there.
                missing.follow(&poll_state);
                // Another program changed the level's files.
                outside.follow(&poll_state);
                // Viewports added by the split buttons (dropped ones pruned).
                let extras = poll_extras.live();
                // Undo/redo from a caller without a renderer handle (the AI
                // tools) may have changed the selection. Cleared only once
                // the gizmo follows it.
                if poll_state.read().scene.pending_selection_sync {
                    if let Ok(mut engine) = poll_gpu.try_lock() {
                        poll_state.write().scene.pending_selection_sync = false;
                        engine.sync_selection_to_helio();
                        for extra in &extras {
                            if let Ok(mut engine) = extra.gpu.try_lock() {
                                engine.sync_selection_to_helio();
                            }
                        }
                    }
                }
                // The level's render pipeline (World Settings) reaches every
                // viewport's renderer; a change rebuilds it at a frame boundary.
                let pipeline = poll_state.read().scene.render_pipeline();
                if let Some(pipeline) = pipeline {
                    for mailbox in poll_mailbox
                        .iter()
                        .chain(extras.iter().map(|extra| &extra.mailbox))
                    {
                        mailbox.set_render_pipeline(pipeline.clone());
                    }
                }
                // A shared editing session is pumped by its own, faster loop
                // (below): a drag is shared and shown frame by frame.
                // Finished moves become undo steps, whichever viewport made
                // them, and the controller's undo and redo run after the
                // moves queued before them.
                let edits: Vec<_> = poll_mailbox
                    .iter()
                    .chain(extras.iter().map(|extra| &extra.mailbox))
                    .flat_map(|mailbox| mailbox.take_edits())
                    .collect();
                if !edits.is_empty() {
                    let mut stepped = false;
                    let step = |redo| {
                        let executor = cx.background_executor();
                        crate::ui::regions::step_history(&poll_state, redo, executor)
                    };
                    for edit in edits {
                        match edit {
                            ViewportEdit::Moved(drag) => {
                                let mut s = poll_state.write();
                                if s.scene.takes_back_drag(&drag.moved) {
                                    continue;
                                }
                                crate::extend::tool_handles_moved(&mut s, &drag.moved);
                                s.scene.record_gizmo_drag(&drag.moved);
                            }
                            ViewportEdit::Undo => stepped |= step(false),
                            ViewportEdit::Redo => stepped |= step(true),
                        }
                    }
                    // The step may have changed the selection.
                    poll_state.write().scene.pending_selection_sync |= stepped;
                    if stepped {
                        cx.update(|cx| {
                            let _ = this.update(cx, |_, cx| cx.notify());
                        });
                    }
                }
                // A gizmo drag on a Static/Stationary object; the
                // notification needs a window, so render shows it.
                if let Some(warning) = poll_mailbox
                    .iter()
                    .chain(extras.iter().map(|extra| &extra.mailbox))
                    .find_map(|mailbox| mailbox.take_static_drag_warning())
                {
                    cx.update(|cx| {
                        let _ = this.update(cx, |panel, cx| {
                            panel.pending_static_drag_warning = Some(warning);
                            cx.notify();
                        });
                    });
                }
                // A refused command's notice needs a window too, whichever panel ran it.
                let has_notice = {
                    let scene = &poll_state.read().scene;
                    let failed = scene.write_failure.lock().is_some();
                    failed || scene.pending_notice.is_some() || scene.pending_ask.is_some()
                };
                if has_notice {
                    cx.update(|cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
                // Play needs a window; render starts it.
                if poll_state.read().play.pie.play_requested {
                    cx.update(|cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
                let snapshot = {
                    let s = poll_state.read();
                    (
                        (
                            s.play.pie.building,
                            s.play.pie.active,
                            s.play.pie.pending_start.is_some(),
                            s.play.pie.last_error.is_some(),
                            // Class updates rebuilt placed instances.
                            s.scene.class_updates,
                        ),
                        (s.scene.current_scene.clone(), s.scene.has_unsaved_changes),
                        (s.scene.selected_object(), s.editor.current_tool),
                        // A box select of sub-objects changes no object's selection.
                        s.scene.sub_object_selection(),
                    )
                };

                let (pie_changed, title_changed, selection_changed) = match &last {
                    Some(last) => (
                        snapshot.0 != last.0,
                        snapshot.1 != last.1,
                        snapshot.2 != last.2,
                    ),
                    None => (true, true, true),
                };

                if selection_changed {
                    // Selection or tool changed: sync both into the renderer.
                    // `.try_lock()`, never a blocking lock — this runs on the
                    // UI thread; a missed tick is corrected by the next one.
                    if let Ok(mut engine) = poll_gpu.try_lock() {
                        let (_, tool) = &snapshot.2;
                        let (_, helio_mode) = Self::tool_to_gizmo(*tool);
                        engine.queue_gizmo_mode(helio_mode);
                        engine.sync_selection_to_helio();
                    }
                    for extra in &extras {
                        if let Ok(mut engine) = extra.gpu.try_lock() {
                            let (_, tool) = &snapshot.2;
                            let (_, helio_mode) = Self::tool_to_gizmo(*tool);
                            engine.queue_gizmo_mode(helio_mode);
                            engine.sync_selection_to_helio();
                        }
                    }
                }

                if pie_changed || title_changed {
                    cx.update(|cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }

                // The inspector shows the count and whether the box select's limit cut it.
                if last.as_ref().is_some_and(|last| last.3 != snapshot.3) {
                    cx.update(|cx| cx.refresh_windows());
                }

                last = Some(snapshot);
            }
        });

        let playback_host = Self::bind_playback_host(playback_host_id, window, cx);

        let toolbar = cx.new(|cx| {
            ToolbarView::new(
                window,
                cx,
                shared_state.clone(),
                gpu_engine.clone(),
                helio_mailbox.clone(),
                viewport_input_state.clone(),
            )
        });
        let class_updates =
            crate::core::asset_updates::subscribe_class_updates(shared_state.clone());
        let asset_reloads =
            crate::core::asset_updates::subscribe_asset_reloads(shared_state.clone());

        let key_watch = Self::watch_keys(cx);

        Self {
            focus_handle: cx.focus_handle(),
            pressed_key: None,
            _key_watch: key_watch,
            confirm: ui::confirm::ConfirmHost::new(cx),
            toolbar,
            viewport_input_state,
            viewport,
            gpu_engine: gpu_engine.clone(),
            helio_mailbox,
            render_enabled,
            extra_viewports,
            _class_updates: class_updates,
            _asset_reloads: asset_reloads,
            decoration: parking_lot::Mutex::new(TabDecoration::default()),
            shared_state,
            _published_scene: published_scene,
            workspace: None,
            viewport_panel: None,
            game_panel: None,
            _playback_host: playback_host,
            applied_pie_signature: None,
            applied_mode_layout: None,
            mode_panels: std::collections::HashMap::new(),
            level_panels: std::collections::HashMap::new(),
            _root_input_poller: poller,
            pending_static_drag_warning: None,
            pending_recovery: None,
            warned_static_drags: Default::default(),
        }
    }
}

/// Whether the project's new levels are split into regions.
fn new_levels_are_split() -> bool {
    use pulsar_settings::project::streaming;
    let split = engine_state::global_config().get(
        streaming::NS,
        streaming::OWNER,
        streaming::SPLIT_NEW_LEVELS,
    );
    split.is_ok_and(|split| split.as_bool().unwrap_or(false))
}
