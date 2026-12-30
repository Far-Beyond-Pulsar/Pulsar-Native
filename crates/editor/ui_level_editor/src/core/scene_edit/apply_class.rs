//! Applying a placed instance's overrides to its class, from the level.
//!
//! In three steps, so that no file is touched on the UI thread: [`plan`] reads
//! the instance, [`write()`] changes the class's files (on a writer thread)
//! and [`finish`] brings the level up to date and records the undo step. That
//! one step takes back both: the class's files, and what the level's instances
//! held. Redo makes both again. A value of the class that was changed since is
//! left as it is.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::classes::{class_roots, rebuild_instances_of};
use engine_backend::scene::SceneWorldExt;
use plugin_editor_api::{AssetKind, AssetUpdated};
use pulsar_class::{
    world as class_world, ApplyPlan, ApplySelection, ClassInstance, ClassTemplate, DefaultsChange,
};
use pulsar_scenedb::World;

use super::classes::{self, HeldClass};
use super::ObjectId;
use crate::extend::ExtensionUndo;
use crate::state::{LevelEditorState, SceneDomain};

/// Overrides that are about to become a class's defaults.
pub struct Planned {
    pub class_name: String,
    pub class_dir: PathBuf,
    pub plan: ApplyPlan,
    /// The instance they are taken from.
    source: ObjectId,
    /// What every instance of the class in the level overrides, the source
    /// too.
    before: Vec<(ObjectId, ClassInstance)>,
    old: Arc<ClassTemplate>,
    /// Other instances in the level.
    pub others: usize,
    /// Those of them that have their own value for something applied, which
    /// therefore does not change for them.
    pub keep_their_own: usize,
}

impl Planned {
    /// Whether components are taken out of the class.
    pub fn removes_components(&self) -> bool {
        self.plan.change.changes_slots()
    }
}

/// What applying `selection` of the overrides of the instance at `id` changes.
/// `variables` names the script variables its class has.
pub fn plan(
    world: &World,
    id: &str,
    selection: &ApplySelection,
    variables: &[String],
) -> Result<Planned, String> {
    let root = world
        .entity_for(id)
        .ok_or("The object is not in the level anymore")?;
    let old =
        classes::built_template(world, root).ok_or("The object's class is not in this project")?;
    let def = &old.def;
    if pulsar_class::code::classes()
        .iter()
        .any(|class| class.class_id() == def.id)
        || engine_state::get_project_path().is_some_and(|project| {
            def.dir
                .starts_with(pulsar_class::registry::code_classes_dir(Path::new(
                    &project,
                )))
        })
    {
        return Err("This class is written in code; change its defaults there".to_string());
    }
    let instance = class_world::collect_overrides(world, root, def);
    let plan = pulsar_class::apply::plan(def, &instance, variables, selection)?;

    let mut before = Vec::new();
    let mut others = 0;
    let mut keep_their_own = 0;
    for root in class_roots(world) {
        let Some(object) = world.stable_id_of(root).map(str::to_string) else {
            continue;
        };
        if class_world::class_instance_of(world, root).map(|i| i.class) != Some(def.id.clone()) {
            continue;
        }
        let Some(overrides) = classes::folded_built_instance(world, &object) else {
            continue;
        };
        if object != id {
            others += 1;
            keep_their_own += usize::from(plan.is_overridden_by(&overrides));
        }
        before.push((object, overrides));
    }
    Ok(Planned {
        class_name: def.name.clone(),
        class_dir: def.dir.clone(),
        plan,
        source: id.to_string(),
        before,
        old: Arc::clone(&old),
        others,
        keep_their_own,
    })
}

/// Make `change` to the class in `class_dir`: its `prefab.json`, and what its
/// language keeps of its variable defaults. Then tell everyone the class
/// changed. Reads and writes files.
pub fn write(class_dir: &Path, change: &DefaultsChange) -> Result<HeldClass, String> {
    let written = write_files(class_dir, change);
    // Told after a failure too, so that every world holds what the files do.
    let mut event = AssetUpdated::new(AssetKind::Blueprint).with_path(class_dir.to_path_buf());
    event.id = pulsar_class::id::read_class_id(class_dir).map(|id| id.as_str().to_string());
    plugin_editor_api::publish_asset_updated(event);
    written?;
    classes::read_class_dir(class_dir)
}

fn write_files(class_dir: &Path, change: &DefaultsChange) -> Result<(), String> {
    let language = pulsar_class::language_of(class_dir)
        .map_err(|problem| problem.to_string())?
        .and_then(|language| language.compiler)
        .map(|create| create());
    if language.is_none() && !change.variables.is_empty() {
        return Err("The language of this class is not enabled".to_string());
    }
    change.write(class_dir)?;
    let Some(language) = language else {
        return Ok(());
    };
    let value = serde_json::to_value(change).map_err(|error| error.to_string())?;
    if let Err(error) = language.apply_class_defaults(class_dir, &value) {
        if let Err(restore) = change.reversed().write(class_dir) {
            tracing::error!("Could not put the class back: {restore}");
        }
        return Err(error);
    }
    Ok(())
}

