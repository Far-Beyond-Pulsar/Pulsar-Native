use crate::scene_edit::SceneObjectData;
use std::any::Any;

// ── Command types ─────────────────────────────────────────────────────────────

/// A self-contained scene mutation.  All fields use owned data so the command
/// can be constructed on a background thread and executed on the UI thread.
///
/// Deliberately NOT `Clone` or `#[derive(Debug)]`: no call
/// site anywhere in the codebase clones a `SceneCommand` value or
/// `{:?}`-prints one (checked -- every `execute_command` caller constructs a
/// command and immediately passes it by value; `undo`/`redo` are snapshot-
/// based, not command-replay-based, so they never touch `SceneCommand` at
/// all -- see `state/scene.rs`). Those derives existed only to justify
/// `SetComponentProperty` carrying `serde_json::Value` instead of the typed
/// `Box<dyn Any + Send>` the properties panel actually produces -- a JSON
/// round trip inserted into the live edit path purely to satisfy a trait
/// bound nothing downstream needed. A hand-written `Debug` impl below prints
/// enough to be useful in logs without requiring the payload itself to be
/// `Debug` (`Box<dyn Any>` isn't, and boxing a closure to fake it would be
/// its own complexity for zero real benefit).
/// A typed component value a command attaches: its registered class name
/// and an owned value of that class.
pub struct TypedComponent {
    pub class_name: String,
    pub enabled: bool,
    pub value: Box<dyn Any + Send + Sync>,
}

impl TypedComponent {
    pub fn new<T: pulsar_reflection::EngineClass + Send + Sync>(value: T) -> Self {
        Self {
            class_name: T::class_name().to_string(),
            enabled: true,
            value: Box::new(value),
        }
    }
}

/// The value `SetComponentData` writes.
pub enum ComponentData {
    /// A value of the instance's class.
    Value(Box<dyn Any + Send + Sync>),
    /// A new payload for an unresolved instance (a class this build does
    /// not register), kept as it is.
    Unresolved(serde_json::Value),
}

/// A part of an object's transform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformField {
    Position,
    Rotation,
    Scale,
}

/// One number of several objects' transforms set to one value. Each object
/// keeps its other numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct TransformOnMany {
    pub ids: Vec<String>,
    pub field: TransformField,
    /// x, y or z.
    pub axis: usize,
    pub value: f64,
}

/// One property written to several objects.
pub struct PropertyOnMany {
    pub targets: Vec<(String, usize)>,
    pub class_name: String,
    pub prop_name: String,
    pub value: Box<dyn Any + Send>,
}

/// One object of an [`SceneCommand::AddObjects`].
pub struct NewObject {
    /// The `id` is ignored (SceneDb assigns it), and so is `parent`.
    pub data: SceneObjectData,
    pub parent: Option<NewParent>,
    pub components: Vec<TypedComponent>,
}

/// What a [`NewObject`] goes under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewParent {
    /// An object of the level.
    Existing(String),
    /// The object an earlier entry of the same command adds.
    Earlier(usize),
}

