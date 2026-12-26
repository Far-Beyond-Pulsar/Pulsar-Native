//! The plugin gate: a plugin uses another only through what the other offers, and pays nothing
//! for it in every frame.
//!
//! Reads the plugins' descriptors (`plugins/vendor/*/pulsar-plugin.toml`), `cargo metadata` and
//! the plugins' sources, and fails when:
//! - `link`: a crate of a plugin depends on a crate of another that is no member of an `api`
//!   contract, or of one its plugin does not require;
//! - `class`: a plugin names a component class of another in a string without requiring the
//!   contract that offers it. A class in no `class` contract is not offered;
//! - `by-name`: code that runs in a game reads or writes components by name, through JSON. In a
//!   frame a component is used through its owner's `component_api!`; what happens once (placing,
//!   loading) may be by name;
//! - `api`: a `component_api!` is for a class of another plugin.
//!
//! What stands in `architecture/plugin-access-allowed.txt`, with a reason, passes; an entry that
//! allows nothing any more is an error, so the list only shrinks. Tests, benches and examples are
//! not read, nor, for `by-name`, editors.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::Deserialize;

use crate::{code, disk, metadata, Result};

const VENDOR: &str = "plugins/vendor";
const ALLOWED: &str = "architecture/plugin-access-allowed.txt";

/// Directories of a plugin that hold none of what it is made of.
const NOT_READ: &[&str] = &[
    "target",
    "node_modules",
    "tests",
    "benches",
    "examples",
    "fixtures",
    "web-demos",
    "android-demos",
];

#[derive(Deserialize)]
struct Descriptor {
    id: String,
    #[serde(default)]
    provides: Vec<Contract>,
    #[serde(default)]
    requires: Vec<Required>,
}

#[derive(Deserialize)]
struct Contract {
    id: String,
    kind: String,
    #[serde(default)]
    members: Vec<String>,
}

#[derive(Deserialize)]
struct Required {
    id: String,
}

/// An installed plugin.
struct Plugin {
    directory: PathBuf,
    descriptor: Descriptor,
}

impl Plugin {
    fn requires(&self, contract: &str) -> bool {
        self.descriptor.requires.iter().any(|r| r.id == contract)
    }

    /// Its contract of `kind` with `member`.
    fn contract(&self, kind: &str, member: &str) -> Option<&Contract> {
        let mut provided = self.descriptor.provides.iter();
        provided.find(|c| c.kind == kind && c.members.iter().any(|m| m == member))
    }
}

/// Something a plugin does that it should not: `rule | what`, as the list spells it, and where or
/// why.
type Findings = BTreeMap<String, String>;

struct Patterns {
    /// A class of the engine's component registry, where it is defined.
    defines: Regex,
    by_name: Regex,
    api: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            defines: Regex::new(
                r"#\[(?:\w+::)*(?:register_)?world_component(?:\([^)]*\))?\]\s*impl\s+(\w+)",
            )?,
            by_name: Regex::new(
                r"\b(?:[gs]et_component_property(?:_boxed)?|(?:invoke|call)_component_method|instance_engine_class|get_world_component_as_engine_class(?:_mut)?)\s*\(",
            )?,
            api: Regex::new(r"\bcomponent_api!")?,
        })
    }
}

/// A source file of a plugin, without its tests.
struct Source {
    path: String,
    /// Comments and literals blanked.
    code: String,
    /// Where they are, and what they say.
    strings: Vec<(usize, String)>,
    /// It is an editor's: no game runs it.
    editor: bool,
}

impl Source {
    fn of(path: String, text: &str) -> Result<Self> {
        let mut code = code::code_of(text);
        let tests = code::test_items(&code)?;
        let strings = code::strings(text)
            .filter(|(at, _)| !tests.iter().any(|t| t.contains(at)))
            .map(|(at, string)| (at, string.to_owned()))
            .collect();
        for test in tests.into_iter().rev() {
            let lines = code[test.clone()].matches('\n').count();
            let blank = " ".repeat(test.len() - lines) + &"\n".repeat(lines);
            code.replace_range(test, &blank);
        }
        let editor = path.split('/').any(|part| part == "editor");
        Ok(Self {
            path,
            code,
            strings,
            editor,
        })
    }
}

fn plugins(root: &Path) -> Result<Vec<Plugin>> {
    let vendor = root.join(VENDOR);
    let depth = vendor.components().count() + 1;
    let descriptors = disk::files(&vendor, &|d| d.components().count() <= depth)?;
    (descriptors.into_iter())
        .filter(|file| file.file_name().is_some_and(|n| n == "pulsar-plugin.toml"))
        .map(|file| {
            let descriptor = toml::from_str(&disk::read(&file)?)
                .map_err(|e| format!("{}: {e}", file.display()))?;
            let directory = file.parent().unwrap_or(root).to_path_buf();
            Ok(Plugin {
                directory,
                descriptor,
            })
        })
        .collect()
}

fn sources(root: &Path, plugin: &Plugin) -> Result<Vec<Source>> {
    let enter = |d: &Path| {
        let name = d.file_name().unwrap_or_default().to_string_lossy();
        !name.starts_with('.') && !NOT_READ.contains(&name.as_ref())
    };
    (disk::files(&plugin.directory, &enter)?.iter())
        .filter(|file| file.extension().is_some_and(|e| e == "rs"))
        // `mod tests;` of a `#[cfg(test)]` module.
        .filter(|file| {
            !file
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().ends_with("tests"))
        })
        .map(|file| {
            Source::of(
                disk::relative(file, root).unwrap_or_default(),
                &disk::read(file)?,
            )
        })
        .collect()
}

