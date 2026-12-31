//! Script classes on the engine script VM (`pulsar_script_runtime`).
//!
//! Every class's build writes its compiled module to the project's module
//! store (`pulsar_class::modules`, `target/pulsar/scripts/<class id>/`); the
//! [`ScriptRuntime`] runs it. The runtime is language-neutral: any
//! scripting plugin that writes a module for a class is loaded the same way.
//!
//! What runs is decided by the world, not by side tables: the
//! [`ScriptDriver`] gives every placed class instance (an entity carrying a
//! `pulsar_class::ClassInstance`) one script instance bound to that entity,
//! and follows the world as instances are placed, spawned and destroyed. The
//! standalone game, Play-in-Editor and runtime spawns all go through it; the
//! [`TickLoop`](crate::tick::TickLoop) runs it as its script phase. Classes
//! listed as global scripts in `Pulsar/scripting.json` get one unbound
//! instance each. See [`driver`] for lifecycle order and identity, and
//! [`commands`] for the `world::spawn` / `world::destroy` natives.
//!
//! Scripts meet the engine event hub (`pulsar_events::EventHub`) through
//! [`events`]: declared events, per-instance subscriptions and the
//! handler-call queue the driver runs in its script phase.

use std::path::PathBuf;

pub use pulsar_script_runtime::{
    AwayState, InstanceRuntimeStats, RuntimeError, ScriptRuntime, StaysLoaded,
};
pub use pulsar_script_vm::{DebugCommand, DebugSnapshot};

use engine_backend::scene::level_streaming::missed;
use pulsar_scenedb::Entity;

#[cfg(test)]
mod away_tests;
pub mod commands;
mod construction;
#[cfg(not(target_arch = "wasm32"))]
mod debug;
pub mod driver;
pub mod events;
pub mod export;
pub mod game_natives;
pub(crate) mod graphics_natives;
mod object_natives;
mod player_natives;
pub mod remote;
mod session_natives;
mod streaming_natives;
#[cfg(test)]
pub(crate) mod test_fixtures;
#[cfg(test)]
mod tests;
mod traits;
mod view_natives;

pub use commands::WorldCommand;
pub(crate) use driver::read_class_modules;
pub use driver::AwayScript;
pub use driver::GameInstanceEntity;
pub use driver::{
    global_instance_id, instance_id_for, module_file, scripting_config_path, DriverReport,
    LockTimes, ReloadRequests, ScriptDriver, ScriptingConfig, MODULE_BINARY_FILE, MODULE_JSON_FILE,
    SCRIPTING_CONFIG_FILE,
};
pub(crate) use driver::{replicated_schema, ArrivedCall, Caller};
pub use events::{ScriptEventBridge, ScriptEvents};
pub use traits::{HookOutcome, TraitCheck};

// Scene-object lookup for scripts. The result is `entity::none()` when no
// object matches; component references built from it resolve to nothing. When
// the object is only streamed out, the log says so (`missed`).
inventory::submit! {
    pulsar_script_vm::NativeRegistration {
        build: || {
            pulsar_script_vm::NativeFn::builder("world::find_by_stable_id")
                .doc("The scene object with this stable id (the level file's object id).")
                .side_effect_free()
                .attr("category", "World")
                .params(["stable_id"])
                .build(|host: &mut pulsar_script_vm::Host<'_>, id: String| {
                    let world = host.world();
                    engine_backend::scene::entity_with_stable_id(world, &id).unwrap_or_else(|| {
                        missed::by_id(world, &id);
                        Entity::DANGLING
                    })
                })
        },
    }
}

inventory::submit! {
    pulsar_script_vm::NativeRegistration {
        build: || {
            pulsar_script_vm::NativeFn::builder("world::find_by_name")
                .doc("The first scene object with this display name.")
                .side_effect_free()
                .attr("category", "World")
                .params(["name"])
                .build(|host: &mut pulsar_script_vm::Host<'_>, name: String| {
                    let world = host.world();
                    engine_backend::scene::first_entity_named(world, &name).unwrap_or_else(|| {
                        missed::by_name(world, &name);
                        Entity::DANGLING
                    })
                })
        },
    }
}

