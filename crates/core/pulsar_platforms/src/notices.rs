//! The third-party licence notices a packaged game ships: the crates its program links, read from
//! `cargo metadata`, with the licence files each crate carries. A crate that carries none gets the
//! standard text of its licence.
//!
//! The engine's own releases get the same kind of file from `scripts/third-party-notices.py`, which
//! shares the standard texts in `licenses/`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::virtual_fs;
use serde_json::Value;

use crate::{PackageRequest, tool};

/// The file a packaged game gets.
pub const FILE_NAME: &str = "THIRD-PARTY-NOTICES.txt";

/// `cargo metadata` may have to fetch what another target needs.
const METADATA_TIMEOUT: Duration = Duration::from_secs(600);

const PREAMBLE: &str = "THIRD-PARTY SOFTWARE NOTICES

This software contains the components listed below, each under its own licence. The licence texts
follow the list.

It is made with Pulsar Engine and may contain other components under the Mozilla Public License 2.0
(MPL-2.0). Their source is available at the address listed beside each.
";

const STANDARD_TEXTS: &[(&str, &str)] = &[
    (
        "Apache-2.0",
        include_str!("../licenses/spdx/Apache-2.0.txt"),
    ),
    ("MIT", include_str!("../licenses/spdx/MIT.txt")),
    ("MIT-0", include_str!("../licenses/spdx/MIT-0.txt")),
    ("0BSD", include_str!("../licenses/spdx/0BSD.txt")),
    (
        "BSD-2-Clause",
        include_str!("../licenses/spdx/BSD-2-Clause.txt"),
    ),
    (
        "BSD-3-Clause",
        include_str!("../licenses/spdx/BSD-3-Clause.txt"),
    ),
    ("BSL-1.0", include_str!("../licenses/spdx/BSL-1.0.txt")),
    ("CC0-1.0", include_str!("../licenses/spdx/CC0-1.0.txt")),
    (
        "CDLA-Permissive-2.0",
        include_str!("../licenses/spdx/CDLA-Permissive-2.0.txt"),
    ),
    ("ISC", include_str!("../licenses/spdx/ISC.txt")),
    ("MPL-2.0", include_str!("../licenses/spdx/MPL-2.0.txt")),
    (
        "Unicode-3.0",
        include_str!("../licenses/spdx/Unicode-3.0.txt"),
    ),
    ("Unlicense", include_str!("../licenses/spdx/Unlicense.txt")),
    ("Zlib", include_str!("../licenses/spdx/Zlib.txt")),
];

/// Terms of binaries Cargo does not know about.
const DIRECTML: &str = include_str!("../licenses/DirectML.txt");
const ONNX_RUNTIME: &str = include_str!("../licenses/onnxruntime.txt");

