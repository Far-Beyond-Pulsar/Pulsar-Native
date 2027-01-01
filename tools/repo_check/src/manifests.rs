//! Every crate takes its lints and its dependencies' versions from the workspace.
//!
//! A crate may state its own version of a dependency when it needs another one than the workspace
//! lists, or needs the default features off (Cargo cannot turn those off on an inherited one).
//! Repositories with a workspace of their own, test fixtures and vendored crates are left alone.

use std::path::Path;

use toml::{Table, Value};

use crate::{disk, metadata, Result};

const SKIPPED: [&str; 3] = ["/fixtures/", "crates/third-party/", "tools/workspace_hack/"];
const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// The part of a version that has to agree for two requirements to share one crate.
fn compatible(version: &str) -> &str {
    let version = version.trim_start_matches(['=', '^', '~', ' ']);
    let mut dots = version.match_indices('.').map(|(at, _)| at);
    let end = match version.starts_with("0.") {
        true => dots.nth(1),
        false => dots.next(),
    };
    &version[..end.unwrap_or(version.len())]
}

fn version(dependency: &Value) -> Option<&str> {
    dependency
        .as_str()
        .or_else(|| dependency.get("version")?.as_str())
}

/// Whether `dependency`, called `name`, should come from the `shared` ones instead.
fn should_inherit(name: &str, dependency: &Value, shared: &Table) -> bool {
    let field = |key| dependency.get(key);
    let own_source = version(dependency).is_some() || field("git").is_some();
    if !own_source || field("default-features") == Some(&Value::Boolean(false)) {
        return false;
    }
    match (version(dependency), shared.get(name).and_then(version)) {
        (Some(own), Some(listed)) => compatible(own) == compatible(listed),
        _ => true,
    }
}

/// What is wrong with one crate's manifest.
fn problems(manifest: &Table, shared: &Table) -> Vec<String> {
    let mut found = Vec::new();
    let inherits = |table: Option<&Value>| {
        table.and_then(|t| t.get("workspace")) == Some(&Value::Boolean(true))
    };
    if !inherits(manifest.get("lints")) {
        found.push("add `[lints]` with `workspace = true`".into());
    }
    let targets = manifest.get("target").and_then(Value::as_table);
    let targets = targets.into_iter().flat_map(Table::values);
    for table in targets.filter_map(Value::as_table).chain([manifest]) {
        for (name, dependency) in KINDS
            .iter()
            .filter_map(|kind| table.get(*kind)?.as_table())
            .flatten()
        {
            if should_inherit(name, dependency, shared) {
                found.push(format!("`{name}` should be `{{ workspace = true }}`"));
            }
        }
    }
    found
}

/// Whether a directory between `manifest` and `root` holds a workspace of its own.
fn standalone(manifest: &Path, root: &Path) -> Result<bool> {
    for directory in manifest.ancestors().skip(1).take_while(|d| *d != root) {
        let path = directory.join("Cargo.toml");
        if disk::is_file(&path)
            && disk::read(&path)?
                .lines()
                .any(|l| l.starts_with("[workspace"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn run(root: &Path) -> Result<bool> {
    let workspace: Table = toml::from_str(&disk::read(&root.join("Cargo.toml"))?)?;
    let shared = workspace["workspace"]["dependencies"]
        .as_table()
        .ok_or("Cargo.toml lists no workspace dependencies")?;
    let (mut checked, mut errors) = (0, 0);
    let members = metadata::members(root)?;
    for package in &members.packages {
        let manifest = &package.manifest_path;
        let name = disk::relative(manifest, &members.workspace_root).unwrap_or_default();
        if SKIPPED.iter().any(|s| name.contains(s))
            || standalone(manifest, &members.workspace_root)?
        {
            continue;
        }
        checked += 1;
        let table = toml::from_str(&disk::read(manifest)?).map_err(|e| format!("{name}: {e}"))?;
        for problem in problems(&table, shared) {
            println!("{name}: {problem}");
            errors += 1;
        }
    }
    println!("manifests: {checked} crates, {errors} errors");
    Ok(errors == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(manifest: &str) -> Vec<String> {
        let shared = toml::toml! {
            half = "2.4"
            rand = "0.10"
        };
        problems(&toml::from_str(manifest).expect("valid"), &shared)
    }

    #[test]
    fn versions_and_lints_come_from_the_workspace() {
        assert_eq!(found("dependencies.half = '2'").len(), 2);
        let lints = "lints.workspace = true\n";
        for own in ["half = '=2.1'", "new = '1'", "new = { git = 'x' }"] {
            assert_eq!(found(&format!("{lints}[dependencies]\n{own}")).len(), 1);
            assert_eq!(
                found(&format!(
                    "{lints}[target.'cfg(unix)'.dev-dependencies]\n{own}"
                ))
                .len(),
                1
            );
        }
    }

    #[test]
    fn a_crate_may_need_something_else() {
        for own in [
            "half = { workspace = true }",
            "half = { version = '2', default-features = false }",
            "rand = '0.8'",
            "near = { path = '../near' }",
        ] {
            let manifest = format!("lints.workspace = true\n[dependencies]\n{own}");
            assert!(found(&manifest).is_empty(), "{own}");
        }
    }
}
