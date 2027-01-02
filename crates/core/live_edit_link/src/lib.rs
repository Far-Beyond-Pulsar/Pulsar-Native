//! The connection between `just live` (`tools/live_edit`) and the editor it
//! started: one JSON message a line, over loopback (`docs/public/docs/engine-dev/building/live-edit.md`).
//!
//! The tool owns the state, as it outlives the editor over a new start. No
//! message carries code, a path to load or a command line.

use std::io::{self, BufRead, Read as _, Write};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The variable the editor finds the tool by: `"<address> <token>"`.
pub const LINK: &str = "PULSAR_LIVE_EDIT";
/// The tool goes on over new starts while the editor is built anew.
pub const VERSION: u32 = 1;
/// The longest message.
pub const LIMIT: usize = 1 << 20;
/// What keeps a [`State`] below [`LIMIT`].
const ERRORS: usize = 50;
const RENDERED: usize = 1500;

#[derive(Clone, derive_more::Debug, PartialEq, Serialize, Deserialize)]
pub enum ToTool {
    /// Comes first.
    Hello {
        #[debug(skip)]
        token: String,
        version: u32,
    },
    /// Bring what waits in.
    Apply,
    OnSave(bool),
    Restart,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToEditor {
    /// All there is to show, sent whole at every change.
    State(State),
    /// The editor goes on: why it did not end.
    RestartRefused(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub phase: Phase,
    pub on_save: bool,
    /// Packages with saved edits that did not go in.
    pub waiting: Vec<String>,
    /// The last result of each package.
    pub results: Vec<PackageResult>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    Preparing,
    Ready,
    Applying {
        package: String,
    },
    /// The next editor is being built.
    Building,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackageResult {
    pub package: String,
    /// Higher for every new result, so the same one twice is told from once.
    pub number: u64,
    pub result: EditResult,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EditResult {
    Live {
        compiled_ms: u64,
        applied_ms: u64,
    },
    /// The running editor has nothing to replace.
    Unused,
    Errors {
        errors: Vec<CompileError>,
        /// Likely why, when the compiler's words do not say it.
        hint: Option<String>,
    },
    NewStart {
        why: String,
    },
    /// The tool's own error.
    Failed {
        why: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompileError {
    pub message: String,
    /// As a terminal shows it.
    pub rendered: String,
    /// Absolute.
    pub file: Option<PathBuf>,
    pub line: u32,
    pub column: u32,
}

impl State {
    /// Cut what would make the message too long.
    pub fn cut(&mut self) {
        for result in &mut self.results {
            if let EditResult::Errors { errors, .. } = &mut result.result {
                errors.truncate(ERRORS);
                for error in errors {
                    for words in [&mut error.rendered, &mut error.message] {
                        let mut end = words.len().min(RENDERED);
                        while !words.is_char_boundary(end) {
                            end -= 1;
                        }
                        words.truncate(end);
                    }
                }
            }
        }
    }
}

pub fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    if line.len() >= LIMIT {
        return Err(io::Error::other("the message is too long"));
    }
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// The next message; `None` once the other side is gone.
pub fn receive<T: DeserializeOwned>(from: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    from.take(LIMIT as u64).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(io::Error::other("the message is cut or too long"));
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_arrive_in_order() {
        let mut stream = Vec::new();
        send(&mut stream, &ToTool::Apply).unwrap();
        send(&mut stream, &ToTool::OnSave(false)).unwrap();
        let mut from = stream.as_slice();
        assert_eq!(receive(&mut from).unwrap(), Some(ToTool::Apply));
        assert_eq!(receive(&mut from).unwrap(), Some(ToTool::OnSave(false)));
        assert_eq!(receive::<ToTool>(&mut from).unwrap(), None);
    }

    #[test]
    fn broken_and_long_messages_are_errors() {
        assert!(receive::<ToTool>(&mut b"{\n".as_slice()).is_err());
        assert!(receive::<ToTool>(&mut vec![b' '; LIMIT + 1].as_slice()).is_err());
        assert!(send(&mut Vec::new(), &"x".repeat(LIMIT)).is_err());
    }
}
