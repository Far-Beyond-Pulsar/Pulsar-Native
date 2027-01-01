//! The SDK gate: a packaged game has every file its crates embed.
//!
//! A game is built from a copy of the crates it links (`pulsar_project::sdk`), which holds each
//! package's own directory and what the root `Cargo.toml` lists under `[workspace.metadata.pulsar]
//! sdk-files`. A file embedded (`include_str!`, `include_bytes!`, `include!`) from elsewhere
//! compiles in this checkout and fails in every game, so this reads the sources of the packages a
//! game links and fails when one embeds a file that is in neither.
//!
//! Which packages those are follows Cargo's features over `cargo metadata --no-deps`, from the
//! game's crate and the installed plugins that are not `editor_only`, into the workspaces they
//! depend on (Helio): nothing is fetched. What a game does not build is not read: tests, benches, examples, and the items and
//! modules of a feature that is off in a game (`#[cfg(feature = "editor")]`).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use regex::Regex;

use crate::metadata::{Dependency, Package};
use crate::{code, disk, metadata, Result};

/// The crates a game's build starts from, beside the installed plugins' (`SdkIndex::build`).
const GAME: &[&str] = &["pulsar_game", "scenedb_impl", "profiling_impl"];
/// The package whose dependencies are the installed plugins.
const INSTALLED: &str = "installed_plugins";
const DEFAULT: &str = "default";

/// Directories of a package that the SDK leaves out (`pulsar_project::sdk`).
const LEFT_OUT: &[&str] = &["target", "tests", "benches", "examples", "regression"];
/// The files that the SDK leaves out of a package's `docs/`.
const PICTURES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "mp4"];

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

/// The packages of the workspace in `root`, then those of the other workspaces its packages depend
/// on by path.
fn local_packages(root: &Path) -> Result<Vec<Package>> {
    let mut packages = metadata::members(root)?.packages;
    let mut seen: BTreeSet<PathBuf> = packages.iter().map(|p| p.directory().into()).collect();
    let mut next = 0;
    while next < packages.len() {
        let paths = packages[next]
            .dependencies
            .iter()
            .filter_map(|d| d.path.clone());
        for path in Vec::from_iter(paths) {
            if !seen.contains(&path) && disk::exists(&path.join("Cargo.toml")) {
                let others = metadata::members(&path)?.packages;
                packages.extend(
                    others
                        .into_iter()
                        .filter(|p| seen.insert(p.directory().into())),
                );
                // A package its workspace does not list is not asked for again.
                seen.insert(path);
            }
        }
        next += 1;
    }
    Ok(packages)
}

/// `packages` by name. Of two with one name, the first: a workspace's own come before another's.
fn by_name(packages: &[Package]) -> BTreeMap<&str, &Package> {
    let mut by_name = BTreeMap::new();
    for package in packages {
        by_name.entry(package.name.as_str()).or_insert(package);
    }
    by_name
}

/// The packages a game links. Cargo's rules, with one feature set a package.
fn linked<'a>(by_name: &BTreeMap<&'a str, &'a Package>, roots: &[&'a str]) -> Linked<'a> {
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

/// A source file of a package, and what of it a game does not build.
struct Source {
    file: PathBuf,
    text: String,
    /// Comments and literals blanked.
    code: String,
    off: Vec<Range<usize>>,
}

struct Patterns {
    include: Regex,
    /// The text before the feature's name in `#[cfg(feature = "..")]`.
    feature: Regex,
    module: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            include: Regex::new(r"\binclude(?:_str|_bytes)?!\s*\(")?,
            feature: Regex::new(r"#\s*!?\s*\[\s*cfg\s*\(\s*(?:all\s*\(\s*)?feature\s*=\s*$")?,
            module: Regex::new(r"\bmod\s+(\w+)\s*$")?,
        })
    }
}

impl Source {
    fn of(file: PathBuf, text: String, on: &BTreeSet<&str>, patterns: &Patterns) -> Result<Self> {
        let code = code::code_of(&text);
        let mut off = code::test_items(&code)?;
        for (at, name) in code::strings(&text) {
            let line = code[..at].rfind('#').unwrap_or(at);
            if on.contains(name) || !patterns.feature.is_match(&code[line..at]) {
                continue;
            }
            let inner = code[line + 1..].trim_start().starts_with('!');
            off.push(if inner {
                0..code.len()
            } else {
                line..code::attributed_end(&code, line)
            });
        }
        Ok(Self {
            file,
            text,
            code,
            off,
        })
    }

    /// The modules in files of their own that a game does not build, each as the path of its file
    /// without `.rs`, which is also its directory.
    fn modules_off<'a>(&'a self, patterns: &'a Patterns) -> impl Iterator<Item = PathBuf> + 'a {
        let stem = self.file.file_stem().unwrap_or_default();
        let directory = if ["lib", "main", "mod"].iter().any(|root| stem == *root) {
            self.file.with_file_name("")
        } else {
            self.file.with_extension("")
        };
        self.off
            .iter()
            .filter_map(|item| patterns.module.captures(&self.code[item.clone()]))
            .map(move |module| directory.join(&module[1]))
    }

