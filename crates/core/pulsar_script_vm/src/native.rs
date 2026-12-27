//! Native functions: Rust code scripts can call.
//!
//! A native has a stable qualified name and a full [`Signature`]. Modules
//! import natives by name and signature; the linker binds each import to
//! the [`NativeFn`] registered under that name and refuses a signature
//! mismatch, so a script can only ever call what is registered, with the
//! types it was verified against.
//!
//! Natives come from the engine (the standard library, reflected methods,
//! component methods and properties; see [`NativeRegistry::with_engine_natives`])
//! or from hot-reloadable native libraries (see [`crate::library`]).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use pulsar_reflection::{methods::MethodFlags, CONVERSION_REGISTRY};
use pulsar_scenedb::{Entity, World};

use crate::error::ScriptError;
use crate::events::{is_event_field_type, EventSink};
use crate::library::{LibraryId, ShadowLibrary};
use crate::module::{Param, Signature};
use crate::types::{ScriptValue, Type, TypeRegistry};
use crate::value::Value;

/// How a [`Host`] reaches the world.
enum WorldAccess<'w> {
    Write(&'w mut World),
    Read(&'w World),
}

/// What a native does to the world, for deciding which scripts can run under
/// a shared lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// At most reads the world (or does not touch it): safe in a read-only host.
    Read,
    /// May change the world.
    Write,
}

/// What a native can reach: the world, the entity the calling script
/// instance is bound to, and the engine's event hub.
///
/// The world is reached through [`world`](Host::world) (always) and
/// [`world_mut`](Host::world_mut) (only in a host built with write access):
/// a script phase that runs read-only classes concurrently under a shared
/// lock hands them hosts that cannot write.
pub struct Host<'w> {
    access: WorldAccess<'w>,
    pub entity: Entity,
    /// Game time in seconds, read by the `Now` instruction.
    pub time: f64,
    /// Where the `event::*` natives publish. `None` in hosts without an
    /// event hub: those natives then fail the call.
    pub events: Option<&'w dyn EventSink>,
    /// Old state a class's `migrate` function reads; `None` otherwise.
    pub migration: Option<&'w dyn crate::migrate::MigrationSource>,
    /// The instance's latent state (timers, wait requests); `None` in hosts
    /// that cannot suspend a call for anything but a duration.
    pub latent: Option<&'w mut crate::latent::Latent>,
}

impl<'w> Host<'w> {
    pub fn new(world: &'w mut World, entity: Entity) -> Self {
        Self {
            access: WorldAccess::Write(world),
            entity,
            time: 0.0,
            events: None,
            migration: None,
            latent: None,
        }
    }

    pub fn at_time(world: &'w mut World, entity: Entity, time: f64) -> Self {
        Self {
            access: WorldAccess::Write(world),
            entity,
            time,
            events: None,
            migration: None,
            latent: None,
        }
    }

    /// A host that can read the world but not change it. Natives that need
    /// [`world_mut`](Self::world_mut) fail the call; classes whose imports
    /// are all read-access ([`NativeFn::access`]) never reach one.
    pub fn read_only(world: &'w World, entity: Entity, time: f64) -> Self {
        Self {
            access: WorldAccess::Read(world),
            entity,
            time,
            events: None,
            migration: None,
            latent: None,
        }
    }

    /// The world, for reading.
    pub fn world(&self) -> &World {
        match &self.access {
            WorldAccess::Write(world) => world,
            WorldAccess::Read(world) => world,
        }
    }

    /// The world, for writing. An error in a read-only host.
    pub fn world_mut(&mut self) -> Result<&mut World, ScriptError> {
        match &mut self.access {
            WorldAccess::Write(world) => Ok(world),
            WorldAccess::Read(_) => Err(ScriptError::native(
                "this native changes the world, but the script is running in the read-only phase",
            )),
        }
    }

    /// Whether [`world_mut`](Self::world_mut) fails.
    pub fn is_read_only(&self) -> bool {
        matches!(self.access, WorldAccess::Read(_))
    }

