//! A project's plugin list that cannot be read, such as after a typing error in
//! its `Pulsar.toml`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// Why a project's `Pulsar.toml` gives no plugin list, and what can be told
/// from it all the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableList {
    /// The file, once whoever read it said ([`Self::in_file`]).
    pub file: Option<PathBuf>,
    /// The line of the error, from 1.
    pub line: Option<usize>,
    pub message: String,
    /// What the file holds; `None` when it could not be read at all.
    text: Option<String>,
}

impl UnreadableList {
    /// `text` is not a list, by `message`. `at` is the byte the error is at.
    pub(crate) fn new(text: &str, at: Option<usize>, message: impl Into<String>) -> Self {
        let before = at.and_then(|at| text.get(..at));
        Self {
            file: None,
            line: before.map(|before| before.matches('\n').count() + 1),
            message: message.into(),
            text: Some(text.to_owned()),
        }
    }

    /// The file could not be read.
    pub fn no_text(message: impl Into<String>) -> Self {
        Self {
            file: None,
            line: None,
            message: message.into(),
            text: None,
        }
    }

    pub fn in_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.file = Some(file.into());
        self
    }

    /// The lines that say on their own whether a plugin is on.
    pub(crate) fn listed(&self) -> BTreeMap<String, bool> {
        lines(self.text.as_deref().unwrap_or_default())
            .filter_map(|line| toml::from_str::<BTreeMap<String, bool>>(line).ok())
            .flatten()
            .collect()
    }

    /// Whether the file names plugin `id`, or may have: what it says of it is
    /// not known.
    pub(crate) fn may_name(&self, id: &str) -> bool {
        self.text
            .as_deref()
            .is_none_or(|text| lines(text).any(|line| line.contains(id)))
    }
}

/// The lines of `text` that are not comments.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
}

impl fmt::Display for UnreadableList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{}", file.display())?;
            if let Some(line) = self.line {
                write!(f, ", line {line}")?;
            }
            write!(f, ": ")?;
        } else if let Some(line) = self.line {
            write!(f, "line {line}: ")?;
        }
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for UnreadableList {}