    /// The files it embeds, for the package at `package`. A path that is only partly spelled out
    /// (`concat!` in a macro) counts as the directory it starts with, one that starts with
    /// something else (`OUT_DIR`) not at all.
    fn embedded(&self, package: &Path, patterns: &Patterns) -> Vec<PathBuf> {
        let Self {
            file, text, code, ..
        } = self;
        let strings: Vec<_> = code::strings(text).collect();
        let mut found = Vec::new();
        for call in patterns.include.find_iter(code) {
            if self.off.iter().any(|item| item.contains(&call.start())) {
                continue;
            }
            let arguments = call.end() - 1..code::group_end(code, call.end() - 1);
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
        found
    }
}

/// Whether the SDK's copy of the package at `directory` has `file`.
/// `left_out` is the root manifest's `sdk-left-out`.
fn copied(directory: &Path, file: &Path, left_out: &[PathBuf]) -> bool {
    file.strip_prefix(directory).is_ok_and(|inside| {
        let first = inside.iter().next().unwrap_or_default();
        let picture = first == "docs"
            && inside.extension().is_some_and(|extension| {
                PICTURES.iter().any(|p| extension.eq_ignore_ascii_case(p))
            });
        !LEFT_OUT.iter().any(|left_out| first == *left_out)
            && !picture
            && !left_out.iter().any(|entry| file.starts_with(entry))
    })
}

/// Whether a plugin's descriptor says that it is an editor tool: a game never links it.
fn editor_only(descriptor: &str) -> Result<bool> {
    let descriptor: toml::Table = toml::from_str(descriptor)?;
    Ok(descriptor.get("editor_only").and_then(toml::Value::as_bool) == Some(true))
}

/// The paths of the root manifest's `[workspace.metadata.pulsar] <key>`.
fn listed_paths(root: &Path, key: &str) -> Result<Vec<PathBuf>> {
    let manifest: toml::Table = toml::from_str(&disk::read(&root.join("Cargo.toml"))?)?;
    let listed = ["workspace", "metadata", "pulsar"]
        .iter()
        .try_fold(&manifest, |table, key| table.get(*key)?.as_table())
        .and_then(|pulsar| pulsar.get(key)?.as_array())
        .ok_or_else(|| format!("the root Cargo.toml has no [workspace.metadata.pulsar] {key}"))?;
    Ok(listed
        .iter()
        .filter_map(|file| file.as_str())
        .map(|file| resolved(&root.join(file)))
        .collect())
}

/// The sources of `package` that a game builds with the features `on`. `others` are packages too,
/// some inside this one.
fn sources(
    package: &Package,
    on: &BTreeSet<&str>,
    others: &BTreeSet<&Path>,
    patterns: &Patterns,
) -> Result<Vec<Source>> {
    let top = package.directory();
    let enter = |d: &Path| {
        let name = d.file_name().unwrap_or_default().to_string_lossy();
        // What `sdk-left-out` names is still read: a source there would be missed.
        !name.starts_with('.') && copied(top, d, &[]) && !others.contains(d)
    };
    let mut sources = (disk::files(top, &enter)?.into_iter())
        .filter(|file| file.extension().is_some_and(|e| e == "rs"))
        .map(|file| {
            let text = disk::read(&file)?;
            Source::of(file, text, on, patterns)
        })
        .collect::<Result<Vec<_>>>()?;
    let off: Vec<PathBuf> = (sources.iter())
        .flat_map(|source| source.modules_off(patterns))
        .collect();
    sources.retain(|source| {
        let module = source.file.with_extension("");
        !off.iter().any(|off| module.starts_with(off))
    });
    Ok(sources)
}

pub fn run(root: &Path) -> Result<bool> {
    let packages = local_packages(root)?;
    let by_name = by_name(&packages);
    let installed = by_name
        .get(INSTALLED)
        .ok_or_else(|| format!("no `{INSTALLED}` package: not an engine checkout"))?;
    let plugins = installed.dependencies.iter().filter(|d| d.kind.is_none());
    let mut roots = GAME.to_vec();
    for plugin in plugins {
        let descriptor = by_name
            .get(plugin.name.as_str())
            .map(|package| package.directory().join("pulsar-plugin.toml"))
            .filter(|file| disk::exists(file));
        let tool = match descriptor {
            Some(file) => editor_only(&disk::read(&file)?)?,
            None => false,
        };
        if !tool {
            roots.push(&plugin.name);
        }
    }

    let linked: Vec<(&Package, BTreeSet<&str>)> = linked(&by_name, &roots)
        .into_iter()
        .filter_map(|(name, on)| Some((*by_name.get(name)?, on)))
        .collect();
    let directories = packages.iter().map(Package::directory).collect();
    let listed = listed_paths(root, "sdk-files")?;
    let left_out = listed_paths(root, "sdk-left-out")?;
    let patterns = Patterns::new()?;
    let mut missing = BTreeSet::new();
    for (package, on) in &linked {
        for source in sources(package, on, &directories, &patterns)? {
            for file in source.embedded(package.directory(), &patterns) {
                let has = listed.iter().any(|entry| file.starts_with(entry))
                    || linked
                        .iter()
                        .any(|(p, _)| copied(p.directory(), &file, &left_out));
                if !has {
                    let name = |path: &Path| {
                        disk::relative(path, root).unwrap_or_else(|| path.display().to_string())
                    };
                    missing.insert(format!("{} (in {})", name(&file), name(&source.file)));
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
        println!("List them in the root Cargo.toml, [workspace.metadata.pulsar] sdk-files, or take them off sdk-left-out: without them no game compiles (docs/public/docs/engine-dev/building/game-build.md, \"Known problems\").");
    }
    Ok(missing.is_empty())
}

#[cfg(test)]
mod tests;
