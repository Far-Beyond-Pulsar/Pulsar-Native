use super::*;
use crate::scene_edit::classes::{self, HeldClass};
use crate::ui::viewport::renderer_lock::lock_for_ui;
use editor_task_queue::{TaskDescription, TaskDuration};
use engine_backend::scene::pick::standing_on;

/// How soon a class that could not be read is read again while it is dragged.
const CLASS_READ_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether the dragged file is there. A drag samples the pointer on every
/// move and the UI thread never asks the disk, so a task asks once a drag.
pub(super) struct DragFile {
    path: PathBuf,
    /// `None` until the task answers.
    there: Option<bool>,
}

/// What a pointer sample does about the dragged file.
#[derive(Debug, PartialEq, Eq)]
enum DragSample {
    /// The first sample of this file: ask, and place meanwhile.
    Ask,
    /// There, or not answered yet.
    Place,
    /// Not there.
    Refuse,
}

fn sample_drag_file(held: &mut Option<DragFile>, path: &std::path::Path) -> DragSample {
    match held {
        Some(file) if file.path == path => match file.there {
            Some(false) => DragSample::Refuse,
            _ => DragSample::Place,
        },
        _ => {
            *held = Some(DragFile {
                path: path.to_path_buf(),
                there: None,
            });
            DragSample::Ask
        }
    }
}

/// Keep the task's answer. `true` when the preview of this drag has to go.
/// An answer for a drag that ended, or for another file, changes nothing.
fn answer_drag_file(held: &mut Option<DragFile>, path: &std::path::Path, there: bool) -> bool {
    match held {
        Some(file) if file.path == path && file.there.is_none() => {
            file.there = Some(there);
            !there
        }
        _ => false,
    }
}

/// Where reading the dragged class is.
pub(super) enum ClassRead {
    Reading,
    Ready(HeldClass),
    Failed(Instant),
}

/// Read the class in `dir` on an editor task and hand the result to `apply`
/// on the UI thread. A drag previews and places from it, so the drop reads no
/// file on the UI thread.
fn read_class(
    dir: PathBuf,
    window: &mut Window,
    cx: &mut Context<HelioViewport>,
    apply: impl FnOnce(
            &mut HelioViewport,
            Result<HeldClass, String>,
            &mut Window,
            &mut Context<HelioViewport>,
        ) + 'static,
) {
    let (send, receive) = smol::channel::bounded(1);
    let description =
        TaskDescription::new("Read a class to place it", "classes", TaskDuration::Short);
    editor_task_queue::global().submit(description, move |_| {
        let _ = send.send_blocking(classes::read_class_dir(&dir));
        Ok::<(), String>(())
    });
    cx.spawn_in(window, async move |viewport, cx| {
        let read = receive
            .recv()
            .await
            .unwrap_or_else(|_| Err("The class could not be read".to_string()));
        let _ = viewport.update_in(cx, |viewport, window, cx| apply(viewport, read, window, cx));
    })
    .detach();
}

