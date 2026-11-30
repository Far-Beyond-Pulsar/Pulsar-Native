//! What every build of the workspace's programs carries beside its own
//! packages: the implementation libraries behind the shared APIs, the
//! package that pins the shared libraries' features, and the features that
//! make each implementation match its API for that package selection.
//!
//! The plugin builder builds the editor and the plugin libraries with it; a
//! tool that builds other programs (the render regression suite's cases)
//! asks [`implementation_arguments`] for the same selection, so the list and
//! the mirroring rule have one owner.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The implementation libraries behind a shared library's public API (loaded by it at run time, linked by
/// nothing). Built in the same invocation as the programs that load them, and installed beside the shared
/// libraries.
pub const IMPLEMENTATION_LIBRARIES: &[&str] = &["scenedb_impl", "profiling_impl"];

/// The package that pins the feature set of the shared libraries: part of every build.
pub const FEATURE_PIN: &str = "pulsar_workspace_hack";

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

/// The implementation features (`MIRRORED_FEATURES`) that give each implementation the set its API resolves to
/// for this package selection, as `package/feature`. `dev`: the build has a target that takes its packages'
/// dev-dependencies (an example, a test), which then count in the resolution.
pub fn mirrored_features(
    selection: &[&str],
    features: &[String],
    dev: bool,
) -> Result<Vec<String>> {
    let mut command = cargo();
    let edges = if dev {
        "normal,build,dev"
    } else {
        "normal,build"
    };
    command.args([
        "tree", "--edges", edges, "--prefix", "none", "--format", "{p}|{f}",
    ]);
    for package in selection {
        command.args(["-p", package]);
    }
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    let output = command.stderr(Stdio::inherit()).output()?;
    if !output.status.success() {
        return Err("cargo tree could not resolve the libraries' features".into());
    }
    let tree = String::from_utf8(output.stdout)?;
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
