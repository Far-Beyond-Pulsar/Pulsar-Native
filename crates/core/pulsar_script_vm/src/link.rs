//! Linking a verified [`Module`] against a [`NativeRegistry`] into a
//! runnable [`Program`].

use std::sync::Arc;

use crate::capability::CapabilityPolicy;
use crate::compiled::CompiledCode;
use crate::error::LinkError;
use crate::events::{check_handler, EventCatalog, EventSignature};
use crate::module::{BinOp, Constant, EventRef, Instr, Module, SubscriptionScope, UnOp};
use crate::native::{NativeFn, NativeRegistry};
use crate::types::{Type, TypeRegistry};
use crate::value::{MapKey, Value};
use crate::verify::verify;

/// A module bound to the natives it imports, ready to run. Holds its
/// natives (and so any library they come from) alive.
pub struct Program {
    module: Arc<Module>,
    pub(crate) natives: Vec<Arc<NativeFn>>,
    pub(crate) constants: Vec<Value>,
    /// Initial register values per function (defaults for every register).
    pub(crate) registers: Vec<Vec<Value>>,
    variables: Vec<Value>,
    subscriptions: Vec<LinkedSubscription>,
    generation: u64,
    access: crate::native::Access,
    /// Generated code that runs the functions instead of the interpreter's
    /// instruction loop (see [`crate::compiled`]).
    pub(crate) compiled: Option<Arc<dyn CompiledCode>>,
    pub(crate) scalar: Option<crate::interp::scalar::ScalarProgram>,
}

/// A module subscription after linking: the handler checked against the
/// event's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedSubscription {
    pub event: EventRef,
    /// The event's name, when known (always for events by name).
    pub event_name: Option<String>,
    /// The event's id, when the catalog knows it (0 is never an id).
    pub event_id: Option<u64>,
    pub handler: FuncId,
    pub scope: SubscriptionScope,
    /// Handler parameters: the first `params` fields of the event.
    pub params: usize,
}

/// Per-instance state of a program: its variables. Read and written
/// through [`Program::var`] / [`Program::set_var`], which keep every value
/// of its declared type.
/// Tied to its module, so it survives relinking (e.g. after a native
/// library reload) but cannot be used with another module's program.
#[derive(Clone, Debug)]
pub struct Instance {
    pub(crate) module: Arc<Module>,
    pub(crate) vars: Vec<Value>,
}

/// Index of a function in a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FuncId(pub u32);

impl Program {
    /// Verify `module`, check that every type it names exists, and bind its
    /// imports to `registry`'s natives (names and full signatures must
    /// match).
    ///
    /// Event handlers are checked against events the module declares only;
    /// use [`link_with_events`](Self::link_with_events) to check the rest.
    pub fn link(module: Arc<Module>, registry: &NativeRegistry) -> Result<Self, LinkError> {
        Self::link_with_events(module, registry, None)
    }

    /// [`link`](Self::link), also checking every subscription's handler
    /// against `events` (the engine's event catalog): an event neither the
    /// module declares nor the catalog knows is an error.
    pub fn link_with_events(
        module: Arc<Module>,
        registry: &NativeRegistry,
        events: Option<&dyn EventCatalog>,
    ) -> Result<Self, LinkError> {
        Self::link_with_policy(module, registry, events, &CapabilityPolicy::allow_all())
    }

    /// [`link_with_events`](Self::link_with_events), also refusing any
    /// import of a native whose capability `policy` does not allow.
    pub fn link_with_policy(
        module: Arc<Module>,
        registry: &NativeRegistry,
        events: Option<&dyn EventCatalog>,
        policy: &CapabilityPolicy,
    ) -> Result<Self, LinkError> {
        verify(&module)?;
        Self::link_inner(module, registry, events, policy, None)
    }

