//! What a file type's owner supplies so that tools can read and change the
//! contents of its files.
//!
//! The tools (`asset_content_*`) are the host's and know no file type. The
//! owner adds one [`AssetContentRegistration`] for each of its file types,
//! beside the type's [`FileTypeDefinition`](crate::FileTypeDefinition), whose
//! id it names: the definition is built by hand in every plugin, so a field in
//! it would change all of them.
//!
//! A file that is open in an editor is not written by the tools. It is changed
//! through that editor, which hands over its document as
//! [`OpenContents`](crate::OpenContents).

use std::path::Path;

/// What a [`AssetContentRegistration::check`] is asked about.
pub struct AssetCheck<'a> {
    /// The open project.
    pub project_root: &'a Path,
    /// The file the contents are for, in the project.
    pub path: &'a Path,
    /// What the file holds now (the open editor's contents when it is open).
    pub current: &'a str,
    /// What the caller wants it to hold.
    pub contents: &'a str,
}

/// Contents that passed the owner's check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetChecked {
    /// The text to write, as the owner writes its files.
    pub text: String,
    /// What is probably not what was meant, but does not stop the write.
    pub warnings: Vec<String>,
}

/// One file type whose contents tools can read and change.
///
/// A plugin adds it in its root crate's `build`, with
/// `origin: p.origin()`; the type is then absent while the plugin is off.
/// Everything that crosses the boundary is plain data, as in
/// `McpToolRegistration`.
#[derive(Clone, Copy)]
pub struct AssetContentRegistration {
    pub origin: &'static str,
    /// The [`FileTypeDefinition::id`](crate::FileTypeDefinition::id) of the
    /// files.
    pub file_type: &'static str,
    /// The format for a caller that has never seen it: the fields, what each
    /// may hold and an example.
    pub describe: fn() -> String,
    /// Check `contents` by the type's own rules, those it applies when it loads
    /// the file among them. The error names the field. Called off the UI
    /// thread; it may read the project's files and never writes.
    pub check: fn(&AssetCheck<'_>) -> Result<AssetChecked, String>,
    /// A file of the type was written while no editor had it open: tell the
    /// owner's open editors, as a save in one of them does. Called on the UI
    /// thread.
    pub saved: fn(&mut gpui::App),
}

impl pulsar_plugins::Contribution for AssetContentRegistration {
    const CATEGORY: &'static str = "editor.asset_content";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.file_type.to_owned()
    }

    fn label(&self) -> String {
        format!("Contents of {} files", self.file_type)
    }
}

pulsar_plugins::registration!(AssetContentRegistration);
