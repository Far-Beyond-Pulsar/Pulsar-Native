//! The level editor's extension points.
//!
//! The level editor is a shell: it knows objects, components, the
//! hierarchy, the properties panel, the viewport, undo and saving, and no
//! kind of object. Everything a kind brings to the editor (its tool modes,
//! its Create menu entries, its World Settings sections, its undo steps,
//! what its save does first, its editor-only level data, its viewport debug
//! overlays, its assistant tools) is a registration its plugin's editor
//! crate submits here:
//!
//! ```ignore
//! inventory::submit! {
//!     ui_level_editor::extend::CreateEntry {
//!         origin: pulsar_plugins::origin!(),
//!         id: "sky",
//!         ..
//!     }
//! }
//! ```
//!
//! Each extension point is one type in this module (its one owner). Every
//! registration names its origin, the package that submitted it, and the
//! shell reads them through [`pulsar_plugins::registered`], which skips a
//! registration whose plugin the project disables: a disabled plugin's
//! modes, entries and sections are absent because they are not registered,
//! not because the shell knows to hide them.
//!
//! Registrations act on components only through the components' own
//! methods (the ones scripts call) and the shell's undoable commands
//! ([`crate::commands::execute_command`]); there is no editor-only path into
//! a component.

mod commands;
pub mod handles;
pub mod panel_kit;
mod plugin_state;
mod starter_content;
pub mod viewport;

use std::sync::Arc;

use glam::DVec3;
use pulsar_scenedb::{Entity, World};

pub use commands::{ExtensionCommand, ExtensionUndo};
pub use plugin_state::{PluginState, PluginStates};
pub use starter_content::*;

use crate::commands::{execute_command, CommandResult, SceneCommand, TypedComponent};
use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
use crate::state::LevelEditorState;
use crate::tool_modes::ToolMode;

/// Declares extension points (`pulsar_plugins::registration!`) and their
/// summaries for the plugin catalog: `Type: "category", |r| id, label;`.
macro_rules! extension_point {
    ($($ty:ty: $category:literal, |$r:ident| $id:expr, $label:expr;)*) => {$(
        impl pulsar_plugins::Contribution for $ty {
            const CATEGORY: &'static str = $category;

            fn origin(&self) -> &'static str {
                self.origin
            }

            fn id(&self) -> String {
                let $r = self;
                ($id).to_string()
            }

            fn label(&self) -> String {
                let $r = self;
                ($label).to_string()
            }
        }

        pulsar_plugins::registration!($ty);
    )*};
}
pub(crate) use extension_point;

/// The registrations of `T` whose plugin is enabled, in `order`.
fn sorted<T: pulsar_plugins::Registration>(order: impl Fn(&T) -> i32) -> Vec<&'static T> {
    let mut all: Vec<&'static T> = pulsar_plugins::registered::<T>().collect();
    all.sort_by_key(|registration| order(registration));
    all
}

// ── Tool modes ──────────────────────────────────────────────────────────────

/// A tool mode a plugin adds to the mode picker (the sculpt tool, the
/// spline tool). The built-in Level Edit mode is the only mode the shell
/// has itself.
pub struct ToolModeRegistration {
    pub origin: &'static str,
    /// Stable id within the plugin (`"voxel.sculpt"`): what the plugin catalog lists it by.
    pub id: &'static str,
    /// Place in the mode picker, after Level Edit.
    pub order: i32,
    pub make: fn() -> Box<dyn ToolMode>,
}

/// Every registered tool mode, in order.
pub fn tool_modes() -> Vec<&'static ToolModeRegistration> {
    sorted::<ToolModeRegistration>(|mode| mode.order)
}

/// Keys that enter a tool mode from the selection: pressed in Level Edit with
/// an object `applies` to selected, the mode is selected and given the key.
pub struct SelectionModeKey {
    pub origin: &'static str,
    pub id: &'static str,
    /// Unmodified key names (`"1"`).
    pub keys: &'static [&'static str],
    /// The mode's [`crate::tool_modes::ToolModeId`] string.
    pub mode: &'static str,
    pub applies: fn(&World, Entity) -> bool,
}

/// The mode `key` enters for the object `selected`, if any registration says so.
pub fn selection_mode_for_key(
    world: &World,
    selected: Entity,
    key: &str,
) -> Option<&'static SelectionModeKey> {
    pulsar_plugins::registered::<SelectionModeKey>()
        .find(|entry| entry.keys.contains(&key) && (entry.applies)(world, selected))
}

/// Rewrites what a finished gizmo drag did to an object, as part of the same
/// undo step: a kind whose geometry takes a scale into its shape, leaving the
/// object's scale at one.
pub struct TransformBake {
    pub origin: &'static str,
    pub id: &'static str,
    /// `before` is the transform the drag started from; the object holds the
    /// dragged one. Returns whether it wrote anything.
    pub bake: fn(&mut World, Entity, &engine_backend::scene::TransformValue) -> bool,
}

/// Every registered bake, for a finished drag.
pub fn transform_bakes() -> impl Iterator<Item = &'static TransformBake> {
    pulsar_plugins::registered::<TransformBake>()
}

/// Hears that the gizmo moved a tool's handle
/// ([`engine_backend::scene::tool_handle`]): `before` is where the drag began.
/// The handle of another tool is not its business.
pub struct ToolHandleMoved {
    pub origin: &'static str,
    pub id: &'static str,
    pub moved: fn(&mut LevelEditorState, Entity, &engine_backend::scene::TransformValue),
}

/// Tells the tools which of their handles a finished gizmo drag moved.
pub fn tool_handles_moved(
    state: &mut LevelEditorState,
    moved: &[(Entity, engine_backend::scene::TransformValue)],
) {
    for heard in pulsar_plugins::registered::<ToolHandleMoved>() {
        for (entity, before) in moved {
            (heard.moved)(state, *entity, before);
        }
    }
}

