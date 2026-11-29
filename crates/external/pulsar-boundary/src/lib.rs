//! The wiring between a library's public API and its implementation.
//!
//! The API crate (inside a shared Rust dylib) holds the types, the public
//! signatures and a table of function pointers. The implementation crate (a
//! cdylib) links that dylib, so there is one compiled definition of every type,
//! and holds the function bodies and the state. Rust types cross as they are.
//!
//! - [`load!`], once in the API crate: the root table, `api()` and loading.
//! - [`boundary!`], once per module in the API crate: its table and the
//!   forwarding methods, from signatures written once.
//! - [`export!`], once in the implementation crate: the exported entry point.
//!
//! In the implementation, a module's table is an ordinary struct literal of
//! ordinary functions, so the compiler rejects a missing function or a
//! different signature.

mod load;
mod table;

pub use load::{load_library, LoadNotice, LoadedLibrary};

#[cfg(test)]
mod tests;
