//! Class assets and placed class instances.
//!
//! A *class* is a directory under `<project>/src/classes/<Name>/` holding the
//! class graph, its compiled module and its `prefab.json` (the components
//! every instance gets). This crate gives classes a stable identity and turns
//! a placed class into real scene state:
//!
//! | Module | What |
//! |--------|------|
//! | [`id`] | [`ClassId`], the class GUID, kept in the class dir's `class.json` |
//! | [`language`] | which language a class is, the one-language rule ([`ClassProblem`]) |
//! | [`apply`] | making an instance's overrides the class's defaults |
//! | [`prefab`] | the `prefab.json` read model, with a stable slot id per component |
//! | [`registry`] | [`ClassRegistry`]: GUID → class dir, by scanning `src/classes/*` |
//! | [`component`] | the [`ClassInstance`] world component a placed class carries |
//! | [`lifecycle`] | its `WorldActor` lifecycle: events the script driver follows |
//! | [`overrides`] | JSON diff / merge used for per-instance overrides |
//! | [`plan`] | which prefab component goes on the root and which on a child |
//! | [`template`] | a class's slot defaults decoded once; instances clone them |
//! | [`world`] | [`world::instantiate_class`] and friends, on a SceneDB `World` |
//! | [`migrate`] | level-file migration from `ScriptComponent`/`blueprint_bindings` |
//! | [`records`] | component-record migrations at load (legacy shapes, projected props) |
//! | [`save_rule`] | which objects a saved game keeps ([`SaveGameComponent`]) |
//! | [`streaming_rule`] | which placed classes may leave a streaming level ([`LevelStreamingComponent`]) |
//! | [`replication`] | which objects players of a multiplayer game have ([`ReplicationComponent`]) |
//! | [`native_script`] | [`NativeScriptComponent`]: binds an object to a Rust script actor |
//!
//! Placed instances *reference* their class: a level stores the class GUID
//! plus only the values that differ from the class defaults, and loading
//! rebuilds the instance from the current class definition.
//!
//! This crate is GPUI-free so the editor, the game runtime and command-line
//! tools can all use it.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

pub mod apply;
pub mod capture;
pub mod code;
pub mod component;
pub mod conflicts;
pub mod construction;
pub mod id;
pub mod language;
pub mod lifecycle;
pub mod migrate;
pub mod modules;
pub mod native_script;
pub mod overrides;
pub mod plan;
pub mod prefab;
pub mod records;
pub mod registry;
pub mod replication;
pub mod save_rule;
pub mod streaming_rule;
pub mod template;
pub mod world;

pub use apply::{ApplyPlan, ApplySelection, DefaultsChange, VariableChange};
pub use capture::{capture_prefab, CaptureError, Captured};
pub use component::ClassInstance;
pub use conflicts::{conflicts, move_override, Conflict, Misfit, OverridePlace};
pub use id::{ClassId, ClassMeta, CLASS_META_FILE};
pub use language::{check_owned, class_problems, is_owned_by, language_of, ClassProblem};
pub use lifecycle::{ClassEvent, ClassInbox};
pub use modules::{module_file, ModuleSource, ModuleStore};
pub use native_script::NativeScriptComponent;
pub use plan::{
    migrate_slot_keys, plan_instance, InstancePlan, LocalTransform, PlannedChild, PlannedComponent,
};
pub use prefab::{
    is_slot_uuid, new_slot_id, BlueprintClassRef, PrefabAsset, PrefabComponent, PrefabLoad,
    RepairOutcome, PREFAB_FILE,
};
pub use registry::{
    class_name_of_dir, copy_class_dir, find_class_dirs, note_class_changed,
    project_root_of_class_dir, strip_class_ext, ClassDefinition, ClassEntry, ClassIndex,
    ClassIndexEntry, ClassRegistry, ClassVariable, ClassVariables, VariableKind,
    CLASS_DIR_EXTENSION, CLASS_INDEX_FILE,
};
pub use replication::{ReplicationComponent, SeenBy};
pub use save_rule::SaveGameComponent;
pub use streaming_rule::LevelStreamingComponent;
pub use template::{template, ClassTemplate};
pub use world::{ClassPlacement, SlotHandle};

/// Component class name of [`ClassInstance`].
pub const CLASS_INSTANCE: &str = "ClassInstance";

/// Metadata key a component's JSON carries when it was created from a class
/// prefab slot. `__`-prefixed keys are attachment metadata in the editor, so
/// it rides along with the component record and is never hydrated.
pub const SLOT_ID_KEY: &str = "__slot_id";

/// Metadata key for a prefab component's own local transform
/// (`{ "position": [..], "rotation": [..], "scale": [..] }`). A component that
/// carries one is placed on its own child entity.
pub const TRANSFORM_KEY: &str = "__transform";

/// Metadata key of the prefab's component hierarchy (index of the parent
/// component in `prefab.json`).
pub const PARENT_INDEX_KEY: &str = "__parent_index";

/// Metadata key of a prefab component that goes on the same child object as
/// another one: the slot id of that component, which comes before it. Without
/// it every component that has its own transform gets its own child.
pub const SAME_OBJECT_KEY: &str = "__same_object";

/// Metadata key of the name of the child object a prefab component is placed
/// on. The component's class name when absent.
pub const NAME_KEY: &str = "__name";

/// Override marker for a class slot the instance removed.
pub const REMOVED_KEY: &str = "__removed";

/// Prefix of the hidden script variables a compiled class declares for the
/// component slots its graph uses: `__slot:<slot uuid>`, of the slot's
/// component type. When a script instance is bound to a placed class, each
/// is filled once with a handle to that instance's real component
/// ([`world::ClassPlacement`]); scripts then only ever use the handle. The
/// Blueprint compiler declares these with the same spelling.
pub const SLOT_VARIABLE_PREFIX: &str = "__slot:";

/// The hidden script variable for component slot `slot_id`.
pub fn slot_variable_name(slot_id: &str) -> String {
    format!("{SLOT_VARIABLE_PREFIX}{slot_id}")
}

/// The slot id a hidden slot variable stands for.
pub fn slot_of_variable(name: &str) -> Option<&str> {
    name.strip_prefix(SLOT_VARIABLE_PREFIX)
}

/// Stable id of the child object created for `slot_id` under the instance
/// root `root_id`.
pub fn child_stable_id(root_id: &str, slot_id: &str) -> String {
    format!("{root_id}#{slot_id}")
}

/// Stable id of what stands for the object `child`, somewhere under an
/// object, in the copy `copy_id` of that object. The same on every machine
/// that makes the copy.
pub fn copied_child_id(copy_id: &str, child: &str) -> String {
    format!("{copy_id}:{child}")
}

/// Test languages: a class of the tests below has the marker of the language
/// the test names (a kernel crate's tests never link a plugin).
#[cfg(test)]
mod test_languages {
    pulsar_language::submit_test_language!("test.blueprint", ["graph_save.json"]);
    pulsar_language::submit_test_language!("test.text", ["class.ts"]);
}
