//! The layer gate: core and editor know no kind, subsystem or tool.
//!
//! Reads `architecture/layers.toml` and `cargo metadata`, and fails when:
//! - a workspace crate has no layer (named in `[crates]`, or by the longest matching directory
//!   prefix in `[paths]`);
//! - a dependency breaks the layer rules and is not in `architecture/layer-violations.txt`.
//!   Normal and build dependencies are checked; dev dependencies too when `[check]
//!   dev_dependencies` is true. A path dependency outside the workspace is checked by its directory;
//! - a recorded violation no longer exists (shrink the list with `--update`);
//! - a budget in `[budgets]` is exceeded, or has slack;
//! - kind names disagree with `architecture/kind-names.txt` ([`kinds`]).
//!
//! `--update` rewrites `layer-violations.txt` and drops `kind-names.txt` lines whose names are
//! gone; it never adds a kind name.

mod config;
mod kinds;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::{disk, metadata, Result};
pub use config::LAYERS;
use config::{Config, Entry};

const VIOLATIONS: &str = "architecture/layer-violations.txt";
const HEADER: &str = "# Layer violations that exist today (tools/repo_check).\n\
                      # This list may only shrink. Do not add to it: fix the dependency.\n";

/// A dependency the layer rules look at.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct Link {
    name: String,
    directory: PathBuf,
    dev: bool,
}

/// Each member's directory and checked dependencies, by package name.
pub struct Member {
    directory: PathBuf,
    links: Vec<Link>,
}

fn members(root: &Path, config: &Config) -> Result<BTreeMap<String, Member>> {
    let packages = metadata::members(root)?.packages;
    let directories: BTreeMap<&str, &Path> = packages
        .iter()
        .map(|p| (p.name.as_str(), p.directory()))
        .collect();
    let mut members = BTreeMap::new();
    for package in &packages {
        let mut links = BTreeSet::new();
        for dependency in &package.dependencies {
            let dev = dependency.kind.as_deref() == Some("dev");
            if dev && !config.check.dev_dependencies {
                continue;
            }
            // A member, or a path dependency (an excluded crate, checked by its directory).
            let directory = match directories.get(dependency.name.as_str()) {
                Some(member) => Some(member.to_path_buf()),
                None => dependency.path.clone(),
            };
            if let Some(directory) = directory {
                links.insert(Link {
                    name: dependency.name.clone(),
                    directory,
                    dev,
                });
            }
        }
        // A crate both used and dev-used is reported once, as used.
        let used: BTreeSet<String> = links
            .iter()
            .filter(|l| !l.dev)
            .map(|l| l.name.clone())
            .collect();
        links.retain(|l| !(l.dev && used.contains(&l.name)));
        let member = Member {
            directory: package.directory().to_path_buf(),
            links: links.into_iter().collect(),
        };
        members.insert(package.name.clone(), member);
    }
    Ok(members)
}

/// What is wrong with one dependency, as the violations list spells it.
fn violation(config: &Config, name: &str, from: &Entry, link: &Link, to: &Entry) -> Option<String> {
    if from.group.is_some() && from.group == to.group {
        return None;
    }
    let dev = if link.dev { " dev" } else { "" };
    let (dep, layer, other) = (&link.name, &from.layer, &to.layer);
    if !config.may_use(layer, other) {
        Some(format!("{name} -> {dep}  ({layer} ->{dev} {other})"))
    } else if layer == "feature" && other == "feature" {
        let group = |e: &Entry| e.group.clone().unwrap_or_default();
        Some(format!(
            "{name} -> {dep}  (feature {} ->{dev} feature {})",
            group(from),
            group(to)
        ))
    } else {
        None
    }
}

/// Crates without a layer, and the violations that exist now.
fn violations(
    root: &Path,
    config: &Config,
    members: &BTreeMap<String, Member>,
) -> (Vec<String>, BTreeSet<String>) {
    let (mut errors, mut found) = (Vec::new(), BTreeSet::new());
    for (name, member) in members {
        let Some(from) = config.entry(root, name, &member.directory) else {
            errors.push(format!("{name}: no layer in architecture/layers.toml"));
            continue;
        };
        for link in &member.links {
            // A member without a layer is reported above.
            if let Some(to) = config.entry(root, &link.name, &link.directory) {
                found.extend(violation(config, name, from, link, to));
            }
        }
    }
    (errors, found)
}

