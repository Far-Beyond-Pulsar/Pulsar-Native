//! rustfmt over Pulsar-Native's own crates.
//!
//! `cargo fmt --all` also formats every path dependency, and most of those live in submodules
//! (Helio, WGPUI, the plugins): separate repositories with their own CI and their own formatting.
//! This checks the workspace members that are not inside a submodule. `--plugins` checks the
//! crates under `plugins/vendor` instead, which a plugin's own CI rustfmt-checks.

use std::path::Path;
use std::process::Command;

use crate::{disk, metadata, Result};

/// Packages per `cargo fmt` call: every plugin package at once is longer than a Windows command line.
const BATCH: usize = 80;

/// The paths of the gitlinks in `git ls-files --stage` output, each with a trailing slash.
fn submodules(staged: &str) -> Vec<String> {
    staged
        .lines()
        .filter(|line| line.starts_with("160000 "))
        .filter_map(|line| line.split_once('\t'))
        .map(|(_, path)| format!("{path}/"))
        .collect()
}

/// Whether the crate whose manifest is at `manifest` (relative to the root) is checked.
fn checked(manifest: &str, submodules: &[String], plugins: bool) -> bool {
    if plugins {
        manifest.starts_with("plugins/vendor/")
    } else {
        !submodules.iter().any(|s| manifest.starts_with(s.as_str()))
    }
}

fn staged_files(root: &Path) -> Result<String> {
    let output = Command::new("git")
        .args(["-c", "core.quotePath=false", "ls-files", "--stage"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git is needed to tell submodules apart: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn rustfmt(root: &Path, selection: &[&str], fix: bool) -> Result<bool> {
    let mut command = Command::new(env!("CARGO"));
    command.arg("fmt").args(selection).current_dir(root);
    if !fix {
        command.args(["--", "--check"]);
    }
    Ok(command.status()?.success())
}

pub fn run(root: &Path, fix: bool, plugins: bool) -> Result<bool> {
    let workspace = metadata::members(root)?;
    let submodules = submodules(&staged_files(root)?);
    let names: Vec<&str> = workspace
        .packages
        .iter()
        .filter(|p| {
            disk::relative(&p.manifest_path, &workspace.workspace_root)
                .is_some_and(|m| checked(&m, &submodules, plugins))
        })
        .map(|p| p.name.as_str())
        .collect();
    // An empty package list would make cargo fmt fall back to the default members.
    if names.is_empty() {
        return Err("no packages to check: is this the repository root?".into());
    }
    let what = if plugins { "plugin" } else { "Pulsar-Native" };
    println!("rustfmt: {} {what} packages", names.len());
    let mut passed = true;
    for batch in names.chunks(BATCH) {
        let selection: Vec<&str> = batch.iter().flat_map(|name| ["-p", name]).collect();
        passed &= rustfmt(root, &selection, fix)?;
    }
    // This tool is a workspace of its own, so no package list above holds it.
    let own = "tools/repo_check/Cargo.toml";
    if !plugins && disk::exists(&root.join(own)) {
        passed &= rustfmt(root, &["--manifest-path", own], fix)?;
    }
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gitlinks_are_submodules() {
        let staged = "100644 aa 0\tCargo.toml\n160000 bb 0\tplugins/vendor/meshes\n";
        assert_eq!(submodules(staged), ["plugins/vendor/meshes/"]);
    }

    #[test]
    fn submodule_crates_are_left_to_their_repositories() {
        let subs = ["plugins/vendor/meshes/".to_owned()];
        assert!(checked("crates/core/engine/Cargo.toml", &subs, false));
        assert!(checked("plugins/vendor/meshes_x/Cargo.toml", &subs, false));
        assert!(!checked(
            "plugins/vendor/meshes/api/Cargo.toml",
            &subs,
            false
        ));
        assert!(checked("plugins/vendor/meshes/api/Cargo.toml", &subs, true));
        assert!(!checked("crates/core/engine/Cargo.toml", &subs, true));
    }
}