    /// Attach the instance's latent state (see [`crate::latent`]).
    pub fn with_latent(mut self, latent: Option<&'w mut crate::latent::Latent>) -> Self {
        self.latent = latent;
        self
    }

    /// Make `source`'s values readable through the `migration::old_*` natives.
    pub fn with_migration(
        mut self,
        source: Option<&'w dyn crate::migrate::MigrationSource>,
    ) -> Self {
        self.migration = source;
        self
    }

    /// Attach an event sink.
    pub fn with_events(mut self, events: Option<&'w dyn EventSink>) -> Self {
        self.events = events;
        self
    }

    /// The bound entity, or `None` for an unbound instance.
    pub fn bound_entity(&self) -> Option<Entity> {
        (self.entity != Entity::DANGLING).then_some(self.entity)
    }
}

/// A native's implementation. `args` holds exactly the signature's
/// parameters, already type-checked; `inout` parameters may be modified in
/// place and are written back to the caller. The return value must match
/// the signature's return type (the VM checks).
pub type NativeImpl =
    dyn Fn(&mut Host<'_>, &mut [Value]) -> Result<Value, ScriptError> + Send + Sync;

/// Where a native came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Engine,
    Library(LibraryId),
}

/// A registered native function.
pub struct NativeFn {
    pub name: String,
    pub sig: Signature,
    /// `Some(ty)` when the first parameter is a receiver: the native is a
    /// method callable on a value or reference of type `ty`.
    pub receiver: Option<Type>,
    /// Parameter names for frontends (same length as `sig.params`).
    pub param_names: Vec<String>,
    pub doc: String,
    pub flags: MethodFlags,
    /// Free-form attributes (e.g. `category`) for frontends.
    pub attrs: Vec<(String, String)>,
    pub origin: Origin,
    // Field order matters: `call` (whose code may live in a library) must
    // drop before the library handle that keeps that code mapped.
    call: Box<NativeImpl>,
    library: Option<Arc<ShadowLibrary>>,
}

impl NativeFn {
    pub fn builder(name: impl Into<String>) -> NativeBuilder {
        NativeBuilder {
            name: name.into(),
            receiver: None,
            param_names: Vec::new(),
            doc: String::new(),
            flags: MethodFlags::NONE,
            attrs: Vec::new(),
        }
    }

    /// Call with arguments matching the signature.
    pub fn call(&self, host: &mut Host<'_>, args: &mut [Value]) -> Result<Value, ScriptError> {
        (self.call)(host, args)
    }

    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// What this native does to the world. A native states it with the
    /// `access` attribute (`read` or `write`); otherwise a side-effect-free
    /// native is [`Access::Read`] and any other is [`Access::Write`].
    pub fn access(&self) -> Access {
        match self.attr("access") {
            Some("read") => Access::Read,
            Some("write") => Access::Write,
            _ if self.flags.side_effect_free => Access::Read,
            _ => Access::Write,
        }
    }

    /// The capability a module needs to import this native: its
    /// [`CAPABILITY_ATTR`](crate::capability::CAPABILITY_ATTR) attribute.
    /// `None`: every module may import it.
    pub fn capability(&self) -> Option<&str> {
        self.attr(crate::capability::CAPABILITY_ATTR)
            .filter(|c| !c.is_empty())
    }

    pub(crate) fn attach_library(&mut self, id: LibraryId, library: Arc<ShadowLibrary>) {
        self.origin = Origin::Library(id);
        self.library = Some(library);
    }
}

impl fmt::Debug for NativeFn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{} [{:?}]", self.name, self.sig, self.origin)
    }
}

/// Builds a [`NativeFn`] from metadata and an implementation.
pub struct NativeBuilder {
    name: String,
    receiver: Option<Type>,
    param_names: Vec<String>,
    doc: String,
    flags: MethodFlags,
    attrs: Vec<(String, String)>,
}

impl NativeBuilder {
    pub fn doc(mut self, doc: impl Into<String>) -> Self {
        self.doc = doc.into();
        self
    }