pub enum SceneCommand {
    /// Add a new object.  The `id` field in `data` is ignored — SceneDb assigns it.
    AddObject {
        data: SceneObjectData,
        parent_id: Option<String>,
    },
    /// Add a new object (as `AddObject`) with typed component values
    /// attached, in order, in the same undo step.
    AddObjectWithComponents {
        data: SceneObjectData,
        parent_id: Option<String>,
        components: Vec<TypedComponent>,
    },
    /// Add several objects (as `AddObjectWithComponents`) in one undo step.
    /// All are checked before the first is added, so it adds all or none.
    /// The result names them in the order given.
    AddObjects { objects: Vec<NewObject> },
    /// Place an instance of the class in `class_dir`: the root with
    /// its `ClassInstance`, every prefab component and generated children.
    InstantiateClass {
        class_dir: std::path::PathBuf,
        transform: crate::scene_edit::Transform,
        parent_id: Option<String>,
    },
    /// Put one property of each target (object, component index) back to its
    /// default: the class slot's, from the current class definition, for a
    /// component built from one, else what the component declares
    /// (`pulsar_reflection::PropertyDefaults`). The write takes the same path
    /// as `SetComponentProperty`.
    RevertComponentProperty {
        targets: Vec<(String, usize)>,
        class_name: String,
        prop_name: String,
    },
    /// Set a placed class instance's script variable (`Some`), stored as an
    /// override only when it differs from the class default, or revert it
    /// to the class default (`None`).
    SetClassVariable {
        id: String,
        name: String,
        value: Option<serde_json::Value>,
    },
    /// Remove an object and all descendants.
    RemoveObject { id: String },
    /// Remove several objects and their descendants in one undo step. An
    /// object under another of `ids` goes with it. Nothing is removed if one
    /// of `ids` is not in the level.
    RemoveObjects { ids: Vec<String> },
    /// Overwrite all mutable fields of an existing object (looked up by `data.id`).
    UpdateObject { data: SceneObjectData },
    /// Move an object to a different parent (or root when `None`).
    ReparentObject {
        id: String,
        new_parent_id: Option<String>,
    },
    /// Swap an object's place with a sibling's (same parent). Sibling order is a
    /// replicated, undoable field in a shared session.
    SwapSiblings { id: String, other: String },
    /// Clone an object `count` times.
    /// `position_offset` is applied cumulatively: copy i is at src_pos + offset × i.
    DuplicateObject {
        source_id: String,
        count: usize,
        position_offset: Option<[f32; 3]>,
    },
    /// Copy several objects as one group, in one undo step: what names an
    /// object of the group names its copy. The result names the copies.
    DuplicateObjects { ids: Vec<String> },
    /// Put copies of the clipboard's objects into the level, in one undo
    /// step. The result names the copies.
    PasteObjects {
        clipboard: Box<crate::scene_edit::clipboard::Clipboard>,
    },
    /// Change the editor selection (`None` clears it).
    SelectObject { id: Option<String> },
    /// Set absolute world-space transform fields; `None` fields are unchanged.
    SetTransform {
        id: String,
        position: Option<[f64; 3]>,
        rotation: Option<[f32; 3]>,
        scale: Option<[f32; 3]>,
    },
    /// Rename an object.
    ///
    /// Added so the properties panel's name field can go
    /// through `execute_command` (undo-tracked) like every other edit,
    /// instead of calling `scene_edit::objects::update_object` (whole-object
    /// overwrite, NOT undo-tracked despite a comment that used to claim
    /// otherwise) directly.
    SetName { id: String, name: String },
    /// Set an object's visible/locked flags; `None` fields are unchanged.
    ///
    /// Same reasoning as `SetName`.
    SetVisibility {
        id: String,
        visible: Option<bool>,
        locked: Option<bool>,
    },
    /// [`Self::SetVisibility`] on several objects in one undo step. Nothing
    /// changes if one of `ids` is not in the level.
    SetVisibilityOnMany {
        ids: Vec<String>,
        visible: Option<bool>,
        locked: Option<bool>,
    },
    /// Set objects' pivot offsets (`engine_backend::scene::pivots`: where each
    /// origin sits in its object's local space) in one undo step. Nothing
    /// that is drawn moves.
    SetPivots { entries: Vec<(String, [f32; 3])> },
    /// Set a single property on a reflected component, by class + property
    /// name, carrying the widget-produced value as `Box<dyn Any + Send>` --
    /// exactly what `update_live_component_property` needs, with zero JSON
    /// in between (the previous `value_json:
    /// serde_json::Value` shape round-tripped every edit through
    /// `RUNTIME_TYPE_REGISTRY.serialize_json_for_any`/`deserialize_json_for_type`
    /// for no reason a real caller needed -- see this enum's top doc).
    ///
    /// The single, unified write path for every component-property edit in
    /// the properties panel -- replaces calling
    /// `update_live_component_property` directly from UI code, so every such
    /// edit is undo-tracked and goes through exactly one code path.
    ///
    /// `component_index` identifies WHICH instance of `class_name` is being
    /// edited: an object can carry several instances of
    /// the same class, each with its own field values, and they are
    /// addressed by their index in the object's component list -- the same
    /// identity `remove_component`/`set_component_enabled`/
    /// `reorder_component` already use.
    SetComponentProperty {
        id: String,
        class_name: String,
        component_index: usize,
        prop_name: String,
        value: Box<dyn Any + Send>,
    },
    /// [`Self::SetComponentProperty`] on several objects at once, as one undo
    /// step: the properties panel's mass edit of a selection that shares one
    /// archetype. `targets` are `(object id, component index)`; the value is
    /// written to the first, then copied from it to the rest through the
    /// property's reflected getter, so each gets its own value.
    SetComponentPropertyOnMany {
        targets: Vec<(String, usize)>,
        class_name: String,
        prop_name: String,
        value: Box<dyn Any + Send>,
    },
    /// Edits to several objects as one undo step: what a batch preview
    /// applies, and a transform field typed with several objects selected.
    ApplyToMany {
        transforms: Vec<TransformOnMany>,
        properties: Vec<PropertyOnMany>,
    },
    /// Attach a new component instance of `class_name` holding `value` (a
    /// value of that class), or the class default when `None`.
    AddComponent {
        id: String,
        class_name: String,
        value: Option<Box<dyn Any + Send + Sync>>,
    },
    /// Detach the component at `component_index`.
    RemoveComponent { id: String, component_index: usize },
    /// Enable or disable the component at `component_index`.
    SetComponentEnabled {
        id: String,
        component_index: usize,
        enabled: bool,
    },
    /// Copy the component at `component_index`; the copy lands right after it.
    DuplicateComponent { id: String, component_index: usize },
    /// Move a component from `from_index` to `to_index` in the object's list.
    ReorderComponent {
        id: String,
        from_index: usize,
        to_index: usize,
    },
    /// Nest a component under another one on the same object (`None` = top level).
    SetComponentParent {
        id: String,
        component_index: usize,
        parent_index: Option<usize>,
    },
    /// Replace one component instance's whole value. For callers that
    /// build a complete value rather than set one property (the AI tools,
    /// spline edits).
    SetComponentData {
        id: String,
        component_index: usize,
        data: ComponentData,
    },
    /// Revert a placed class instance's slot to the class: one property
    /// (dot `path` into the component data) or, with `path: None`, the whole
    /// slot (which also restores a slot the instance removed).
    RevertClassSlot {
        id: String,
        slot_id: String,
        path: Option<String>,
    },
    /// Give an override of a placed class instance that does not fit its class
    /// any more to `target`, a variable or slot of the class
    /// ([`crate::scene_edit::classes::move_override`]).
    MoveClassOverride {
        id: String,
        place: pulsar_class::OverridePlace,
        target: String,
    },
    /// Put a placed class instance entirely back to its class: every
    /// variable override and every slot override (including removed slots,
    /// and slots on generated children). One undo step.
    ResetClassOverrides { id: String },
    /// Put an instance of a class made from `ids` in their place
    /// ([`crate::scene_edit::new_class`]). One undo step.
    ReplaceWithClass {
        ids: Vec<String>,
        template: std::sync::Arc<pulsar_class::ClassTemplate>,
        transform: crate::scene_edit::Transform,
        parent_id: Option<String>,
    },
    /// Set the `movability` of every mesh and light component on each of
    /// `ids` ("Mark selection Static"). One undo step;
    /// objects with neither component are skipped.
    SetMovability {
        ids: Vec<String>,
        movability: helio_component::components::ObjectMovability,
    },
    /// A plugin's command ([`crate::extend::ExtensionCommand`]): one undo
    /// step over the objects it names (adding a ready-made voxel world).
    Extension(Box<dyn crate::extend::ExtensionCommand>),
}

