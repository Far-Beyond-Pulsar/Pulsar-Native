//! Plugin translations (`docs/public/docs/engine-dev/foundations/plugin-system.md`, "Translations"): every key
//! a plugin crate uses exists in its English file, the other locales only
//! translate keys English has, with the same placeholders, every locales
//! folder has every language, the text a plugin's settings register as plain
//! English has a translation, and a plugin library links the shared libraries,
//! where the current locale lives.

use crate::common::session::session;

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

/// The languages beside English that every locales folder has.
const LANGUAGES: [&str; 6] = ["de", "es", "fr", "ja", "pt-BR", "zh-CN"];

/// Locales folders that do not have every language or key yet. Only shrinks.
const INCOMPLETE: [&str; 0] = [];

/// Plugins with settings text that has no translation yet. Only shrinks.
const UNTRANSLATED_SETTINGS: [&str; 0] = [];

/// Settings text that is the same in every language.
const NAMES: [&str; 12] = [
    "Android",
    "Quest",
    "Rust",
    "Steam",
    "Terminal",
    "TypeScript",
    "VR",
    "Windows",
    "cargo check",
    "cargo clippy",
    "iOS",
    "macOS",
];

/// Settings files whose labels also go through helper functions: every text
/// in them that reads as a sentence or title has a translation.
const CHECKED_WHOLE: [&str; 3] = [
    "mocap/editor/src/settings.rs",
    "materials/component/src/sampler.rs",
    "npcs/component/src/budget.rs",
];

/// A wgpu label in one of [`CHECKED_WHOLE`], not shown in the settings.
const NOT_SHOWN: [&str; 1] = ["Scene Material Sampler"];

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
        // A key that is English text is quoted.
        let (key, value) = match line.strip_prefix('"') {
            Some(_) => {
                let (key, rest) = string_literal(line)
                    .unwrap_or_else(|| panic!("{}: open quote: {line}", path.display()));
                let value = rest
                    .strip_prefix(':')
                    .unwrap_or_else(|| panic!("{}: no `:` after the key: {line}", path.display()));
                (key, value)
            }
            None => (key.to_owned(), value),
        };
        assert!(
            keys.insert(key.clone(), value.trim().to_owned()).is_none(),
            "{}: `{key}` is there twice",
            path.display()
        );
    }
    keys
}

/// The string literal `source` starts with, unescaped, and what follows it.
fn string_literal(source: &str) -> Option<(String, &str)> {
    let mut rest = source.strip_prefix('"')?;
    let mut text = String::new();
    loop {
        let mut chars = rest.chars();
        match chars.next()? {
            '"' => return Some((text, chars.as_str())),
            '\\' => match chars.next()? {
                // A line continuation also drops the next line's indent.
                '\n' => {
                    rest = chars.as_str().trim_start();
                    continue;
                }
                'n' => text.push('\n'),
                other => text.push(other),
            },
            c => text.push(c),
        }
        rest = chars.as_str();
    }
}

/// The plain string literals `source` registers as settings text.
fn settings_literals(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for call in [
        ".label(",
        ".page(",
        "DropdownOption::new(",
        "SchemaEntry::new(",
        "NamespaceSchema::new(",
    ] {
        for (at, _) in source.match_indices(call) {
            let Some((text, rest)) = string_literal(source[at + call.len()..].trim_start()) else {
                continue;
            };
            found.push(text);
            // A namespace's second argument is its description.
            if call == "NamespaceSchema::new(" {
                let rest = rest.trim_start().strip_prefix(',').map(str::trim_start);
                found.extend(rest.and_then(string_literal).map(|(text, _)| text));
            }
        }
    }
    found.retain(|text| text.chars().filter(|c| c.is_alphabetic()).count() > 1);
    found
}

/// Every literal of `source` that reads as a sentence or title.
fn prose_literals(mut source: &str) -> Vec<String> {
    let mut found = Vec::new();
    while let Some(at) = source.find('"') {
        let Some((text, rest)) = string_literal(&source[at..]) else {
            break;
        };
        source = rest;
        if text.starts_with(|c: char| c.is_uppercase()) && text.contains(' ') && !text.contains('{')
        {
            found.push(text);
        }
    }
    found
}