    /// No side effects, same result for the same inputs.
    pub fn pure(mut self) -> Self {
        self.flags = MethodFlags::PURE;
        self
    }

    /// No side effects, but the result may vary (e.g. reads a clock).
    pub fn side_effect_free(mut self) -> Self {
        self.flags.side_effect_free = true;
        self
    }

    pub fn flags(mut self, flags: MethodFlags) -> Self {
        self.flags = flags;
        self
    }

    pub fn attr(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attrs.push((key.into(), value.into()));
        self
    }

    /// Gate this native behind `capability` (`fs`, `net`, `process`, ..):
    /// only modules linked with a policy allowing it may import it. See
    /// [`CapabilityPolicy`](crate::capability::CapabilityPolicy).
    pub fn capability(self, capability: impl Into<String>) -> Self {
        self.attr(crate::capability::CAPABILITY_ATTR, capability)
    }

    pub fn params<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.param_names = names.into_iter().map(Into::into).collect();
        self
    }

    /// Mark the first parameter as the receiver of type `ty`.
    pub fn method_of(mut self, ty: Type) -> Self {
        self.receiver = Some(ty);
        self
    }

    /// Finish with a typed closure: `|x: f64| x.sin()`, or one taking the
    /// host first: `|host: &mut Host, e: Entity| host.world.is_alive(e)`.
    /// Arguments are [`ScriptValue`]s; the result is a `ScriptValue` or a
    /// `Result<ScriptValue, E: Display>`.
    pub fn build<M>(self, f: impl IntoNative<M>) -> NativeFn {
        let (params, ret, call) = f.into_native();
        self.build_raw(Signature::new(params, ret), call)
    }

    /// Finish with an explicit signature and an untyped implementation.
    pub fn build_raw(self, sig: Signature, call: Box<NativeImpl>) -> NativeFn {
        let mut param_names = self.param_names;
        param_names.resize_with(sig.params.len(), String::new);
        for (i, name) in param_names.iter_mut().enumerate() {
            if name.is_empty() {
                *name = format!("arg{i}");
            }
        }
        NativeFn {
            name: self.name,
            sig,
            receiver: self.receiver,
            param_names,
            doc: self.doc,
            flags: self.flags,
            attrs: self.attrs,
            origin: Origin::Engine,
            call,
            library: None,
        }
    }
}

/// The result of a typed native closure.
pub trait NativeReturn {
    fn script_type() -> Type;
    fn into_result(self) -> Result<Value, ScriptError>;
}

impl<T: ScriptValue> NativeReturn for T {
    fn script_type() -> Type {
        T::script_type()
    }
    fn into_result(self) -> Result<Value, ScriptError> {
        Ok(self.into_value())
    }
}

impl<T: ScriptValue, E: fmt::Display> NativeReturn for Result<T, E> {
    fn script_type() -> Type {
        T::script_type()
    }
    fn into_result(self) -> Result<Value, ScriptError> {
        self.map(T::into_value)
            .map_err(|e| ScriptError::native(e.to_string()))
    }
}

/// A closure usable as a native. `M` distinguishes the closure shapes.
pub trait IntoNative<M> {
    fn into_native(self) -> (Vec<Param>, Type, Box<NativeImpl>);
}

/// Marker for closures that take `&mut Host` first.
pub struct WithHost<T>(std::marker::PhantomData<T>);

fn arg<A: ScriptValue>(args: &[Value], index: usize) -> Result<A, ScriptError> {
    A::from_value(&args[index]).ok_or_else(|| {
        ScriptError::native(format!(
            "argument {index}: expected {}, got {}",
            A::script_type(),
            args[index].kind()
        ))
    })
}

