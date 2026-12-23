//! What the vehicle editors share.
//!
//! An editor holds a [`document::Document`] of its file, [`fields`] that edit
//! it, and a [`bench::Bench`] it hands the file's text to after every edit.

pub mod bench;
pub mod chart;
pub mod chrome;
pub mod document;
pub mod drag;
pub mod fields;
pub mod picture;
pub mod project;
pub mod shell;
pub mod slot;
pub mod viewport;
pub mod words;
