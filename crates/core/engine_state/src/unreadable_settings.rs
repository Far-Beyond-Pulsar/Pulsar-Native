//! The settings files of a project that cannot be read, such as after a typing
//! error or a merge that left its marks. What such a file sets is at its
//! default until it is corrected, and a save leaves the file as it is.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;

/// A settings file that is not TOML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableFile {
    pub path: PathBuf,
    /// The line of the error, from 1; `None` when the file could not be read
    /// at all.
    pub line: Option<usize>,
    pub message: String,
}

impl std::fmt::Display for UnreadableFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.path.display())?;
        if let Some(line) = self.line {
            write!(f, ", line {line}")?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for UnreadableFile {}

/// The settings that `bytes`, the content of the file `path`, hold.
pub fn parse(path: &Path, bytes: &[u8]) -> Result<toml::Table, UnreadableFile> {
    let failed = |line, message: String| UnreadableFile {
        path: path.to_owned(),
        line,
        message,
    };
    let line_at = |at: usize| {
        let before = &bytes[..at.min(bytes.len())];
        Some(before.iter().filter(|byte| **byte == b'\n').count() + 1)
    };
    let text = std::str::from_utf8(bytes)
        .map_err(|error| failed(line_at(error.valid_up_to()), "not UTF-8 text".into()))?;
    toml::from_str(text).map_err(|error| {
        failed(
            error.span().and_then(|span| line_at(span.start)),
            error.message().to_owned(),
        )
    })
}

/// The settings files of `project` that cannot be read, by path.
pub fn of_project(project: &Path) -> Vec<UnreadableFile> {
    let mut found = Vec::new();
    let mut dirs = vec![project.join(".pulsar").join("project")];
    while let Some(dir) = dirs.pop() {
        if !virtual_fs::is_dir(&dir) {
            continue;
        }
        for entry in virtual_fs::list_dir(&dir).unwrap_or_default() {
            let path = dir.join(&entry.name);
            if entry.is_dir {
                dirs.push(path);
            } else if entry.name.ends_with(".toml") {
                let read = match virtual_fs::read_file(&path) {
                    Ok(bytes) => parse(&path, &bytes).err(),
                    Err(error) => Some(UnreadableFile {
                        path,
                        line: None,
                        message: format!("{error:#}"),
                    }),
                };
                found.extend(read);
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_is_named_with_its_line_and_the_others_are_not() {
        let project = std::env::temp_dir().join(format!("unreadable-{}", std::process::id()));
        let dir = project.join(".pulsar/project/rendering");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fine.toml"), "a = 1\n").unwrap();
        std::fs::write(dir.join("merged.toml"), "a = 1\n<<<<<<< HEAD\nb = 2\n").unwrap();
        std::fs::write(dir.join("cut.toml"), b"a = 1\nb = \"\xff\"\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "= =").unwrap();
        let found = of_project(&project);
        std::fs::remove_dir_all(&project).unwrap();
        let names: Vec<_> = found
            .iter()
            .map(|file| (file.path.file_name().unwrap().to_str().unwrap(), file.line))
            .collect();
        assert_eq!(names, [("cut.toml", Some(2)), ("merged.toml", Some(2))]);
        assert!(of_project(&project).is_empty(), "a project without any");
    }
}