macro_rules! into_native {
    ($($arg:ident $idx:tt),*) => {
        impl<F, R, $($arg,)*> IntoNative<fn($($arg,)*) -> R> for F
        where
            F: Fn($($arg),*) -> R + Send + Sync + 'static,
            R: NativeReturn,
            $($arg: ScriptValue,)*
        {
            fn into_native(self) -> (Vec<Param>, Type, Box<NativeImpl>) {
                let params = vec![$(Param::new($arg::script_type())),*];
                #[allow(unused_variables)]
                let call = move |_host: &mut Host<'_>, args: &mut [Value]| {
                    self($(arg::<$arg>(args, $idx)?),*).into_result()
                };
                (params, R::script_type(), Box::new(call))
            }
        }

        impl<F, R, $($arg,)*> IntoNative<WithHost<fn($($arg,)*) -> R>> for F
        where
            F: Fn(&mut Host<'_>, $($arg),*) -> R + Send + Sync + 'static,
            R: NativeReturn,
            $($arg: ScriptValue,)*
        {
            fn into_native(self) -> (Vec<Param>, Type, Box<NativeImpl>) {
                let params = vec![$(Param::new($arg::script_type())),*];
                #[allow(unused_variables)]
                let call = move |host: &mut Host<'_>, args: &mut [Value]| {
                    self(host, $(arg::<$arg>(args, $idx)?),*).into_result()
                };
                (params, R::script_type(), Box::new(call))
            }
        }
    };
}

into_native!();
into_native!(A 0);
into_native!(A 0, B 1);
into_native!(A 0, B 1, C 2);
into_native!(A 0, B 1, C 2, D 3);
into_native!(A 0, B 1, C 2, D 3, E 4);
into_native!(A 0, B 1, C 2, D 3, E 4, G 5);

/// An engine native registered at link time (e.g. by pulsar_std's
/// `#[blueprint]` functions). Collected by
/// [`NativeRegistry::with_engine_natives`].
pub struct NativeRegistration {
    pub build: fn() -> NativeFn,
}

inventory::collect!(NativeRegistration);

/// Natives registered in bulk by another registry (e.g. the world
/// component registry's properties and methods). A native whose name is
/// already taken is skipped.
pub struct NativeProvider {
    pub natives: fn() -> Vec<NativeFn>,
}

inventory::collect!(NativeProvider);

/// Generic natives registered at link time (see [`GenericNative`]).
pub struct GenericProvider {
    pub natives: fn() -> Vec<GenericNative>,
}

inventory::collect!(GenericProvider);

/// Polymorphic natives registered at link time (see [`PolyNative`]).
pub struct PolyProvider {
    pub natives: fn() -> Vec<PolyNative>,
}

inventory::collect!(PolyProvider);

/// A *polymorphic* native: a fixed parameter list followed by any number
/// of trailing arguments of event field types (`bool`, `int`, `float`,
/// `string`, `entity`). Each module import names its own full signature;
/// the linker instantiates a [`NativeFn`] with exactly that signature
/// ([`instantiate`](Self::instantiate)). The implementation receives every
/// argument and checks the trailing ones itself at call time. The `event::*`
/// natives are polymorphic.
///
/// A module imports each name once, so to call a polymorphic native with
/// several signatures it imports it under distinct names with a `@` tag:
/// `event::send@Door.Opened` and `event::send@Hit` both link to
/// `event::send` ([`poly_base_name`]).
pub struct PolyNative {
    pub name: String,
    pub doc: String,
    /// Leading parameters every call has.
    pub fixed: Vec<Param>,
    pub fixed_names: Vec<String>,
    pub ret: Type,
    pub attrs: Vec<(String, String)>,
    call: Arc<NativeImpl>,
}

impl PolyNative {
    pub fn new(
        name: impl Into<String>,
        fixed: Vec<(&str, Type)>,
        ret: Type,
        call: impl Fn(&mut Host<'_>, &mut [Value]) -> Result<Value, ScriptError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            doc: String::new(),
            fixed_names: fixed.iter().map(|(n, _)| (*n).to_owned()).collect(),
            fixed: fixed.into_iter().map(|(_, ty)| Param::new(ty)).collect(),
            ret,
            attrs: Vec::new(),
            call: Arc::new(call),
        }
    }

    pub fn doc(mut self, doc: impl Into<String>) -> Self {
        self.doc = doc.into();
        self
    }