/// Write the notices of `request`'s program into `folder`. `placed` names the files of the package,
/// for the libraries no crate accounts for.
pub fn write(request: &PackageRequest, placed: &[PathBuf], folder: &Path) -> Result<(), String> {
    let manifest = request
        .manifest
        .clone()
        .unwrap_or_else(|| request.project_root.join("Cargo.toml"));
    let manifest = manifest.to_string_lossy().into_owned();
    let mut args = vec![
        "metadata",
        "--format-version",
        "1",
        "--manifest-path",
        &manifest,
    ];
    if let Some(triple) = request.platform.triple() {
        args.extend(["--filter-platform", triple]);
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = smol::block_on(tool::run_in(
        &request.project_root,
        cargo,
        &args,
        METADATA_TIMEOUT,
    ))
    .map_err(|error| format!("cargo metadata: {error:?}"))?;
    if !output.success {
        return Err(format!("cargo metadata: {}", output.stderr.trim()));
    }
    let metadata: Value =
        serde_json::from_str(&output.stdout).map_err(|error| format!("cargo metadata: {error}"))?;

    let mut components = Vec::new();
    // Each licence text once, with everything that comes under it.
    let mut texts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut onnx = false;
    for package in linked(&metadata, &request.game.name) {
        let name = package["name"].as_str().unwrap_or_default();
        let label = format!("{name} {}", package["version"].as_str().unwrap_or_default());
        onnx |= name == "ort-sys";
        let mut found: Vec<String> = license_files(package)
            .iter()
            .filter_map(|path| virtual_fs::read_to_string(path).ok())
            .collect();
        let source = package["source"].as_str();
        // A path package without a licence file is the project's own, or an engine crate under
        // the engine's licence.
        if found.is_empty() && source.is_none() && package["license"].is_null() {
            continue;
        }
        let expression = package["license"].as_str().unwrap_or("see text");
        components.push(format!(
            "{label}  {expression}  {}",
            source_of(name, package)
        ));
        if found.is_empty() {
            found = standard_texts(expression);
            if found.is_empty() {
                tracing::warn!("{label} has no licence text for the notices ({expression})");
            }
        }
        for text in found {
            let text = text.replace("\r\n", "\n").trim().to_owned();
            texts.entry(text).or_default().push(label.clone());
        }
    }
    let directml = placed.iter().any(|path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("DirectML.dll"))
    });
    for (wanted, name, text) in [
        (onnx, "ONNX Runtime", ONNX_RUNTIME),
        (directml, "DirectML", DIRECTML),
    ] {
        if wanted {
            components.push(format!("{name}  see text"));
            texts
                .entry(text.trim().to_owned())
                .or_default()
                .push(name.into());
        }
    }

    components.sort();
    components.dedup();
    let rule = "=".repeat(100);
    let mut file = format!(
        "{PREAMBLE}\n{rule}\nCOMPONENTS\n{rule}\n\n{}\n",
        components.join("\n")
    );
    for (text, users) in texts {
        file.push_str(&format!(
            "\n{rule}\n{}\n{rule}\n\n{text}\n",
            users.join("\n")
        ));
    }
    let path = folder.join(FILE_NAME);
    virtual_fs::save_file(&path, file.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// The packages the program of `root` links: normal dependencies, followed to the end. Without a
/// package of that name, every package of the metadata.
fn linked<'a>(metadata: &'a Value, root: &str) -> Vec<&'a Value> {
    let packages = metadata["packages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let by_id: BTreeMap<&str, &Value> = packages
        .iter()
        .filter_map(|package| Some((package["id"].as_str()?, package)))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let mut queue: Vec<&str> = by_id
        .iter()
        .filter(|(_, package)| package["name"].as_str() == Some(root))
        .map(|(id, _)| *id)
        .collect();
    if queue.is_empty() {
        return packages.iter().collect();
    }
    let mut seen: BTreeSet<&str> = queue.iter().copied().collect();
    while let Some(id) = queue.pop() {
        let dependencies = nodes.get(id).and_then(|node| node["deps"].as_array());
        for dependency in dependencies.into_iter().flatten() {
            let normal = dependency["dep_kinds"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind["kind"].is_null()));
            if let Some(next) = dependency["pkg"].as_str()
                && normal
                && seen.insert(next)
            {
                queue.push(next);
            }
        }
    }
    seen.iter()
        .filter_map(|id| by_id.get(id).copied())
        .collect()
}

/// Whether a file of this name states terms.
fn is_license_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let stated = [
        "license",
        "licence",
        "copying",
        "copyright",
        "notice",
        "unlicense",
        "third-party",
        "thirdparty",
    ];
    let code = [".rs", ".py", ".c", ".h", ".cpp", ".js", ".toml", ".json"];
    stated.iter().any(|start| name.starts_with(start))
        && !code.iter().any(|end| name.ends_with(end))
}

/// The licence files in `folder`, and further down when `deep`.
fn files_in(folder: &Path, deep: bool, found: &mut Vec<PathBuf>) {
    let Ok(entries) = virtual_fs::list_dir(folder) else {
        return;
    };
    for entry in entries {
        let path = folder.join(&entry.name);
        if entry.is_dir {
            // libgit2's winhttp headers are for a toolchain no game is built with.
            if deep && !matches!(entry.name.as_str(), ".git" | "target" | "winhttp") {
                files_in(&path, deep, found);
            }
        } else if is_license_name(&entry.name) {
            found.push(path);
        }
    }
}