/// A key of a tool mode that the Keyboard Shortcuts window can change: an
/// action with its default keystroke. It works while the mode is selected and
/// the keys are the editor's (no text field has them). A key that only acts
/// while held stays in [`ToolMode::on_key`](crate::tool_modes::ToolMode::on_key).
pub struct ModeShortcut {
    pub origin: &'static str,
    pub id: &'static str,
    /// The mode's id.
    pub mode: &'static str,
    pub keys: &'static str,
    /// The key context the default binding holds in, matched against
    /// [`ToolMode::key_context`](crate::tool_modes::ToolMode::key_context).
    pub context: &'static str,
    pub action: fn() -> Box<dyn gpui::Action>,
    /// Whether the key was taken; if not, it goes on to the editor.
    pub run: fn(&mut LevelEditorState) -> bool,
}

/// The shortcuts of the mode `mode`.
pub fn mode_shortcuts(mode: &'static str) -> impl Iterator<Item = &'static ModeShortcut> {
    pulsar_plugins::registered::<ModeShortcut>().filter(move |s| s.mode == mode)
}

/// Binds every mode shortcut's default key. Called once, at startup.
pub fn bind_mode_shortcuts(cx: &mut gpui::App) {
    let bindings: Vec<gpui::KeyBinding> = pulsar_plugins::registered::<ModeShortcut>()
        .filter_map(|shortcut| {
            let context =
                gpui::KeyBindingContextPredicate::parse(&outside_game(shortcut.context)).ok()?;
            gpui::KeyBinding::load(
                shortcut.keys,
                (shortcut.action)(),
                Some(context.into()),
                false,
                None,
                cx.keyboard_mapper().as_ref(),
            )
            .map_err(|error| tracing::warn!("shortcut {}: {error}", shortcut.id))
            .ok()
        })
        .collect();
    cx.bind_keys(bindings);
}

/// Binds the level editor's clipboard keys. Called once, at startup. They
/// hold in the level editor only, and a text field inside it keeps its own.
pub fn bind_clipboard_shortcuts(cx: &mut gpui::App) {
    use crate::ui::actions::{Copy, Cut, Paste};
    let context = outside_game("LevelEditor");
    let context = Some(context.as_str());
    cx.bind_keys([
        gpui::KeyBinding::new("secondary-c", Copy, context),
        gpui::KeyBinding::new("secondary-x", Cut, context),
        gpui::KeyBinding::new("secondary-v", Paste, context),
    ]);
}

/// Binds the level editor's own keys, so that the Keyboard Shortcuts window
/// lists and changes them. Called once, at startup, before
/// [`bind_mode_shortcuts`]: a tool mode's key on the same keystroke wins.
pub fn bind_level_editor_shortcuts(cx: &mut gpui::App) {
    cx.bind_keys(level_editor_bindings());
}

/// The key context of a Game tab that has the keyboard.
pub(crate) const GAME_CAPTURE: &str = "GameCapture";

/// `context`, except while a game played in the editor has the keyboard. A
/// binding runs before the Game tab's key listener, so without this the game
/// would never see the key.
fn outside_game(context: &str) -> String {
    format!("({context}) && !{GAME_CAPTURE}")
}

fn level_editor_bindings() -> Vec<gpui::KeyBinding> {
    use crate::ui::actions::*;
    // A text field keeps its letters.
    let letters = outside_game("LevelEditor && !Input");
    let context = Some(letters.as_str());
    let anywhere = outside_game("LevelEditor");
    let mut bindings = vec![
        gpui::KeyBinding::new("q", SelectTool, context),
        gpui::KeyBinding::new("w", MoveTool, context),
        gpui::KeyBinding::new("e", RotateTool, context),
        gpui::KeyBinding::new("r", ScaleTool, context),
        gpui::KeyBinding::new("space", CycleTool, context),
        gpui::KeyBinding::new("x", ToggleGizmoSpace, context),
        gpui::KeyBinding::new("f", FocusSelected, context),
        gpui::KeyBinding::new("escape", Deselect, context),
        gpui::KeyBinding::new("secondary-a", SelectAll, context),
        gpui::KeyBinding::new("secondary-shift-a", SelectSimilar, context),
        gpui::KeyBinding::new("alt-up", MoveObjectUp, context),
        gpui::KeyBinding::new("alt-down", MoveObjectDown, context),
        gpui::KeyBinding::new("delete", DeleteObject, context),
        #[cfg(target_os = "macos")]
        gpui::KeyBinding::new("backspace", DeleteObject, context),
        gpui::KeyBinding::new("secondary-d", DuplicateObject, context),
        gpui::KeyBinding::new("end", DropToFloor, context),
        gpui::KeyBinding::new("secondary-s", SaveScene, Some(anywhere.as_str())),
    ];
    macro_rules! bookmarks {
        ($($key:literal $set:ident $jump:ident),*) => {
            bindings.extend([$(
                gpui::KeyBinding::new(concat!("secondary-", $key), $set, context),
                gpui::KeyBinding::new($key, $jump, context),
            )*]);
        };
    }
    bookmarks!(
        "1" SetCameraBookmark1 JumpToCameraBookmark1,
        "2" SetCameraBookmark2 JumpToCameraBookmark2,
        "3" SetCameraBookmark3 JumpToCameraBookmark3,
        "4" SetCameraBookmark4 JumpToCameraBookmark4,
        "5" SetCameraBookmark5 JumpToCameraBookmark5,
        "6" SetCameraBookmark6 JumpToCameraBookmark6,
        "7" SetCameraBookmark7 JumpToCameraBookmark7,
        "8" SetCameraBookmark8 JumpToCameraBookmark8,
        "9" SetCameraBookmark9 JumpToCameraBookmark9
    );
    bindings
}

// ── Level kinds ─────────────────────────────────────────────────────────────

/// A kind of level a plugin brings, with its own file extension: the level
/// editor opens it like a `.level` (the same objects, components, hierarchy,
/// properties, undo and saving), looking through the view the kind names and
/// running the pipeline the kind names when the file holds none. The 3D level
/// is the editor's own kind; a 2D world is the sprites plugin's.
pub struct LevelKindRegistration {
    pub origin: &'static str,
    /// Stable id within the plugin (`"sprites.level2d"`).
    pub id: &'static str,
    /// The file extension, without the dot (`"level2d"`).
    pub extension: &'static str,
    /// What the file browser calls the file type, in the current language.
    pub display_name: fn() -> String,
    /// Its icon and colour (`0xRRGGBB`).
    pub icon: fn() -> ui::IconName,
    pub color: u32,
    /// The view a level of this kind opens in.
    pub camera_mode: fn() -> crate::state::CameraMode,
    /// The camera modes the viewport's picker offers for a level of this
    /// kind: a 2D world is edited looking straight at its plane, so it offers
    /// the front view only, not the 3D views.
    pub camera_modes: fn() -> &'static [crate::state::CameraMode],
    /// The objects a new file of this kind starts with (the level file's
    /// `objects` array): a 2D world starts with a camera, not empty.
    pub default_objects: fn() -> serde_json::Value,
    /// The pipeline a level of this kind runs when its file names none: the id
    /// a new file of the kind is written with.
    pub render_pipeline: fn() -> String,
    /// The level components ([`LevelComponentSection::class_name`]) that only
    /// make sense in a level of this kind: World Settings offers their
    /// sections in such a level and in no other.
    pub level_components: &'static [&'static str],
    /// The panels a level of this kind shows in the left dock while the
    /// active tool mode has none of its own (a 2D world's layers).
    pub build_panels: fn(
        &mut crate::tool_modes::ModePanelContext<'_, '_>,
    ) -> Vec<std::sync::Arc<dyn ui::dock::PanelView>>,
}