/// `path` under the vendor folder, with `/`.
fn relative(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    path.rsplit_once("../vendor/")
        .map_or(path.clone(), |(_, rest)| rest.to_owned())
}

/// The `.rs` files under `dir` that are not tests.
fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            source_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs")
            && path.file_name().is_some_and(|n| n != "tests.rs")
        {
            out.push(path);
        }
    }
}

/// `path` without comment lines and without its test modules, which stand last.
fn shipped_code(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut code = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let next = lines.peek().map_or("", |next| next.trim_start());
        // A `mod tests;` line names another file and ends nothing here.
        if line.trim() == "#[cfg(test)]"
            && (next.starts_with("mod ") || next.starts_with("pub mod "))
            && !next.trim_end().ends_with(';')
        {
            break;
        }
        if !line.trim_start().starts_with("//") {
            code.push(line);
        }
    }
    code.join("\n")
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
    let _session = session();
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

#[test]
fn every_locales_folder_has_every_language() {
    let _session = session();
    let mut crates = Vec::new();
    crates_under(&vendor(), &mut crates);
    let mut problems = Vec::new();
    let mut incomplete = BTreeSet::new();
    for locales in crates.iter().map(|dir| dir.join("locales")) {
        if !locales.is_dir() {
            continue;
        }
        let name = relative(&locales);
        let english = locale_file(&locales.join("en.yml"));
        for language in LANGUAGES {
            let translated = locale_file(&locales.join(format!("{language}.yml")));
            let missing = english
                .keys()
                .filter(|key| !translated.contains_key(*key))
                .count();
            if missing == 0 {
                continue;
            }
            if INCOMPLETE.contains(&name.as_str()) {
                incomplete.insert(name.clone());
            } else {
                problems.push(format!("{name}/{language}.yml: {missing} keys missing"));
            }
        }
    }
    for name in INCOMPLETE {
        if !incomplete.contains(name) {
            problems.push(format!("{name} is complete: take it out of INCOMPLETE"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Settings registered as plain English are looked up where they are shown,
/// in the `translations!` of the plugin that registered them.
#[test]
fn plain_english_settings_text_has_a_translation() {
    let _session = session();
    let mut problems = Vec::new();
    let mut untranslated = BTreeSet::new();
    for plugin in std::fs::read_dir(vendor()).unwrap().flatten() {
        let name = plugin.file_name().to_string_lossy().into_owned();
        let mut crates = Vec::new();
        crates_under(&plugin.path(), &mut crates);
        let mut translated = BTreeSet::new();
        let mut used = Vec::new();
        for dir in &crates {
            let mut files = Vec::new();
            source_files(&dir.join("src"), &mut files);
            let mut registers = false;
            for file in files {
                let code = shipped_code(&file);
                registers |= code.contains("translations!(");
                let path = relative(&file);
                if CHECKED_WHOLE.contains(&path.as_str()) {
                    used.extend(prose_literals(&code).into_iter().map(|t| (path.clone(), t)));
                }
                if code.contains("SchemaEntry") {
                    used.extend(
                        settings_literals(&code)
                            .into_iter()
                            .map(|t| (path.clone(), t)),
                    );
                }
            }
            if registers {
                translated.extend(locale_file(&dir.join("locales/en.yml")).into_keys());
            }
        }
        for (path, text) in used {
            if translated.contains(&text)
                || NAMES.contains(&text.as_str())
                || NOT_SHOWN.contains(&text.as_str())
            {
                continue;
            }
            if UNTRANSLATED_SETTINGS.contains(&name.as_str()) {
                untranslated.insert(name.clone());
            } else {
                problems.push(format!("{path}: `{text}` has no translation"));
            }
        }
    }
    for name in UNTRANSLATED_SETTINGS {
        if !untranslated.contains(name) {
            problems.push(format!(
                "{name} is translated: take it out of UNTRANSLATED_SETTINGS"
            ));
        }
    }
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The current locale is a static of `rust-i18n`. A plugin library sees the
/// one the host sets only when both take that crate from the shared libraries.
#[test]
fn every_plugin_library_links_the_shared_libraries() {
    let _session = session();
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