fn license_files(package: &Value) -> Vec<PathBuf> {
    let Some(folder) = package["manifest_path"]
        .as_str()
        .and_then(|manifest| Path::new(manifest).parent())
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    // A -sys crate carries the C library it builds, with that library's licence further down.
    let deep = package["name"]
        .as_str()
        .is_some_and(|name| name.ends_with("-sys"));
    files_in(folder, deep, &mut found);
    if let Some(named) = package["license_file"].as_str() {
        let path = folder.join(named);
        if virtual_fs::is_file(&path) && !found.contains(&path) {
            found.push(path);
        }
    }
    // A crate of a Git repository often leaves the licence at the repository's root.
    let git = package["source"]
        .as_str()
        .is_some_and(|source| source.starts_with("git+"));
    if git {
        let mut folder = folder;
        while found.is_empty() && !virtual_fs::exists(&folder.join(".git")).unwrap_or(false) {
            let Some(parent) = folder.parent() else {
                break;
            };
            folder = parent;
            files_in(folder, false, &mut found);
        }
    }
    found.sort();
    found
}

fn source_of(name: &str, package: &Value) -> String {
    match package["source"].as_str() {
        Some(source) if source.starts_with("registry+") => format!(
            "https://crates.io/crates/{name}/{}",
            package["version"].as_str().unwrap_or_default()
        ),
        Some(source) => source.trim_start_matches("git+").to_owned(),
        None => {
            let ours = "https://github.com/Far-Beyond-Pulsar/Pulsar-Native";
            match package["repository"].as_str() {
                // A vendored copy of somebody else's crate: what ships is our copy, with our
                // changes, and MPL-2.0 asks where that is.
                Some(theirs) if !theirs.contains("github.com/Far-Beyond-Pulsar/") => {
                    format!("{ours} (a copy of {theirs})")
                }
                Some(repository) => repository.to_owned(),
                None => ours.to_owned(),
            }
        }
    }
}

/// The standard texts of an SPDX expression: one is enough where there is a choice.
fn standard_texts(expression: &str) -> Vec<String> {
    let ids: BTreeSet<&str> = expression
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '/'))
        .collect();
    let known = STANDARD_TEXTS.iter().filter(|(id, _)| ids.contains(id));
    let count = if expression.contains(" AND ") {
        STANDARD_TEXTS.len()
    } else {
        1
    };
    known
        .take(count)
        .map(|(_, text)| (*text).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_needs_one_text_and_a_conjunction_all() {
        assert_eq!(standard_texts("MIT OR Apache-2.0").len(), 1);
        assert_eq!(standard_texts("Apache-2.0 AND ISC").len(), 2);
        assert!(standard_texts("see text").is_empty());
    }

    #[test]
    fn a_vendored_crate_names_where_its_copy_is() {
        let package = serde_json::json!({
            "source": null,
            "repository": "https://github.com/somebody/decoder",
        });
        assert_eq!(
            source_of("decoder", &package),
            "https://github.com/Far-Beyond-Pulsar/Pulsar-Native \
             (a copy of https://github.com/somebody/decoder)"
        );
    }

    #[test]
    fn only_normal_dependencies_of_the_program_are_listed() {
        let metadata = serde_json::json!({
            "packages": [
                {"id": "g", "name": "game"},
                {"id": "a", "name": "linked"},
                {"id": "b", "name": "build-only"},
            ],
            "resolve": {"nodes": [{"id": "g", "deps": [
                {"pkg": "a", "dep_kinds": [{"kind": null}]},
                {"pkg": "b", "dep_kinds": [{"kind": "build"}]},
            ]}]},
        });
        let names: Vec<_> = linked(&metadata, "game")
            .iter()
            .filter_map(|package| package["name"].as_str())
            .collect();
        assert_eq!(names, ["linked", "game"]);
    }
}