/// Every registered level kind.
pub fn level_kinds() -> Vec<&'static LevelKindRegistration> {
    sorted::<LevelKindRegistration>(|kind| kind.extension.len() as i32)
}

/// The level kind whose extension `path` ends with (`a.level2d`), if a
/// plugin registered one. The editor's own `.level` and `.level.json` are no
/// registered kind.
pub fn level_kind_for_path(path: &std::path::Path) -> Option<&'static LevelKindRegistration> {
    let name = path.file_name()?.to_str()?;
    level_kinds().into_iter().find(|kind| {
        name.len() > kind.extension.len() + 1
            && name.ends_with(kind.extension)
            && name[..name.len() - kind.extension.len()].ends_with('.')
    })
}

/// The camera modes the viewport's camera picker offers for the level whose
/// current file is `current_scene`: a registered kind offers only the modes
/// it names (a 2D world: the front view, not the 3D views); the editor's own
/// kind (`.level`, `.level.json`, or no file yet) offers every mode.
pub fn offered_camera_modes(
    current_scene: Option<&std::path::Path>,
) -> Vec<crate::state::CameraMode> {
    use crate::state::CameraMode;
    let every = [
        CameraMode::Perspective,
        CameraMode::Orthographic,
        CameraMode::Top,
        CameraMode::Front,
        CameraMode::Side,
    ];
    match current_scene.and_then(level_kind_for_path) {
        Some(kind) => (kind.camera_modes)().to_vec(),
        None => every.to_vec(),
    }
}

/// The file name the Save As dialog starts with for a level whose current
/// file is `current_scene`: `untitled.<the kind's extension>` for a
/// registered kind's file (a 2D level: `untitled.level2d`), `untitled.level`
/// for the editor's own kind and for no file yet.
pub fn save_as_default_name(current_scene: Option<&std::path::Path>) -> String {
    match current_scene.and_then(level_kind_for_path) {
        Some(kind) => format!("untitled.{}", kind.extension),
        None => "untitled.level".to_string(),
    }
}

/// Whether `name` is a file the level editor opens: a `.level`,
/// a `.level.json` or a registered kind's.
pub fn is_level_file_name(name: &str) -> bool {
    name.ends_with(".level")
        || name.ends_with(".level.json")
        || level_kind_for_path(std::path::Path::new(name)).is_some()
}

// ── Object icons ────────────────────────────────────────────────────────────

/// How the hierarchy shows an object a kind's components make (a light, a
/// mesh): its icon and colour. The scene model's object types are
/// structural only, so what an object is shows from its components; the
/// first registration (in `order`) that answers wins.
pub struct ObjectIconRegistration {
    pub origin: &'static str,
    /// Stable id within the plugin (`"lights"`): what the plugin catalog lists it by.
    pub id: &'static str,
    pub order: i32,
    /// The icon and colour for `object`, if this kind's components make it.
    pub icon: fn(&World, Entity) -> Option<(ui::IconName, gpui::Hsla)>,
}

/// The icon and colour a kind gives `object`, if any.
pub fn object_icon(world: &World, object: Entity) -> Option<(ui::IconName, gpui::Hsla)> {
    object_icon_with(&object_icon_registrations(), world, object)
}

/// The icon registrations in order, for a caller resolving many objects
/// ([`object_icon_with`]) without re-collecting and re-sorting per object.
pub fn object_icon_registrations() -> Vec<&'static ObjectIconRegistration> {
    sorted::<ObjectIconRegistration>(|registration| registration.order)
}

/// [`object_icon`] against registrations already gathered once.
pub fn object_icon_with(
    registrations: &[&'static ObjectIconRegistration],
    world: &World,
    object: Entity,
) -> Option<(ui::IconName, gpui::Hsla)> {
    registrations
        .iter()
        .find_map(|registration| (registration.icon)(world, object))
}

// ── Create entries ──────────────────────────────────────────────────────────

/// Something the user can add to a level: an entry of the Create menu,
/// of the World Settings' environment mixer, or both.
pub struct CreateEntry {
    pub origin: &'static str,
    /// Stable id (`"light_point"`, `"sky"`): other entries and presets
    /// name it ([`create_entry`]), so a plugin can use another's entry
    /// without linking it.
    pub id: &'static str,
    /// The Create menu's text (`None`: not in the Create menu). Plugins
    /// translate their own text.
    pub menu_label: Option<fn() -> String>,
    /// The environment mixer's "Add component" text (`None`: not offered
    /// there).
    pub environment_label: Option<fn() -> String>,
    /// The hierarchy header's quick-add button: `(icon, tooltip)` (`None`:
    /// no button).
    pub quick_add: Option<(fn() -> ui::IconName, fn() -> String)>,
    /// Place in the menu and the mixer; the Create menu groups entries by
    /// hundreds (objects 0.., lights 100.., meshes 200.., environment 300..).
    pub order: i32,
    /// Whether the mixer offers it now (`None`: always). One sun: a
    /// directional light is not offered while the level has one.
    pub offered: Option<fn(&World) -> bool>,
    /// Add it as one undoable command; the new object is selected.
    pub create: fn(&mut LevelEditorState) -> CommandResult,
}

/// Every registered create entry, in order.
pub fn create_entries() -> Vec<&'static CreateEntry> {
    sorted::<CreateEntry>(|entry| entry.order)
}

