//! What every build of the workspace's programs carries beside its own
//! packages: the implementation libraries behind the shared APIs, the
//! package that pins the shared libraries' features, and the features that
//! make each implementation match its API for that package selection.
//!
//! The plugin builder builds the editor and the plugin libraries with it; a
//! tool that builds other programs (the render regression suite's cases)
//! asks [`implementation_arguments`] for the same selection, so the list and
//! the mirroring rule have one owner.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The implementation libraries behind a shared library's public API (loaded by it at run time, linked by
/// nothing). Built in the same invocation as the programs that load them, and installed beside the shared
/// libraries.
pub const IMPLEMENTATION_LIBRARIES: &[&str] = &["scenedb_impl", "profiling_impl"];

/// The package that pins the feature set of the shared libraries: part of every build.
pub const FEATURE_PIN: &str = "pulsar_workspace_hack";

/// The editor's package, built with the libraries.
pub const EDITOR_PACKAGE: &str = "pulsar_engine";

/// The shared UI and renderer libraries (each in its owner repository): the editor and every plugin library link
/// them dynamically, so they ship beside the editor executable, not in `plugins/editor`.
pub const SHARED_LIBRARIES: &[&str] = &[
    "wgpui_dylib",
    "ui_dylib",
    "profiling_api",
    "reflection_dylib",
    "scenedb_api",
    "helio_dylib",
];

/// An implementation library's features mirror its API's, and it does not compile when they differ. Each entry:
/// the implementation, its API, and the features it mirrors; the build enables on the implementation exactly the
/// ones this package selection gives the API.
const MIRRORED_FEATURES: &[(&str, &str, &[&str])] = &[(
    "scenedb_impl",
    "scenedb_api",
    &["reflection", "gpu", "telemetry"],
)];

/// The repository root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// A cargo command run from the repository root.
pub fn cargo() -> Command {
    let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    command.current_dir(repo_root());
    command
}

