//! What a test process says about each library.

use serde::{Deserialize, Serialize};

/// A line of a test process's output that carries an [`Outcome`].
pub const PREFIX: &str = "LOAD_TESTER ";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The library's file name.
    pub file: String,
    pub status: Status,
    /// Why it failed, or what was loaded.
    pub detail: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Loaded,
    /// Alone, it needs another plugin first; the run with all of them decides.
    NeedsDependency,
    /// Its plugin is part of this executable.
    Linked,
    Failed,
}

impl Outcome {
    pub fn new(file: impl Into<String>, status: Status, detail: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            status,
            detail: detail.into(),
        }
    }

    pub fn line(&self) -> String {
        // A struct of strings and a unit enum always serializes.
        format!(
            "{PREFIX}{}",
            serde_json::to_string(self).unwrap_or_default()
        )
    }

    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line.strip_prefix(PREFIX)?).ok()
    }
}

/// Whether a log line says a library refused part of the host, which the editor
/// survives and a load test must not.
pub fn is_refusal(line: &str) -> bool {
    line.contains("ERROR") || line.contains("refused")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outcome_survives_a_line() {
        let outcome = Outcome::new("a.dll", Status::Failed, "error 127\nsecond line");
        assert_eq!(Outcome::parse(&outcome.line()), Some(outcome));
        assert_eq!(Outcome::parse("an ordinary log line"), None);
    }

    #[test]
    fn refusals_and_errors_are_noticed() {
        assert!(is_refusal(" WARN plugin refused the host profiler"));
        assert!(is_refusal("ERROR something"));
        assert!(!is_refusal(" WARN Plugin directory does not exist"));
    }
}