    /// Link a module whose functions are run by generated `code` instead of
    /// the interpreter (see [`crate::compiled`]). `module` carries everything
    /// but the instruction streams, which may be empty: the generator
    /// verified the full module when it produced `code`, so this does not
    /// verify it again. Imports, constants, variables and subscriptions are
    /// linked exactly as [`link_with_policy`](Self::link_with_policy) does.
    pub fn link_compiled(
        module: Arc<Module>,
        code: Arc<dyn CompiledCode>,
        registry: &NativeRegistry,
        events: Option<&dyn EventCatalog>,
        policy: &CapabilityPolicy,
    ) -> Result<Self, LinkError> {
        Self::link_inner(module, registry, events, policy, Some(code))
    }

    fn link_inner(
        module: Arc<Module>,
        registry: &NativeRegistry,
        events: Option<&dyn EventCatalog>,
        policy: &CapabilityPolicy,
        compiled: Option<Arc<dyn CompiledCode>>,
    ) -> Result<Self, LinkError> {
        let types = TypeRegistry::global();
        let default = |ty: &Type| {
            types
                .default_value(ty)
                .ok_or_else(|| LinkError::UnknownType {
                    name: ty.to_string(),
                })
        };

        let natives = resolve_imports(&module, registry, policy)?;
        let access = if natives
            .iter()
            .all(|native| native.access() == crate::native::Access::Read)
        {
            crate::native::Access::Read
        } else {
            crate::native::Access::Write
        };
        check_object_operations(&module)?;

        let registers = module
            .functions
            .iter()
            .map(|f| {
                default(&f.ret)?;
                f.registers
                    .iter()
                    .map(default)
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let variables = module
            .variables
            .iter()
            .map(|v| match &v.default {
                Some(constant) => constant_value(constant),
                None => default(&v.ty),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let constants = module
            .constants
            .iter()
            .map(constant_value)
            .collect::<Result<Vec<_>, _>>()?;
        let subscriptions = link_subscriptions(&module, events)?;
        let scalar = if compiled.is_none() {
            crate::interp::scalar::ScalarProgram::link(&module, &constants)
        } else {
            None
        };

        Ok(Self {
            module,
            natives,
            constants,
            registers,
            variables,
            subscriptions,
            generation: registry.generation(),
            access,
            compiled,
            scalar,
        })
    }

    /// What running this program can do to the world: [`Access::Read`] if
    /// every native it imports at most reads (or never touches) the world.
    /// Such a program can run in a read-only host, concurrently with
    /// others, under a shared lock; any other needs exclusive access.
    pub fn access(&self) -> crate::native::Access {
        self.access
    }

    /// The module's event subscriptions, checked.
    pub fn subscriptions(&self) -> &[LinkedSubscription] {
        &self.subscriptions
    }

    pub fn module(&self) -> &Arc<Module> {
        &self.module
    }

    /// The registry generation this was linked against. If the registry's
    /// generation has moved on (a library was reloaded), relink.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A fresh instance with every variable at its default.
    pub fn instantiate(&self) -> Instance {
        Instance {
            module: Arc::clone(&self.module),
            vars: self.variables.clone(),
        }
    }

    /// An exported function by name.
    pub fn entry(&self, name: &str) -> Option<FuncId> {
        self.module
            .function(name)
            .filter(|(_, f)| f.exported)
            .map(|(i, _)| FuncId(i))
    }

    /// Index of variable `name`.
    pub fn variable(&self, name: &str) -> Option<usize> {
        self.module.variables.iter().position(|v| v.name == name)
    }

    /// Variable `index` of `instance`; `None` for an instance of another
    /// module's program, whose variables are laid out differently.
    pub fn var<'i>(&self, instance: &'i Instance, index: usize) -> Option<&'i Value> {
        if !Arc::ptr_eq(&instance.module, &self.module) {
            return None;
        }
        instance.vars.get(index)
    }

    /// Set variable `index` of `instance`, if `value` has its type and
    /// `instance` is of this program's module (see [`Instance`]).
    pub fn set_var(
        &self,
        instance: &mut Instance,
        index: usize,
        value: Value,
    ) -> Result<(), String> {
        // Another module's instance has its own variable layout: `index`
        // would name a different variable there, or none.
        if !Arc::ptr_eq(&instance.module, &self.module) {
            return Err("instance does not belong to this program".into());
        }
        let var = self
            .module
            .variables
            .get(index)
            .ok_or_else(|| format!("no variable {index}"))?;
        let fits = match (&value, &var.ty) {
            (Value::Object(obj), Type::Object(name)) => obj.type_name() == name,
            (Value::Component(c), Type::Component(name)) => TypeRegistry::global()
                .component(name)
                .is_some_and(|b| b.component_id() == c.component),
            (value, ty) => value.fits(ty),
        };
        if !fits {
            return Err(format!(
                "`{}` is {}, got {}",
                var.name,
                var.ty,
                value.kind()
            ));
        }
        instance.vars[index] = value;
        Ok(())
    }
}

fn link_subscriptions(
    module: &Module,
    events: Option<&dyn EventCatalog>,
) -> Result<Vec<LinkedSubscription>, LinkError> {
    let mut linked = Vec::with_capacity(module.subscriptions.len());
    for subscription in &module.subscriptions {
        // The verifier checked the handler index.
        let handler = &module.functions[subscription.handler as usize];
        let declared = match &subscription.event {
            EventRef::Name(name) => module
                .events
                .iter()
                .find(|e| &e.name == name)
                .map(EventSignature::from),
            EventRef::Id(_) => None,
        };
        let known = events.and_then(|catalog| match &subscription.event {
            EventRef::Name(name) => catalog.event_by_name(name),
            EventRef::Id(id) => catalog.event_by_id(*id),
        });
        let signature = match (known, declared) {
            (Some(known), _) => Some(known),
            (None, Some(declared)) => Some(declared),
            (None, None) if events.is_some() => {
                return Err(LinkError::UnknownEvent {
                    event: subscription.event.to_string(),
                });
            }
            (None, None) => None,
        };
        if let Some(signature) = &signature {
            check_handler(&handler.params, &signature.field_types()).map_err(|message| {
                LinkError::HandlerMismatch {
                    event: signature.name.clone(),
                    handler: handler.name.clone(),
                    message: message.to_string(),
                }
            })?;
        }
        linked.push(LinkedSubscription {
            event: subscription.event.clone(),
            event_name: signature
                .as_ref()
                .map(|s| s.name.clone())
                .or_else(|| match &subscription.event {
                    EventRef::Name(name) => Some(name.clone()),
                    EventRef::Id(_) => None,
                }),
            event_id: signature
                .as_ref()
                .map(|s| s.id)
                .filter(|id| *id != 0)
                .or(match subscription.event {
                    EventRef::Id(id) => Some(id),
                    EventRef::Name(_) => None,
                }),
            handler: FuncId(subscription.handler),
            scope: subscription.scope,
            params: handler.params.len(),
        });
    }
    Ok(linked)
}

/// The runtime value of a constant. Value-type literals are decoded here,
/// once per link; instances clone the result.
fn constant_value(constant: &Constant) -> Result<Value, LinkError> {
    Ok(match constant {
        Constant::Bool(b) => Value::Bool(*b),
        Constant::Int(i) => Value::Int(*i),
        Constant::Float(f) => Value::Float(*f),
        Constant::Str(s) => Value::Str(s.as_str().into()),
        Constant::Value { ty, json } => {
            TypeRegistry::global()
                .decode_value(ty, json)
                .map_err(|message| LinkError::BadConstant {
                    ty: ty.clone(),
                    json: json.clone(),
                    message: message.to_string(),
                })?
        }
        Constant::Tuple(items) => {
            Value::tuple(items.iter().map(constant_value).collect::<Result<_, _>>()?)
        }
        Constant::List { items, .. } => {
            Value::list(items.iter().map(constant_value).collect::<Result<_, _>>()?)
        }
        Constant::Map { entries, .. } => {
            let mut map = std::collections::BTreeMap::new();
            for (key, value) in entries {
                let key = MapKey::from_value(&constant_value(key)?)
                    .expect("the verifier checked the key type");
                map.insert(key, constant_value(value)?);
            }
            Value::Map(Arc::new(map))
        }
    })
}

/// Bind each of `module`'s imports to the native registered under its name,
/// checking its signature and the link policy. Shared by [`Program::link`]
/// and by code generated from a module, so both resolve and refuse imports
/// identically.
pub fn resolve_imports(
    module: &Module,
    registry: &NativeRegistry,
    policy: &CapabilityPolicy,
) -> Result<Vec<Arc<NativeFn>>, LinkError> {
    let types = TypeRegistry::global();
    let known = |ty: &Type| {
        types
            .default_value(ty)
            .map(drop)
            .ok_or_else(|| LinkError::UnknownType {
                name: ty.to_string(),
            })
    };
    let mut natives = Vec::with_capacity(module.imports.len());
    for import in &module.imports {
        for param in &import.sig.params {
            known(&param.ty)?;
        }
        known(&import.sig.ret)?;
        let native = match registry.get(&import.name) {
            Some(native) => Arc::clone(native),
            None => match registry.poly(crate::native::poly_base_name(&import.name)) {
                Some(poly) => Arc::new(poly.instantiate(&import.sig).map_err(|message| {
                    LinkError::PolyNative {
                        name: import.name.clone(),
                        message: message.to_string(),
                    }
                })?),
                None => match registry.generic(crate::native::poly_base_name(&import.name)) {
                    Some(generic) => {
                        Arc::new(generic.instantiate(&import.sig).map_err(|message| {
                            LinkError::PolyNative {
                                name: import.name.clone(),
                                message: message.to_string(),
                            }
                        })?)
                    }
                    None => {
                        return Err(LinkError::MissingNative {
                            name: import.name.clone(),
                        });
                    }
                },
            },
        };
        if !policy.allows(native.capability()) {
            return Err(LinkError::CapabilityDenied {
                name: import.name.clone(),
                capability: native.capability().unwrap_or_default().to_owned(),
            });
        }
        if native.sig != import.sig {
            return Err(LinkError::SignatureMismatch {
                name: import.name.clone(),
                expected: Box::new(import.sig.clone()),
                found: Box::new(native.sig.clone()),
            });
        }
        natives.push(native);
    }
    Ok(natives)
}

/// `==`, `!=` and string conversion need equality and display hooks for any
/// value type they touch; the verifier knows types by name only, so this is
/// checked here, where the registry is known. (Generated code links without
/// its instructions; there a missing hook makes values unequal and prints
/// the type's name.)
fn check_object_operations(module: &Module) -> Result<(), LinkError> {
    let types = TypeRegistry::global();
    for function in &module.functions {
        for (pc, instr) in function.code.iter().enumerate() {
            let (what, ty, supported): (&str, &Type, fn(&TypeRegistry, &Type) -> bool) = match instr
            {
                Instr::Binary {
                    op: BinOp::Eq | BinOp::Ne,
                    a,
                    ..
                } => (
                    "compares",
                    &function.registers[usize::from(*a)],
                    TypeRegistry::supports_eq,
                ),
                Instr::Unary {
                    op: UnOp::ToStr,
                    src,
                    ..
                } => (
                    "converts to a string",
                    &function.registers[usize::from(*src)],
                    TypeRegistry::supports_display,
                ),
                _ => continue,
            };
            if !supported(types, ty) {
                return Err(LinkError::UnsupportedOperation {
                    function: function.name.clone(),
                    pc,
                    message: format!(
                        "this {what} a `{ty}`, which has no such operation registered"
                    ),
                });
            }
        }
    }
    Ok(())
}
