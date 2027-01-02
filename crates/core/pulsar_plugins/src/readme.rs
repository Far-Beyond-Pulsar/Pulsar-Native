//! A plugin's README: the Markdown the Extensions page shows, compiled in with
//! the images it displays. A plugin names it in its descriptor
//! (`readme = "README.md"`, relative to the descriptor), or lets Cargo's
//! `readme` field name it (`CARGO_PKG_README`). `installed!` compiles it in
//! and registers it with the plugin's build.

use crate::{Contribution, IconFormat, Owner};

/// An image compiled in with a plugin's README.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginReadmeImage {
    /// The path the README gives it, relative to the README.
    pub path: &'static str,
    pub format: IconFormat,
    /// The encoded image (`include_bytes!`).
    pub bytes: &'static [u8],
}

/// A plugin's README and the images it embeds. Images that could not be
/// compiled in are absent here and show as their alt text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginReadme {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The README's Markdown text.
    pub text: &'static str,
    pub images: &'static [PluginReadmeImage],
}

impl Contribution for PluginReadme {
    const CATEGORY: &'static str = "plugin.readme";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        "readme".to_string()
    }
}

crate::registration!(PluginReadme);

/// The README plugin `plugin_id` registered, whether or not the plugin is
/// enabled.
pub fn readme_of(plugin_id: &str) -> Option<&'static PluginReadme> {
    crate::all_registered::<PluginReadme>().find(|readme| {
        matches!(crate::owner_of(readme.origin), Owner::Plugin(plugin) if plugin.id == plugin_id)
    })
}
