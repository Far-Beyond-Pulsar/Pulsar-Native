//! The class an import writes for a model whose source has lamps: the
//! components a companion made of them ([`plugin_editor_api::ModelComponent`]),
//! with those that show the model. Placing the class places them together.
//!
//! The class is an ordinary one the user may edit. What the last import gave
//! is kept in its `class.json`, so the next one changes only what the source
//! changed: each component keeps its slot, and with it what placed instances
//! override; a value the user edited in the class stays; and one the user
//! removed stays removed.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use plugin_editor_api::{ModelComponent, ModelPlace};
use pulsar_class::overrides::{apply, diff, normalize_component_data, split_meta, values_equal};
use pulsar_class::{
    find_class_dirs, new_slot_id, ClassMeta, LocalTransform, PrefabAsset, PrefabComponent,
    CLASS_DIR_EXTENSION, TRANSFORM_KEY,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::db::{relative_key, ImportOutput};

/// The [`ImportOutput::kind`] of the class; its id is the class's.
pub const OUTPUT_KIND: &str = "class";

/// Where `class.json` keeps the [`ImportedClass`].
const RECORD_KEY: &str = "imported";

/// What the last import gave a class.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct ImportedClass {
    /// The source's record key.
    source: String,
    components: Vec<ImportedComponent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ImportedComponent {
    /// The companion that made it; empty for the importer.
    maker: String,
    key: String,
    slot_id: String,
    class_name: String,
    data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transform: Option<LocalTransform>,
}

/// What one maker gave this time. A maker that did not run is not listed, and
/// what it made before is left alone.
pub struct Made {
    /// The companion's id; empty for the importer.
    pub maker: String,
    pub components: Vec<ModelComponent>,
}

/// Write or update the class of `source`. `None` where there is none and no
/// companion made anything. `previous` is what the last import wrote.
pub fn write(
    project_root: &Path,
    source: &Path,
    asset: &Path,
    previous: &[ImportOutput],
    made: Vec<Made>,
) -> Result<Option<ImportOutput>, String> {
    let source_key = relative_key(project_root, source);
    let wanted = made
        .iter()
        .any(|made| !made.maker.is_empty() && !made.components.is_empty());
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("model");
    let folder = asset.parent().unwrap_or(project_root);
    let (dir, exists) = match earlier_class(project_root, previous) {
        Some(dir) => (dir, true),
        None => class_dir(folder, stem, &source_key),
    };
    if !exists && !wanted {
        return Ok(None);
    }

    let mut meta = ClassMeta::read(&dir).unwrap_or_default();
    let before = record_of(&meta).unwrap_or_default();
    let mut prefab = if exists {
        PrefabAsset::load_from_dir(&dir)?
    } else {
        PrefabAsset {
            prefab_version: 1,
            name: stem.to_owned(),
            ..Default::default()
        }
    };
    let old_components = prefab.components.clone();
    let after = ImportedClass {
        source: source_key,
        components: update(&mut prefab, before.components.clone(), made),
    };

    if !exists {
        virtual_fs::create_dir_all(&dir)
            .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    }
    if meta.class_id.is_empty() || after != before {
        if meta.class_id.is_empty() {
            meta.class_id = pulsar_class::ClassId::new_random();
        }
        let record = serde_json::to_value(&after).map_err(|error| error.to_string())?;
        meta.extra.insert(RECORD_KEY.to_owned(), record);
        meta.write(&dir)
            .map_err(|error| format!("could not write {}: {error}", dir.display()))?;
    }
    if !exists || prefab.components != old_components {
        prefab.save_to_dir(&dir)?;
        pulsar_events::publish_asset_updated(
            pulsar_events::AssetUpdated::new(plugin_editor_api::AssetKind::Blueprint)
                .with_id(meta.class_id.as_str())
                .with_path(&dir),
        );
    }
    Ok(Some(ImportOutput {
        path: relative_key(project_root, &dir),
        kind: OUTPUT_KIND.to_owned(),
        id: Some(meta.class_id.to_string()),
        source_name: None,
        source_skin: None,
    }))
}

/// The class the last import recorded, also where the user moved or renamed it.
fn earlier_class(project_root: &Path, previous: &[ImportOutput]) -> Option<PathBuf> {
    let output = previous
        .iter()
        .find(|output| output.kind == OUTPUT_KIND && output.id.is_some())?;
    let is_it = |dir: &Path| {
        pulsar_class::id::read_class_id(dir)
            .is_some_and(|id| Some(id.as_str()) == output.id.as_deref())
    };
    let recorded = project_root.join(&output.path);
    if is_it(&recorded) {
        return Some(recorded);
    }
    find_class_dirs(project_root)
        .into_iter()
        .find(|dir| is_it(dir))
}

/// `<stem>.class` in `folder`, and whether it is there from an earlier import
/// of the source. A name that something else has gets a number.
fn class_dir(folder: &Path, stem: &str, source_key: &str) -> (PathBuf, bool) {
    let mut number = 1;
    loop {
        let name = if number == 1 {
            format!("{stem}.{CLASS_DIR_EXTENSION}")
        } else {
            format!("{stem}_{number}.{CLASS_DIR_EXTENSION}")
        };
        let dir = folder.join(name);
        if !virtual_fs::exists(&dir).unwrap_or(false) {
            return (dir, false);
        }
        let of_source = ClassMeta::read(&dir)
            .and_then(|meta| record_of(&meta))
            .is_some_and(|record| record.source == source_key);
        if of_source {
            return (dir, true);
        }
        number += 1;
    }
}

fn record_of(meta: &ClassMeta) -> Option<ImportedClass> {
    serde_json::from_value(meta.extra.get(RECORD_KEY)?.clone()).ok()
}

/// Bring `prefab` from what the last import gave (`before`) to what this one
/// does, keeping the user's edits. Returns what to remember.
fn update(
    prefab: &mut PrefabAsset,
    mut before: Vec<ImportedComponent>,
    made: Vec<Made>,
) -> Vec<ImportedComponent> {
    let mut after = Vec::new();
    for Made { maker, components } in made {
        let (mut old, others): (Vec<_>, Vec<_>) = std::mem::take(&mut before)
            .into_iter()
            .partition(|old| old.maker == maker);
        before = others;
        for component in components {
            let earlier = old
                .iter()
                .position(|old| old.key == component.key && old.class_name == component.class_name)
                .map(|at| old.remove(at));
            let new = ImportedComponent {
                maker: maker.clone(),
                key: component.key,
                slot_id: earlier
                    .as_ref()
                    .map_or_else(new_slot_id, |earlier| earlier.slot_id.clone()),
                class_name: component.class_name,
                data: component.data,
                transform: component.place.as_ref().map(local_transform),
            };
            match earlier {
                None => prefab.components.push(PrefabComponent {
                    slot_id: new.slot_id.clone(),
                    class_name: new.class_name.clone(),
                    enabled: true,
                    data: with_transform(new.data.clone(), new.transform),
                }),
                // Not in the prefab: the user removed it.
                Some(earlier) => {
                    if let Some(current) = slot(prefab, &new.slot_id) {
                        bring_up_to_date(&mut prefab.components[current], &earlier, &new);
                    }
                }
            }
            after.push(new);
        }
        // The source has these no more. One the user changed is theirs now.
        for gone in old {
            if let Some(at) = slot(prefab, &gone.slot_id) {
                if is_as_imported(&prefab.components[at], &gone) {
                    prefab.remove_component(at);
                }
            }
        }
    }
    after.extend(before);
    after
}

fn slot(prefab: &PrefabAsset, slot_id: &str) -> Option<usize> {
    prefab
        .components
        .iter()
        .position(|component| component.slot_id == slot_id)
}

/// Give `current` what `new` changed over `old`, except where the user did.
fn bring_up_to_date(
    current: &mut PrefabComponent,
    old: &ImportedComponent,
    new: &ImportedComponent,
) {
    if old == new {
        return;
    }
    let transform = if same_place(transform_of(&current.data), old.transform) {
        new.transform
    } else {
        transform_of(&current.data)
    };
    let (meta, _) = split_meta(&current.data);
    let mut data = match edits(current, old) {
        None => new.data.clone(),
        Some(edits) => {
            let mut data = normalize_component_data(&new.class_name, &new.data);
            apply(&mut data, &edits);
            data
        }
    };
    if let Some(data) = data.as_object_mut() {
        data.extend(meta);
        data.remove(TRANSFORM_KEY);
    }
    current.data = with_transform(data, transform);
}

/// What the user changed in `current` since `old` was imported.
fn edits(current: &PrefabComponent, old: &ImportedComponent) -> Option<Value> {
    diff(
        &normalize_component_data(&old.class_name, &old.data),
        &normalize_component_data(&current.class_name, &current.data),
    )
}

fn is_as_imported(current: &PrefabComponent, old: &ImportedComponent) -> bool {
    current.enabled
        && same_place(transform_of(&current.data), old.transform)
        && edits(current, old).is_none()
}

fn transform_of(data: &Value) -> Option<LocalTransform> {
    data.get(TRANSFORM_KEY).map(LocalTransform::from_value)
}

fn same_place(a: Option<LocalTransform>, b: Option<LocalTransform>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => values_equal(&a.to_value(), &b.to_value()),
        (a, b) => a.is_none() && b.is_none(),
    }
}

