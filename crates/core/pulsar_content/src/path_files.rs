//! Files that are named by where they are.
//!
//! A level names most of what it uses by an asset's id, or by a path of a kind
//! the engine knows itself ([`crate::AssetKind`]). A plugin whose components
//! name files of its own by path registers a [`PathFileReader`] for their
//! extension, from its root crate: a cook then ships what a level or a class
//! names, and what those files name in turn.

/// Files of one extension that are named by path.
pub struct PathFileReader {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The file extension, without the dot.
    pub extension: &'static str,
    /// The files one of them names, from its bytes: relative to the project,
    /// or to its `assets` folder.
    pub needs: fn(&[u8]) -> Vec<String>,
}

impl pulsar_plugins::Contribution for PathFileReader {
    const CATEGORY: &'static str = "asset.path_file";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.into()
    }
}

pulsar_plugins::registration!(PathFileReader);

impl PathFileReader {
    /// Whether `path` ends in this extension.
    pub fn reads(&self, path: &str) -> bool {
        path.trim()
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(self.extension))
    }
}
