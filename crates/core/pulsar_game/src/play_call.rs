//! Calling a component's method in the game that Play runs in the editor, as a
//! script would: the methods a component offers to scripts, and one call of
//! one of them, through the function a script's call goes through too:
//! [`pulsar_script_object_model::ComponentRef::call_method`] for what the
//! class registers by hand, and [`World::invoke_component_method`] for what
//! its `#[component_methods]` block offers.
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
use pulsar_hot_code::current_method;
use pulsar_reflection::methods::{CallError, ParamInfo, PassMode};
use pulsar_reflection::REGISTRY;
use pulsar_scenedb::component_methods::{component_methods, ComponentCallError};
use pulsar_scenedb::{ComponentMethod, Entity, World};
use pulsar_script_object_model::ActorRef;
use pulsar_script_runtime::value_from_json_with;
use pulsar_script_vm::types::TypeBinding;
use pulsar_script_vm::TypeRegistry;
use pulsar_world_registry::{component_id_for_class, script_method_types};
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
    /// The entity that holds the component's value.
    holder: Entity,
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
            holder: instance,
            class,
            index,
            enabled: attachments::is_enabled(world, instance),
        });
    }
    out
}

/// A method that a script can call.
struct Method {
    name: &'static str,
    params: Vec<(&'static str, &'static TypeBinding)>,
    returns: Option<&'static TypeBinding>,
    side_effect_free: bool,
    /// One of the component's `#[component_methods]` block; else one that the
    /// class registers.
    of_block: Option<ComponentMethod>,
}

/// The methods of `class` that a script can call, without those that answer
/// through an argument: a call from outside has no place for that.
fn methods(class: &str) -> Vec<Method> {
    // A class without a value in the world has no script natives.
    let Some(component) = component_id_for_class(class) else {
        return Vec::new();
    };
    // Of two methods of one name, scripts call the block's: it is registered
    // first (`NativeRegistry::with_engine_natives`).
    let mut taken = HashSet::new();
    let mut out = Vec::new();
    for &method in component_methods(component) {
        let Some(found) = block_method(method) else {
            continue;
        };
        taken.insert(found.name);
        let answers_in_argument = |param: &ParamInfo| param.mode == PassMode::Mut;
        if !method.info().params.iter().any(answers_in_argument) {
            out.push(found);
        }
    }
    for method in REGISTRY.get_methods(class).unwrap_or_default() {
        if taken.contains(method.name) {
            continue;
        }
        if let Some(types) = script_method_types(class, &method) {
            let names = method.params.iter().map(|param| param.name);
            out.push(Method {
                name: method.name,
                params: names.zip(types.params).collect(),
                returns: types.returns,
                side_effect_free: method.flags.side_effect_free,
                of_block: None,
            });
        }
    }
    out
}

/// `None` when scripts cannot represent one of the method's types.
fn block_method(method: ComponentMethod) -> Option<Method> {
    let types = TypeRegistry::global();
    let info = method.info();
    let params = info
        .params
        .iter()
        .map(|param| {
            let binding = types.binding(param.ty.type_id())?;
            Some((param.name, binding))
        })
        .collect::<Option<Vec<_>>>()?;
    let returns = match &info.ret {
        Some(ret) => Some(types.binding(ret.type_id())?),
        None => None,
    };
    Some(Method {
        name: info.name,
        params,
        returns,
        side_effect_free: info.flags.side_effect_free,
        of_block: Some(method),
    })
}

fn signature(method: &Method) -> Json {
    let parameters: Vec<Json> = method
        .params
        .iter()
        .map(|(name, binding)| json!({ "name": name, "type": binding.script_type().to_string() }))
        .collect();
    let mut out = json!({ "name": method.name, "parameters": parameters });
    if let Some(returns) = method.returns {
        out["returns"] = returns.script_type().to_string().into();
    }
    if method.side_effect_free {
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
            let listed: Vec<Json> = methods(part.class).iter().map(signature).collect();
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
    method: &Method,
    args: &[Json],
) -> Result<Vec<Box<dyn Any>>, String> {
    let takes = || {
        let takes: Vec<String> = method
            .params
            .iter()
            .map(|(name, binding)| format!("{name}: {}", binding.script_type()))
            .collect();
        format!("`{what}` takes ({})", takes.join(", "))
    };
    if args.len() != method.params.len() {
        return Err(format!("{}; {} arguments were given", takes(), args.len()));
    }
    method
        .params
        .iter()
        .zip(args)
        .map(|((name, binding), arg)| {
            value_from_json_with(arg, &binding.script_type(), &|id| world.entity_for(id))
                .and_then(|value| binding.from_value(&value))
                .map_err(|why| {
                    let why = cut_text(&why, &mut false);
                    format!("argument `{name}`: {why}; {}", takes())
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
        let holder = parts[0].holder;
        let index = call.index.unwrap_or(0);
        let offered = methods(&class);
        let Some(method) = offered.iter().find(|method| method.name == wanted) else {
            return Err(format!(
                "`{class}` has no method `{}` that scripts can call; its methods: {}",
                cut_text(wanted, &mut false),
                named(offered.iter().map(|method| method.name))
            ));
        };
        let what = format!("{class}::{}", method.name);
        let mut args = arguments(world, &what, method, &call.args)?;

        // A native that panics fails the script's call, not the game
        // (`pulsar_script_vm`'s `call_native`): the same here.
        let returned = catch_unwind(AssertUnwindSafe(|| {
            let Some(of_block) = method.of_block else {
                return ActorRef(entity)
                    .component(class.clone(), index)
                    .call_method(world, method.name, args)
                    .map_err(|error| error.to_string());
            };
            let component = component_id_for_class(&class)
                .ok_or_else(|| format!("`{class}` is no longer registered"))?;
            world
                .invoke_component_method(holder, component, current_method(of_block), &mut args)
                .map_err(|error| match error {
                    ComponentCallError::Call(CallError::Failed(why)) => format!(
                        "`{what}` ran and failed: {} (it may have changed the game before that)",
                        cut_text(&why, &mut false)
                    ),
                    refused => refused.to_string(),
                })
        }))
        .map_err(|panic| {
            format!(
                "`{what}` panicked: {} (it may have changed the game before that)",
                cut_text(panic_text(&*panic), &mut false)
            )
        })??;

        out["component"] = class.into();
        out["index"] = index.into();
        out["method"] = method.name.into();
        match (method.returns, returned) {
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
