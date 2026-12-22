//! Plugin translations (`.agents/PLUGIN_SYSTEM.md`, "Translations"): every key
//! a plugin crate uses exists in its English file, the other locales only
//! translate keys English has, with the same placeholders, and a plugin
//! library links the shared libraries, where the current locale lives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn vendor() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor")
}

/// Directories under `dir` that hold a `Cargo.toml`, `dir` included.
fn crates_under(dir: &Path, out: &mut Vec<PathBuf>) {
    if dir.join("Cargo.toml").is_file() {
        out.push(dir.to_owned());
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir()
            && !["src", "target", "locales", ".git"]
                .iter()
                .any(|n| name == *n)
        {
            crates_under(&path, out);
        }
    }
}

fn rust_sources(dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            // Comment lines name keys and macros without using them.
            let code: Vec<&str> = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect();
            out.push(code.join("\n"));
        }
    }
}

/// A locale file: flat `Key: text` lines.
fn locale_file(path: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut keys = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') || line.starts_with("_version") {
            continue;
        }
        let (key, value) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("{}: not a `Key: text` line: {line}", path.display()));
        assert!(
            !key.starts_with(' ') && !value.trim().is_empty(),
            "{}: locale files are flat `Key: text` lines: {line}",
            path.display()
        );
        assert!(
            keys.insert(key.to_owned(), value.trim().to_owned())
                .is_none(),
            "{}: `{key}` is there twice",
            path.display()
        );
    }
    keys
}

fn placeholders(text: &str) -> BTreeSet<&str> {
    text.split("%{")
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
        .collect()
}

/// The literal keys of the `t!("..")` calls in `source`.
fn literal_keys(source: &str) -> Vec<&str> {
    source
        .match_indices("t!(")
        .filter(|(at, _)| {
            !source[..*at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
        .filter_map(|(at, call)| {
            let argument = source[at + call.len()..].trim_start().strip_prefix('"')?;
            argument.split_once('"').map(|(key, _)| key)
        })
        .collect()
}

/// String literals spelled like a key of one of the English file's groups:
/// tables of keys passed to `t!` later.
fn tabled_keys<'a>(source: &'a str, english: &BTreeMap<String, String>) -> Vec<&'a str> {
    let groups: BTreeSet<&str> = english
        .keys()
        .filter_map(|key| key.split_once('.').map(|(group, _)| group))
        .collect();
    source
        .split('"')
        .filter(|text| {
            text.split_once('.').is_some_and(|(group, rest)| {
                groups.contains(group)
                    && rest.split('.').all(|part| {
                        part.starts_with(|c: char| c.is_ascii_uppercase())
                            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    })
            })
        })
        .collect()
}

#[test]
fn every_key_a_plugin_uses_exists_in_english() {
    let mut crates = Vec::new();
    crates_under(&vendor(), &mut crates);
    let mut problems = Vec::new();
    let mut translated = 0;
    for dir in crates {
        let mut sources = Vec::new();
        rust_sources(&dir.join("src"), &mut sources);
        let locales = dir.join("locales");
        let calls = sources.iter().any(|s| !literal_keys(s).is_empty());
        if !locales.is_dir() {
            if calls {
                problems.push(format!("{}: calls t! with no locales/", dir.display()));
            }
            continue;
        }
        translated += 1;
        let loads = sources
            .iter()
            .any(|s| s.contains(r#"i18n!("locales", fallback = "en")"#));
        if !loads {
            problems.push(format!(
                "{}: no `rust_i18n::i18n!(\"locales\", fallback = \"en\")`",
                dir.display()
            ));
        }
        let english = locale_file(&locales.join("en.yml"));
        for source in &sources {
            for key in literal_keys(source)
                .into_iter()
                .chain(tabled_keys(source, &english))
            {
                if !english.contains_key(key) {
                    problems.push(format!("{}: `{key}` is not in en.yml", dir.display()));
                }
            }
        }
        for entry in std::fs::read_dir(&locales).unwrap().flatten() {
            let path = entry.path();
            for (key, text) in locale_file(&path) {
                match english.get(&key) {
                    None => problems.push(format!("{}: `{key}` is not in en.yml", path.display())),
                    Some(source) if placeholders(source) != placeholders(&text) => {
                        problems.push(format!(
                            "{}: `{key}` has other placeholders than English",
                            path.display()
                        ))
                    }
                    Some(_) => {}
                }
            }
        }
    }
    assert!(translated > 0, "no plugin crate with locales/ was found");
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The current locale is a static of `rust-i18n`. A plugin library sees the
/// one the host sets only when both take that crate from the shared libraries.
#[test]
fn every_plugin_library_links_the_shared_libraries() {
    let mut problems = Vec::new();
    for entry in std::fs::read_dir(vendor()).unwrap().flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("Cargo.toml")) else {
            continue;
        };
        let manifest: toml::Value = toml::from_str(&text).unwrap();
        let Some(dll) = manifest.get("features").and_then(|f| f.get("dll")) else {
            continue;
        };
        let shared = dll
            .as_array()
            .into_iter()
            .flatten()
            .any(|feature| feature.as_str() == Some("plugin_editor_api/shared-dylibs"));
        if !shared {
            problems.push(entry.path().display().to_string());
        }
    }
    assert!(
        problems.is_empty(),
        "`dll` without `plugin_editor_api/shared-dylibs`: {problems:?}"
    );
}