/// The registered create entry `id`, if its plugin is enabled.
pub fn create_entry(id: &str) -> Option<&'static CreateEntry> {
    pulsar_plugins::registered::<CreateEntry>().find(|entry| entry.id == id)
}

/// Run the create entry `id`. A no-op when nothing registers it.
pub fn create(state: &mut LevelEditorState, id: &str) -> CommandResult {
    match create_entry(id) {
        Some(entry) => (entry.create)(state),
        None => CommandResult::noop("Nothing in this project adds that"),
    }
}

/// Add a named object holding `components` at `transform` as one undoable
/// command and select it: what most create entries do.
pub fn add_object(
    state: &mut LevelEditorState,
    name: &str,
    object_type: ObjectType,
    transform: Transform,
    components: Vec<TypedComponent>,
) -> CommandResult {
    let mut transform = transform;
    if let Some(position) = state.pending_create_position {
        transform.position = position;
    }
    let result = execute_command(
        state,
        SceneCommand::AddObjectWithComponents {
            data: SceneObjectData {
                id: String::new(),
                name: name.to_string(),
                object_type,
                transform,
                visible: true,
                locked: false,
                parent: None,
                children: vec![],
                scene_path: String::new(),
                props: Default::default(),
                component_instances: None,
            },
            parent_id: None,
            components,
        },
    );
    if let Some(id) = result.affected_ids.first() {
        execute_command(
            state,
            SceneCommand::SelectObject {
                id: Some(id.clone()),
            },
        );
    }
    result
}

// ── Environment mixer ───────────────────────────────────────────────────────

/// A starter setup of the World Settings' environment mixer (a clear day:
/// a sky and a tuned sun).
pub struct EnvironmentPreset {
    pub origin: &'static str,
    pub id: &'static str,
    pub label: fn() -> String,
    pub order: i32,
    pub apply: fn(&mut LevelEditorState) -> CommandResult,
}

/// Every registered environment preset, in order.
pub fn environment_presets() -> Vec<&'static EnvironmentPreset> {
    sorted::<EnvironmentPreset>(|preset| preset.order)
}

/// Apply the environment preset `id`. A no-op when nothing registers it.
pub fn apply_environment_preset(state: &mut LevelEditorState, id: &str) -> CommandResult {
    match pulsar_plugins::registered::<EnvironmentPreset>().find(|preset| preset.id == id) {
        Some(preset) => (preset.apply)(state),
        None => CommandResult::noop("Nothing in this project offers that setup"),
    }
}

/// A component class the environment mixer's sidebar lists, every instance
/// of it in the level (lights, fog volumes, water).
pub struct EnvironmentListing {
    pub origin: &'static str,
    pub class_name: &'static str,
    pub label: fn() -> String,
    pub order: i32,
    /// The create entry the sidebar offers while the level has none.
    pub create_entry: Option<&'static str>,
}

/// Every registered environment listing, in order.
pub fn environment_listings() -> Vec<&'static EnvironmentListing> {
    sorted::<EnvironmentListing>(|listing| listing.order)
}

// ── Level components (World Settings sections) ──────────────────────────────

/// One component a level holds at most once (its sky, its global wind),
/// edited in World Settings: its own section shows the component's
/// properties in place (undoable) or, when the level has none, a note and a
/// button that creates it. The environment mixer's sidebar lists it first.
pub struct LevelComponentSection {
    pub origin: &'static str,
    /// The section's title ("Sky").
    pub title: fn() -> String,
    /// The mixer sidebar's title ("Sky and Atmosphere").
    pub sidebar_title: fn() -> String,
    /// The mixer sidebar's subtitle while the level has none.
    pub sidebar_missing: fn() -> String,
    pub order: i32,
    /// The component's class (its properties are shown by reflection).
    pub class_name: &'static str,
    /// The level's component: `(instance, owner)` (the component's own
    /// method, e.g. the sky plugin's `level_atmosphere`).
    pub find: fn(&World) -> Option<(Entity, Entity)>,
    /// What the section says while the level has none.
    pub missing_note: fn() -> String,
    /// The create button's text.
    pub create_label: fn() -> String,
    /// Create it (one undoable command).
    pub create: fn(&mut LevelEditorState) -> CommandResult,
    /// What the section says about the one it shows: `(object name, enabled)`.
    pub describe: fn(&str, bool) -> String,
}

/// Every registered level component section, in order.
pub fn level_component_sections() -> Vec<&'static LevelComponentSection> {
    sorted::<LevelComponentSection>(|section| section.order)
}

/// The level component sections World Settings offers for the level at
/// `current_scene`: every section, less those another level kind claims
/// ([`LevelKindRegistration::level_components`]).
pub fn level_component_sections_for(
    current_scene: Option<&std::path::Path>,
) -> Vec<&'static LevelComponentSection> {
    let current = current_scene
        .and_then(level_kind_for_path)
        .map_or(&[][..], |kind| kind.level_components);
    let claimed: Vec<&str> = level_kinds()
        .into_iter()
        .flat_map(|kind| kind.level_components.iter().copied())
        .collect();
    level_component_sections()
        .into_iter()
        .filter(|section| offered_in(section.class_name, &claimed, current))
        .collect()
}

/// Whether a level whose kind claims `current` offers the section of
/// `class_name`, `claimed` being every class some kind claims.
fn offered_in(class_name: &str, claimed: &[&str], current: &[&str]) -> bool {
    !claimed.contains(&class_name) || current.contains(&class_name)
}

/// Where a level's component lives: the object holding it and the
/// component's index in that object's list (the properties panel's
/// addressing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelComponent {
    pub object_id: String,
    pub object_name: String,
    pub component_index: usize,
    pub enabled: bool,
}

