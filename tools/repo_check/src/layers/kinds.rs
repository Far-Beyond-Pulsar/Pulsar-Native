//! Kind names: code outside the test host (a crate with `test_host = true`, or in a layer with
//! `names_kinds = true`) may not name an object kind of `[kinds]` where
//! `architecture/kind-names.txt` does not record it, and a recorded name that is gone is removed.
//! `[scan] dirs` lists the directories read. Tests, benches and examples are not read.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;

use super::config::Config;
use super::{is_target, owner, Member};
use crate::{disk, Result};

const KIND_NAMES: &str = "architecture/kind-names.txt";

/// `(path, kind)`.
type Site = (String, String);

pub struct Report {
    /// Sites that name a kind now.
    pub count: usize,
    pub errors: Vec<String>,
    pub new: Vec<String>,
    pub gone: Vec<String>,
}

/// `MESH_BOUNDS`, `meshBounds`, `MeshBoundsRow` -> lower-case words.
pub fn words(identifier: &str) -> Vec<String> {
    identifier
        .split('_')
        .flat_map(|part| split_camel(part.as_bytes()))
        .collect()
}

fn split_camel(part: &[u8]) -> Vec<String> {
    let run =
        |from: usize, test: fn(&u8) -> bool| part[from..].iter().take_while(|&b| test(b)).count();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < part.len() {
        let upper = run(i, u8::is_ascii_uppercase);
        let digits = run(i, u8::is_ascii_digit);
        let after = part.get(i + upper);
        let length = if upper > 0 && after.is_none_or(u8::is_ascii_digit) {
            upper // an acronym at the end or before a number: `VG`, `GI2`
        } else if upper > 1 && after.is_some_and(u8::is_ascii_lowercase) {
            upper - 1 // an acronym before a word: the `VG` of `VGMesh`
        } else if upper == 1 {
            1 + run(i + 1, u8::is_ascii_lowercase) // `Mesh`
        } else {
            digits.max(run(i, u8::is_ascii_lowercase))
        };
        // A lone capital before anything else, and punctuation, are no word.
        let word = length > 0 && !(upper == 1 && length == 1);
        if word {
            out.push(String::from_utf8_lossy(&part[i..i + length]).to_ascii_lowercase());
        }
        i += length.max(1);
    }
    out
}

/// The code of a Rust or WGSL file: comments removed, strings kept (a `//` inside a string
/// literal is not a comment).
pub fn strip_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i, mut in_string) = (Vec::with_capacity(bytes.len()), 0, false);
    let after = |from: usize, end: &str| text[from..].find(end).map(|at| from + at);
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            out.push(c);
            if c == b'\\' {
                out.extend(bytes.get(i + 1));
                i += 1;
            }
            in_string = c != b'"';
            i += 1;
        } else if text.as_bytes()[i..].starts_with(b"//") {
            i = after(i, "\n").unwrap_or(bytes.len());
        } else if text.as_bytes()[i..].starts_with(b"/*") {
            i = after(i + 2, "*/").map_or(bytes.len(), |end| end + 2);
        } else {
            in_string = c == b'"';
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Patterns {
    test_module: Regex,
    inline_test: Regex,
    identifier: Regex,
    string: Regex,
    keylike: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            test_module: Regex::new(
                r#"#\[cfg\(test\)\]\s*(?:#\[path\s*=\s*"([^"]+)"\]\s*)?(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;"#,
            )?,
            inline_test: Regex::new(r"(?m)^\s*#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{")?,
            identifier: Regex::new(r"[A-Za-z_][A-Za-z0-9_]*")?,
            string: Regex::new(r#"(?s)"((?:[^"\\]|\\.)*)""#)?,
            keylike: Regex::new(r"^[A-Za-z0-9_./:-]+$")?,
        })
    }
}

