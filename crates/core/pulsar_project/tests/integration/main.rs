//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod common;

mod real_engine;
mod sync;