/// The level's component that `find` finds, addressed for the panels.
pub fn level_component(
    world: &World,
    find: fn(&World) -> Option<(Entity, Entity)>,
) -> Option<LevelComponent> {
    use engine_backend::scene::SceneWorldExt;
    let (instance, owner) = find(world)?;
    let object_id = world.stable_id_of(owner)?.to_string();
    let component_index = engine_backend::scene::attachments::instances(world, owner)
        .iter()
        .position(|entity| *entity == instance)?;
    Some(LevelComponent {
        object_name: world
            .get::<engine_backend::scene::Name>(owner)
            .map(|name| name.0.clone())
            .unwrap_or_else(|| object_id.clone()),
        object_id,
        component_index,
        enabled: engine_backend::scene::attachments::is_enabled(world, instance),
    })
}

// ── Saving and loading ──────────────────────────────────────────────────────

/// Work a level save does first, on the scene it saves and with the level
/// file's path (the voxel worlds write their new edits into files beside it).
pub struct SaveHook {
    pub origin: &'static str,
    /// Stable id within the plugin (`"voxel.edits"`): what the plugin catalog lists it by.
    pub id: &'static str,
    pub before_save: fn(&engine_backend::scene::SharedScene, &std::path::Path),
}

/// Run every registered save hook for the level saved to `path`.
pub fn run_save_hooks(scene: &engine_backend::scene::SharedScene, path: &std::path::Path) {
    for hook in pulsar_plugins::registered::<SaveHook>() {
        (hook.before_save)(scene, path);
    }
}

/// Editor-only data a plugin keeps with a level (the foliage palette): a
/// key of the level file's editor section, written on save and read on
/// open. A level saved with the plugin disabled keeps what it had (the
/// section is carried through unread).
pub struct EditorData {
    pub origin: &'static str,
    /// Its key in the level's editor section.
    pub key: &'static str,
    /// What to save (`None`: nothing).
    pub save: fn(&LevelEditorState) -> Option<serde_json::Value>,
    /// Take an opened level's value (`None`: the level has none; reset).
    pub load: fn(&mut LevelEditorState, Option<&serde_json::Value>),
}

/// Every registered editor data section.
pub fn editor_data() -> impl Iterator<Item = &'static EditorData> {
    pulsar_plugins::registered::<EditorData>()
}

/// Hand an opened level's editor section to the plugins' editor data
/// (each gets its key's value, or `None` to reset).
pub fn load_editor_data(
    state: &mut LevelEditorState,
    editor: Option<&crate::scene_edit::LevelEditorFileState>,
) {
    for data in editor_data() {
        (data.load)(
            state,
            editor.and_then(|editor| editor.plugins.get(data.key)),
        );
    }
}

/// Save the level to `path` now, on the calling thread, in order with every
/// other save (what the editor's Save does, hooks and editor data included).
pub fn save_level_now(state: &SharedState, path: &std::path::Path) -> Result<(), String> {
    crate::ui::save::save_now(state, path, None).map(|_| ())
}

/// What a plugin holds of its [`UnsavedEdits`], for the recovery copy of a
/// level and the hand-over to the next editor: neither has what a save hook
/// would write.
pub struct KeptEdits {
    pub origin: &'static str,
    /// Stable id within the plugin (`"foliage.plants"`); it names the file
    /// the edits are kept in.
    pub id: &'static str,
    /// The edits, when there are unsaved ones. Not on the UI thread.
    pub keep: fn(&engine_backend::scene::SharedScene) -> Option<Vec<u8>>,
    /// Takes back what [`Self::keep`] gave, once the level is loaded. Edits of
    /// a file that changed since are left out. Not on the UI thread.
    pub restore: fn(&engine_backend::scene::SharedScene, &[u8]),
}

/// What every plugin keeps of its unsaved edits, by registration id.
pub(crate) fn keep_edits(
    scene: &engine_backend::scene::SharedScene,
) -> Vec<(&'static str, Vec<u8>)> {
    pulsar_plugins::registered::<KeptEdits>()
        .filter_map(|edits| (edits.keep)(scene).map(|bytes| (edits.id, bytes)))
        .collect()
}

/// Hand the edits kept under `id` back to the plugin that kept them.
pub(crate) fn restore_edits(scene: &engine_backend::scene::SharedScene, id: &str, bytes: &[u8]) {
    match pulsar_plugins::registered::<KeptEdits>().find(|edits| edits.id == id) {
        Some(edits) => (edits.restore)(scene, bytes),
        None => {
            tracing::warn!("Unsaved edits of '{id}' are not restored: its plugin is not loaded")
        }
    }
}

// ── Shared sessions ─────────────────────────────────────────────────────────

/// Edits of what a plugin holds for an object and its nodes do not say (the
/// plants of a foliage volume), as a shared session replicates them
/// (`engine_collaboration::Edit::Plugin`). Every change is data that says what
/// is to be true afterwards, so applying it twice is applying it once: two
/// people's changes compose, and someone joining is told the whole of
/// [`Self::state`].
pub struct SharedEdits {
    pub origin: &'static str,
    /// Stable id within the plugin (`"foliage.plants"`): the edit's kind.
    pub id: &'static str,
    /// A session over the level started (`true`) or ended (`false`). Outside
    /// one, edits this machine could not save may be refused.
    pub sharing: fn(bool),
    /// Takes the changes made here since the last call, as `(object, change,
    /// what takes it back)`, each at most
    /// `engine_collaboration::ops::MAX_PLUGIN_DATA` bytes. Asked after every
    /// undo step of a plugin, in a session or not.
    pub take: fn(&mut pulsar_scenedb::World) -> Vec<(String, Vec<u8>, Vec<u8>)>,
    /// Applies a change to `object` and gives what takes it back, empty when
    /// nothing changed.
    pub apply: fn(&mut pulsar_scenedb::World, &str, &[u8]) -> Result<Vec<u8>, String>,
    /// Every change made to the level since it was loaded, as `(object,
    /// change)`: what someone joining halfway is told.
    pub state: fn(&pulsar_scenedb::World) -> Vec<(String, Vec<u8>)>,
    /// Whether the sub-objects selected inside this object are edited through
    /// here, so deleting and moving them can be shared.
    pub sub_objects: fn(&pulsar_scenedb::World, pulsar_scenedb::Entity) -> bool,
}