/// `link`: who depends on what of another plugin.
fn links(plugins: &[Plugin], packages: &[metadata::Package], found: &mut Findings) {
    let owner = |package: &metadata::Package| {
        let of = |plugin: &&Plugin| package.directory().starts_with(&plugin.directory);
        plugins.iter().find(of)
    };
    let owners: BTreeMap<&str, &Plugin> = packages
        .iter()
        .filter_map(|package| Some((package.name.as_str(), owner(package)?)))
        .collect();
    for package in packages {
        let Some(user) = owner(package) else { continue };
        let inside = package.directory().strip_prefix(&user.directory);
        let part = |d: &Path| d.iter().any(|p| NOT_READ.iter().any(|not| p == *not));
        if inside.is_ok_and(part) {
            continue;
        }
        let used = package.dependencies.iter().filter(|d| d.kind.is_none());
        for name in used.map(|d| d.name.as_str()) {
            let Some(provider) = owners.get(name) else {
                continue;
            };
            let (user, other) = (&user.descriptor, &provider.descriptor.id);
            if user.id == *other {
                continue;
            }
            let why = match provider.contract("api", name) {
                Some(api) if user.requires.iter().any(|r| r.id == api.id) => continue,
                Some(api) => format!("{} does not require {}", user.id, api.id),
                None => format!("{name} is in no `api` contract of {other}"),
            };
            found.insert(format!("link | {} -> {name}", package.name), why);
        }
    }
}

/// `class` and `api`: the classes a plugin names. `classes` says whose each is.
fn names(
    plugins: &[Plugin],
    user: &Plugin,
    source: &Source,
    patterns: &Patterns,
    classes: &BTreeMap<String, usize>,
    found: &mut Findings,
) {
    let Source { path, code, .. } = source;
    let apis: Vec<_> = (patterns.api.find_iter(code))
        .map(|at| at.start()..code::group_end(code, at.end()))
        .collect();
    for (at, string) in &source.strings {
        let Some(&provider) = classes.get(string) else {
            continue;
        };
        let provider = &plugins[provider];
        let other = &provider.descriptor.id;
        if user.descriptor.id == *other {
            continue;
        }
        if apis.iter().any(|api| api.contains(at)) {
            let why = format!("{string} is {other}'s: its own api crate says what others may use");
            found.insert(format!("api | {path} -> {string}"), why);
            continue;
        }
        let why = match provider.contract("class", string) {
            Some(contract) if user.requires(&contract.id) => continue,
            Some(contract) => format!("{} does not require {}", user.descriptor.id, contract.id),
            None => format!("{string} is in no `class` contract of {other}"),
        };
        found.insert(format!("class | {} -> {string}", user.descriptor.id), why);
    }
}

fn findings(root: &Path) -> Result<Findings> {
    let plugins = plugins(root)?;
    let patterns = Patterns::new()?;
    let mut found = Findings::new();
    links(&plugins, &metadata::members(root)?.packages, &mut found);
    let sources: Vec<Vec<Source>> = plugins
        .iter()
        .map(|plugin| sources(root, plugin))
        .collect::<Result<_>>()?;
    let mut classes = BTreeMap::new();
    for (plugin, sources) in sources.iter().enumerate() {
        for source in sources {
            let defined = patterns.defines.captures_iter(&source.code);
            classes.extend(defined.map(|class| (class[1].to_owned(), plugin)));
        }
    }
    for (plugin, sources) in plugins.iter().zip(&sources) {
        for source in sources {
            names(&plugins, plugin, source, &patterns, &classes, &mut found);
            let calls = patterns.by_name.find_iter(&source.code);
            let line = |at: usize| source.code[..at].matches('\n').count() + 1;
            let lines: Vec<_> = calls.map(|call| line(call.start()).to_string()).collect();
            if !lines.is_empty() && !source.editor {
                let lines = Vec::from_iter(lines).join(", ");
                found.insert(
                    format!("by-name | {}", source.path),
                    format!("line {lines}"),
                );
            }
        }
    }
    Ok(found)
}

/// The findings that are not allowed, and what is wrong with the list.
fn judge(found: &Findings, allowed: &str) -> Vec<String> {
    let (mut errors, mut listed) = (Vec::new(), BTreeSet::new());
    for (n, line) in allowed.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.splitn(3, '|').map(str::trim);
        let mut field = || fields.next().unwrap_or_default();
        let (rule, what, reason) = (field(), field(), field());
        let entry = format!("{rule} | {what}");
        if reason.is_empty() {
            errors.push(format!("{ALLOWED}:{}: no reason", n + 1));
        }
        if !found.contains_key(&entry) {
            errors.push(format!("{ALLOWED}:{}: `{entry}` is gone: remove it", n + 1));
        }
        if !listed.insert(entry) {
            errors.push(format!("{ALLOWED}:{}: listed twice", n + 1));
        }
    }
    let new = found.iter().filter(|(what, _)| !listed.contains(*what));
    errors.extend(new.map(|(what, why)| format!("{what}: {why}")));
    errors
}

pub fn run(root: &Path) -> Result<bool> {
    let found = findings(root)?;
    let errors = judge(&found, &disk::read(&root.join(ALLOWED))?);
    println!(
        "plugins: {} ways around another's api, {} errors",
        found.len(),
        errors.len()
    );
    for error in &errors {
        println!("error: {error}");
    }
    if !errors.is_empty() {
        println!("How a plugin uses another: docs/public/docs/engine-dev/foundations/plugin-system.md, \"Using another plugin\".");
    }
    Ok(errors.is_empty())
}

#[cfg(test)]
mod tests;
