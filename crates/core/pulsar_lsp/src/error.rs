//! What can go wrong in the language-server layer, and the text a person sees.

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// What a file operation was doing when it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileAction {
    /// Reading a file.
    Read,
    /// Writing a file's new text.
    Write,
    /// Creating a file or its folders.
    Create,
    /// Deleting a file another operation replaces.
    Replace,
    /// Renaming a file or folder.
    Rename,
    /// Deleting a file or folder.
    Delete,
}

impl fmt::Display for FileAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Create => "create",
            Self::Replace => "replace",
            Self::Rename => "rename",
            Self::Delete => "delete",
        })
    }
}

/// Why the language server client could not do something.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LspError {
    /// The server was never started, was stopped or has crashed.
    #[error("{server} is not running")]
    NotRunning { server: String },

    /// The server answered a request with an error.
    #[error("{method} failed: {message} (code {code})")]
    Refused {
        method: String,
        code: i64,
        message: String,
    },

    /// The server accepts only full-text document changes, not incremental
    /// ones.
    #[error("{server} takes full-text changes only")]
    FullTextOnly { server: String },

    /// An incremental change was sent for a file the server does not have an
    /// open document for.
    #[error("the server has not been told of {} yet", path.display())]
    DocumentNotAnnounced { path: PathBuf },

    /// The server announced a message larger than the client accepts.
    #[error("the server announced a message of {bytes} bytes, over the {limit} byte limit")]
    MessageTooLarge { bytes: usize, limit: usize },

    /// Reading from the server's output failed.
    #[error("cannot read from the language server")]
    Read {
        #[source]
        source: std::io::Error,
    },

    /// Writing to the server's input failed.
    #[error("cannot write to {server}")]
    Write {
        server: String,
        #[source]
        source: std::io::Error,
    },

    /// A file could not be read or written while applying an edit or watching
    /// configuration.
    #[error("cannot {action} {}", path.display())]
    File {
        action: FileAction,
        path: PathBuf,
        #[source]
        source: anyhow::Error,
    },

    /// A workspace edit could not be parsed, planned or applied.
    #[error("{0}")]
    Edit(#[from] EditError),
}

impl LspError {
    /// A file operation failed on `path`.
    pub(crate) fn file(
        action: FileAction,
        path: impl AsRef<Path>,
        source: impl Into<anyhow::Error>,
    ) -> Self {
        Self::File {
            action,
            path: path.as_ref().to_path_buf(),
            source: source.into(),
        }
    }

    /// The error and every cause under it, on one line.
    ///
    /// Use this wherever a person or a log reads the error, instead of
    /// `Display`, so the cause is not lost.
    pub fn chain(&self) -> String {
        let mut text = self.to_string();
        let mut source = std::error::Error::source(self);
        while let Some(cause) = source {
            let detail = cause.to_string();
            if !detail.is_empty() && !text.ends_with(&detail) {
                text.push_str(": ");
                text.push_str(&detail);
            }
            source = cause.source();
        }
        text
    }
}

/// A workspace edit that could not be parsed, planned or applied.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    /// A resource operation named a kind this client does not know.
    #[error("unknown resource operation `{operation}`")]
    UnknownOperation { operation: String },

    /// A workspace edit was missing a required field.
    #[error("a workspace edit is missing `{field}`")]
    MissingField { field: &'static str },

    /// A file's text edits were not a list.
    #[error("text edits are not a list")]
    EditsNotList,

    /// One text edit in a workspace edit was malformed.
    #[error("malformed text edit: {edit}")]
    MalformedEdit { edit: String },

    /// A text edit position's line is past the end of the file.
    #[error("line {line} is past the end of the file")]
    LineOutOfRange { line: u32 },

    /// A text edit ends before it starts.
    #[error("an edit ends before it starts ({start:?} to {end:?})")]
    ReversedRange { start: (u32, u32), end: (u32, u32) },

    /// Two text edits in one file overlap.
    #[error("two edits overlap")]
    Overlap,

    /// A file being created or renamed onto already exists.
    #[error("{} already exists", path.display())]
    AlreadyExists { path: PathBuf },

    /// A create would empty a file that is open in an editor.
    #[error("{} is open in an editor and would be emptied", path.display())]
    OpenWouldBeEmptied { path: PathBuf },

    /// A renamed or deleted file does not exist.
    #[error("{} does not exist", path.display())]
    DoesNotExist { path: PathBuf },

    /// A rename would move a file or folder inside itself or over its parent.
    #[error("{} cannot move to {}: one is inside the other", from.display(), to.display())]
    NestedMove { from: PathBuf, to: PathBuf },

    /// A rename would replace a file with unsaved changes in an editor.
    #[error("{} has unsaved changes in an editor and would be replaced", path.display())]
    UnsavedChanges { path: PathBuf },

    /// An edit step names a file an earlier step in the same edit deleted or
    /// moved.
    #[error("{} is deleted or moved by this edit", path.display())]
    DeletedOrMoved { path: PathBuf },

    /// The editor refused to apply an edit to an open buffer.
    #[error("{}: {message}", path.display())]
    Buffer { path: PathBuf, message: String },
}

/// Turn an LSP request's response message into its result or a refusal.
pub(crate) fn response_result(method: &str, response: &Value) -> crate::Result<Value> {
    if let Some(error) = response.get("error") {
        let (code, message) = match error {
            Value::Object(fields) => (
                fields.get("code").and_then(Value::as_i64).unwrap_or(0),
                fields
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the server gave no message")
                    .to_owned(),
            ),
            other => (0, other.to_string()),
        };
        return Err(LspError::Refused {
            method: method.to_owned(),
            code,
            message,
        });
    }
    Ok(response.get("result").cloned().unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_error_response_is_refused_with_its_method_code_and_message() {
        let response = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "error": { "code": -32602, "message": "bad params" }
        });
        let error = response_result("textDocument/hover", &response).unwrap_err();
        assert!(
            matches!(
                error,
                LspError::Refused { ref method, code: -32602, ref message }
                    if method == "textDocument/hover" && message == "bad params"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_result_response_gives_the_result() {
        let response = json!({ "jsonrpc": "2.0", "id": 1, "result": { "x": 2 } });
        assert_eq!(response_result("m", &response).unwrap(), json!({ "x": 2 }));
    }

    #[test]
    fn a_file_error_prints_its_cause() {
        let error = LspError::file(
            FileAction::Read,
            Path::new("/tmp/a.rs"),
            anyhow::anyhow!("permission denied"),
        );
        let text = error.chain();
        assert!(text.contains("cannot read /tmp/a.rs"), "{text}");
        assert!(text.contains("permission denied"), "{text}");
    }
}