/// Every registered [`SharedEdits`].
pub(crate) fn shared_edits() -> impl Iterator<Item = &'static SharedEdits> {
    pulsar_plugins::registered::<SharedEdits>()
}

/// Whether a shared session can carry an edit of the sub-objects of `object`.
pub(crate) fn shared_sub_objects(
    world: &pulsar_scenedb::World,
    object: pulsar_scenedb::Entity,
) -> bool {
    shared_edits().any(|edits| (edits.sub_objects)(world, object))
}

/// The changes plugins made here since this was last asked.
pub(crate) fn take_shared(
    world: &mut pulsar_scenedb::World,
) -> Vec<engine_collaboration::PluginChange> {
    let mut changes = Vec::new();
    for edits in shared_edits() {
        changes.extend((edits.take)(world).into_iter().map(|(id, data, inverse)| {
            engine_collaboration::PluginChange {
                id,
                kind: edits.id.to_string(),
                data,
                inverse,
            }
        }));
    }
    changes
}

// ── Editing ─────────────────────────────────────────────────────────────────

/// Work done before the editor records an edit of the level, on the scene it
/// edits: whatever a tool posed for preview on those objects is undone, so
/// undo records the level and not the pose. Runs with the editor state
/// possibly locked by the caller, and no lock on the scene.
pub struct EditHook {
    pub origin: &'static str,
    /// Stable id within the plugin (`"sequencer.previews"`).
    pub id: &'static str,
    /// The ids of the objects about to be edited; `None`: any (undo, redo).
    pub before_edit: fn(&engine_backend::scene::SharedScene, Option<&[String]>),
}

/// Run every registered edit hook.
pub fn run_edit_hooks(scene: &engine_backend::scene::SharedScene, objects: Option<&[String]>) {
    for hook in pulsar_plugins::registered::<EditHook>() {
        (hook.before_edit)(scene, objects);
    }
}

/// A tool that keeps edits of the level for itself (auto-key, recording): an
/// edit it takes is not the level's, so it is neither undone, shared nor
/// saved as an edit.
pub struct EditRecorder {
    pub origin: &'static str,
    /// Stable id within the plugin (`"sequencer.record"`).
    pub id: &'static str,
    /// The objects `ids` are about to be edited: remember what they hold.
    /// Runs after the edit hooks, with no lock on the scene.
    pub begin: fn(&engine_backend::scene::SharedScene, &[String]),
    /// The edit is applied. `true`: the tool took it, and left the scene as
    /// the level is to hold it until the tool is done. No lock on the scene.
    pub take: fn(&engine_backend::scene::SharedScene, &[String]) -> bool,
}

/// Tell the recorders that `ids` are about to be edited.
pub fn begin_recording(scene: &engine_backend::scene::SharedScene, ids: &[String]) {
    for recorder in pulsar_plugins::registered::<EditRecorder>() {
        (recorder.begin)(scene, ids);
    }
}

/// Whether a recorder takes the edit just applied to `ids`.
pub fn take_recorded(scene: &engine_backend::scene::SharedScene, ids: &[String]) -> bool {
    pulsar_plugins::registered::<EditRecorder>().any(|recorder| (recorder.take)(scene, ids))
}

// ── Play ────────────────────────────────────────────────────────────────────

/// Work Play does first, on the scene it is about to snapshot: whatever a
/// tool posed for preview is undone, so the game starts from the level.
pub struct PlayHook {
    pub origin: &'static str,
    /// Stable id within the plugin (`"sequencer.previews"`).
    pub id: &'static str,
    pub before_play: fn(&engine_backend::scene::SharedScene),
}

/// Run every registered play hook.
pub fn run_play_hooks(scene: &engine_backend::scene::SharedScene) {
    for hook in pulsar_plugins::registered::<PlayHook>() {
        (hook.before_play)(scene);
    }
}

/// Edits a plugin keeps outside the level until a level save writes them (the
/// painted plants). A game in a window of its own reads the project's files,
/// so Play says which edits it will not have.
pub struct UnsavedEdits {
    pub origin: &'static str,
    /// Stable id within the plugin (`"foliage.plants"`).
    pub id: &'static str,
    /// What the edits are (`"foliage"`), when there are unsaved ones.
    pub pending: fn(&engine_backend::scene::SharedScene) -> Option<&'static str>,
}

/// What a save would still write beside the level.
pub fn unsaved_edits(scene: &engine_backend::scene::SharedScene) -> Vec<&'static str> {
    pulsar_plugins::registered::<UnsavedEdits>()
        .filter_map(|edits| (edits.pending)(scene))
        .collect()
}

// ── Interactions, selection, properties, framing ────────────────────────────

/// An interaction a plugin's tool keeps going across frames (a sculpt
/// stroke). The shell finishes it before undo (`force`) and polls it
/// otherwise, so it becomes one undo step once done.
pub struct Interaction {
    pub origin: &'static str,
    /// Stable id within the plugin (`"voxel.stroke"`): what the plugin catalog lists it by.
    pub id: &'static str,
    pub in_progress: fn(&LevelEditorState) -> bool,
    pub finish: fn(&mut LevelEditorState, bool),
}

/// Whether any plugin's interaction is in progress.
pub fn interaction_in_progress(state: &LevelEditorState) -> bool {
    pulsar_plugins::registered::<Interaction>().any(|interaction| (interaction.in_progress)(state))
}

/// Finish every plugin's interaction in progress (`force`: now, before an
/// undo; otherwise only those that are done).
pub fn finish_interactions(state: &mut LevelEditorState, force: bool) {
    for interaction in pulsar_plugins::registered::<Interaction>() {
        if (interaction.in_progress)(state) {
            (interaction.finish)(state, force);
        }
    }
}

/// Runs after the selection changes outside the plugin's own panels (an
/// assistant tool selected something): the spline tool follows it.
pub struct SelectionFollowUp {
    pub origin: &'static str,
    /// Stable id within the plugin (`"splines.follow"`): what the plugin catalog lists it by.
    pub id: &'static str,
    pub follow: fn(&mut LevelEditorState),
}

