//! Calling a component's method in the game that Play runs in the editor, as a
//! script would: the methods a component offers to scripts, and one call of
//! one of them through
//! [`pulsar_script_object_model::ComponentRef::call_method`].
//!
//! The editor asks on the game's thread, between two frames (see
//! [`crate::inspect`]). Everything that can be wrong with a call is refused
//! before the method runs. A paused game, also one stopped at a breakpoint,
//! runs the call at once: no frame runs, and a stopped script goes on later
//! with what the method changed.

use std::any::Any;
use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{attachments, SceneWorldExt};
use pulsar_reflection::{MethodMetadata, REGISTRY};
use pulsar_scenedb::{Entity, World};
use pulsar_script_object_model::ActorRef;
use pulsar_script_runtime::value_from_json_with;
use pulsar_world_registry::{script_method_types, MethodTypes};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};

use crate::embed::PieSession;
use crate::inspect::{
    cut_text, entity_name, find, fits, name_of, objects, variable_json, LEFT_OUT, MAX_DETAIL_BYTES,
    MAX_ITEMS,
};

/// Without `method`: list what can be called. With it: call it.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// The object's id or name.
    pub object: String,
    /// A component class of the object.
    #[serde(default)]
    pub component: Option<String>,
    /// Which of the object's components of that class, from 0.
    #[serde(default)]
    pub index: Option<u32>,
    #[serde(default)]
    pub method: Option<String>,
    /// In the order of the method's parameters.
    #[serde(default)]
    pub args: Vec<Json>,
}

impl Call {
    /// What is wrong with it whatever the game holds.
    pub fn check(&self) -> Result<(), String> {
        if self.method.is_some() && self.component.is_none() {
            return Err("`method` needs the `component` it belongs to".into());
        }
        if self.index.is_some() && self.component.is_none() {
            return Err("`index` counts the components of the class `component` names".into());
        }
        if self.method.is_none() && !self.args.is_empty() {
            return Err("`args` are for a `method`, which is not given".into());
        }
        Ok(())
    }
}

/// One component of the object, as a script addresses it.
struct Part<'w> {
    class: &'w str,
    index: u32,
    enabled: bool,
}

/// The components of `owner` that a person sees, each with its number among
/// those of its class.
fn parts(world: &World, owner: Entity) -> Vec<Part<'_>> {
    let mut out: Vec<Part> = Vec::new();
    for instance in attachments::instances(world, owner) {
        let Some(class) = attachments::meta(world, instance).map(|meta| meta.class_name.as_str())
        else {
            continue;
        };
        if class == pulsar_class::CLASS_INSTANCE || pulsar_world_registry::is_internal(class) {
            continue;
        }
        let index = out.iter().filter(|part| part.class == class).count() as u32;
        out.push(Part {
            class,
            index,
            enabled: attachments::is_enabled(world, instance),
        });
    }
    out
}

/// The methods of `class` that a script can call.
fn methods(class: &str) -> Vec<(MethodMetadata, MethodTypes)> {
    // A class without a value in the world has no script natives.
    if pulsar_world_registry::component_id_for_class(class).is_none() {
        return Vec::new();
    }
    REGISTRY
        .get_methods(class)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|method| {
            let types = script_method_types(class, &method)?;
            Some((method, types))
        })
        .collect()
}

fn signature(method: &MethodMetadata, types: &MethodTypes) -> Json {
    let parameters: Vec<Json> = method
        .params
        .iter()
        .zip(&types.params)
        .map(|(param, binding)| {
            json!({ "name": param.name, "type": binding.script_type().to_string() })
        })
        .collect();
    let mut out = json!({ "name": method.name, "parameters": parameters });
    if let Some(returns) = types.returns {
        out["returns"] = returns.script_type().to_string().into();
    }
    if method.flags.side_effect_free {
        out["side_effect_free"] = true.into();
    }
    out
}

/// Names for a message, no more than [`MAX_ITEMS`].
fn named<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut seen = HashSet::new();
    let mut names: Vec<String> = names
        .filter(|name| seen.insert(*name))
        .map(|name| cut_text(name, &mut false))
        .collect();
    if names.is_empty() {
        return "none".into();
    }
    let more = names.len().saturating_sub(MAX_ITEMS);
    names.truncate(MAX_ITEMS);
    if more > 0 {
        names.push(format!("and {more} more"));
    }
    names.join(", ")
}

/// The one object `wanted` names.
fn object(world: &World, wanted: &str) -> Result<Entity, String> {
    let matches = find(world, wanted);
    let wanted = cut_text(wanted, &mut false);
    match matches[..] {
        [entity] => Ok(entity),
        [] => Err(format!(
            "no object `{wanted}` is in the game; its objects: {}",
            named(objects(world).map(|entity| name_of(world, entity)))
        )),
        _ => Err(format!(
            "{} objects are named `{wanted}`: name one by its id ({})",
            matches.len(),
            named(
                matches
                    .iter()
                    .filter_map(|&entity| world.stable_id_of(entity))
            )
        )),
    }
}

