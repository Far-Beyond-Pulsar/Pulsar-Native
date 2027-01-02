//! The translations of every crate under `crates/editor` and the code that
//! reads them say the same thing: each text in `en.yml` is used, each `t!`
//! names a text that exists, and no other language holds a text English lacks.

#![expect(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Keys that no source file spells out. A name ending in `.` covers every key
/// that starts with it.
const NOT_SPELLED_OUT: &[(&str, &str)] = &[
    // Put together from the platform's saved id (`ui_build::text`).
    ("ui_build", "Build.Target."),
    // Put together from `Build.Cluster.` and a name (`configurator/cluster.rs`).
    ("ui_build", "Build.Cluster."),
    // Not used yet.
    ("ui_plugin_manager", "Packages.State.InProject"),
    ("ui_plugin_manager", "Packages.State.NotHere"),
];

#[test]
fn every_text_is_used_and_every_use_has_a_text() {
    let editor = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("ui_common is inside crates/editor");
    let crates: Vec<(String, PathBuf, String)> = entries(editor)
        .into_iter()
        .map(|dir| {
            let name = dir.file_name().unwrap_or_default().to_string_lossy().into();
            let mut code = String::new();
            read_sources(&dir.join("src"), &mut code);
            (name, dir, code)
        })
        .collect();

    let mut wrong = Vec::new();
    for (name, dir, code) in &crates {
        let english = dir.join("locales/en.yml");
        if !english.is_file() {
            continue;
        }
        let keys = keys(&english);

        for key in &keys {
            let spelled = format!("\"{key}\"");
            // Other crates read ui_common's texts through `ui_common::translate`.
            let used = code.contains(&spelled)
                || (name == "ui_common" && crates.iter().any(|(_, _, c)| c.contains(&spelled)));
            let excused = NOT_SPELLED_OUT.iter().any(|(of, excused)| {
                of == name && (key == excused || excused.ends_with('.') && key.starts_with(excused))
            });
            if !used && !excused {
                wrong.push(format!("{name}: nothing uses {key}"));
            }
        }

        for key in translated(code) {
            if !keys.contains(key) {
                wrong.push(format!("{name}: en.yml has no {key}"));
            }
        }

        for language in entries(&dir.join("locales")) {
            for key in self::keys(&language).difference(&keys) {
                let file = language.file_name().unwrap_or_default().to_string_lossy();
                wrong.push(format!("{name}: {file} has {key}, en.yml does not"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .collect();
    paths.sort();
    paths
}

fn read_sources(dir: &Path, into: &mut String) {
    if !dir.is_dir() {
        return;
    }
    for path in entries(dir) {
        if path.is_dir() {
            read_sources(&path, into);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            for line in text.lines().filter(|l| !l.trim_start().starts_with("//")) {
                into.push_str(line);
                into.push('\n');
            }
        }
    }
}

/// The keys of a locale file, which holds one `Some.Key: text` to a line.
/// A key with no text (the language's name at the top of some files) is none.
fn keys(file: &Path) -> BTreeSet<String> {
    let text =
        fs::read_to_string(file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once(": "))
        .map(|(key, _)| key.trim_matches('"').to_string())
        .collect()
}

/// The keys written out in `t!` calls.
fn translated(code: &str) -> impl Iterator<Item = &str> {
    code.match_indices("t!(").filter_map(|(at, call)| {
        // Not the end of `print!(`, `assert!(` and the like.
        let before = code[..at].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let argument = code[at + call.len()..].trim_start().strip_prefix('"')?;
        argument.split_once('"').map(|(key, _)| key)
    })
}
