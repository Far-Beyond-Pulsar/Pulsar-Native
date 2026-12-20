//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "binary_format.rs"]
mod binary_format;

#[path = "collections.rs"]
mod collections;

#[path = "events.rs"]
mod events;

#[path = "interpreter.rs"]
mod interpreter;

#[path = "libraries.rs"]
mod libraries;

#[path = "module_builder.rs"]
mod module_builder;

#[path = "verify_and_link.rs"]
mod verify_and_link;

#[path = "world.rs"]
mod world;