/// The component of `owner` that `call` names.
fn part<'w>(world: &'w World, owner: Entity, call: &Call) -> Result<Vec<Part<'w>>, String> {
    let mut all = parts(world, owner);
    let Some(class) = &call.component else {
        return Ok(all);
    };
    let has = named(all.iter().map(|part| part.class));
    all.retain(|part| part.class == class);
    if all.is_empty() {
        return Err(format!(
            "`{}` has no component `{}`; its components: {has}",
            cut_text(&call.object, &mut false),
            cut_text(class, &mut false)
        ));
    }
    if let Some(index) = call.index {
        let count = all.len();
        all.retain(|part| part.index == index);
        if all.is_empty() {
            return Err(format!(
                "the object has {count} `{class}`: `index` must be below {count}"
            ));
        }
    }
    Ok(all)
}

fn list(parts: &[Part<'_>], out: &mut Json) {
    let mut room = MAX_DETAIL_BYTES;
    let mut left_out = 0;
    let components: Vec<Json> = parts
        .iter()
        .map(|part| {
            let mut entry = json!({
                "class_name": part.class,
                "index": part.index,
                "enabled": part.enabled,
            });
            let listed: Vec<Json> = methods(part.class)
                .iter()
                .map(|(method, types)| signature(method, types))
                .collect();
            let listed = Json::from(listed);
            entry["methods"] = if fits(&listed, &mut room) {
                listed
            } else {
                left_out += 1;
                LEFT_OUT.into()
            };
            entry
        })
        .collect();
    out["components"] = components.into();
    if left_out > 0 {
        out["left_out_for_size"] = left_out.into();
    }
}

/// The arguments as the method takes them, converted as a script value of each
/// parameter's type.
fn arguments(
    world: &World,
    what: &str,
    method: &MethodMetadata,
    types: &MethodTypes,
    args: &[Json],
) -> Result<Vec<Box<dyn Any>>, String> {
    let takes = || {
        let takes: Vec<String> = method
            .params
            .iter()
            .zip(&types.params)
            .map(|(param, binding)| format!("{}: {}", param.name, binding.script_type()))
            .collect();
        format!("`{what}` takes ({})", takes.join(", "))
    };
    if args.len() != types.params.len() {
        return Err(format!("{}; {} arguments were given", takes(), args.len()));
    }
    method
        .params
        .iter()
        .zip(&types.params)
        .zip(args)
        .map(|((param, binding), arg)| {
            value_from_json_with(arg, &binding.script_type(), &|id| world.entity_for(id))
                .and_then(|value| binding.from_value(&value))
                .map_err(|why| {
                    let why = cut_text(&why, &mut false);
                    format!("argument `{}`: {why}; {}", param.name, takes())
                })
        })
        .collect()
}

fn panic_text(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

impl PieSession {
    /// List or call a component's methods, as the game stands now.
    pub fn call(&self, call: &Call) -> Result<Json, String> {
        call.check()?;
        let mut out = json!({
            "frame": self.tick_loop.ticks(),
            "paused": self.tick_loop.is_paused(),
        });
        if self.tick_loop.stopped_in_debugger() {
            out["stopped_at_breakpoint"] = true.into();
        }
        let mut store = self.tick_loop.scene_store.write_traced();
        let world = &mut store.world;

        let entity = object(world, &call.object)?;
        out["object_id"] = world.stable_id_of(entity).into();
        let parts = part(world, entity, call)?;
        let Some(wanted) = &call.method else {
            list(&parts, &mut out);
            return Ok(out);
        };

        // `check` saw a component, so all of `parts` are of its class.
        let class = parts[0].class.to_owned();
        let index = call.index.unwrap_or(0);
        let offered = methods(&class);
        let Some((method, types)) = offered.iter().find(|(method, _)| method.name == wanted) else {
            return Err(format!(
                "`{class}` has no method `{}` that scripts can call; its methods: {}",
                cut_text(wanted, &mut false),
                named(offered.iter().map(|(method, _)| method.name))
            ));
        };
        let what = format!("{class}::{}", method.name);
        let args = arguments(world, &what, method, types, &call.args)?;
        let target = ActorRef(entity).component(class.clone(), index);

        // A native that panics fails the script's call, not the game
        // (`pulsar_script_vm`'s `call_native`): the same here.
        let returned = catch_unwind(AssertUnwindSafe(|| {
            target.call_method(world, method.name, args)
        }))
        .map_err(|panic| {
            format!(
                "`{what}` panicked: {} (it may have changed the game before that)",
                cut_text(panic_text(&*panic), &mut false)
            )
        })?
        .map_err(|error| error.to_string())?;

        out["component"] = class.into();
        out["index"] = index.into();
        out["method"] = method.name.into();
        match (types.returns, returned) {
            (Some(binding), Some(value)) => {
                let mut cut = false;
                let value = binding.to_value(&*value);
                let value = variable_json(&value, &entity_name(world), 0, &mut cut);
                let mut room = MAX_DETAIL_BYTES;
                out["returned"] = if fits(&value, &mut room) {
                    value
                } else {
                    cut = true;
                    LEFT_OUT.into()
                };
                if cut {
                    out["cut"] = true.into();
                }
            }
            (Some(_), None) => return Err(format!("`{what}` ran but returned nothing")),
            (None, _) => {}
        }
        Ok(out)
    }
}
