//! File access gate: who may touch the real disk.
//!
//! Clippy's `disallowed_methods` holds the rule (the root clippy.toml lists the methods); CI
//! denies it everywhere. Clippy cannot see that somebody switched it off, so
//! this reads the source and fails when:
//! - the root clippy.toml does not ban one of the disk methods;
//! - another clippy.toml, which clippy reads instead of the root one, stands outside the trees
//!   with their own rules (`[fs]` in `architecture/layers.toml`);
//! - an attribute lifts the ban in a file that `architecture/std-fs-allowed.txt` does not list
//!   with a reason ([`scan`]);
//! - a listed file no longer lifts it: the list only shrinks.
//!
//! Tests, benches and examples may use the disk, and say so at the top of each.

mod methods;
mod scan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use crate::{disk, Result};

const ALLOWED: &str = "architecture/std-fs-allowed.txt";

#[derive(Deserialize)]
struct Config {
    fs: Trees,
}

#[derive(Deserialize)]
struct Trees {
    dirs: Vec<String>,
    #[serde(default)]
    own_rules: BTreeSet<String>,
}

/// What the walk over the trees found.
#[derive(Default)]
struct Found {
    files: usize,
    lifting: BTreeSet<String>,
    errors: Vec<String>,
}

fn listed(text: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let (mut entries, mut errors) = (BTreeMap::new(), Vec::new());
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let (path, reason) = line.split_once('|').unwrap_or((line, ""));
        let (path, reason) = (path.trim(), reason.trim());
        if reason.is_empty() {
            errors.push(format!(
                "{ALLOWED}:{}: `path | reason` with a reason",
                n + 1
            ));
        }
        if entries.insert(path.to_owned(), reason.to_owned()).is_some() {
            errors.push(format!("{ALLOWED}:{}: {path} is listed twice", n + 1));
        }
    }
    (entries, errors)
}

/// The disk methods the clippy.toml text does not ban.
fn unbanned(clippy: &str) -> Result<Vec<String>> {
    let table: toml::Table = toml::from_str(clippy)?;
    let banned: BTreeSet<&str> = table
        .get("disallowed-methods")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().or_else(|| m.get("path")?.as_str()))
        .collect();
    Ok(methods::disk_methods()
        .into_iter()
        .filter(|m| !banned.contains(m.as_str()))
        .collect())
}

fn read_tree(
    root: &Path,
    top: &str,
    trees: &Trees,
    allowed: &BTreeMap<String, String>,
    found: &mut Found,
) -> Result<()> {
    let own = |dir: &Path| disk::relative(dir, root).is_some_and(|d| trees.own_rules.contains(&d));
    let skipped = |dir: &Path| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        ["target", "node_modules", "tests", "benches", "examples"].contains(&name.as_ref())
            || name.starts_with('.')
    };
    let top = root.join(top);
    if own(&top) {
        return Ok(());
    }
    for file in disk::files(&top, &|d| !own(d) && !skipped(d))? {
        let path = disk::relative(&file, root).unwrap_or_default();
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if name == "clippy.toml" || name == ".clippy.toml" {
            found.errors.push(format!(
                "{path} replaces the root clippy.toml, and its ban, for the crates under it"
            ));
        } else if name.ends_with(".rs") {
            found.files += 1;
            let text = disk::read(&file)?;
            let lines = if text.contains('#') {
                scan::lifted(&text)?
            } else {
                Vec::new()
            };
            if !lines.is_empty() {
                found.lifting.insert(path.clone());
            }
            if !allowed.contains_key(&path) {
                found.errors.extend(lines.iter().map(|n| {
                    format!(
                        "{path}:{n} lifts the ban on direct file access and is not in {ALLOWED}"
                    )
                }));
            }
        }
    }
    Ok(())
}

pub fn run(root: &Path) -> Result<bool> {
    let layers = crate::layers::LAYERS;
    let config: Config =
        toml::from_str(&disk::read(&root.join(layers))?).map_err(|e| format!("{layers}: {e}"))?;
    let (allowed, mut errors) = listed(&disk::read(&root.join(ALLOWED))?);
    let missing = unbanned(&disk::read(&root.join("clippy.toml"))?)?;
    if !missing.is_empty() {
        errors.push(format!("clippy.toml does not ban {}", missing.join(", ")));
    }
    let mut found = Found {
        errors,
        ..Found::default()
    };
    for top in &config.fs.dirs {
        read_tree(root, top, &config.fs, &allowed, &mut found)?;
    }
    found.errors.extend(
        allowed
            .keys()
            .filter(|path| !found.lifting.contains(*path))
            .map(|path| {
                format!("{path} no longer lifts the ban (or is gone): remove it from {ALLOWED}")
            }),
    );
    println!(
        "file access: {} files read, {} may touch the disk, {} errors",
        found.files,
        found.lifting.len(),
        found.errors.len()
    );
    for error in &found.errors {
        println!("error: {error}");
    }
    Ok(found.errors.is_empty())
}
