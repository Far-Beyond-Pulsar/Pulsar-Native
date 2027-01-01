//! What is left of the plugin status bar buttons, which nothing used.

/// An empty trait that plugin repositories still implement. The host asks
/// nothing of it: delete it once no plugin names it.
pub trait EditorPluginStatusbar: crate::plugin::EditorPlugin {}