fn with_transform(mut data: Value, transform: Option<LocalTransform>) -> Value {
    if data.is_null() {
        data = Value::Object(Map::new());
    }
    if let (Some(data), Some(transform)) = (data.as_object_mut(), transform) {
        data.insert(TRANSFORM_KEY.to_owned(), transform.to_value());
    }
    data
}

fn local_transform(place: &ModelPlace) -> LocalTransform {
    // Of unit length as an f64 too: near a pitch of 90 degrees, what an f32
    // rounds off decides the angles.
    let rotation = glam::Quat::from_array(place.rotation)
        .as_dquat()
        .normalize();
    LocalTransform {
        position: place.position,
        rotation: pulsar_scene_model::hierarchy_transform::euler_degrees(rotation),
        scale: [1.0; 3],
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const LAMPS: &str = "test.lamps";

    fn lamp(key: &str, strength: f64, x: f64) -> ModelComponent {
        ModelComponent {
            key: key.into(),
            class_name: "TestLamp".into(),
            data: json!({ "light": { "strength": strength, "tint": "white" } }),
            place: Some(ModelPlace {
                position: [x, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
            }),
        }
    }

    struct Project {
        dir: tempfile::TempDir,
        outputs: Vec<ImportOutput>,
    }

    impl Project {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
                outputs: Vec::new(),
            }
        }

        fn class(&self) -> PathBuf {
            self.dir.path().join(&self.outputs[0].path)
        }

        fn made(lamps: Option<Vec<ModelComponent>>) -> Vec<Made> {
            let mut made = vec![Made {
                maker: String::new(),
                components: vec![ModelComponent {
                    key: "mesh".into(),
                    class_name: "TestMesh".into(),
                    data: json!({ "file": "room.mesh" }),
                    place: None,
                }],
            }];
            made.extend(lamps.map(|components| Made {
                maker: LAMPS.into(),
                components,
            }));
            made
        }

        fn import(&mut self, lamps: Option<Vec<ModelComponent>>) -> Vec<PrefabComponent> {
            let root = self.dir.path();
            let output = write(
                root,
                &root.join("room.gltf"),
                &root.join("room.mesh"),
                &self.outputs,
                Self::made(lamps),
            )
            .unwrap();
            self.outputs = output.into_iter().collect();
            if self.outputs.is_empty() {
                return Vec::new();
            }
            PrefabAsset::load_from_dir(&self.class())
                .unwrap()
                .components
        }

        fn edit(&self, edit: impl FnOnce(&mut PrefabAsset)) {
            let mut prefab = PrefabAsset::load_from_dir(&self.class()).unwrap();
            edit(&mut prefab);
            prefab.save_to_dir(&self.class()).unwrap();
        }
    }

    #[test]
    fn a_source_without_lamps_writes_no_class() {
        let mut project = Project::new();
        assert!(project.import(None).is_empty());
        assert!(project.import(Some(Vec::new())).is_empty());
        assert_eq!(std::fs::read_dir(project.dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn importing_again_doubles_nothing_and_keeps_every_slot() {
        let mut project = Project::new();
        let first = project.import(Some(vec![lamp("a", 1.0, 1.0), lamp("b", 2.0, 2.0)]));
        assert_eq!(first.len(), 3);
        let files = || {
            ["class.json", "prefab.json"].map(|f| std::fs::read(project.class().join(f)).unwrap())
        };
        let before = files();
        let again = write(
            project.dir.path(),
            &project.dir.path().join("room.gltf"),
            &project.dir.path().join("room.mesh"),
            &project.outputs,
            Project::made(Some(vec![lamp("a", 1.0, 1.0), lamp("b", 2.0, 2.0)])),
        )
        .unwrap();
        assert_eq!(again.as_ref(), project.outputs.first());
        assert_eq!(files(), before, "nothing changed, so nothing is written");

        // Also without the import record, as after a conversion in place.
        project.outputs.clear();
        let third = project.import(Some(vec![lamp("a", 5.0, 1.0), lamp("b", 2.0, 2.0)]));
        let slots = |c: &[PrefabComponent]| c.iter().map(|c| c.slot_id.clone()).collect::<Vec<_>>();
        assert_eq!(slots(&third), slots(&first));
        assert_eq!(third[1].data["light"]["strength"], 5.0);
    }

    #[test]
    fn what_the_user_changed_stays_and_the_rest_follows_the_source() {
        let mut project = Project::new();
        project.import(Some(vec![lamp("a", 1.0, 1.0), lamp("b", 2.0, 2.0)]));
        project.edit(|prefab| {
            prefab.components[1].data["light"]["tint"] = json!("red");
            prefab.components[2].data[TRANSFORM_KEY]["position"] = json!([9.0, 9.0, 9.0]);
        });
        let lamps = project.import(Some(vec![lamp("a", 10.0, 7.0), lamp("b", 20.0, 8.0)]));
        assert_eq!(
            lamps[1].data["light"],
            json!({ "strength": 10.0, "tint": "red" })
        );
        assert_eq!(
            transform_of(&lamps[1].data).unwrap().position,
            [7.0, 0.0, 0.0]
        );
        assert_eq!(lamps[2].data["light"]["strength"], 20.0);
        assert_eq!(transform_of(&lamps[2].data).unwrap().position, [9.0; 3]);
        // And on the import after that.
        let lamps = project.import(Some(vec![lamp("a", 11.0, 7.0), lamp("b", 20.0, 8.0)]));
        assert_eq!(
            lamps[1].data["light"],
            json!({ "strength": 11.0, "tint": "red" })
        );
        assert_eq!(transform_of(&lamps[2].data).unwrap().position, [9.0; 3]);
    }

    #[test]
    fn a_removed_lamp_stays_removed_and_one_the_source_lost_goes() {
        let mut project = Project::new();
        let all = || {
            vec![
                lamp("a", 1.0, 1.0),
                lamp("b", 2.0, 2.0),
                lamp("c", 3.0, 3.0),
            ]
        };
        project.import(Some(all()));
        project.edit(|prefab| {
            prefab.remove_component(1);
            // The lamp c, now the third component.
            prefab.components[2].data["light"]["strength"] = json!(30.0);
        });
        assert_eq!(project.import(Some(all())).len(), 3, "a is not back");
        // The source loses b and c; the user had changed c.
        let left = project.import(Some(vec![lamp("a", 1.0, 1.0)]));
        assert_eq!(left.len(), 2);
        assert_eq!(left[1].data["light"]["strength"], 30.0);
    }

    #[test]
    fn a_companion_that_does_not_run_loses_nothing() {
        let mut project = Project::new();
        let first = project.import(Some(vec![lamp("a", 1.0, 1.0)]));
        assert_eq!(project.import(None), first);
        assert_eq!(project.import(Some(vec![lamp("a", 1.0, 1.0)])), first);
    }

    #[test]
    fn a_moved_class_is_found_and_another_s_name_is_not_taken() {
        let mut project = Project::new();
        let root = project.dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("room.class")).unwrap();
        std::fs::write(root.join("room.class/prefab.json"), "{}").unwrap();
        project.import(Some(vec![lamp("a", 1.0, 1.0)]));
        assert_eq!(project.outputs[0].path, "room_2.class");
        assert_eq!(
            std::fs::read(root.join("room.class/prefab.json")).unwrap(),
            b"{}"
        );

        std::fs::create_dir_all(root.join("props")).unwrap();
        std::fs::rename(root.join("room_2.class"), root.join("props/Room.class")).unwrap();
        let lamps = project.import(Some(vec![lamp("a", 4.0, 1.0)]));
        assert_eq!(project.outputs[0].path, "props/Room.class");
        assert_eq!(lamps[1].data["light"]["strength"], 4.0);
        assert!(!root.join("room_2.class").exists());
    }

    #[test]
    fn a_place_is_turned_as_the_editor_turns_objects() {
        let half = std::f32::consts::FRAC_PI_4;
        let turned = local_transform(&ModelPlace {
            position: [1.0, 2.0, 3.0],
            rotation: [0.0, half.sin(), 0.0, half.cos()],
        });
        assert_eq!(turned.position, [1.0, 2.0, 3.0]);
        assert!((turned.rotation[1] - 90.0).abs() < 1e-3, "{turned:?}");
    }

    #[test]
    fn a_place_pitched_straight_up_keeps_its_rotation() {
        use glam::{EulerRot, Mat3, Quat, Vec3};
        for x in [Vec3::X, Vec3::Z, -Vec3::Z, Vec3::new(0.6, 0.0, 0.8)] {
            for z in [Vec3::Y, -Vec3::Y] {
                let rotation = Quat::from_mat3(&Mat3::from_cols(x, z.cross(x), z)).normalize();
                let [pitch, yaw, roll] = local_transform(&ModelPlace {
                    position: [0.0; 3],
                    rotation: rotation.to_array(),
                })
                .rotation
                .map(f32::to_radians);
                let read = Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll);
                assert!((read * Vec3::X).distance(x) < 1e-3, "{x} {z}");
                assert!((read * Vec3::Z).distance(z) < 1e-3, "{x} {z}");
            }
        }
    }
}