/// Bring the level up to date with the class as `template` has it, take what
/// was applied out of the source's overrides and record the undo step.
pub fn finish(state: &mut LevelEditorState, planned: Planned, template: Arc<ClassTemplate>) {
    let Planned {
        class_dir,
        plan,
        source,
        before,
        old,
        ..
    } = planned;
    let after = {
        let mut world = state.scene.world_mut();
        rebuild_instances_of(&mut world, &template);
        let root = world.entity_for(&source);
        root.and_then(|root| {
            let mut instance = class_world::class_instance_of(&world, root)?;
            plan.strip(&mut instance);
            class_world::store_class_instance(&mut world, root, &instance);
            Some(instance)
        })
    };
    state.scene.commit_extension_edit(Box::new(AppliedToClass {
        class_dir,
        change: plan.change,
        old,
        new: template,
        source,
        before,
        after,
    }));
    state.scene.bump_revision(true);
}

/// The undo step of an apply.
struct AppliedToClass {
    class_dir: PathBuf,
    change: DefaultsChange,
    old: Arc<ClassTemplate>,
    new: Arc<ClassTemplate>,
    source: ObjectId,
    before: Vec<(ObjectId, ClassInstance)>,
    after: Option<ClassInstance>,
}

impl std::fmt::Debug for AppliedToClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppliedToClass")
            .field("class", &self.old.def.name)
            .field("source", &self.source)
            .finish()
    }
}

impl AppliedToClass {
    /// Build the level's instances from `template`, give `instances` their
    /// overrides, and write `change` to the class.
    fn step(
        &self,
        scene: &mut SceneDomain,
        template: &Arc<ClassTemplate>,
        instances: &[(ObjectId, ClassInstance)],
        change: DefaultsChange,
    ) {
        {
            let mut world = scene.world_mut();
            rebuild_instances_of(&mut world, template);
            for (id, instance) in instances {
                let Some(root) = world.entity_for(id) else {
                    continue;
                };
                class_world::store_class_instance(&mut world, root, instance);
                engine_backend::scene::classes::rebuild_class_instance_from(
                    &mut world, root, template,
                );
            }
        }
        let class_dir = self.class_dir.clone();
        let failure = Arc::clone(&scene.write_failure);
        drop(editor_task_queue::writes::write_to(
            vec![class_dir.clone()],
            "Change class",
            move || {
                if let Err(reason) = write(&class_dir, &change) {
                    tracing::error!("Could not change the class: {reason}");
                    *failure.lock() = Some(reason);
                }
            },
        ));
    }
}

impl ExtensionUndo for AppliedToClass {
    fn label(&self) -> String {
        rust_i18n::t!("LevelEditor.Undo.ApplyToClass").to_string()
    }

    fn undo(&mut self, scene: &mut SceneDomain) -> bool {
        self.step(scene, &self.old, &self.before, self.change.reversed());
        true
    }

    fn redo(&mut self, scene: &mut SceneDomain) -> bool {
        let source: Vec<_> = self
            .after
            .iter()
            .map(|after| (self.source.clone(), after.clone()))
            .collect();
        self.step(scene, &self.new, &source, self.change.clone());
        true
    }
}

/// The other levels of the project at `project` that place the class `id`, by
/// their paths within it. Reads files.
pub fn other_levels(project: &Path, id: &str, open: Option<&Path>) -> Vec<String> {
    let needle = format!("\"{id}\"");
    let places = |file: &Path| {
        engine_fs::virtual_fs::read_file(file)
            .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(&needle))
    };
    let mut found = Vec::new();
    let mut folders = vec![project.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = engine_fs::virtual_fs::list_dir(&folder) else {
            continue;
        };
        for entry in entries {
            let path = folder.join(&entry.name);
            if entry.is_dir {
                if entry.name != "target" && !entry.name.starts_with('.') {
                    folders.push(path);
                }
                continue;
            }
            if path.extension().is_none_or(|e| e != "level") || open == Some(path.as_path()) {
                continue;
            }
            // A split level keeps its objects in files beside it.
            let objects = level_files::objects_beside(&path);
            if places(&path) || objects.is_some_and(|folder| folder_places(&folder, &places)) {
                let shown = path.strip_prefix(project).unwrap_or(&path);
                found.push(shown.display().to_string().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found
}

fn folder_places(folder: &Path, places: &dyn Fn(&Path) -> bool) -> bool {
    engine_fs::virtual_fs::list_dir(folder).is_ok_and(|entries| {
        entries.into_iter().any(|entry| {
            let path = folder.join(&entry.name);
            if entry.is_dir {
                folder_places(&path, places)
            } else {
                places(&path)
            }
        })
    })
}
