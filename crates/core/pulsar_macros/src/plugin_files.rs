//! Finding the files a plugin descriptor names, at compile time.

use std::path::{Path, PathBuf};

use syn::LitStr;

/// A plugin's descriptor, read from the calling crate's manifest directory.
pub(crate) struct Descriptor {
    /// The calling crate's manifest directory.
    manifest: PathBuf,
    /// The descriptor file's path.
    path: PathBuf,
    table: toml::Table,
}

impl Descriptor {
    pub(crate) fn read(path: &LitStr) -> Self {
        let manifest =
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"));
        let descriptor = manifest.join(path.value());
        let source = crate::plugin_icon::read_text(&descriptor)
            .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", descriptor.display()));
        let table: toml::Table = toml::from_str(&source)
            .unwrap_or_else(|error| panic!("cannot parse `{}`: {error}", descriptor.display()));
        Self {
            manifest,
            path: descriptor,
            table,
        }
    }

    /// The string value of `field`, if the descriptor has it.
    pub(crate) fn string(&self, field: &str) -> Option<String> {
        let value = self.table.get(field)?;
        Some(
            value
                .as_str()
                .unwrap_or_else(|| panic!("`{field}` in `{}` is not a string", self.path.display()))
                .to_owned(),
        )
    }

    /// A path relative to the descriptor's own folder.
    pub(crate) fn beside(&self, relative: &str) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(relative)
    }

    /// A path relative to the calling crate's manifest folder.
    pub(crate) fn in_manifest(&self, relative: &str) -> PathBuf {
        self.manifest.join(relative)
    }
}