    pub fn attr(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attrs.push((key.into(), value.into()));
        self
    }

    /// A native with signature `sig`, if it is this native's fixed
    /// parameters followed by event field types, returning [`Self::ret`].
    pub fn instantiate(&self, sig: &Signature) -> Result<NativeFn, String> {
        let fixed = self.fixed.len();
        if sig.params.len() < fixed || sig.params[..fixed] != self.fixed[..] {
            let expected = Signature::new(self.fixed.iter().cloned(), self.ret.clone());
            return Err(format!(
                "takes {expected} followed by event fields, the module imports it as {sig}"
            ));
        }
        if sig.ret != self.ret {
            return Err(format!(
                "returns {}, the module expects {}",
                self.ret, sig.ret
            ));
        }
        if let Some(bad) = sig.params[fixed..]
            .iter()
            .find(|p| p.inout || !is_event_field_type(&p.ty))
        {
            return Err(format!(
                "trailing argument type {} is not an event field type",
                bad.ty
            ));
        }
        let mut names = self.fixed_names.clone();
        names.extend((0..sig.params.len() - fixed).map(|i| format!("field{i}")));
        let call = Arc::clone(&self.call);
        let mut builder = NativeFn::builder(self.name.clone())
            .doc(self.doc.clone())
            .params(names);
        for (k, v) in &self.attrs {
            builder = builder.attr(k.clone(), v.clone());
        }
        Ok(builder.build_raw(sig.clone(), Box::new(move |host, args| call(host, args))))
    }
}

/// The polymorphic native an import name refers to: the part before `@`.
pub fn poly_base_name(import: &str) -> &str {
    import.split_once('@').map_or(import, |(base, _)| base)
}

impl fmt::Debug for PolyNative {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}...",
            self.name,
            Signature::new(self.fixed.iter().cloned(), self.ret.clone())
        )
    }
}

/// A native generic over one type, instantiated by the module that imports
/// it: `array_push<T>(list<T>, T) -> list<T>`. The registry holds the
/// template; a module imports `name@<tag>` with the concrete signature
/// (the tag only keeps the instantiations' import names distinct), and
/// linking checks that signature is the template at some type `T`.
pub struct GenericNative {
    pub name: String,
    pub doc: String,
    pub param_names: Vec<String>,
    pub attrs: Vec<(String, String)>,
    pub flags: MethodFlags,
    template: fn(&Type) -> Signature,
    call: Arc<GenericImpl>,
}

/// A generic native's body: the element type it was instantiated at, the
/// host, and the arguments.
pub type GenericImpl =
    dyn Fn(&Type, &mut Host<'_>, &mut [Value]) -> Result<Value, ScriptError> + Send + Sync;

impl GenericNative {
    pub fn new(
        name: impl Into<String>,
        param_names: &[&str],
        template: fn(&Type) -> Signature,
        call: impl Fn(&Type, &mut Host<'_>, &mut [Value]) -> Result<Value, ScriptError>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            doc: String::new(),
            param_names: param_names.iter().map(|n| (*n).to_owned()).collect(),
            attrs: Vec::new(),
            flags: MethodFlags::NONE,
            template,
            call: Arc::new(call),
        }
    }

    pub fn doc(mut self, doc: impl Into<String>) -> Self {
        self.doc = doc.into();
        self
    }

    pub fn attr(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attrs.push((key.into(), value.into()));
        self
    }

    /// Mark the native free of side effects (a pure node).
    pub fn side_effect_free(mut self) -> Self {
        self.flags.side_effect_free = true;
        self
    }

    /// The signature at element type `element`.
    pub fn signature(&self, element: &Type) -> Signature {
        (self.template)(element)
    }

    /// The native for import signature `sig`, if it is this template at
    /// some type: tried at every type `sig` mentions, and inside its lists,
    /// maps and tuples.
    pub fn instantiate(&self, sig: &Signature) -> Result<NativeFn, String> {
        let mut candidates = Vec::new();
        for ty in sig.params.iter().map(|p| &p.ty).chain([&sig.ret]) {
            collect_types(ty, &mut candidates);
        }
        let element = candidates
            .into_iter()
            .find(|candidate| (self.template)(candidate) == *sig)
            .ok_or_else(|| {
                format!(
                    "is generic; the module imports it as {sig}, which is not an instance of it"
                )
            })?;
        let call = Arc::clone(&self.call);
        let mut builder = NativeFn::builder(self.name.clone())
            .doc(self.doc.clone())
            .params(self.param_names.clone())
            .flags(self.flags);
        for (k, v) in &self.attrs {
            builder = builder.attr(k.clone(), v.clone());
        }
        Ok(builder.build_raw(
            sig.clone(),
            Box::new(move |host, args| call(&element, host, args)),
        ))
    }
}

/// `ty` and every type nested in it.
fn collect_types(ty: &Type, out: &mut Vec<Type>) {
    out.push(ty.clone());
    match ty {
        Type::List(element) => collect_types(element, out),
        Type::Map(key, value) => {
            collect_types(key, out);
            collect_types(value, out);
        }
        Type::Tuple(items) => items.iter().for_each(|item| collect_types(item, out)),
        _ => {}
    }
}

impl fmt::Debug for GenericNative {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}<T>", self.name)
    }
}

