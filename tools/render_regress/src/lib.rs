//! What of the render regression suite other crates read: the cases' file.

pub mod manifest;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