/// Write what this program offers to scripts to `path`
/// ([`pulsar_script_vm::NativeManifest`]), for a packager that does not link
/// the project's code (the game's `--export-natives`).
pub fn write_native_manifest(path: &std::path::Path) -> Result<(), String> {
    // A build runs this: it stops where the game would.
    crate::class::check()?;
    let manifest = pulsar_script_vm::NativeManifest::collect(new_runtime().natives());
    let bytes = serde_json::to_vec(&manifest).map_err(|error| error.to_string())?;
    if let Some(parent) = path.parent() {
        engine_fs::virtual_fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    engine_fs::virtual_fs::write_file(path, &bytes)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// A runtime with every engine native (pulsar_std, world components,
/// reflected methods, the `world::*` natives). Native library shadow copies
/// go in the system temp directory.
pub fn new_runtime() -> ScriptRuntime {
    // Reference pulsar_std so its natives are linked into this binary.
    let _ = pulsar_std::get_all_nodes().len();
    game_natives::keep_linked();
    graphics_natives::keep_linked();
    object_natives::keep_linked();
    player_natives::keep_linked();
    session_natives::keep_linked();
    streaming_natives::keep_linked();
    view_natives::keep_linked();
    crate::save::natives::keep_linked();
    crate::localization::natives::keep_linked();
    ScriptRuntime::new(std::env::temp_dir().join("pulsar_script_libraries"))
}

/// Runs the construction hook (`construct`) of `module`'s class on the placed
/// object `root`, with no script session: what an editor's preview shows. Only
/// the hook runs, and nothing of the instance is kept.
pub fn run_construction_hook(
    world: &mut pulsar_scenedb::World,
    root: Entity,
    module: pulsar_script_vm::Module,
) -> Result<(), String> {
    const INSTANCE: &str = "preview";
    let mut runtime = new_runtime();
    let class = module.name.clone();
    runtime.load_class(module).map_err(|e| e.to_string())?;
    runtime
        .spawn(INSTANCE.to_string(), &class, Some(root), &[])
        .map_err(|e| e.to_string())?;
    bind_class_slots(&mut runtime, INSTANCE, world, root);
    runtime
        .construct(INSTANCE, world)
        .map_err(|e| e.to_string())
}

/// A driver for the project at `project_root` on a fresh [`new_runtime`].
pub fn new_driver(project_root: impl Into<PathBuf>) -> ScriptDriver {
    ScriptDriver::new(new_runtime(), project_root)
}

/// The script runtime limits `settings` ask for in their own profile
/// (budgets, call depth, checked arithmetic, per-class budgets).
pub fn script_limits(
    settings: &pulsar_content::ProjectSettings,
) -> pulsar_script_runtime::ScriptLimits {
    let limits = settings.script_limits();
    pulsar_script_runtime::ScriptLimits {
        instruction_budget: limits.instruction_budget,
        max_call_depth: limits.max_call_depth as usize,
        checked_arithmetic: limits.checked_arithmetic,
        class_budgets: settings
            .scripting
            .class_budgets
            .clone()
            .into_iter()
            .collect(),
    }
}

/// The native capability allowlist `settings` ask for.
pub fn capability_policy(
    settings: &pulsar_content::ProjectSettings,
) -> pulsar_script_vm::CapabilityPolicy {
    match &settings.scripting.allowed_capabilities {
        Some(allowed) => pulsar_script_vm::CapabilityPolicy::only(allowed.iter().cloned()),
        None => pulsar_script_vm::CapabilityPolicy::allow_all(),
    }
}

/// A driver for `content` (a project, or a packaged game's content): its
/// classes and global scripts, with the limits and capability allowlist of
/// its `Pulsar/project.json` in that file's profile.
pub fn new_content_driver(content: &pulsar_content::ContentRoot) -> ScriptDriver {
    ScriptDriver::new(
        content_runtime(content, &content.settings()),
        content.root(),
    )
}

/// [`new_content_driver`] over what was read ahead for a Play session.
pub(crate) fn new_read_content_driver(
    content: &pulsar_content::ContentRoot,
    read: crate::play_content::PlayScripts,
) -> ScriptDriver {
    let runtime = content_runtime(content, &read.settings);
    ScriptDriver::with_read_parts(
        runtime,
        content.root(),
        read.registry,
        read.config,
        read.traits,
        read.modules,
        read.read_ahead,
    )
}

fn content_runtime(
    content: &pulsar_content::ContentRoot,
    settings: &pulsar_content::ProjectSettings,
) -> ScriptRuntime {
    let files = crate::save::store::files_folder(content);
    pulsar_std::engine::nodes::file_io::set_files_folder(files);
    let mut runtime = new_runtime();
    runtime.set_limits(script_limits(settings));
    runtime.set_capabilities(capability_policy(settings));
    tracing::info!(
        profile = settings.profile.as_str(),
        budget = runtime.limits().instruction_budget,
        max_call_depth = runtime.limits().max_call_depth,
        checked_arithmetic = runtime.limits().checked_arithmetic,
        capabilities = ?settings.scripting.allowed_capabilities,
        "Script runtime limits"
    );
    runtime
}

// ---- class component slots ------------------------------------------

/// Fill hidden component handles of instance `instance_id`: prefab slots
/// (`__slot:<uuid>`) resolve through the class placement, while implicit
/// component event sources (`__component:<class>`) resolve to `root`'s
/// first instance of the class.
///
/// This is the one place slot UUIDs are resolved: each becomes a handle to
/// the instance's real component, and the script only ever uses the
/// handle. A slot the placed instance does not have (removed from the
/// class, or by the instance) keeps a `none` handle, with a warning naming
/// the class and the slot. Returns the slots left unresolved.
pub fn bind_class_slots(
    runtime: &mut ScriptRuntime,
    instance_id: &str,
    world: &pulsar_scenedb::World,
    root: Entity,
) -> Vec<String> {
    let Some(class) = runtime.class_of(instance_id).map(str::to_owned) else {
        return Vec::new();
    };
    let component_vars: Vec<(String, String)> = runtime
        .class_variables(&class)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, ty)| match ty {
            pulsar_script_vm::Type::Component(component)
                if pulsar_class::slot_of_variable(&name).is_some()
                    || name.starts_with("__component:") =>
            {
                Some((name, component))
            }
            _ => None,
        })
        .collect();
    if component_vars.is_empty() {
        return Vec::new();
    }
    let placement = pulsar_class::world::placement(world, root);
    let mut unresolved = Vec::new();
    for (variable, component_class) in component_vars {
        let slot = pulsar_class::slot_of_variable(&variable).map(str::to_owned);
        let handle = if let Some(slot) = slot.as_deref() {
            placement
                .handle(slot)
                .filter(|h| h.class_name == component_class)
                .and_then(|h| {
                    let id = pulsar_world_registry::component_id_for_class(&component_class)?;
                    Some(pulsar_scenedb::ComponentRef::new(h.entity, id))
                })
        } else {
            pulsar_world_registry::component_id_for_class(&component_class).and_then(|id| {
                pulsar_world_registry::pulsar_scene_model::attachments::holder_of(world, root, id)
                    .map(|holder| pulsar_scenedb::ComponentRef::new(holder, id))
            })
        };
        match handle {
            Some(handle) => {
                if let Err(error) = runtime.set_variable(
                    instance_id,
                    &variable,
                    pulsar_script_vm::Value::Component(handle),
                ) {
                    tracing::warn!(class = %class, variable = %variable, "Could not bind component reference: {error}");
                    unresolved.push(slot.unwrap_or_else(|| component_class.clone()));
                }
            }
            None => {
                if let Some(slot) = slot {
                    tracing::warn!(
                        class = %class,
                        slot = %slot,
                        component = %component_class,
                        "Component slot not found on the placed instance; its handle stays none"
                    );
                    unresolved.push(slot);
                } else {
                    tracing::warn!(
                        class = %class,
                        component = %component_class,
                        "Component event source is absent from the script root entity"
                    );
                    unresolved.push(component_class);
                }
            }
        }
    }
    unresolved
}