/// Run every registered selection follow-up.
pub fn follow_selection(state: &mut LevelEditorState) {
    for follow_up in pulsar_plugins::registered::<SelectionFollowUp>() {
        (follow_up.follow)(state);
    }
}

/// What follows a successful edit of one property of a class (choosing a
/// voxel terrain's generator attaches its settings). It calls the
/// component's own method, as a script setting the property would.
pub struct PropertyFollowUp {
    pub origin: &'static str,
    pub class_name: &'static str,
    pub property: &'static str,
    /// `(world, owner, instance)`.
    pub follow: fn(&mut World, Entity, Entity),
}

/// Run the follow-ups of `class_name`'s `property`.
pub fn follow_property_edit(
    world: &mut World,
    class_name: &str,
    property: &str,
    owner: Entity,
    instance: Entity,
) {
    for follow_up in pulsar_plugins::registered::<PropertyFollowUp>() {
        if follow_up.class_name == class_name && follow_up.property == property {
            (follow_up.follow)(world, owner, instance);
        }
    }
}

/// How the viewport frames an object a plugin knows better than "a few
/// metres back" (a voxel world: over its ground). `frame(world, object,
/// eye, forward)` returns `None` for an object it does not frame, else the
/// camera's position and forward (or why it cannot).
pub struct CameraFraming {
    pub origin: &'static str,
    /// Stable id within the plugin (`"voxel.ground"`): what the plugin catalog lists it by.
    pub id: &'static str,
    #[expect(clippy::type_complexity)]
    pub frame: fn(&World, Entity, DVec3, DVec3) -> Option<Result<(DVec3, DVec3), String>>,
}

/// The first registered framing of `object`.
pub fn frame_object(
    world: &World,
    object: Entity,
    eye: DVec3,
    forward: DVec3,
) -> Option<Result<(DVec3, DVec3), String>> {
    pulsar_plugins::registered::<CameraFraming>()
        .find_map(|framing| (framing.frame)(world, object, eye, forward))
}

// ── Assistant tools ─────────────────────────────────────────────────────────

/// A module whose `#[tool]` functions are level editor assistant tools
/// (`module_path!()` of the plugin's tools module).
pub struct AiToolNamespace {
    pub origin: &'static str,
    pub namespace: &'static str,
}

/// Every registered assistant tool namespace.
pub fn ai_tool_namespaces() -> impl Iterator<Item = &'static AiToolNamespace> {
    pulsar_plugins::registered::<AiToolNamespace>()
}

// ── World Settings fields ───────────────────────────────────────────────────

/// What a [`WorldSettingField`] holds and how World Settings edits it.
#[derive(Clone, Copy, Debug)]
pub enum WorldSettingKind {
    /// On or off.
    Toggle { default: bool },
    /// On or off, by a command of the level editor instead of a change of the
    /// value: what it does to the level is more than that.
    Switch {
        turn: fn(on: bool) -> Box<dyn gpui::Action>,
    },
    /// One number, with its unit (`"s"`) and the least value it accepts.
    Number {
        default: f64,
        unit: &'static str,
        min: Option<f64>,
    },
    /// One number out of a few, a button for each.
    Choice {
        default: f64,
        options: &'static [(fn() -> String, f64)],
    },
    /// Buttons that each set several other fields at once. The one the level
    /// is set to is lit, and nothing says which was pressed: a level whose
    /// fields were changed since is none of them.
    Presets { options: &'static [SettingPreset] },
    /// [`Self::Number`], or for the engine to pick: the field is empty then and
    /// the level has the text `auto` under the key. A level without the key has
    /// `default`.
    NumberOrAuto {
        default: f64,
        unit: &'static str,
        min: Option<f64>,
        auto: &'static str,
        /// The number that is picked, as far as the level's settings say.
        picked: fn(&serde_json::Value) -> Option<f64>,
        /// How the engine picks, for the tooltip.
        help: fn() -> String,
    },
    /// Three numbers (a direction, a gravity), with their unit.
    Vector3 {
        default: [f64; 3],
        unit: &'static str,
    },
    /// One line of text; empty clears it.
    Text { placeholder: fn() -> String },
    /// [`Self::Text`] with names in it, commas between them, and a menu of
    /// those there are. The menu asks for them when it opens.
    Names {
        placeholder: fn() -> String,
        known: fn(&pulsar_scenedb::World) -> std::collections::BTreeSet<String>,
    },
    /// A project file of one of these extensions (without the dot), stored as
    /// its project-relative path; `None` clears it.
    AssetPath {
        extensions: &'static [&'static str],
        /// Under the picker: what the chosen file is for.
        help: fn() -> String,
    },
}

/// One button of [`WorldSettingKind::Presets`].
#[derive(Clone, Copy, Debug)]
pub struct SettingPreset {
    pub label: fn() -> String,
    /// The keys of the fields it sets, all registered, and to what.
    pub sets: &'static [(&'static str, SettingValue)],
}

/// What a [`SettingPreset`] sets a field to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingValue {
    Bool(bool),
    Number(f64),
}

/// A setting a plugin keeps in each level's `world_settings` (the input
/// plugin's player input mapping, the physics plugin's gravity). World
/// Settings shows every enabled plugin's fields, grouped by `section`, and
/// edits them by kind; the value is stored under `key`, which the plugin's
/// runtime reads from the level (`pulsar_traits::WorldRoles::setting`). A
/// disabled plugin's fields are absent and their saved values are kept.
///
/// another engine's details panel builds its rows from `AWorldSettings`' reflected
/// properties by type; these are the same rows, declared by the plugin that
/// owns the setting rather than by the World Settings class.
pub struct WorldSettingField {
    pub origin: &'static str,
    /// Stable within the plugin (`"input.player_mapping"`).
    pub id: &'static str,
    /// The card it is shown in (`"Input"`, `"Physics"`): fields with the
    /// same name share a card. It names the card and is not shown.
    pub section: &'static str,
    /// The card's title, in the current language.
    pub section_title: fn() -> String,
    pub label: fn() -> String,
    /// Its place in its section, lowest first.
    pub order: i32,
    /// Key in the level's `world_settings`. Empty for
    /// [`WorldSettingKind::Presets`], which sets other fields.
    pub key: &'static str,
    pub kind: WorldSettingKind,
}

