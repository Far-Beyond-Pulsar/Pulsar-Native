use super::*;
use rust_i18n::t;
use ui::confirm::Confirmation;

impl LevelEditorPanel {
    /// Run `replace`, which loads another scene, first asking when this one
    /// has unsaved changes.
    fn replacing_scene(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        replace: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let name = {
            let state = self.shared_state.read();
            state.scene.has_unsaved_changes.then(|| {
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
        self.begin_scene_load_from(None, embedded, cx);
    }

    pub(in crate::ui::panel) fn on_focus_selected(
        &mut self,
        _: &FocusSelected,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let camera = self.current_editor_camera_state();
        let framed = {
            let state = self.shared_state.read();
            let world = state.scene.world();
            engine_backend::scene::SceneWorldExt::selected_entity(&*world)
                .and_then(|entity| focus_camera(&world, entity, camera.as_ref()))
        };
        if let Some(framed) = framed {
            self.apply_editor_camera_state(Some(&framed));
        }
        cx.notify();
    }
}

/// A camera framing `entity`: as a plugin frames it
/// ([`crate::extend::CameraFraming`]: a voxel world over its ground), or a
/// few metres back from any other object along the current view.
fn focus_camera(
    world: &pulsar_scenedb::World,
    entity: pulsar_scenedb::Entity,
    camera: Option<&crate::scene_edit::LevelEditorCameraState>,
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
            // Where the object is in the world, under any folder it is in.
            let position =
                engine_backend::scene::hierarchy_transform::world_transform_of(world, entity)
                    .map(|pose| pose.position)
                    .unwrap_or_default();
            let target = DVec3::from_array(position.map(f64::from));
            (target - forward * 8.0, forward)
        };
    Some(crate::scene_edit::LevelEditorCameraState {
        position: position.to_array(),
        yaw: forward.x.atan2(-forward.z) as f32,
        pitch: forward.y.clamp(-1.0, 1.0).asin() as f32,
    })
}
