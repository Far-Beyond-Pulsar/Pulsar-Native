//! Engine script bytecode and its virtual machine.
//!
//! This is the only thing the engine core knows about scripting. Every
//! scripting language (Blueprints, TypeScript, ..) is a plugin that
//! compiles its sources to a [`Module`]; the engine verifies, links and
//! runs modules without knowing where they came from.
//!
//! - [`module`]: the serializable module format (functions over typed
//!   registers, explicit jumps, imports by name and signature).
//! - [`module_builder`]: [`ModuleBuilder`], what a language front end builds a
//!   module with (typed registers, labels, loops, imports, variables, debug info).
//! - [`verify`]: structural and type verification.
//! - [`native`]: natives (Rust functions scripts call) and the
//!   [`NativeRegistry`] they are linked from, with a query API for
//!   frontends (`functions()`, `methods_for(type)`).
//! - [`adapters`] / [`stdlib`]: natives generated from reflection
//!   (reflected methods, fields) and SceneDB (component methods,
//!   accessors), and the standard library.
//! - [`library`]: hot-reloadable native libraries.
//! - [`link`] / [`interp`]: linking into a [`Program`] and running it.
//! - [`events`]: declared events, handler subscriptions and the `event::*`
//!   natives, over traits the engine's event hub implements.
//!
//! Scripts refer to the world through [`Value::Entity`] and
//! [`Value::Component`] (a liveness-checked `ComponentRef`), never
//! pointers. Types are named by stable script names ([`Type`]); see
//! [`types`] for how they bind to Rust types.

#![warn(clippy::undocumented_unsafe_blocks)]

pub(crate) mod adapters;
pub mod capability;
pub mod class_schema;
pub mod compiled;
pub mod debugger;
pub mod events;
pub mod exec;
pub mod interp;
pub mod latent;
pub mod library;
pub mod link;
pub mod manifest;
pub mod migrate;
pub mod module_builder;
pub mod native;
pub(crate) mod stdlib;
pub mod types;
pub mod value;

/// The module format, its verifier and the errors: a crate of their own, so a
/// build script can use them without linking SceneDB.
pub use pulsar_script_module::{error, module, verify};

pub use adapters::{call_command_method, command_methods};
pub use capability::{CapabilityPolicy, CAPABILITY_ATTR};
pub use class_schema::{ClassSchema, DeclaredField, SchemaField};
pub use debugger::{
    Breakpoint, DebugCommand, DebugSnapshot, Debugger, FrameSnapshot, OutputValueSnapshot,
    RegisterSnapshot, StopReason,
};
pub use error::{LinkError, ScriptError, ScriptErrorKind, VerifyError};
pub use events::{EventCatalog, EventSignature, EventSink, EventTarget};
pub use interp::{Budget, Completion, Continuation, FrameState, Vm, DEFAULT_MAX_DEPTH};
pub use latent::{Fired, Latent, Timer, Wake};
pub use library::{
    ForwardingAllocator, HostAllocator, LibraryError, LibraryId, LibraryRegistrar, NativeLibraries,
};
pub use link::{resolve_imports, FuncId, Instance, LinkedSubscription, Program};
pub use manifest::{ManifestNative, ManifestValue, NativeManifest};
pub use module::{
    BinOp, CollOp, Constant, DebugInfo, DebugRange, ErrorSite, EventDecl, EventField, EventRef,
    Function, Import, Instr, Module, ModuleDecodeError, Param, Reg, RegisterSource, Remote,
    ReplicateTo, Replicated, RunsOn, Signature, SourceLoc, Subscription, SubscriptionScope, UnOp,
    Variable, Watched, BINARY_MAGIC, FORMAT_VERSION, MIN_FORMAT_VERSION, REMOTE_NATIVE,
};
pub use module_builder::{
    BuildError, FunctionBuilder, FunctionHandle, Label, Local, ModuleBuilder,
};
pub use native::{
    Access, GenericNative, GenericProvider, Host, NativeBuilder, NativeFn, NativeProvider,
    NativeRegistration, NativeRegistry, Origin, PolyNative, PolyProvider,
};
pub use types::{
    ComponentAddressing, ComponentProvider, Obj, Outcome, PlainValueRegistration,
    ProvidedComponent, ScriptKey, ScriptValue, Type, TypeRegistry, ValueOpsRegistration,
};
pub use value::{MapKey, Object, Value};

/// Used by this crate's macros. Not a stable API.
#[doc(hidden)]
pub mod __private {
    pub use inventory;
    pub use pulsar_reflection::methods::TypeRef;
    pub use pulsar_scenedb::component_id;
}