impl WorldSettingField {
    /// What a level has that says nothing of it, for the kinds a preset sets.
    pub fn default_value(&self) -> Option<SettingValue> {
        match self.kind {
            WorldSettingKind::Toggle { default } => Some(SettingValue::Bool(default)),
            WorldSettingKind::Number { default, .. } | WorldSettingKind::Choice { default, .. } => {
                Some(SettingValue::Number(default))
            }
            _ => None,
        }
    }
}

/// The enabled fields, by section, then `order`.
pub fn world_setting_fields() -> Vec<&'static WorldSettingField> {
    let mut all: Vec<&'static WorldSettingField> =
        pulsar_plugins::registered::<WorldSettingField>().collect();
    all.sort_by_key(|field| (field.section, field.order, field.id));
    all
}

extension_point!(
    LevelKindRegistration: "editor.level_kind", |r| r.id, (r.display_name)();
    ObjectIconRegistration: "editor.object_icon", |r| r.id, r.id;
    ToolModeRegistration: "editor.tool_mode", |r| r.id, r.id;
    CreateEntry: "editor.create_entry", |r| r.id, r
        .menu_label
        .or(r.environment_label)
        .map_or_else(|| r.id.to_string(), |label| label());
    EnvironmentPreset: "editor.environment_preset", |r| r.id, (r.label)();
    EnvironmentListing: "editor.environment_listing", |r| r.class_name, (r.label)();
    LevelComponentSection: "editor.level_component_section", |r| r.class_name, (r.title)();
    WorldSettingField: "editor.world_setting_field", |r| r.id, (r.label)();
    SaveHook: "editor.save_hook", |r| r.id, r.id;
    PlayHook: "editor.play_hook", |r| r.id, r.id;
    UnsavedEdits: "editor.unsaved_edits", |r| r.id, r.id;
    KeptEdits: "editor.kept_edits", |r| r.id, r.id;
    SharedEdits: "editor.shared_edits", |r| r.id, r.id;
    EditHook: "editor.edit_hook", |r| r.id, r.id;
    EditRecorder: "editor.edit_recorder", |r| r.id, r.id;
    EditorData: "editor.level_data", |r| r.key, r.key;
    Interaction: "editor.interaction", |r| r.id, r.id;
    SelectionFollowUp: "editor.selection_follow_up", |r| r.id, r.id;
    PropertyFollowUp: "editor.property_follow_up", |r| format!("{}.{}", r.class_name, r.property),
        format!("{}.{}", r.class_name, r.property);
    CameraFraming: "editor.camera_framing", |r| r.id, r.id;
    AiToolNamespace: "editor.ai_tools", |r| r.namespace, r.namespace;
    SelectionModeKey: "editor.selection_mode_key", |r| r.id, r.mode;
    TransformBake: "editor.transform_bake", |r| r.id, r.id;
    ModeShortcut: "editor.mode_shortcut", |r| r.id, r.mode;
    ToolHandleMoved: "editor.tool_handle", |r| r.id, r.id;
);

/// The shared editor state the panels hold.
pub type SharedState = Arc<parking_lot::RwLock<LevelEditorState>>;

/// The shell's pieces a plugin's panels reuse: the frame pump that polls
/// the shared state, and the action that switches tool modes.
pub use crate::ui::frame_pump::spawn_frame_pump;
pub use crate::ui::SetToolMode;

/// The extensions a level file dialog offers: the editor's own and every
/// registered kind's.
pub fn level_file_extensions() -> Vec<&'static str> {
    ["level", "json"]
        .into_iter()
        .chain(level_kinds().into_iter().map(|kind| kind.extension))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_captured_game_keeps_every_key() {
        let bindings = super::level_editor_bindings();
        let keys: Vec<_> = bindings
            .iter()
            .map(|binding| binding.keystrokes()[0].inner().clone())
            .collect();
        let keymap = gpui::Keymap::new(bindings);
        let stack = |game: &str| {
            [
                gpui::KeyContext::parse("LevelEditor").unwrap(),
                gpui::KeyContext::parse(game).unwrap(),
            ]
        };
        for key in keys {
            let bound = |game| {
                !keymap
                    .bindings_for_input(&[key.clone()], &stack(game))
                    .0
                    .is_empty()
            };
            assert!(bound("GameViewport"), "{key:?}");
            assert!(!bound("GameViewport GameCapture"), "{key:?}");
        }
    }

    /// The editor's own kind (no file, `.level`, `.level.json`) is no
    /// registered kind: the picker offers every camera mode and Save As
    /// defaults to `untitled.level`. A registered kind's own modes and
    /// extension are the plugin's; the installed set's tests cover them with
    /// the sprites plugin linked.
    #[test]
    fn the_unregistered_kind_offers_every_mode_and_the_level_default() {
        let every = offered_camera_modes(None);
        assert_eq!(every.len(), 5, "every camera mode");
        assert!(every.contains(&crate::state::CameraMode::Perspective));
        assert!(every.contains(&crate::state::CameraMode::Front));
        assert_eq!(
            offered_camera_modes(Some(std::path::Path::new("scene.level"))).len(),
            5
        );
        assert_eq!(
            offered_camera_modes(Some(std::path::Path::new("scene.level.json"))).len(),
            5
        );
        assert_eq!(save_as_default_name(None), "untitled.level");
        assert_eq!(
            save_as_default_name(Some(std::path::Path::new("scene.level"))),
            "untitled.level"
        );
        assert_eq!(
            save_as_default_name(Some(std::path::Path::new("scene.level.json"))),
            "untitled.level"
        );
    }

    /// A section one level kind claims is offered in that kind's levels only;
    /// an unclaimed one (the sky) in every level.
    #[test]
    fn a_claimed_level_section_shows_only_in_its_kind() {
        let claimed = ["World2DComponent"];
        assert!(offered_in("AtmosphereComponent", &claimed, &[]));
        assert!(offered_in("AtmosphereComponent", &claimed, &claimed));
        assert!(offered_in("World2DComponent", &claimed, &claimed));
        assert!(!offered_in("World2DComponent", &claimed, &[]));
    }
}
