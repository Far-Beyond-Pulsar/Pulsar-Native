//! The SDK gate: a packaged game has every file its crates embed.
//!
//! A game is built from a copy of the crates it links (`pulsar_project::sdk`), which holds each
//! package's own directory and what the root `Cargo.toml` lists under `[workspace.metadata.pulsar]
//! sdk-files`. A file embedded (`include_str!`, `include_bytes!`, `include!`) from elsewhere
//! compiles in this checkout and fails in every game, so this reads the sources of the packages a
//! game links and fails when one embeds a file that is in neither.
//!
//! Which packages those are follows Cargo's features over `cargo metadata --no-deps`, from the
//! game's crate and the installed plugins: nothing is fetched. Workspaces of their own (Helio) are
//! not followed. Tests, benches and examples are not read: a game does not build them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use regex::Regex;

use crate::metadata::{Dependency, Package};
use crate::{code, disk, metadata, Result};

/// The crates a game's build starts from, beside the installed plugins' (`SdkIndex::build`).
const GAME: &[&str] = &["pulsar_game", "scenedb_impl", "profiling_impl"];
/// The package whose dependencies are the installed plugins.
const INSTALLED: &str = "installed_plugins";
const DEFAULT: &str = "default";

/// Directories of a package that the SDK leaves out.
const LEFT_OUT: &[&str] = &["target", "tests", "benches", "examples"];

/// Packages by name, each with the features that are on.
type Linked<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

fn turn_on<'a>(linked: &mut Linked<'a>, dependency: &'a Dependency, feature: Option<&'a str>) {
    let on = linked.entry(&dependency.name).or_default();
    if dependency.uses_default_features {
        on.insert(DEFAULT);
    }
    on.extend(dependency.features.iter().map(String::as_str));
    on.extend(feature);
}

/// The packages a game links. Cargo's rules, with one feature set a package.
fn linked<'a>(packages: &'a [Package], roots: &[&'a str]) -> Linked<'a> {
    let by_name: BTreeMap<&str, &Package> = packages.iter().map(|p| (p.name.as_str(), p)).collect();
    let mut linked: Linked = roots
        .iter()
        .map(|root| (*root, BTreeSet::from([DEFAULT])))
        .collect();
    loop {
        let before = linked.clone();
        for (name, features) in &before {
            let Some(package) = by_name.get(name) else {
                continue;
            };
            let used = || {
                let all = package.dependencies.iter();
                all.filter(|d| d.kind.as_deref() != Some("dev"))
            };
            let named = |name: &'a str| {
                used().filter(move |d| d.rename.as_deref().unwrap_or(&d.name) == name)
            };
            for dependency in used().filter(|d| !d.optional) {
                turn_on(&mut linked, dependency, None);
            }
            let on = features.iter().filter_map(|f| package.features.get(*f));
            for item in on.flatten() {
                if let Some(name) = item.strip_prefix("dep:") {
                    named(name).for_each(|d| turn_on(&mut linked, d, None));
                } else if let Some((name, feature)) = item.split_once('/') {
                    // `name?/feature` waits for something else to turn `name` on.
                    let (name, weak) = match name.strip_suffix('?') {
                        Some(name) => (name, true),
                        None => (name, false),
                    };
                    named(name)
                        .filter(|d| !weak || before.contains_key(d.name.as_str()))
                        .for_each(|d| turn_on(&mut linked, d, Some(feature)));
                } else {
                    linked.entry(name).or_default().insert(item);
                }
            }
        }
        if linked == before {
            return linked;
        }
    }
}

