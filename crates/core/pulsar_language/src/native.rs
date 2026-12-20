//! Languages compiled into the game program.
//!
//! A project's own code is in its `src/`. A language whose sources are built
//! into the game (rather than compiled to bytecode by a [`ScriptLanguage`])
//! registers a [`NativeLanguage`] beside its [`Language`]: the project
//! generator hands it the files of its extensions, and it writes the root of
//! the crate that compiles them. The user writes no module list, manifest or
//! registration.
//!
//! [`ScriptLanguage`]: crate::ScriptLanguage
//! [`Language`]: crate::Language

/// One language whose sources are part of the game program.
#[derive(Clone, Copy)]
pub struct NativeLanguage {
    pub origin: &'static str,
    /// The id of its [`crate::Language`], whose `file_extensions` are the
    /// sources it compiles.
    pub language: &'static str,
    pub crate_root: fn(&NativeSources) -> NativeRoot,
}

/// A project's sources of one language.
#[derive(Clone, Debug)]
pub struct NativeSources {
    /// The path from the directory of the crate root to the project's `src/`,
    /// forward slashes.
    pub dir: String,
    /// The files, relative to `src/`, forward slashes, sorted.
    pub files: Vec<String>,
}

/// The crate root a language wrote for [`NativeSources`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeRoot {
    pub code: String,
    /// Files it could not include, and why.
    pub problems: Vec<String>,
}

impl pulsar_plugins::Contribution for NativeLanguage {
    const CATEGORY: &'static str = "language.native";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.language.to_string()
    }

    fn label(&self) -> String {
        self.language.to_string()
    }
}

pulsar_plugins::registration!(NativeLanguage);