/// The member whose directory holds `path`, the deepest first.
fn owner<'a>(members: &'a BTreeMap<String, Member>, path: &Path) -> Option<(&'a str, &'a Member)> {
    members
        .iter()
        .filter(|(_, m)| path.starts_with(&m.directory))
        .max_by_key(|(_, m)| m.directory.components().count())
        .map(|(name, member)| (name.as_str(), member))
}

fn is_target(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "target")
}

/// `#[derive(SceneStore)]` below the host layer against `scene_store_derives`: hosts (examples,
/// demos) may define their own components.
fn budget_errors(
    root: &Path,
    config: &Config,
    members: &BTreeMap<String, Member>,
) -> Result<(usize, Vec<String>)> {
    let Some(&budget) = config.budgets.get("scene_store_derives") else {
        return Ok((0, Vec::new()));
    };
    let derive = Regex::new(r"(?s)#\[derive\(([^)]*)\)\]")?;
    let (mut count, mut sites) = (0, Vec::new());
    for top in ["crates", "crates_other", "src"] {
        for path in disk::files(&root.join(top), &|d| !is_target(d))? {
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let info =
                owner(members, &path).and_then(|(name, m)| config.entry(root, name, &m.directory));
            if info.is_none_or(|i| i.layer == "host") {
                continue;
            }
            let text = disk::read(&path)?;
            let n = derive
                .captures_iter(&text)
                .filter(|c| c[1].contains("SceneStore"))
                .count();
            if n > 0 {
                count += n;
                sites.push(format!(
                    "  {n:3} {}",
                    disk::relative(&path, root).unwrap_or_default()
                ));
            }
        }
    }
    let mut errors = Vec::new();
    if count > budget {
        errors.push(format!(
            "#[derive(SceneStore)] below the host layer: {count} > budget {budget}. \
                             Components belong to plugins, not Helio:"
        ));
        errors.extend(sites);
    } else if count < budget {
        errors.push(format!(
            "#[derive(SceneStore)] below the host layer: {count} < budget {budget}. \
                             Lower scene_store_derives in architecture/layers.toml."
        ));
    }
    Ok((count, errors))
}

fn recorded(root: &Path) -> Result<BTreeSet<String>> {
    let path = root.join(VIOLATIONS);
    if !disk::exists(&path) {
        return Ok(BTreeSet::new());
    }
    Ok(disk::read(&path)?
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| l.trim().to_owned())
        .collect())
}

/// New and fixed violations; `--update` records what exists and leaves neither.
fn compare(
    root: &Path,
    found: &BTreeSet<String>,
    update: bool,
) -> Result<(Vec<String>, Vec<String>)> {
    if update {
        let lines: String = found.iter().map(|v| format!("{v}\n")).collect();
        disk::write(&root.join(VIOLATIONS), &format!("{HEADER}{lines}"))?;
        return Ok(Default::default());
    }
    let recorded = recorded(root)?;
    Ok((
        found.difference(&recorded).cloned().collect(),
        recorded.difference(found).cloned().collect(),
    ))
}

pub fn run(root: &Path, update: bool) -> Result<bool> {
    let config = Config::read(root)?;
    let members = members(root, &config)?;
    let (errors, found) = violations(root, &config, &members);
    // A crate without a layer hides its violations, so nothing is rewritten over it.
    let (new, gone) = compare(root, &found, update && errors.is_empty())?;
    let (derives, budget_errors) = budget_errors(root, &config, &members)?;
    let names = kinds::check(root, &config, &members, update)?;

    println!(
        "layer violations: {} recorded-and-present, {} new, {} fixed; SceneStore derives: {derives}; \
         kind names outside the test host: {} recorded, {} new, {} gone",
        found.len(), new.len(), gone.len(), names.count, names.new.len(), names.gone.len()
    );
    let lines = (names.errors.iter().map(|e| format!("error: {e}")))
        .chain(names.new.iter().cloned())
        .chain(names.gone.iter().cloned())
        .chain(errors.iter().map(|e| format!("error: {e}")))
        .chain(new.iter().map(|v| format!("new violation: {v}")))
        .chain(
            gone.iter()
                .map(|v| format!("fixed (remove from layer-violations.txt, or run --update): {v}")),
        )
        .chain(budget_errors.iter().cloned());
    let mut passed = true;
    for line in lines {
        println!("{line}");
        passed = false;
    }
    Ok(passed)
}

#[cfg(test)]
mod tests;
