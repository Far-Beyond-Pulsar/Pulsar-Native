//! The disk gate, part one: engine, editor and plugin code cannot name a new
//! file or folder that [`disk_locations`] does not declare. See
//! `docs/public/docs/engine-dev/foundations/disk-usage.md`.
//!
//! It reads the source, so it checks what is written out as text: a folder
//! name held in a constant and joined elsewhere is not seen. It catches the
//! ordinary way of adding one, and review covers the rest.

// Reads the source tree itself, outside any project, like the other gates.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;

use disk_locations::{PROJECT_LOCATIONS, USER_LOCATIONS};
use engine_fs::disk_budget::Location;

#[path = "../../engine_fs/tests/source_walk/mod.rs"]
#[allow(dead_code)]
mod source_walk;

use source_walk::{shipped_code, sources};

/// The leading file-name characters of `text`.
fn name_at(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .unwrap_or(text.len());
    // A sentence's full stop is not part of the name.
    text[..end].trim_end_matches('.')
}

/// What follows each `marker` in `code`.
fn after<'a>(code: &'a str, marker: &'a str) -> impl Iterator<Item = &'a str> {
    code.match_indices(marker)
        .map(move |(at, _)| &code[at + marker.len()..])
}

/// The names `code` puts directly below a project's `.pulsar/`.
fn project_folders(code: &str) -> BTreeSet<String> {
    let in_text = after(code, ".pulsar/").map(name_at);
    let joined = after(code, "join(\".pulsar\")")
        .filter_map(|rest| rest.trim_start().strip_prefix(".join(\""))
        .map(name_at);
    in_text
        .chain(joined)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The names `code` puts directly below the per-user app data folder.
fn user_folders(code: &str) -> BTreeSet<String> {
    ["appdata_dir().join(\"", "appdata_dir.join(\""]
        .into_iter()
        .flat_map(|marker| after(code, marker))
        .map(name_at)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn undeclared(
    sources: &[(String, String)],
    names: fn(&str) -> BTreeSet<String>,
    declared: &[Location],
) -> Vec<String> {
    let mut found = Vec::new();
    for (file, code) in sources {
        for name in names(code) {
            if !declared.iter().any(|location| location.path == name) {
                found.push(format!("{name}  (in {file})"));
            }
        }
    }
    found
}

#[test]
fn every_generated_folder_declares_what_bounds_it() {
    let sources = sources();
    let project = undeclared(&sources, project_folders, PROJECT_LOCATIONS);
    let user = undeclared(&sources, user_folders, USER_LOCATIONS);
    assert!(
        project.is_empty() && user.is_empty(),
        "declare each in crates/core/disk_locations/src/lib.rs with what bounds it \
         (docs/public/docs/engine-dev/foundations/disk-usage.md).\nBelow .pulsar/: {project:#?}\nBelow the app data: {user:#?}"
    );
}

#[test]
fn folder_names_are_read_from_paths_and_joins_but_not_comments_or_tests() {
    let code = shipped_code(
        r#"
        // .pulsar/commented
        const A: &str = ".pulsar/declared/inner";
        let b = root.join(".pulsar")
            .join("joined");
        let c = appdata_dir().join("user-folder");
        #[cfg(test)]
        mod tests {
            const T: &str = ".pulsar/only-in-tests";
        }
        #[cfg(all(test, feature = "gpu"))]
        mod gpu_tests {
            const T: &str = ".pulsar/only-in-gpu-tests";
        }
        const D: &str = "kept in .pulsar/after.";
        "#,
    );
    let names: Vec<String> = project_folders(&code).into_iter().collect();
    assert_eq!(names, ["after", "declared", "joined"]);
    assert_eq!(
        user_folders(&code).into_iter().collect::<Vec<_>>(),
        ["user-folder"]
    );
}
