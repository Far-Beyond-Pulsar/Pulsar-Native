//! The script module format, without the virtual machine that runs it.
//!
//! `pulsar_script_vm` re-exports all of this, and most code should use it from
//! there. This crate is for what must not link SceneDB: a build script that
//! does makes Cargo build the shared libraries twice under one file name.

pub mod error;
pub mod events;
pub mod module;
pub mod types;
pub mod verify;

pub use error::{LinkError, ScriptError, ScriptErrorKind, VerifyError};
pub use module::{
    BinOp, CollOp, Constant, DebugInfo, DebugRange, ErrorSite, EventDecl, EventField, EventRef,
    Function, Import, Instr, Module, ModuleDecodeError, Param, Reg, RegisterSource, Remote,
    ReplicateTo, Replicated, RunsOn, Signature, SourceLoc, Subscription, SubscriptionScope, UnOp,
    Variable, Watched, BINARY_MAGIC, FORMAT_VERSION, MIN_FORMAT_VERSION, REMOTE_NATIVE,
};
pub use types::Type;
pub use verify::verify;
