//! Reads the shipped source of the engine and its plugins, for the gates that
//! check what it does with files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ROOTS: &[&str] = &[
    "crates/core",
    "crates/editor",
    "crates/subsystems",
    "plugins/vendor",
];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("workspace root")
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(
                name.as_str(),
                "target" | "tests" | "examples" | "benches" | ".git" | "node_modules"
            ) {
                walk(&path, out);
            }
        } else if name.ends_with(".rs")
            && name != "build.rs"
            && name != "tests.rs"
            && !name.ends_with("_tests.rs")
        {
            out.push(path);
        }
    }
}

/// What follows the attribute on `line`, when it compiles its item only in a
/// test build: `#[cfg(test)]` or `#[cfg(all(test, ...))]`.
fn test_only(line: &str) -> Option<&str> {
    line.strip_prefix("#[cfg(test)]").or_else(|| {
        let condition = line.strip_prefix("#[cfg(all(test,")?;
        condition.split_once(")]").map(|(_, rest)| rest)
    })
}

/// `text` without comment lines and without test-only items: each such
/// attribute and what it gates, to the end of the line that ends it with `;`
/// or to the brace closing the block it opens.
pub fn shipped_code(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut skipping = false;
    let mut depth = 0i32;
    let mut opened = false;
    for line in text.lines() {
        let mut line = line.trim_start();
        if line.starts_with("//") {
            continue;
        }
        if !skipping {
            let Some(rest) = test_only(line) else {
                kept.push_str(line);
                kept.push('\n');
                continue;
            };
            skipping = true;
            depth = 0;
            opened = false;
            line = rest;
        }
        for ch in line.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if (opened && depth <= 0) || (!opened && line.trim_end().ends_with(';')) {
            skipping = false;
        }
    }
    kept
}

pub fn sources() -> Vec<(String, String)> {
    let root = workspace_root();
    let mut files = Vec::new();
    for dir in ROOTS {
        walk(&root.join(dir), &mut files);
    }
    assert!(files.len() > 100, "the source tree was not found");
    files
        .into_iter()
        .filter_map(|file| {
            let text = std::fs::read_to_string(&file).ok()?;
            let relative = file.strip_prefix(&root).unwrap();
            Some((
                relative.to_string_lossy().replace('\\', "/"),
                shipped_code(&text),
            ))
        })
        .collect()
}

/// The `path | reason` lines of an allow list.
pub fn allow_list(file: &str) -> BTreeMap<String, String> {
    std::fs::read_to_string(workspace_root().join(file))
        .expect(file)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (path, reason) = line
                .split_once('|')
                .unwrap_or_else(|| panic!("`path | reason` expected: {line}"));
            (path.trim().to_owned(), reason.trim().to_owned())
        })
        .collect()
}
