//! Classes that come from code (a language compiled into the program, such as
//! Rust: `pulsar_game::class`), not from a class folder someone made.
//!
//! The linked program supplies their definitions, so a packaged game needs no
//! files for them. A process that does not link the code (the editor) reads
//! the class folders a run of the game wrote with [`export`].

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use serde_json::json;
use uuid::Uuid;

use crate::id::{ClassId, CLASS_META_FILE};
use crate::prefab::PREFAB_FILE;
use crate::registry::{code_classes_dir, ClassDefinition, ClassEntry, CLASS_DIR_EXTENSION};

/// One class written in code.
pub struct CodeClass {
    /// The struct's name: the class's and its component's.
    pub name: &'static str,
    /// The name its identity is derived from: `name`, or what the class was
    /// first called (`renamed_from`), so placed instances survive a rename.
    pub identity: &'static str,
    /// Components every instance also has: each one's class name
    /// (`EngineClass::class_name`), which is how a class definition names it.
    pub requires: &'static [fn() -> &'static str],
    /// The module it is written in, and its file and line.
    pub module: &'static str,
    pub place: &'static str,
}

inventory::collect!(CodeClass);

/// Every code class linked into this program, by name.
pub fn classes() -> Vec<&'static CodeClass> {
    let mut classes: Vec<_> = inventory::iter::<CodeClass>().collect();
    classes.sort_by_key(|class| class.name);
    classes
}

/// Whether every linked code class can be told from the others. Two that share
/// a name or an identity would share a class id and a folder: placed instances
/// of one would run the other. The error names both and where they are.
pub fn check() -> Result<(), String> {
    check_classes(&classes())
}

