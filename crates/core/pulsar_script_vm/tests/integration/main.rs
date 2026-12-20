//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod common;

mod binary_format;
mod collections;
mod events;
mod interpreter;
mod libraries;
mod module_builder;
mod verify_and_link;
mod world;