/// The `.rs`/`.wgsl` files of every crate but the test host, `tests/`, `benches/` and
/// `examples/` left out.
fn source_files(
    root: &Path,
    config: &Config,
    members: &BTreeMap<String, Member>,
) -> Result<BTreeMap<PathBuf, String>> {
    let mut files = BTreeMap::new();
    for top in &config.scan.dirs {
        for path in disk::files(&root.join(top), &|d| !is_target(d))? {
            if !path.extension().is_some_and(|e| e == "rs" || e == "wgsl") {
                continue;
            }
            let Some((name, member)) = owner(members, &path) else {
                continue;
            };
            if config
                .entry(root, name, &member.directory)
                .is_some_and(|e| config.may_name_kinds(e))
            {
                continue;
            }
            let first = path
                .strip_prefix(&member.directory)
                .ok()
                .and_then(|p| p.components().next());
            if first.is_some_and(|c| {
                ["tests", "benches", "examples"]
                    .iter()
                    .any(|d| c.as_os_str() == *d)
            }) {
                continue;
            }
            let text = disk::read(&path)?;
            files.insert(path, text);
        }
    }
    Ok(files)
}

/// The source files without test modules: the files of `#[cfg(test)] mod x;` and what follows a
/// `#[cfg(test)] mod x {` in a file.
fn checked_files(patterns: &Patterns, files: BTreeMap<PathBuf, String>) -> Vec<(PathBuf, String)> {
    // `mod x;` is x.rs, or the directory x/ with every file under it (its own submodules); with
    // `#[path = "f.rs"]`, the file f.rs beside the declaring file.
    let (mut test_files, mut test_dirs) = (BTreeSet::new(), Vec::new());
    for (path, text) in &files {
        let Some(parent) = path.parent() else {
            continue;
        };
        for found in patterns.test_module.captures_iter(text) {
            if let Some(explicit) = found.get(1) {
                test_files.insert(parent.join(explicit.as_str()));
                continue;
            }
            let root_file = path
                .file_name()
                .is_some_and(|n| ["lib.rs", "main.rs", "mod.rs"].iter().any(|r| n == *r));
            let base = if root_file {
                parent.to_path_buf()
            } else {
                path.with_extension("")
            };
            test_files.insert(base.join(format!("{}.rs", &found[2])));
            test_dirs.push(base.join(&found[2]));
        }
    }
    files
        .into_iter()
        .filter(|(path, _)| {
            !test_files.contains(path) && !test_dirs.iter().any(|d| path.starts_with(d))
        })
        .map(|(path, mut text)| {
            if let Some(cut) = patterns.inline_test.find(&text) {
                text.truncate(cut.start());
            }
            (path, text)
        })
        .collect()
}

/// Whether `term` is in `words`, and not only as a part of one of `idioms`.
fn has(words: &[String], term: &[&str], idioms: &[Vec<&str>]) -> bool {
    let is = |at: usize, term: &[&str]| {
        let there = words.get(at..at + term.len());
        !term.is_empty() && there.is_some_and(|there| there.iter().eq(term))
    };
    let part_of = |at: usize, idiom: &[&str]| {
        let last = (at + term.len()).saturating_sub(idiom.len());
        (last..=at).any(|from| at + term.len() <= from + idiom.len() && is(from, idiom))
    };
    (0..words.len()).any(|at| is(at, term) && !idioms.iter().any(|idiom| part_of(at, idiom)))
}

/// The identifiers and key strings of `text` naming each kind of `terms`.
fn named<'a>(
    patterns: &Patterns,
    terms: &[(&'a str, Vec<&str>)],
    idioms: &[Vec<&str>],
    text: &str,
) -> BTreeMap<&'a str, BTreeSet<String>> {
    let code = strip_comments(text);
    let bare = patterns.string.replace_all(&code, " ");
    let keys = patterns
        .string
        .captures_iter(&code)
        .filter_map(|c| c.get(1));
    let tokens = patterns
        .identifier
        .find_iter(&bare)
        .map(|m| m.as_str())
        .chain(
            keys.map(|m| m.as_str())
                .filter(|s| patterns.keylike.is_match(s)),
        );
    let mut found: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for token in tokens {
        let words = words(token);
        for (kind, term) in terms {
            if has(&words, term, idioms) {
                found.entry(kind).or_default().insert(token.to_owned());
            }
        }
    }
    found
}