fn check_classes(classes: &[&CodeClass]) -> Result<(), String> {
    let mut problems = Vec::new();
    for (index, one) in classes.iter().enumerate() {
        for other in &classes[index + 1..] {
            // The same class, linked again by a rebuilt library.
            if (one.module, one.name) == (other.module, other.name) {
                continue;
            }
            let both = format!("{} and {}", one.described(), other.described());
            // A folder's name is the same in either case on some systems.
            if one.name.eq_ignore_ascii_case(other.name) {
                problems.push(format!(
                    "two Rust classes have the same name: {both}. Rename one of them"
                ));
            } else if one.identity == other.identity {
                problems.push(format!(
                    "two Rust classes are both \"{}\" to placed objects: {both}. One was \
                     renamed from that name (`renamed_from`), so the other needs a new one",
                    one.identity
                ));
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// A name-derived id: the same in every build and on every machine.
fn stable_id(kind: &str, name: &str) -> String {
    Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!("pulsar.{kind}/{name}").as_bytes(),
    )
    .to_string()
}

impl CodeClass {
    fn described(&self) -> String {
        format!("{}::{} ({})", self.module, self.name, self.place)
    }

    pub fn class_id(&self) -> ClassId {
        ClassId(stable_id("class", self.identity))
    }

    /// The definition instances are built from, for the class folder `dir`
    /// (which need not exist).
    pub fn definition(&self, dir: PathBuf) -> Result<ClassDefinition, String> {
        let prefab = serde_json::from_value(self.prefab())
            .map_err(|error| format!("class {}: {error}", self.name))?;
        Ok(ClassDefinition {
            id: self.class_id(),
            name: self.name.to_owned(),
            dir,
            prefab,
            slot_aliases: Default::default(),
        })
    }

    /// Its folder under [`code_classes_dir`].
    fn folder(&self) -> String {
        format!("{}.{CLASS_DIR_EXTENSION}", self.name)
    }

    fn prefab(&self) -> serde_json::Value {
        // The class's own slot is named after the identity, so a rename keeps
        // the per-instance overrides of its properties.
        let slot = |component: &str, key: &str, data: serde_json::Value| {
            json!({
                "slot_id": stable_id("slot", &format!("{}/{key}", self.identity)),
                "class_name": component,
                "data": data,
            })
        };
        // Every field of the class itself may be left out; those of a
        // component it requires may not.
        let components: Vec<_> = std::iter::once(slot(self.name, self.identity, json!({})))
            .chain(self.requires.iter().map(|name| {
                let name = name();
                slot(name, name, default_data(name))
            }))
            .collect();
        json!({ "prefab_version": 1, "name": self.name, "components": components })
    }
}

/// What a new component of `class_name` is saved as. Empty for one this
/// program does not have (its plugin is disabled).
fn default_data(class_name: &str) -> serde_json::Value {
    pulsar_world_registry::new_world_component_value(class_name)
        .and_then(|value| {
            pulsar_world_registry::value_engine_class(class_name, &*value)?
                .to_json()
                .ok()
        })
        .unwrap_or_else(|| json!({}))
}

/// Where each linked code class is listed in a project's registry.
pub(crate) fn entries(project_root: &Path) -> impl Iterator<Item = ClassEntry> + '_ {
    let dir = code_classes_dir(project_root);
    classes().into_iter().map(move |class| ClassEntry {
        id: class.class_id(),
        name: class.name.to_owned(),
        dir: dir.join(class.folder()),
    })
}

/// The code class with this id, if this program links one.
pub(crate) fn by_id(id: &ClassId) -> Option<&'static CodeClass> {
    classes().into_iter().find(|class| class.class_id() == *id)
}

/// Write a class folder for every linked code class under
/// [`code_classes_dir`], and remove the folders of
/// classes that no longer exist. Unchanged files are not rewritten. Nothing is
/// written when two classes cannot be told apart ([`check`]).
pub fn export(project_root: &Path) -> std::io::Result<()> {
    check().map_err(std::io::Error::other)?;
    export_classes(&code_classes_dir(project_root), &classes())
}

fn export_classes(dir: &Path, classes: &[&CodeClass]) -> std::io::Result<()> {
    for entry in virtual_fs::list_dir(dir).into_iter().flatten() {
        if !classes.iter().any(|class| class.folder() == entry.name) {
            virtual_fs::delete_path(&dir.join(&entry.name)).map_err(std::io::Error::other)?;
        }
    }
    for class in classes {
        let class_dir = dir.join(class.folder());
        virtual_fs::create_dir_all(&class_dir).map_err(std::io::Error::other)?;
        write_json(
            &class_dir.join(CLASS_META_FILE),
            &json!({ "class_id": class.class_id() }),
        )?;
        write_json(&class_dir.join(PREFAB_FILE), &class.prefab())?;
    }
    Ok(())
}

fn write_json(path: &Path, value: &serde_json::Value) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    if virtual_fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    virtual_fs::save_file(path, text.as_bytes()).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOOR: CodeClass = CodeClass {
        name: "Door",
        identity: "Door",
        requires: &[|| "StaticMeshComponent"],
        module: "game::doors",
        place: "src/doors.rs:4",
    };

    #[test]
    fn export_writes_placeable_folders_and_removes_stale_ones() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("classes");
        std::fs::create_dir_all(dir.join("Gone.class")).unwrap();

        export_classes(&dir, &[&DOOR]).unwrap();

        assert!(!dir.join("Gone.class").exists());
        let prefab = crate::prefab::PrefabAsset::load_from_dir(&dir.join("Door.class")).unwrap();
        let names: Vec<_> = prefab.components.iter().map(|c| &c.class_name).collect();
        assert_eq!(names, ["Door", "StaticMeshComponent"]);
        assert_eq!(
            crate::id::read_class_id(&dir.join("Door.class")).unwrap(),
            DOOR.class_id()
        );
    }

    /// Its fields have no defaults of their own in a file, as those of
    /// `StaticMeshComponent` have not.
    #[test]
    fn a_required_component_is_written_as_a_new_one() {
        let name = "NativeScriptComponent";
        assert!(
            pulsar_world_registry::decode_world_component_value(name, &json!({}))
                .unwrap()
                .is_err()
        );
        let class = CodeClass {
            requires: &[|| "NativeScriptComponent"],
            ..DOOR
        };
        let definition = class.definition(PathBuf::new()).unwrap();
        let [_, required] = definition.prefab.components.as_slice() else {
            panic!("the class and what it requires");
        };
        pulsar_world_registry::decode_world_component_value(name, &required.data)
            .unwrap()
            .unwrap();
    }

    #[test]
    fn a_renamed_class_keeps_its_identity() {
        let renamed = CodeClass {
            name: "Gate",
            identity: "Door",
            requires: &[],
            ..DOOR
        };
        assert_eq!(renamed.class_id(), DOOR.class_id());
        assert_eq!(
            renamed.prefab()["components"][0]["slot_id"],
            stable_id("slot", "Door/Door")
        );
    }

    #[test]
    fn two_classes_that_would_be_one_are_an_error_that_names_both() {
        let castle = CodeClass {
            module: "game::castle",
            place: "src/castle.rs:9",
            ..DOOR
        };
        let error = check_classes(&[&DOOR, &castle]).unwrap_err();
        for part in [
            "game::doors::Door (src/doors.rs:4)",
            "game::castle::Door (src/castle.rs:9)",
        ] {
            assert!(error.contains(part), "{error}");
        }

        // One folder on Windows and macOS.
        let lower = CodeClass {
            name: "door",
            identity: "door",
            ..DOOR
        };
        assert!(check_classes(&[&DOOR, &lower]).is_err());

        // A new class took the name another one was renamed from.
        let gate = CodeClass {
            name: "Gate",
            ..DOOR
        };
        let error = check_classes(&[&DOOR, &gate]).unwrap_err();
        assert!(error.contains("renamed_from"), "{error}");

        // The same class again, and another one, are no problem.
        let window = CodeClass {
            name: "Window",
            identity: "Window",
            ..DOOR
        };
        assert_eq!(check_classes(&[&DOOR, &DOOR, &window]), Ok(()));
    }
}
