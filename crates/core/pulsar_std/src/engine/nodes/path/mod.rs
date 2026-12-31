//! Path Nodes
//!
//! Nodes for filesystem path operations in Pulsar blueprints.
//!
//! # Node Category: Path
//!
//! Provides utilities for joining, splitting, and normalizing paths.

use crate::blueprint;

/// Join two path segments.
///
/// # Inputs
/// - `a`: First path segment
/// - `b`: Second path segment
///
/// # Returns
/// The joined path.
///
/// # Path Join
/// Joins two path segments into a single path.
#[blueprint(type: crate::NodeTypes::pure, category: "Path")]
pub fn join_path(a: String, b: String) -> String {
    if a.ends_with(std::path::MAIN_SEPARATOR) {
        format!("{}{}", a, b)
    } else {
        format!("{}{}{}", a, std::path::MAIN_SEPARATOR, b)
    }
}

/// Split a path into its components.
///
/// # Inputs
/// - `path`: The path to split
///
/// # Returns
/// The folders and the file name in order, without separators. A leading `/` or
/// drive is not one of them.
///
/// # Path Split
/// Splits a path into its folders and file name.
#[blueprint(type: crate::NodeTypes::pure, category: "Path")]
pub fn split_path(path: String) -> Vec<String> {
    let parts = path.split(['/', '\\']);
    let parts = parts.filter(|part| !part.is_empty() && !is_drive(part));
    parts.map(str::to_owned).collect()
}

/// Normalize a path string.
///
/// # Inputs
/// - `path`: The path to normalize
///
/// # Returns
/// The path with `/` between its parts, and without `.`, `..` and doubled
/// separators where that is possible. The disk is not looked at.
///
/// # Path Normalize
/// Writes a path the short way: with `/`, and without `.`, `..` and doubled separators.
#[blueprint(type: crate::NodeTypes::pure, category: "Path")]
pub fn normalize_path(path: String) -> String {
    let path = path.replace('\\', "/");
    let drive = path.split('/').next().filter(|part| is_drive(part));
    let rest = &path[drive.map_or(0, str::len)..];
    // Two at the start name another computer.
    let root = match rest.bytes().take_while(|byte| *byte == b'/').count() {
        0 => "",
        2 if drive.is_none() => "//",
        _ => "/",
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            // There is nothing above the root.
            ".." if !root.is_empty() => {}
            part => parts.push(part),
        }
    }
    let normal = format!("{}{root}{}", drive.unwrap_or_default(), parts.join("/"));
    if normal.is_empty() && !path.is_empty() {
        return ".".to_owned();
    }
    normal
}

/// `C:` and the like.
fn is_drive(part: &str) -> bool {
    matches!(part.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_split_into_its_parts() {
        let split = |path: &str| split_path(path.to_owned());
        assert_eq!(
            split("/levels/first/a.level"),
            ["levels", "first", "a.level"]
        );
        assert_eq!(split(r"C:\games\pulsar\"), ["games", "pulsar"]);
        assert!(split("").is_empty());
    }

    #[test]
    fn a_path_is_written_the_short_way() {
        for (path, normal) in [
            ("a//b/./c", "a/b/c"),
            ("a/b/../c/", "a/c"),
            ("../../a", "../../a"),
            ("a/../..", ".."),
            ("a/..", "."),
            ("/../a", "/a"),
            (r"C:\a\..\b", "C:/b"),
            (r"\\server\share", "//server/share"),
            ("/", "/"),
            ("", ""),
        ] {
            assert_eq!(normalize_path(path.to_owned()), normal, "{path}");
        }
    }
}