/// A native with this name is already registered.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("native `{0}` is already registered")]
pub struct DuplicateNative(pub String);

/// Every native available for linking, by name.
///
/// The registry is an ordinary value owned by whoever runs scripts (the
/// script runtime). Its [`generation`](Self::generation) changes whenever
/// natives are added or removed; programs linked against an older
/// generation should be relinked.
#[derive(Default)]
pub struct NativeRegistry {
    natives: HashMap<String, Arc<NativeFn>>,
    poly: HashMap<String, Arc<PolyNative>>,
    generic: HashMap<String, Arc<GenericNative>>,
    generation: u64,
}

impl NativeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The standard library, every script-visible reflected method,
    /// component method, component accessor and property, every
    /// [`NativeRegistration`], and every [`NativeProvider`]'s natives.
    pub fn with_engine_natives() -> Self {
        // Here, for every caller: the editor's compilers, checks and language
        // servers build their natives without ever starting a script runtime,
        // and the plugins may differ from those the types were collected for.
        TypeRegistry::refresh();
        let mut registry = Self::new();
        crate::stdlib::register(&mut registry);
        crate::adapters::register(&mut registry);
        for registration in inventory::iter::<NativeRegistration> {
            if let Err(err) = registry.register((registration.build)()) {
                tracing::error!("script natives: {err}");
            }
        }
        for provider in inventory::iter::<NativeProvider> {
            for native in (provider.natives)() {
                if let Err(err) = registry.register(native) {
                    tracing::debug!("script natives: skipping provided {err}");
                }
            }
        }
        for provider in inventory::iter::<PolyProvider> {
            for native in (provider.natives)() {
                if let Err(err) = registry.register_poly(native) {
                    tracing::debug!("script natives: skipping provided {err}");
                }
            }
        }
        for provider in inventory::iter::<GenericProvider> {
            for native in (provider.natives)() {
                if let Err(err) = registry.register_generic(native) {
                    tracing::debug!("script natives: skipping provided {err}");
                }
            }
        }
        register_reflected_conversions(&mut registry);
        registry
    }

    pub fn register(&mut self, native: NativeFn) -> Result<(), DuplicateNative> {
        if self.natives.contains_key(&native.name) || self.poly.contains_key(&native.name) {
            return Err(DuplicateNative(native.name));
        }
        self.natives.insert(native.name.clone(), Arc::new(native));
        self.generation += 1;
        Ok(())
    }

    /// Register a polymorphic native. Its name must not be taken by a
    /// plain native either.
    pub fn register_poly(&mut self, native: PolyNative) -> Result<(), DuplicateNative> {
        if self.natives.contains_key(&native.name) || self.poly.contains_key(&native.name) {
            return Err(DuplicateNative(native.name));
        }
        self.poly.insert(native.name.clone(), Arc::new(native));
        self.generation += 1;
        Ok(())
    }

    /// Register a native generic over one type. Its name must not be taken.
    pub fn register_generic(&mut self, native: GenericNative) -> Result<(), DuplicateNative> {
        if self.natives.contains_key(&native.name)
            || self.poly.contains_key(&native.name)
            || self.generic.contains_key(&native.name)
        {
            return Err(DuplicateNative(native.name));
        }
        self.generic.insert(native.name.clone(), Arc::new(native));
        self.generation += 1;
        Ok(())
    }

    /// The generic native `name`.
    pub fn generic(&self, name: &str) -> Option<&Arc<GenericNative>> {
        self.generic.get(name)
    }

    /// Every generic native, in no particular order.
    pub fn generic_functions(&self) -> impl Iterator<Item = &Arc<GenericNative>> {
        self.generic.values()
    }

    /// The polymorphic native `name`.
    pub fn poly(&self, name: &str) -> Option<&Arc<PolyNative>> {
        self.poly.get(name)
    }

    /// Every polymorphic native, in no particular order.
    pub fn poly_functions(&self) -> impl Iterator<Item = &Arc<PolyNative>> {
        self.poly.values()
    }

    /// Remove every native with origin `origin`; returns their names.
    pub fn remove_origin(&mut self, origin: Origin) -> Vec<String> {
        let names: Vec<String> = self
            .natives
            .values()
            .filter(|n| n.origin == origin)
            .map(|n| n.name.clone())
            .collect();
        for name in &names {
            self.natives.remove(name);
        }
        if !names.is_empty() {
            self.generation += 1;
        }
        names
    }

    pub fn get(&self, name: &str) -> Option<&Arc<NativeFn>> {
        self.natives.get(name)
    }

    /// Every native, in no particular order.
    pub fn functions(&self) -> impl Iterator<Item = &Arc<NativeFn>> {
        self.natives.values()
    }

    /// Natives callable on a value or reference of type `ty` (its methods,
    /// accessors and properties).
    pub fn methods_for<'a>(&'a self, ty: &'a Type) -> impl Iterator<Item = &'a Arc<NativeFn>> {
        self.natives
            .values()
            .filter(move |n| n.receiver.as_ref() == Some(ty))
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.natives.len()
    }

    pub fn is_empty(&self) -> bool {
        self.natives.is_empty()
    }
}

