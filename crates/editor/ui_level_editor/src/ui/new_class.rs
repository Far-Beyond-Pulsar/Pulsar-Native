//! "Create Class from Selection": makes a class from objects in the level and
//! puts an instance of it where they were.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::App;
use parking_lot::RwLock;
use plugin_editor_api::FileTypeId;

use crate::commands::{execute_command, SceneCommand};
use crate::scene_edit::{classes, new_class};
use crate::state::LevelEditorState;

/// Make a class from `ids` (none under another) and replace them with it.
pub(crate) fn create_class_from(
    state_arc: Arc<RwLock<LevelEditorState>>,
    ids: Vec<String>,
    cx: &mut App,
) {
    let planned = {
        let state = state_arc.read();
        let origin = state.scene.clipboard_origin();
        let planned = new_class::plan(&state.scene.world(), &ids);
        planned.map(|planned| (planned, origin))
    };
    let (planned, origin) = match planned {
        Ok(planned) => planned,
        Err(reason) => {
            state_arc.write().scene.pending_notice = Some(reason);
            return;
        }
    };
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        state_arc.write().scene.pending_notice = Some("Open a project first".to_string());
        return;
    };
    // The content browser's class type, so that the new folder opens like one
    // made there.
    let file_type = plugin_manager::global().and_then(|plugins| {
        let plugins = plugins.try_read()?;
        let registry = plugins.file_type_registry();
        registry.get_file_type(&FileTypeId::new("class")).cloned()
    });
    let new_class::PlannedClass {
        ids,
        name,
        prefab,
        transform,
        parent,
        dropped,
    } = planned;
    let written = editor_task_queue::writes::write_to(
        vec![pulsar_class::registry::classes_dir(&project)],
        "Create class",
        move || {
            let dir = new_class::write(&project, file_type.as_ref(), &name, prefab)?;
            classes::read_class_dir(&dir)
        },
    );
    cx.spawn(async move |_| {
        let class = match written.await {
            Ok(Ok(class)) => class,
            Ok(Err(reason)) => {
                tracing::error!("Could not make the class: {reason}");
                state_arc.write().scene.pending_notice = Some(reason);
                return;
            }
            // The write panicked; its task log says why.
            Err(_) => return,
        };
        let mut state = state_arc.write();
        // Another level was opened meanwhile: the class is made, and nothing
        // else is to be changed.
        if state.scene.clipboard_origin() != origin {
            return;
        }
        let template = Arc::clone(class.template());
        let name = template.def.name.clone();
        let replaced = execute_command(
            &mut state,
            SceneCommand::ReplaceWithClass {
                ids,
                template,
                transform,
                parent_id: parent,
            },
        );
        if replaced.changed && dropped > 0 {
            state.scene.pending_notice = Some(format!(
                "Made the class {name}. {dropped} object(s) without components were left out."
            ));
        }
    })
    .detach();
}
