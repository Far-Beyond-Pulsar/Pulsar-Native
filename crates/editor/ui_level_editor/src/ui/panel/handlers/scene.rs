use super::*;
use crate::scene_edit::{framing, one_file};
use crate::state::outside::Ask;
use crate::state::regions::RegionsBusy;
use engine_backend::scene::level_streaming::heads;
use rust_i18n::t;
use std::path::PathBuf;
use ui::confirm::Confirmation;
use ui::ContextModal as _;

impl LevelEditorPanel {
    /// Run `replace`, which loads another scene, first asking when this one
    /// has unsaved changes or is still being saved.
    fn replacing_scene(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        replace: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let name = {
            let state = self.shared_state.read();
            state.scene.is_unsaved().then(|| {
                state
                    .scene
                    .current_scene
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| t!("LevelEditor.UntitledLevel").to_string())
            })
        };
        let Some(name) = name else {
            replace(self, window, cx);
            return;
        };
        let what = Confirmation::discard_unsaved(&[name.into()]);
        self.confirm.ask(what, window, cx, replace);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_split_into_regions(
        &mut self,
        _: &SplitIntoRegions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_to_convert(true, window, cx);
    }

    pub(in crate::ui::panel) fn on_convert_to_one_file(
        &mut self,
        _: &ConvertToOneFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_to_convert(false, window, cx);
    }

    /// Convert the level once the person agrees: it writes many files, or
    /// deletes them.
    fn ask_to_convert(&mut self, split: bool, window: &mut Window, cx: &mut Context<Self>) {
        let refused = {
            let state = self.shared_state.read();
            let scene = &state.scene;
            if scene.current_scene.is_none() {
                Some(t!("LevelEditor.Regions.NoFile"))
            } else if scene.collab.is_some() || scene.is_play_mode() {
                Some(t!("LevelEditor.Regions.InUse"))
            } else {
                None
            }
        };
        if let Some(refused) = refused {
            notify(refused.into_owned(), false, window, cx);
            return;
        }
        let (title, detail) = if split {
            (
                t!("LevelEditor.Menu.SplitIntoRegions"),
                t!("LevelEditor.Regions.AskSplit"),
            )
        } else {
            (
                t!("LevelEditor.Menu.ConvertToOneFile"),
                t!("LevelEditor.Regions.AskOneFile"),
            )
        };
        let what = Confirmation::new(title.to_string()).message(detail.to_string());
        self.confirm
            .ask(what, window, cx, move |panel, window, cx| {
                panel.convert_level(split, window, cx);
            });
        cx.notify();
    }

    /// Save the level, write it in the other form and open it again.
    fn convert_level(&mut self, split: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.shared_state.read().scene.current_scene.clone() else {
            return;
        };
        let this = cx.entity().downgrade();
        let state = self.shared_state.clone();
        let converted = path.clone();
        let camera = self.current_editor_camera_state();
        crate::ui::save::save_in_background(
            self.shared_state.clone(),
            path,
            camera.clone(),
            crate::ui::save::SaveKind::Level,
            window,
            cx,
            move |saved, window, cx| {
                // What went wrong with the save is on screen already.
                if !matches!(saved, Ok(crate::ui::save::SaveOutcome::Saved)) {
                    return;
                }
                let converting = {
                    let state = state.read();
                    // Another level may be open by now.
                    if state.scene.tab_file() != Some(&*converted) {
                        return;
                    }
                    let converting = state.scene.begin_converting(&converted);
                    converting.map(|it| (it, state.editor_loading.begin("Converting the level…")))
                };
                let (converting, loading) = match converting {
                    Ok(converting) => converting,
                    Err(busy) => {
                        let why = match busy {
                            RegionsBusy::Unsaved => t!("LevelEditor.Regions.NoFile").into_owned(),
                            RegionsBusy::InUse => t!("LevelEditor.Regions.InUse").into_owned(),
                            RegionsBusy::Saving | RegionsBusy::Held | RegionsBusy::Converted => {
                                busy.text()
                            }
                        };
                        notify(why, false, window, cx);
                        return;
                    }
                };
                let (held, files) = (converting.held, converting.files);
                let level = converted.clone();
                let work = cx.background_executor().spawn(async move {
                    let result = convert_files(&level, split, camera);
                    if result.is_ok() {
                        state.write().scene.have_converted();
                    }
                    // Not earlier: a load that waits for this ends the hold.
                    drop(files);
                    result
                });
                window
                    .spawn(cx, async move |cx| {
                        let result = work.await;
                        cx.update(|window, cx| {
                            _ = this.update(cx, |panel, cx| match result {
                                Ok(message) => {
                                    notify(message, true, window, cx);
                                    panel.open_converted(converted, window, cx);
                                }
                                Err(error) => {
                                    tracing::error!("{}: {error}", converted.display());
                                    notify(error, false, window, cx);
                                }
                            });
                        })
                        .ok();
                        // Not before the load has begun: edits are refused while it
                        // runs too.
                        drop((held, loading));
                    })
                    .detach();
            },
        );
    }