/// Expose reflected conversions with script-value bindings as ordinary pure
/// natives. Reflection keeps its typed Rust conversion functions local to the
/// process; compiled modules see only stable names and script signatures.
fn register_reflected_conversions(registry: &mut NativeRegistry) {
    let types = TypeRegistry::global();
    for conversion in CONVERSION_REGISTRY.iter() {
        let Some(source) = types.binding(conversion.source_type_id()).copied() else {
            tracing::debug!(
                conversion = conversion.id,
                "conversion source is not script-callable"
            );
            continue;
        };
        let Some(target) = types.binding(conversion.target_type_id()).copied() else {
            tracing::debug!(
                conversion = conversion.id,
                "conversion target is not script-callable"
            );
            continue;
        };

        let source_type = source.script_type();
        let target_type = target.script_type();
        let conversion = *conversion;
        let native = NativeFn::builder(conversion.id)
            .params(["value"])
            .pure()
            .attr("blueprint_conversion", "true")
            .build_raw(
                Signature::new([Param::new(source_type)], target_type),
                Box::new(move |_host, args| {
                    let source_value = source.from_value(&args[0]).map_err(ScriptError::native)?;
                    let target_value = conversion
                        .convert(source_value)
                        .map_err(|error| ScriptError::native(error.to_string()))?;
                    Ok(target.to_value(target_value.as_ref()))
                }),
            );
        if let Err(error) = registry.register(native) {
            tracing::error!(conversion = conversion.id, %error, "could not register reflected conversion native");
        }
    }
}