/// What `cargo tree` resolves for a build of `selection` with `features`, one `{p}|{f}` line per package.
/// Cargo refuses a `-p` package outside the workspace (`helio_dylib`) that nothing else selected depends on.
/// `dev` as in [`mirrored_features`].
fn feature_tree(selection: &[&str], features: &[String], dev: bool) -> Result<String> {
    let mut command = cargo();
    let edges = if dev {
        "normal,build,dev"
    } else {
        "normal,build"
    };
    command.args([
        "tree", "--edges", edges, "--prefix", "none", "--format", "{p}|{f}",
        // The lines are parsed, so no colour even where `CARGO_TERM_COLOR` asks for it.
        "--color", "never",
    ]);
    for package in selection {
        command.args(["-p", package]);
    }
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    let output = command.stderr(Stdio::inherit()).output()?;
    if !output.status.success() {
        return Err(format!("cargo tree could not resolve {}", selection.join(", ")).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The packages inside the shared libraries that a build of the project plugins `roots`, without the editor,
/// would resolve with other features than the editor's build. Such a build would rewrite the shared libraries
/// beside a running editor, and its plugin libraries would not load in it.
///
/// The editor's side is the editor with every installed plugin linked, which `tools/workspace_hack` pins the
/// shared libraries to, whether the editor links its plugins or loads them.
pub fn shared_features_changed(roots: &[&str]) -> Result<Vec<String>> {
    let mut libraries: Vec<&str> = SHARED_LIBRARIES.to_vec();
    libraries.extend(IMPLEMENTATION_LIBRARIES);
    libraries.push(FEATURE_PIN);

    let mut build: Vec<&str> = libraries.clone();
    build.extend(roots);
    let mut build_features: Vec<String> = roots.iter().map(|root| format!("{root}/dll")).collect();
    let mirrored = mirrored_features(&build, &build_features, false)?;
    build_features.extend(mirrored.iter().cloned());

    // With the editor selected: without it (or a plugin) nothing reaches `helio_dylib`.
    let mut editor: Vec<&str> = vec![EDITOR_PACKAGE];
    editor.extend(&libraries);
    let mut editor_features = vec![format!("{EDITOR_PACKAGE}/link-plugins")];
    editor_features.extend(mirrored);

    let pinned = feature_tree(&[FEATURE_PIN], &[], false)?;
    let pinned: BTreeSet<&str> = pinned
        .lines()
        .filter_map(|line| line.split_once('|'))
        .map(|(package, _)| package)
        .collect();
    let changed = changed_features(
        &feature_tree(&editor, &editor_features, false)?,
        &feature_tree(&build, &build_features, false)?,
    );
    Ok(changed
        .into_iter()
        .filter(|package| {
            let name = package.split(' ').next().unwrap_or_default();
            pinned.contains(package.as_str()) || SHARED_LIBRARIES.contains(&name)
        })
        .collect())
}

/// The implementation features (`MIRRORED_FEATURES`) that give each implementation the set its API resolves to
/// for this package selection, as `package/feature`. `dev`: the build has a target that takes its packages'
/// dev-dependencies (an example, a test), which then count in the resolution.
pub fn mirrored_features(
    selection: &[&str],
    features: &[String],
    dev: bool,
) -> Result<Vec<String>> {
    let tree = feature_tree(selection, features, dev)?;
    let mut mirrored = Vec::new();
    for (implementation, api, names) in MIRRORED_FEATURES {
        let line = tree
            .lines()
            .find(|line| line.split(' ').next() == Some(api))
            .ok_or_else(|| format!("{api} is not in the build"))?;
        let resolved = line.rsplit('|').next().unwrap_or_default();
        let resolved: Vec<&str> = resolved.trim_end_matches(" (*)").split(',').collect();
        for name in names.iter().filter(|name| resolved.contains(name)) {
            mirrored.push(format!("{implementation}/{name}"));
        }
    }
    Ok(mirrored)
}

/// The cargo arguments a build of `packages` adds so the programs it builds find implementation libraries built
/// for them: the implementation libraries and the feature pin as packages, and the mirrored features. `dev` as
/// in [`mirrored_features`]. A build with target filters (`--bin`, `--example`) also needs `--lib`, or the
/// implementation libraries, which no target depends on, are not built.
pub fn implementation_arguments(packages: &[&str], dev: bool) -> Result<Vec<String>> {
    let mut selection: Vec<&str> = packages.to_vec();
    selection.extend(IMPLEMENTATION_LIBRARIES);
    selection.push(FEATURE_PIN);
    let mut arguments = Vec::new();
    for package in IMPLEMENTATION_LIBRARIES.iter().chain([&FEATURE_PIN]) {
        arguments.push("-p".to_owned());
        arguments.push((*package).to_owned());
    }
    let features = mirrored_features(&selection, &[], dev)?;
    if !features.is_empty() {
        arguments.push("--features".to_owned());
        arguments.push(features.join(","));
    }
    Ok(arguments)
}

/// Marks a line of the workspace manifest that lists a project's plugin for
/// the duration of one build (`--plugin-dir`).
pub const MEMBER_MARKER: &str = "# pulsar: project plugin (temporary)";

/// Where the folders of project plugins are copied for a build, under the
/// repository root (gitignored).
pub const STAGE_DIR: &str = "plugins/.project";

/// The workspace manifest with `members` (folders under the repository root)
/// listed first in `[workspace] members`, each line marked for
/// [`strip_members`]. `None` when the manifest has no `members = [` line.
pub fn splice_members(manifest: &str, members: &[String]) -> Option<String> {
    let newline = if manifest.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::new();
    let mut spliced = false;
    for line in manifest.split_inclusive('\n') {
        out.push_str(line);
        if !spliced && line.trim_end() == "members = [" {
            for member in members {
                let _ = write!(out, "    \"{member}\", {MEMBER_MARKER}{newline}");
            }
            spliced = true;
        }
    }
    spliced.then_some(out)
}

/// The workspace manifest without the lines [`splice_members`] added, also
/// those a build that was killed left behind.
pub fn strip_members(manifest: &str) -> String {
    manifest
        .split_inclusive('\n')
        .filter(|line| !line.trim_end().ends_with(MEMBER_MARKER))
        .collect()
}

/// The packages of `baseline` whose features `with` changes or that `with` lacks,
/// from two `cargo tree --prefix none --format {p}|{f}` outputs.
pub fn changed_features(baseline: &str, with: &str) -> Vec<String> {
    let parse = |tree: &str| {
        let mut packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for line in tree.lines() {
            let line = line.trim_end().trim_end_matches(" (*)");
            if let Some((package, features)) = line.rsplit_once('|') {
                packages.entry(package.to_owned()).or_default().extend(
                    features
                        .split(',')
                        .filter(|feature| !feature.is_empty())
                        .map(str::to_owned),
                );
            }
        }
        packages
    };
    let with = parse(with);
    parse(baseline)
        .into_iter()
        .filter(|(package, features)| with.get(package) != Some(features))
        .map(|(package, _)| package)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_plugin_is_a_member_only_until_it_is_stripped() {
        for newline in ["\n", "\r\n"] {
            let manifest = ["[workspace]", "members = [", "    \"a\",", "]", ""].join(newline);
            let spliced = splice_members(&manifest, &["plugins/.project/x".into()]).unwrap();
            assert!(spliced.contains("\"plugins/.project/x\", # pulsar"));
            assert_eq!(strip_members(&spliced), manifest);
        }
        assert_eq!(splice_members("[package]\n", &[]), None);
    }

    #[test]
    fn a_plugin_that_changes_a_shared_dependency_is_noticed() {
        let baseline = "serde v1.0.0|derive\nglam v0.3.0|\n";
        let added = "serde v1.0.0|derive\nglam v0.3.0|\nmine v0.1.0|dll\nserde v1.0.0|derive (*)\n";
        assert!(changed_features(baseline, added).is_empty());
        let changed = "serde v1.0.0|derive,rc\nglam v0.3.0|\n";
        assert_eq!(changed_features(baseline, changed), ["serde v1.0.0"]);
    }
}