    /// Open the level `path` again, whose files have another form since. When
    /// another one is on its way that one stays, or if it cannot be opened,
    /// `path` is opened then (`SceneDomain::to_open_again`).
    fn open_converted(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (is_open, is_changed) = {
            let state = self.shared_state.read();
            let scene = &state.scene;
            let is_open = scene.tab_file() == Some(&*path) && !scene.is_loading();
            (is_open, scene.has_unsaved_changes)
        };
        if !is_open {
            return;
        }
        // By a plugin's tool or a gizmo, which are not stopped.
        if is_changed {
            let lost = t!("LevelEditor.Regions.Lost").into_owned();
            notify(lost, false, window, cx);
        }
        // Its objects may have other ids: a load starts a new undo history too.
        self.begin_scene_load(path, cx);
    }

    /// Another program changed the file of the open level, which is in one file.
    pub(in crate::ui::panel) fn on_file_changed(
        &mut self,
        ask: Ask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.shared_state.read().scene.current_scene.clone() else {
            return;
        };
        if ask == Ask::OpenAgain {
            crate::ui::panel::discard_recovery(&self.shared_state);
            self.begin_scene_load(path, cx);
            return;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let what = Confirmation::new(t!("LevelEditor.FileChanged.Title").to_string())
            .message(t!("LevelEditor.FileChanged.Message", name = name).to_string())
            .ok_text(t!("LevelEditor.FileChanged.SaveOver").to_string())
            .danger();
        self.confirm
            .ask(what, window, cx, move |panel, window, cx| {
                let state = panel.shared_state.clone();
                // Another level may be open by now.
                if state.read().scene.current_scene.as_ref() != Some(&path) {
                    return;
                }
                let camera = panel.current_editor_camera_state();
                let file = one_file::of(&state.read().scene.world());
                let known = {
                    let path = path.clone();
                    cx.background_executor()
                        .spawn(async move { one_file::keep_editors(&file, &path) })
                };
                window
                    .spawn(cx, async move |cx| {
                        let known = known.await;
                        cx.update(|window, cx| match known {
                            Ok(()) => crate::ui::save::save_level(state, path, camera, window, cx),
                            Err(error) => notify(error, false, window, cx),
                        })
                        .ok();
                    })
                    .detach();
            });
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_open_scene(
        &mut self,
        _: &OpenScene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replacing_scene(window, cx, |panel, _, cx| panel.pick_scene(cx));
    }

    fn pick_scene(&mut self, cx: &mut Context<Self>) {
        use ui_common::file_picker::{pick, Options, Scope, Selection};
        let scope = engine_state::get_project_path()
            .map(|path| Scope::Sandboxed(path.into()))
            .unwrap_or(Scope::Unsandboxed);
        let mut options = Options::new(
            scope,
            Selection::files(crate::extend::level_file_extensions()),
        );
        options.start_directory = self
            .shared_state
            .read()
            .scene
            .current_scene
            .as_ref()
            .and_then(|path| path.parent().map(ToOwned::to_owned));
        let picked = pick("Open Scene", options, cx);
        cx.spawn(async move |this, cx| {
            if let Some(path) = picked.await.and_then(|paths| paths.into_iter().next()) {
                cx.update(|cx| {
                    let _ = this.update(cx, |panel, cx| {
                        crate::ui::panel::discard_recovery(&panel.shared_state);
                        panel.begin_scene_load(path, cx);
                    });
                });
            }
        })
        .detach();
    }

    pub(in crate::ui::panel) fn on_new_scene(
        &mut self,
        _: &NewScene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replacing_scene(window, cx, |panel, _, cx| panel.new_scene(cx));
    }

    fn new_scene(&mut self, cx: &mut Context<Self>) {
        let embedded = engine_state::EngineContext::global().and_then(|ctx| {
            ctx.store
                .get_or_init::<engine_state::NewProjectContent>()
                .read()
                .level
                .as_ref()
                .map(|level| level.to_vec())
        });
        crate::ui::panel::discard_recovery(&self.shared_state);
        self.begin_scene_load_from(None, embedded, cx);
    }

    pub(in crate::ui::panel) fn on_focus_selected(
        &mut self,
        _: &FocusSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        let camera = self.current_editor_camera_state();
        // Not waited for: the renderer holds it while it draws.
        let fov_y = self.gpu_engine.try_lock().ok();
        let fov_y = fov_y.and_then(|engine| engine.editor_fov_y());
        let fov_y = fov_y.unwrap_or(framing::DEFAULT_FOV_Y);
        let framed = {
            let state = self.shared_state.read();
            let world = state.scene.world();
            engine_backend::scene::SceneWorldExt::selected_entity(&*world)
                .and_then(|entity| focus_camera(&world, entity, camera.as_ref(), fov_y))
        };
        if let Some(framed) = framed {
            self.fly_editor_camera_to(&framed);
        }
        cx.notify();
    }
}

/// A camera framing `entity`: as a plugin frames it
/// ([`crate::extend::CameraFraming`]: a voxel world over its ground), or back
/// from any other object along the current view until its bounds fit
/// ([`framing`]).
fn focus_camera(
    world: &pulsar_scenedb::World,
    entity: pulsar_scenedb::Entity,
    camera: Option<&crate::scene_edit::LevelEditorCameraState>,
    fov_y: f32,
) -> Option<crate::scene_edit::LevelEditorCameraState> {
    use glam::DVec3;
    let eye = camera.map_or(DVec3::ZERO, |c| DVec3::from_array(c.position));
    let forward = camera.map_or(DVec3::NEG_Z, |c| {
        let (sy, cy) = f64::from(c.yaw).sin_cos();
        let (sp, cp) = f64::from(c.pitch).sin_cos();
        DVec3::new(sy * cp, sp, -cy * cp)
    });
    let (position, forward) =
        if let Some(framed) = crate::extend::frame_object(world, entity, eye, forward) {
            match framed {
                Ok(framed) => framed,
                Err(error) => {
                    tracing::warn!("Focus: {error}");
                    return None;
                }
            }
        } else {
            let position = framing::viewpoint(world, entity, forward, fov_y);
            (position, forward)
        };
    Some(crate::scene_edit::LevelEditorCameraState {
        position: position.to_array(),
        yaw: forward.x.atan2(-forward.z) as f32,
        pitch: forward.y.clamp(-1.0, 1.0).asin() as f32,
    })
}

/// Runs on a worker. What to tell the user.
fn convert_files(
    path: &std::path::Path,
    split: bool,
    camera: Option<crate::scene_edit::LevelEditorCameraState>,
) -> Result<String, String> {
    // It opens whole: what was closed in it before was of its old files.
    if let Some(project) = engine_state::get_project_path() {
        if let Err(error) = crate::state::regions::remember(project.as_ref(), path, None) {
            tracing::warn!("Which regions were closed is not forgotten: {error:#}");
        }
    }
    if split {
        let name = engine_state::get_project_path()
            .and_then(|project| Some(path.strip_prefix(project).ok()?.to_owned()))
            .unwrap_or_else(|| path.to_owned());
        let name = name.to_string_lossy().replace('\\', "/");
        let done =
            level_files::split_into_regions(path, &name, heads).map_err(|e| format!("{e:#}"))?;
        for (old, new) in &done.ids {
            tracing::debug!("The object {old} is {new} now");
        }
        // It was in the one file, and is in none now.
        if let Some(camera) = camera {
            crate::state::level_cameras::remember(path, camera);
        }
        return Ok(t!("LevelEditor.Regions.Split", count => done.objects).to_string());
    }
    let problems = level_files::convert_to_one_file(path).map_err(|e| format!("{e:#}"))?;
    match problems.len() {
        0 => Ok(t!("LevelEditor.Regions.OneFile").to_string()),
        count => {
            for problem in &problems {
                tracing::error!("{problem:?}");
            }
            Err(t!("LevelEditor.Regions.Problems", count => count).to_string())
        }
    }
}

fn notify(message: String, good: bool, window: &mut Window, cx: &mut App) {
    use ui::notification::Notification;
    let title = t!("LevelEditor.Regions.Title").to_string();
    let notification = if good {
        Notification::success(title)
    } else {
        Notification::error(title)
    };
    window.push_notification(notification.message(message), cx);
}