impl HelioViewport {
    /// The dragged class at `path`, if it has been read and not updated since;
    /// otherwise a read of it is started and the preview waits.
    fn placement_class(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<HeldClass> {
        match &self.placement_class {
            Some((of, read)) if of.as_path() == path => match read {
                ClassRead::Reading => return None,
                ClassRead::Ready(held) if held.current().is_some() => return Some(held.clone()),
                ClassRead::Failed(at) if at.elapsed() < CLASS_READ_RETRY => return None,
                ClassRead::Ready(_) | ClassRead::Failed(_) => {}
            },
            _ => {}
        }
        let path = path.to_path_buf();
        self.placement_class = Some((path.clone(), ClassRead::Reading));
        read_class(
            path.clone(),
            window,
            cx,
            move |viewport, read, window, cx| {
                // Another drag may have asked for another class since.
                let wanted = matches!(
                    &viewport.placement_class,
                    Some((of, ClassRead::Reading)) if *of == path
                );
                if !wanted {
                    return;
                }
                // The drag is over: a later one reads the class again.
                if !cx.has_active_drag() {
                    viewport.placement_class = None;
                    return;
                }
                let read = match read {
                    Ok(held) => ClassRead::Ready(held),
                    Err(error) => {
                        tracing::warn!("Could not read the dragged class: {error}");
                        ClassRead::Failed(Instant::now())
                    }
                };
                viewport.placement_class = Some((path.clone(), read));
                if let Some((payload, (x, y))) = viewport.pending_placement.clone() {
                    if std::path::Path::new(&payload.engine_path) == path {
                        viewport.update_active_placement(&payload, x, y, window, cx);
                    }
                }
            },
        );
        None
    }

    /// A Blueprint was released before its class was read: place it where it
    /// was released once it is, unless the level is no longer the one it was
    /// dropped on.
    fn place_class_when_read(
        &mut self,
        payload: &AssetPayload,
        (norm_x, norm_y): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = lock_for_ui(&self.gpu_engine)
            .and_then(|engine| engine.editor_placement_position(norm_x, norm_y, None));
        let rotation = self.standing_rotation((norm_x, norm_y), None);
        let level = self.shared_state.read().scene.level_epoch;
        let name = payload.name.clone();
        self.placement_class = None;
        self.pending_placement = None;
        self.placement_retry_needed = false;
        read_class(
            PathBuf::from(&payload.engine_path),
            window,
            cx,
            move |viewport, read, window, cx| {
                let placed = read
                    .and_then(|held| viewport.place_held_class(&held, position, rotation, level));
                match placed {
                    Ok(()) => window.push_notification(
                        Notification::success(t!("Notification.Title.AddedToScene").to_string())
                            .message(t!("Notification.Message.Placed", name => &name).to_string()),
                        cx,
                    ),
                    Err(error) => {
                        tracing::error!("Failed to place {name}: {error}");
                        window.push_notification(
                            Notification::error(
                                t!("Notification.Title.PlacementFailed").to_string(),
                            )
                            .message(
                                t!(
                                    "Notification.Message.FailedToPlace",
                                    name => &name,
                                    error => error
                                )
                                .to_string(),
                            ),
                            cx,
                        );
                    }
                }
            },
        );
    }

    /// Place a class read after its drop, as one undo step.
    fn place_held_class(
        &mut self,
        held: &HeldClass,
        position: Option<[f64; 3]>,
        rotation: Option<[f32; 3]>,
        level: u64,
    ) -> Result<(), String> {
        let template = held
            .current()
            .ok_or("The class changed while it was read; drop it again")?;
        let position = position.ok_or("There is no position under the release point")?;
        let mut state = self.shared_state.write();
        if state.scene.level_epoch != level
            || state.scene.is_play_mode()
            || state.scene.is_loading()
            || state.scene.is_out_of_sync()
        {
            return Err("The level it was dropped on is no longer open for editing".to_string());
        }
        let before = crate::scene_edit::history::capture_history_subset(&state.scene.world(), &[]);
        let transform = Transform {
            position,
            rotation: rotation.unwrap_or_default(),
            ..Transform::default()
        };
        let id = classes::instantiate_template(
            &mut state.scene.world_mut(),
            template,
            Default::default(),
            None,
            &transform,
            None,
        )
        .and_then(|ids| ids.into_iter().next())
        .ok_or("Could not place the class")?;
        Self::commit_placement(&mut state, id, before, None, None);
        Ok(())
    }

    /// With surface snapping on, the rotation that stands a dropped object on
    /// the surface under the release point.
    fn standing_rotation(
        &self,
        (norm_x, norm_y): (f32, f32),
        ignore_id: Option<&str>,
    ) -> Option<[f32; 3]> {
        if !self.shared_state.read().editor.surface_snap {
            return None;
        }
        lock_for_ui(&self.gpu_engine)
            .and_then(|engine| engine.editor_placement_normal(norm_x, norm_y, ignore_id))
            .map(|normal| standing_on(normal.into()))
    }

    /// Record a placed object as one undo step, move it to `release_position`,
    /// stand it at `release_rotation` and select it.
    fn commit_placement(
        state: &mut LevelEditorState,
        id: String,
        before: crate::scene_edit::SceneHistorySnapshot,
        release_position: Option<[f64; 3]>,
        release_rotation: Option<[f32; 3]>,
    ) {
        // The shared session saw the object where the placement started; the
        // drop is one more edit of it.
        let shared_before = state.scene.collab_capture(std::slice::from_ref(&id));
        if release_position.is_some() || release_rotation.is_some() {
            crate::scene_edit::objects::set_transform(
                &state.scene.world(),
                &id,
                release_position,
                release_rotation,
                None,
            );
        }
        let after = crate::scene_edit::history::capture_history_subset(
            &state.scene.world(),
            std::slice::from_ref(&id),
        );
        state.scene.commit_labeled_checkpoint(
            before,
            after,
            Some(crate::scene_edit::history::UndoLabel::Key(
                "LevelEditor.Undo.Add",
            )),
        );
        state
            .scene
            .collab_record(shared_before, std::slice::from_ref(&id));
        state.scene.bump_revision(true);
        let _ = execute_command(state, SceneCommand::SelectObject { id: Some(id) });
    }

    pub(super) fn supports_asset_placement(payload: &AssetPayload) -> bool {
        !payload.is_source_model()
            && (matches!(
                payload.kind,
                AssetKind::Mesh | AssetKind::Scene | AssetKind::Blueprint
            ) || component_for_asset(&payload.kind).is_some())
    }

    pub(super) fn update_active_placement(
        &mut self,
        payload: &AssetPayload,
        norm_x: f32,
        norm_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Self::supports_asset_placement(payload) || self.refuses_drop() {
            return;
        }
        let path = PathBuf::from(&payload.engine_path);
        // Remember every pointer sample before querying the renderer. The
        // render thread owns the same mutex and a missed try_lock must never
        // turn into a stale release position.
        self.pending_placement = Some((payload.clone(), (norm_x, norm_y)));
        // Watch the drag from its first sample, the class read included: when
        // it ends elsewhere, what it asked for is forgotten, so a read that
        // lands during a later drag places nothing.
        let start_monitor = !self.placement_monitor_running;
        self.placement_monitor_running = true;
        if payload.kind != AssetKind::Blueprint && !self.drag_file_may_be_there(&path, cx) {
            // The monitor forgets the answer when the drag ends.
            if start_monitor {
                self.start_placement_monitor(window, cx);
            }
            return;
        }
        // Only the preview's creation needs the class; moving it does not.
        let class = if payload.kind == AssetKind::Blueprint && self.active_placement.is_none() {
            let Some(held) = self.placement_class(&path, window, cx) else {
                if start_monitor {
                    self.start_placement_monitor(window, cx);
                }
                return;
            };
            Some(held)
        } else {
            None
        };
        if let Some((_, _, cursor)) = &mut self.active_placement {
            *cursor = (norm_x, norm_y);
        }
        let ignore_id = self.active_placement.as_ref().map(|(id, _, _)| id.as_str());
        use std::sync::TryLockError;
        let position = match self.gpu_engine.try_lock() {
            Ok(engine) => engine.editor_placement_position(norm_x, norm_y, ignore_id),
            // This error carries the guard, which the match keeps to its end:
            // locking again in an arm would wait on this thread itself.
            Err(TryLockError::Poisoned(poison)) => poison
                .into_inner()
                .editor_placement_position(norm_x, norm_y, ignore_id),
            // Mouse-up is the commit boundary. Wait out the renderer's short
            // frame critical section so the final release sample is not lost
            // to lock contention.
            Err(TryLockError::WouldBlock) if !cx.has_active_drag() => lock_for_ui(&self.gpu_engine)
                .and_then(|engine| engine.editor_placement_position(norm_x, norm_y, ignore_id)),
            Err(TryLockError::WouldBlock) => None,
        };
        let Some(position) = position else {
            self.placement_retry_needed = true;
            if start_monitor {
                self.start_placement_monitor(window, cx);
            }
            return;
        };
        self.placement_retry_needed = false;
        let asset_path = path.to_string_lossy().replace('\\', "/");
        let mut state = self.shared_state.write();
        let id = if let Some((id, _, cursor)) = &mut self.active_placement {
            *cursor = (norm_x, norm_y);
            id.clone()
        } else {
            let before =
                crate::scene_edit::history::capture_history_subset(&state.scene.world(), &[]);
            let mut world = state.scene.world_mut();
            let id = if payload.kind == AssetKind::Blueprint {
                let Some(template) = class.as_ref().and_then(HeldClass::current) else {
                    return;
                };
                classes::instantiate_template(
                    &mut world,
                    template,
                    Default::default(),
                    None,
                    &Transform {
                        position,
                        ..Transform::default()
                    },
                    None,
                )
                .and_then(|ids| ids.into_iter().next())
                .unwrap_or_default()
            } else {
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Imported Asset")
                    .to_string();
                let data = SceneObjectData {
                    id: String::new(),
                    name,
                    object_type: ObjectType::Empty,
                    transform: Transform {
                        position,
                        ..Transform::default()
                    },
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    props: std::collections::HashMap::new(),
                    scene_path: path.display().to_string(),
                    component_instances: None,
                };
                crate::scene_edit::objects::add_object(&mut world, data, None)
            };
            if id.is_empty() {
                return;
            }
            if payload.kind != AssetKind::Blueprint {
                if let Some(registration) = component_for_asset(&payload.kind)
                    .filter(|registration| REGISTRY.has_class(registration.class_name))
                {
                    // A new component made for the dropped asset.
                    let mut value = (registration.value_for)(&asset_path);
                    helio_component::asset_component::seed_new_component(
                        registration.class_name,
                        &mut *value,
                    );
                    crate::scene_edit::components::add_component_value_enabled(
                        &mut world,
                        &id,
                        registration.class_name,
                        Some(value),
                        true,
                    );
                }
            }
            drop(world);
            self.active_placement = Some((id.clone(), before, (norm_x, norm_y)));
            id
        };
        crate::scene_edit::objects::set_transform(
            &state.scene.world(),
            &id,
            Some(position),
            None,
            None,
        );
        state.scene.bump_revision(false);
        drop(state);
        if start_monitor {
            self.start_placement_monitor(window, cx);
        }
    }

    /// `false` once a task has found the dragged file missing.
    fn drag_file_may_be_there(&mut self, path: &std::path::Path, cx: &mut Context<Self>) -> bool {
        use ui_common::in_task::InTask as _;

        match sample_drag_file(&mut self.placement_file, path) {
            DragSample::Refuse => false,
            DragSample::Place => true,
            DragSample::Ask => {
                let asked = path.to_path_buf();
                let answered = asked.clone();
                cx.in_task(
                    TaskDescription::new("Find a dragged asset", "assets", TaskDuration::Short),
                    move |_| engine_fs::virtual_fs::exists(&asked).unwrap_or(false),
                    move |viewport: &mut Self, there, cx| {
                        if answer_drag_file(&mut viewport.placement_file, &answered, there) {
                            viewport.remove_placement_preview();
                            cx.notify();
                        }
                    },
                )
                .detach();
                true
            }
        }
    }

    fn start_placement_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().clone();
        cx.spawn_in(window, async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                let active = this
                    .update_in(cx, |viewport, window, cx| {
                        let active = cx.has_active_drag();
                        if active && viewport.placement_retry_needed {
                            if let Some((payload, (x, y))) = viewport.pending_placement.clone() {
                                viewport.update_active_placement(&payload, x, y, window, cx);
                            }
                        }
                        active
                    })
                    .unwrap_or(false);
                if !active {
                    // Drop dispatch follows shortly after GPUI clears the
                    // active drag. Let its callback commit before cancelling.
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(120))
                        .await;
                    let active = this
                        .update_in(cx, |viewport, _window, cx| {
                            if cx.has_active_drag() {
                                true
                            } else {
                                viewport.cancel_active_placement();
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !active {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    pub(super) fn finish_active_placement(&mut self) -> bool {
        let Some((id, before, (norm_x, norm_y))) = self.active_placement.take() else {
            return false;
        };
        self.placement_monitor_running = false;
        self.pending_placement = None;
        self.placement_retry_needed = false;
        self.placement_class = None;
        self.placement_file = None;
        // Asked before the state is locked, so no reader of it waits for the
        // renderer. A busy renderer leaves the object where the preview is.
        let release_position = lock_for_ui(&self.gpu_engine)
            .and_then(|engine| engine.editor_placement_position(norm_x, norm_y, Some(&id)));
        let release_rotation = self.standing_rotation((norm_x, norm_y), Some(&id));
        let mut state = self.shared_state.write();
        Self::commit_placement(&mut state, id, before, release_position, release_rotation);
        true
    }

    fn cancel_active_placement(&mut self) {
        self.placement_monitor_running = false;
        self.pending_placement = None;
        self.placement_retry_needed = false;
        self.placement_class = None;
        self.placement_file = None;
        self.remove_placement_preview();
    }

    fn remove_placement_preview(&mut self) {
        let Some((id, _, _)) = self.active_placement.take() else {
            return;
        };
        let mut state = self.shared_state.write();
        if crate::scene_edit::objects::remove_object(&mut state.scene.world_mut(), &id) {
            state.scene.bump_revision(false);
        }
    }

    /// A source model (FBX, …) was dropped on the viewport: nothing is placed,
    /// and the user is told why.
    pub(super) fn reject_source_model_drop(
        &mut self,
        payload: &AssetPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.push_notification(
            Notification::info("Import it first").message(format!(
                "{} is a source model. Import it, then place the imported mesh.",
                payload.name
            )),
            cx,
        );
    }

    /// Whether nothing may be dropped because this copy may not be edited: a
    /// drop writes to the world itself. The person is told.
    fn refuses_drop(&mut self) -> bool {
        if !self.shared_state.read().scene.is_out_of_sync() {
            return false;
        }
        self.remove_placement_preview();
        self.shared_state.write().scene.refuses_edits()
    }

    /// Handle an asset being dropped on the viewport
    pub(super) fn handle_asset_drop(
        &mut self,
        payload: &AssetPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refuses_drop() {
            return;
        }
        // MouseUp can be newer than the final MouseMove. The drop callback
        // still has the precise release position even though GPUI has already
        // cleared its active drag payload.
        let mut released = None;
        if Self::supports_asset_placement(payload) {
            if let Some(bounds) = self.placement_bounds {
                let mouse = window.mouse_position();
                let width: f32 = bounds.size.width.into();
                let height: f32 = bounds.size.height.into();
                if width > 0.0 && height > 0.0 {
                    let norm_x = f32::from(mouse.x - bounds.origin.x) / width;
                    let norm_y = f32::from(mouse.y - bounds.origin.y) / height;
                    if (0.0..=1.0).contains(&norm_x) && (0.0..=1.0).contains(&norm_y) {
                        released = Some((norm_x, norm_y));
                        self.update_active_placement(payload, norm_x, norm_y, window, cx);
                    }
                }
            }
        }
        if self.finish_active_placement() {
            window.push_notification(
                Notification::success(t!("Notification.Title.AddedToScene").to_string())
                    .message(t!("Notification.Message.Placed", name => &payload.name).to_string()),
                cx,
            );
            return;
        }
        if payload.kind == AssetKind::Blueprint {
            // No preview yet because the class is still being read, or was
            // not: the drop reads it and places it then.
            let waiting = self.placement_class.is_some();
            if let Some(released) = released.filter(|_| waiting) {
                self.place_class_when_read(payload, released, window, cx);
                return;
            }
        }
        if Self::supports_asset_placement(payload) {
            window.push_notification(
                Notification::error(t!("Notification.Title.PlacementFailed").to_string())
                    .message("Move the asset over the viewport before releasing it."),
                cx,
            );
            return;
        }
        let path = PathBuf::from(&payload.engine_path);
        let name = payload.name.clone();
        let kind = payload.kind.clone();

        tracing::info!("Asset dropped on viewport: {} ({:?})", name, kind);

        window.push_notification(
            Notification::info(t!("Notification.Title.AddingToScene").to_string())
                .message(t!("Notification.Message.Placing", name => &name).to_string()),
            cx,
        );

        let result = Self::import_asset(path, kind, self.shared_state.clone());
        match result {
            Ok(()) => {
                window.push_notification(
                    Notification::success(t!("Notification.Title.AddedToScene").to_string())
                        .message(t!("Notification.Message.Placed", name => &name).to_string()),
                    cx,
                );
            }
            Err(e) => {
                tracing::error!("Failed to place {}: {}", name, e);
                window.push_notification(
                    Notification::error(t!("Notification.Title.PlacementFailed").to_string())
                        .message(
                            t!(
                                "Notification.Message.FailedToPlace",
                                name => &name,
                                error => e.to_string()
                            )
                            .to_string(),
                        ),
                    cx,
                );
            }
        }
    }

    /// Insert the dropped asset into the scene through the scene edit functions.
    ///
    /// All assets — meshes, FBX files, blueprints — are inserted as SceneObjectData
    /// entries with the appropriate component instances.  The renderer's sync_scene()
    /// loop handles the actual GPU work every frame; nothing writes directly to Helio
    /// from this path.
    fn import_asset(
        path: PathBuf,
        kind: AssetKind,
        shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if !engine_fs::virtual_fs::exists(&path).unwrap_or(false) {
            return Err(format!("File not found: {}", path.display()).into());
        }

        match kind {
            AssetKind::Mesh | AssetKind::Scene => {
                let asset_path = path.to_string_lossy().replace('\\', "/");
                let imported_name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Imported Asset")
                    .to_string();

                let mut state = shared_state.write();
                let mesh_object = SceneObjectData {
                    id: String::new(),
                    name: imported_name,
                    object_type: ObjectType::Empty,
                    transform: Transform::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    props: std::collections::HashMap::new(),
                    scene_path: path.display().to_string(),
                    component_instances: None,
                };

                // The object and its component are one undo step.
                let components = component_for_asset(&kind)
                    .filter(|registration| REGISTRY.has_class(registration.class_name))
                    .map(|registration| TypedComponent {
                        class_name: registration.class_name.to_string(),
                        enabled: true,
                        value: (registration.value_for)(&asset_path),
                    })
                    .into_iter()
                    .collect::<Vec<_>>();
                let has_component = !components.is_empty();
                let add_result = execute_command(
                    &mut state,
                    SceneCommand::AddObjectWithComponents {
                        data: mesh_object,
                        parent_id: None,
                        components,
                    },
                );

                if let (Some(id), true) = (add_result.affected_ids.first(), has_component) {
                    let _ = execute_command(
                        &mut state,
                        SceneCommand::SelectObject {
                            id: Some(id.clone()),
                        },
                    );
                }
            }
            AssetKind::Blueprint => {
                if !engine_fs::virtual_fs::is_dir(&path) {
                    return Err(
                        format!("Blueprint path is not a directory: {}", path.display()).into(),
                    );
                }
                if !pulsar_class::registry::is_class_dir(&path) {
                    return Err(format!(
                        "Not a valid class (no source of any enabled language): {}",
                        path.display()
                    )
                    .into());
                }

                // A placed class is a real instance: the root with a
                // `ClassInstance` referencing the class GUID, every prefab
                // component, and child objects where one entity can't hold
                // them. Undoable as one command.
                let mut state = shared_state.write();
                let result = execute_command(
                    &mut state,
                    SceneCommand::InstantiateClass {
                        class_dir: path.to_path_buf(),
                        transform: Transform::default(),
                        parent_id: None,
                    },
                );
                let Some(id) = result.affected_ids.first().cloned() else {
                    return Err(format!(
                        "Could not place blueprint class {}: {}",
                        path.display(),
                        result.no_op_reason
                    )
                    .into());
                };
                let _ = execute_command(&mut state, SceneCommand::SelectObject { id: Some(id) });
            }
            _ => {
                return Err(format!("Unsupported asset type: {:?}", kind).into());
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{answer_drag_file, sample_drag_file, DragSample};
    use std::path::Path;

    #[test]
    fn a_drag_asks_about_its_file_once() {
        let (mesh, other) = (Path::new("a.mesh"), Path::new("b.mesh"));
        let mut held = None;
        assert_eq!(sample_drag_file(&mut held, mesh), DragSample::Ask);
        // Every later sample of the drag, before and after the answer.
        assert_eq!(sample_drag_file(&mut held, mesh), DragSample::Place);
        assert!(!answer_drag_file(&mut held, mesh, true));
        assert_eq!(sample_drag_file(&mut held, mesh), DragSample::Place);
        assert_eq!(sample_drag_file(&mut held, other), DragSample::Ask);
        // A late answer for the first file is not the second one's.
        assert!(!answer_drag_file(&mut held, mesh, false));
        assert!(answer_drag_file(&mut held, other, false));
        assert_eq!(sample_drag_file(&mut held, other), DragSample::Refuse);
        // The drag ended: its answer is not kept, and a late one is dropped.
        held = None;
        assert!(!answer_drag_file(&mut held, other, false));
        assert_eq!(sample_drag_file(&mut held, other), DragSample::Ask);
    }
}