/// `path` without its `.` and `..`.
fn resolved(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// The files that `text`, a source file at `file` of the package at `package`, embeds. A path that
/// is only partly spelled out (`concat!` in a macro) counts as the directory it starts with, one
/// that starts with something else (`OUT_DIR`) not at all.
fn embedded(text: &str, file: &Path, package: &Path, include: &Regex) -> Result<Vec<PathBuf>> {
    let code = code::code_of(text);
    let tests = code::test_items(&code)?;
    let strings: Vec<_> = code::strings(text).collect();
    let mut found = Vec::new();
    for call in include.find_iter(&code) {
        if tests.iter().any(|t| t.contains(&call.start())) {
            continue;
        }
        let arguments = call.end() - 1..code::group_end(&code, call.end() - 1);
        let mut base = file.parent().unwrap_or(file);
        let (mut path, mut at) = (String::new(), arguments.start);
        let mut whole = true;
        for (start, string) in strings.iter().filter(|(at, _)| arguments.contains(at)) {
            let between = &code[at..*start];
            at = start + string.len() + 2;
            if between.trim_end().ends_with("env!(") {
                if *string != "CARGO_MANIFEST_DIR" {
                    whole = false;
                    break;
                }
                base = package;
            } else if between.contains('$') {
                whole = false;
                break;
            } else {
                path.push_str(string);
            }
        }
        if !whole {
            path.truncate(path.rfind('/').map_or(0, |slash| slash + 1));
        }
        if !path.is_empty() {
            found.push(resolved(&base.join(path.trim_start_matches('/'))));
        }
    }
    Ok(found)
}

/// Whether the SDK's copy of the package at `directory` has `file`.
fn copied(directory: &Path, file: &Path) -> bool {
    file.strip_prefix(directory).is_ok_and(|inside| {
        let first = inside.iter().next().unwrap_or_default();
        !LEFT_OUT.iter().any(|left_out| first == *left_out)
    })
}

fn sdk_files(root: &Path) -> Result<Vec<PathBuf>> {
    let manifest: toml::Table = toml::from_str(&disk::read(&root.join("Cargo.toml"))?)?;
    let listed = ["workspace", "metadata", "pulsar"]
        .iter()
        .try_fold(&manifest, |table, key| table.get(*key)?.as_table())
        .and_then(|pulsar| pulsar.get("sdk-files")?.as_array())
        .ok_or("the root Cargo.toml has no [workspace.metadata.pulsar] sdk-files")?;
    Ok(listed
        .iter()
        .filter_map(|file| file.as_str())
        .map(|file| resolved(&root.join(file)))
        .collect())
}

/// The sources of `package` that a game builds. `others` are packages too, some inside this one.
fn sources(package: &Package, others: &BTreeSet<&Path>) -> Result<Vec<PathBuf>> {
    let top = package.directory();
    let enter = |d: &Path| {
        let name = d.file_name().unwrap_or_default().to_string_lossy();
        !name.starts_with('.') && copied(top, d) && !others.contains(d)
    };
    let mut files = disk::files(top, &enter)?;
    files.retain(|file| {
        // `mod tests;` of a `#[cfg(test)]` module.
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        file.extension().is_some_and(|e| e == "rs") && !stem.ends_with("tests")
    });
    Ok(files)
}

pub fn run(root: &Path) -> Result<bool> {
    let packages = metadata::members(root)?.packages;
    let installed = packages
        .iter()
        .find(|p| p.name == INSTALLED)
        .ok_or_else(|| format!("no `{INSTALLED}` package: not an engine checkout"))?;
    let plugins = installed.dependencies.iter().filter(|d| d.kind.is_none());
    let mut roots = GAME.to_vec();
    roots.extend(plugins.map(|d| d.name.as_str()));

    let linked = linked(&packages, &roots);
    let linked: Vec<&Package> = packages
        .iter()
        .filter(|p| linked.contains_key(p.name.as_str()))
        .collect();
    let directories = packages.iter().map(Package::directory).collect();
    let listed = sdk_files(root)?;
    let include = Regex::new(r"\binclude(?:_str|_bytes)?!\s*\(")?;
    let mut missing = BTreeSet::new();
    for package in &linked {
        for source in sources(package, &directories)? {
            let text = disk::read(&source)?;
            for file in embedded(&text, &source, package.directory(), &include)? {
                let has = listed.iter().any(|entry| file.starts_with(entry))
                    || linked.iter().any(|p| copied(p.directory(), &file));
                if !has {
                    let name = |path: &Path| {
                        disk::relative(path, root).unwrap_or_else(|| path.display().to_string())
                    };
                    missing.insert(format!("{} (in {})", name(&file), name(&source)));
                }
            }
        }
    }
    println!(
        "sdk: {} packages a game links, {} embedded files left out",
        linked.len(),
        missing.len()
    );
    for file in &missing {
        println!("error: {file}");
    }
    if !missing.is_empty() {
        println!("List them in the root Cargo.toml, [workspace.metadata.pulsar] sdk-files: without them no game compiles (.agents/GAME_BUILD.md, \"Known problems\").");
    }
    Ok(missing.is_empty())
}

#[cfg(test)]
mod tests;