fn site_of(line: &str) -> Option<Site> {
    let mut parts = line.splitn(3, '|').map(str::trim);
    Some((parts.next()?.to_owned(), parts.next()?.to_owned()))
}

/// The recorded sites, and the lines that give no reason.
fn parse_recorded(text: &str) -> (BTreeSet<Site>, Vec<String>) {
    let (mut recorded, mut errors) = (BTreeSet::new(), Vec::new());
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let reason = line.splitn(3, '|').nth(2).map(str::trim);
        match site_of(line) {
            Some(site) if reason.is_some_and(|r| !r.is_empty()) => {
                recorded.insert(site);
            }
            _ => errors.push(format!(
                "{KIND_NAMES}:{}: `path | kind | reason` with a reason",
                n + 1
            )),
        }
    }
    (recorded, errors)
}

/// `text` without the lines of the `gone` sites; every comment stays as written.
fn without(text: &str, gone: &[&Site]) -> String {
    let kept = text.lines().filter(|line| {
        line.starts_with('#')
            || line.trim().is_empty()
            || site_of(line).is_none_or(|s| !gone.contains(&&s))
    });
    kept.map(|line| format!("{line}\n")).collect()
}

fn scan(
    root: &Path,
    config: &Config,
    members: &BTreeMap<String, Member>,
) -> Result<BTreeMap<Site, BTreeSet<String>>> {
    let patterns = Patterns::new()?;
    let terms: Vec<(&str, Vec<&str>)> = config
        .kinds
        .iter()
        .flat_map(|(kind, terms)| {
            terms
                .iter()
                .map(move |t| (kind.as_str(), t.split_whitespace().collect()))
        })
        .collect();
    let idioms: Vec<Vec<&str>> = (config.scan.idioms.iter())
        .map(|idiom| idiom.split_whitespace().collect())
        .collect();
    let mut found = BTreeMap::new();
    for (path, text) in checked_files(&patterns, source_files(root, config, members)?) {
        let relative = disk::relative(&path, root).unwrap_or_default();
        for (kind, tokens) in named(&patterns, &terms, &idioms, &text) {
            found.insert((relative.clone(), kind.to_owned()), tokens);
        }
    }
    Ok(found)
}

pub fn check(
    root: &Path,
    config: &Config,
    members: &BTreeMap<String, Member>,
    update: bool,
) -> Result<Report> {
    let found = scan(root, config, members)?;
    let path = root.join(KIND_NAMES);
    let text = if disk::exists(&path) {
        disk::read(&path)?
    } else {
        String::new()
    };
    let (recorded, errors) = parse_recorded(&text);
    let new = found
        .iter()
        .filter(|(site, _)| !recorded.contains(*site))
        .map(|((path, kind), tokens)| {
            let tokens = tokens.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
            format!("names a kind outside the test host: {path} | {kind} ({tokens}); the kind's contract is its plugin's")
        })
        .collect();
    let mut gone: Vec<&Site> = recorded
        .iter()
        .filter(|site| !found.contains_key(*site))
        .collect();
    // Shrinking only.
    if update && !gone.is_empty() && errors.is_empty() {
        disk::write(&path, &without(&text, &gone))?;
        gone.clear();
    }
    let gone = gone
        .into_iter()
        .map(|(path, kind)| format!("no longer names {kind} (remove from {KIND_NAMES}): {path}"))
        .collect();
    Ok(Report {
        count: found.len(),
        errors,
        new,
        gone,
    })
}

#[cfg(test)]
mod tests;