impl std::fmt::Debug for SceneCommand {
    /// Hand-written because `SetComponentProperty`'s payload is
    /// `Box<dyn Any + Send>`, which isn't `Debug` -- see this type's doc for
    /// why that's the right trade (nothing needs `SceneCommand: Debug` for
    /// more than an occasional log line, and nothing needs `Clone` at all).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AddObject { data, parent_id } => f
                .debug_struct("AddObject")
                .field("data.id", &data.id)
                .field("data.name", &data.name)
                .field("parent_id", parent_id)
                .finish(),
            Self::AddObjectWithComponents {
                data,
                parent_id,
                components,
            } => f
                .debug_struct("AddObjectWithComponents")
                .field("data.id", &data.id)
                .field("data.name", &data.name)
                .field("parent_id", parent_id)
                .field(
                    "components",
                    &components
                        .iter()
                        .map(|c| c.class_name.as_str())
                        .collect::<Vec<_>>(),
                )
                .finish(),
            Self::AddObjects { objects } => f
                .debug_struct("AddObjects")
                .field(
                    "data.name",
                    &objects.iter().map(|o| &o.data.name).collect::<Vec<_>>(),
                )
                .finish(),
            Self::RemoveObjects { ids } => {
                f.debug_struct("RemoveObjects").field("ids", ids).finish()
            }
            Self::SetVisibilityOnMany {
                ids,
                visible,
                locked,
            } => f
                .debug_struct("SetVisibilityOnMany")
                .field("ids", ids)
                .field("visible", visible)
                .field("locked", locked)
                .finish(),
            Self::InstantiateClass {
                class_dir,
                parent_id,
                ..
            } => f
                .debug_struct("InstantiateClass")
                .field("class_dir", class_dir)
                .field("parent_id", parent_id)
                .finish(),
            Self::RevertComponentProperty {
                targets,
                class_name,
                prop_name,
            } => f
                .debug_struct("RevertComponentProperty")
                .field("targets", targets)
                .field("class_name", class_name)
                .field("prop_name", prop_name)
                .finish(),
            Self::SetClassVariable { id, name, value } => f
                .debug_struct("SetClassVariable")
                .field("id", id)
                .field("name", name)
                .field("value", value)
                .finish(),
            Self::RemoveObject { id } => f.debug_struct("RemoveObject").field("id", id).finish(),
            Self::UpdateObject { data } => f
                .debug_struct("UpdateObject")
                .field("data.id", &data.id)
                .finish(),
            Self::ReparentObject { id, new_parent_id } => f
                .debug_struct("ReparentObject")
                .field("id", id)
                .field("new_parent_id", new_parent_id)
                .finish(),
            Self::SwapSiblings { id, other } => f
                .debug_struct("SwapSiblings")
                .field("id", id)
                .field("other", other)
                .finish(),
            Self::DuplicateObject {
                source_id,
                count,
                position_offset,
            } => f
                .debug_struct("DuplicateObject")
                .field("source_id", source_id)
                .field("count", count)
                .field("position_offset", position_offset)
                .finish(),
            Self::DuplicateObjects { ids } => f
                .debug_struct("DuplicateObjects")
                .field("ids", ids)
                .finish(),
            Self::PasteObjects { .. } => f.debug_struct("PasteObjects").finish(),
            Self::ReplaceWithClass { ids, .. } => f
                .debug_struct("ReplaceWithClass")
                .field("ids", ids)
                .finish(),
            Self::SelectObject { id } => f.debug_struct("SelectObject").field("id", id).finish(),
            Self::SetTransform {
                id,
                position,
                rotation,
                scale,
            } => f
                .debug_struct("SetTransform")
                .field("id", id)
                .field("position", position)
                .field("rotation", rotation)
                .field("scale", scale)
                .finish(),
            Self::SetName { id, name } => f
                .debug_struct("SetName")
                .field("id", id)
                .field("name", name)
                .finish(),
            Self::SetVisibility {
                id,
                visible,
                locked,
            } => f
                .debug_struct("SetVisibility")
                .field("id", id)
                .field("visible", visible)
                .field("locked", locked)
                .finish(),
            Self::SetPivots { entries } => f
                .debug_struct("SetPivots")
                .field("entries", entries)
                .finish(),
            Self::SetComponentProperty {
                id,
                class_name,
                component_index,
                prop_name,
                value,
            } => f
                .debug_struct("SetComponentProperty")
                .field("id", id)
                .field("class_name", class_name)
                .field("component_index", component_index)
                .field("prop_name", prop_name)
                .field("value_type", &(**value).type_id())
                .finish(),
            Self::SetComponentPropertyOnMany {
                targets,
                class_name,
                prop_name,
                value,
            } => f
                .debug_struct("SetComponentPropertyOnMany")
                .field("targets", targets)
                .field("class_name", class_name)
                .field("prop_name", prop_name)
                .field("value_type", &(**value).type_id())
                .finish(),
            Self::ApplyToMany {
                transforms,
                properties,
            } => f
                .debug_struct("ApplyToMany")
                .field("transforms", transforms)
                .field(
                    "properties",
                    &properties
                        .iter()
                        .map(|edit| (&edit.class_name, &edit.prop_name, &edit.targets))
                        .collect::<Vec<_>>(),
                )
                .finish(),
            Self::AddComponent { id, class_name, .. } => f
                .debug_struct("AddComponent")
                .field("id", id)
                .field("class_name", class_name)
                .finish(),
            Self::RemoveComponent {
                id,
                component_index,
            } => f
                .debug_struct("RemoveComponent")
                .field("id", id)
                .field("component_index", component_index)
                .finish(),
            Self::SetComponentEnabled {
                id,
                component_index,
                enabled,
            } => f
                .debug_struct("SetComponentEnabled")
                .field("id", id)
                .field("component_index", component_index)
                .field("enabled", enabled)
                .finish(),
            Self::DuplicateComponent {
                id,
                component_index,
            } => f
                .debug_struct("DuplicateComponent")
                .field("id", id)
                .field("component_index", component_index)
                .finish(),
            Self::ReorderComponent {
                id,
                from_index,
                to_index,
            } => f
                .debug_struct("ReorderComponent")
                .field("id", id)
                .field("from_index", from_index)
                .field("to_index", to_index)
                .finish(),
            Self::SetComponentParent {
                id,
                component_index,
                parent_index,
            } => f
                .debug_struct("SetComponentParent")
                .field("id", id)
                .field("component_index", component_index)
                .field("parent_index", parent_index)
                .finish(),
            Self::SetComponentData {
                id,
                component_index,
                ..
            } => f
                .debug_struct("SetComponentData")
                .field("id", id)
                .field("component_index", component_index)
                .finish(),
            Self::ResetClassOverrides { id } => f
                .debug_struct("ResetClassOverrides")
                .field("id", id)
                .finish(),
            Self::SetMovability { ids, movability } => f
                .debug_struct("SetMovability")
                .field("ids", ids)
                .field("movability", movability)
                .finish(),
            Self::MoveClassOverride { id, place, target } => f
                .debug_struct("MoveClassOverride")
                .field("id", id)
                .field("place", place)
                .field("target", target)
                .finish(),
            Self::RevertClassSlot { id, slot_id, path } => f
                .debug_struct("RevertClassSlot")
                .field("id", id)
                .field("slot_id", slot_id)
                .field("path", path)
                .finish(),
            Self::Extension(command) => f
                .debug_tuple("Extension")
                .field(&command.describe())
                .finish(),
        }
    }
}

// ── Outcome ───────────────────────────────────────────────────────────────────

/// Outcome of executing a `SceneCommand`.
#[derive(Debug)]
pub struct CommandResult {
    /// Whether any state was actually modified.
    pub changed: bool,
    /// IDs of objects that were created or meaningfully affected.
    pub affected_ids: Vec<String>,
    /// Human-readable reason when `changed` is false.
    pub no_op_reason: &'static str,
}

impl CommandResult {
    pub fn noop(reason: &'static str) -> Self {
        Self {
            changed: false,
            affected_ids: vec![],
            no_op_reason: reason,
        }
    }
    pub fn ok(ids: Vec<String>) -> Self {
        Self {
            changed: true,
            affected_ids: ids,
            no_op_reason: "",
        }
    }
}
