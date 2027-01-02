//! The README and changelog of a plugin, shown on its page.

use crate::{Contribution, Owner};

/// The largest text of a plugin a program carries: its README or changelog.
pub const DOCUMENT_LIMIT: usize = 64 * 1024;

/// A text of a plugin, shown on its page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// Where it is, relative to the plugin's folder: what its relative links
    /// start from.
    pub path: String,
    pub text: String,
}

/// A plugin's [`Document`] built into a program or a library:
/// [`installed!`](crate::installed) compiles it in.
pub struct PluginDocument {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Which document: [`PluginDocument::README`] or
    /// [`PluginDocument::CHANGELOG`].
    pub kind: &'static str,
    pub path: &'static str,
    pub text: &'static str,
}

impl PluginDocument {
    pub const README: &'static str = "readme";
    pub const CHANGELOG: &'static str = "changelog";
}

impl Contribution for PluginDocument {
    const CATEGORY: &'static str = "plugin.document";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.kind.to_string()
    }
}

crate::registration!(PluginDocument);

/// The document `kind` that plugin `plugin_id` registered, whether or not the
/// plugin is enabled.
pub fn document_of(plugin_id: &str, kind: &str) -> Option<Document> {
    let found = crate::all_registered::<PluginDocument>().find(|document| {
        document.kind == kind
            && matches!(crate::owner_of(document.origin), Owner::Plugin(plugin) if plugin.id == plugin_id)
    })?;
    Some(Document {
        path: found.path.to_owned(),
        text: found.text.to_owned(),
    })
}
