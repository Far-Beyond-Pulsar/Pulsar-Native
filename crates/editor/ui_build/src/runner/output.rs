//! Where Cargo puts a project's build output, and what it calls the binary.
//!
//! Both the pack step and the deploy step need the output folder Cargo chose
//! (it honours `CARGO_TARGET_DIR` and `.cargo/config.toml`) and the project's
//! binary name. `cargo metadata` answers both without guessing the layout.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use engine_state::build_config::{BuildProfile, TargetPlatform};
use pulsar_platforms::{GameLibrary, GamePackage};
use rust_i18n::t;

/// What `cargo metadata` says about the project's own package.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CargoLayout {
    pub target_directory: PathBuf,
    /// The package, for the platform that packages and ships it. Its binary
    /// names are already normalised for the artifact files.
    pub package: GamePackage,
}

impl CargoLayout {
    /// As the record of a build keeps it.
    pub(crate) fn to_json(&self) -> serde_json::Value {
        let package = &self.package;
        serde_json::json!({
            "target_directory": self.target_directory,
            "name": package.name,
            "version": package.version,
            "binaries": package.binaries,
            "library": package.library.as_ref().map(|library| serde_json::json!({
                "name": library.name,
                "crate_types": library.crate_types,
            })),
            "metadata": package.metadata,
        })
    }

    /// The layout [`Self::to_json`] wrote; `None` for anything else.
    pub(crate) fn from_json(value: &serde_json::Value) -> Option<Self> {
        let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
        let texts = |value: &serde_json::Value| {
            value
                .as_array()?
                .iter()
                .map(text)
                .collect::<Option<Vec<_>>>()
        };
        let library = match &value["library"] {
            serde_json::Value::Null => None,
            library => Some(GameLibrary {
                name: text(&library["name"])?,
                crate_types: texts(&library["crate_types"])?,
            }),
        };
        Some(Self {
            target_directory: text(&value["target_directory"])?.into(),
            package: GamePackage {
                name: text(&value["name"])?,
                version: text(&value["version"])?,
                binaries: texts(&value["binaries"])?,
                library,
                metadata: value["metadata"].clone(),
                beside: Vec::new(),
            },
        })
    }
}

/// The project's layout with the package of `manifest`, when a platform made
/// one: `known` when the build already has it.
pub(crate) fn resolve_layout(
    project_root: &Path,
    manifest: Option<&Path>,
    known: Option<&CargoLayout>,
) -> Result<CargoLayout, String> {
    if let Some(known) = known {
        return Ok(known.clone());
    }
    let mut layout = layout(project_root)?;
    // What was built is the platform's package; where it went is the project's.
    if let Some(manifest) = manifest {
        layout.package = package_of(project_root, manifest)?;
    }
    Ok(layout)
}

/// Read the project's layout from `cargo metadata --no-deps`.
pub(crate) fn layout(project_root: &Path) -> Result<CargoLayout, String> {
    read(project_root, None)
}

/// The package of `manifest`, one a platform made for the project.
pub(crate) fn package_of(project_root: &Path, manifest: &Path) -> Result<GamePackage, String> {
    read(project_root, Some(manifest)).map(|layout| layout.package)
}

fn read(project_root: &Path, manifest: Option<&Path>) -> Result<CargoLayout, String> {
    let mut command = Command::new("cargo");
    command.args(["metadata", "--format-version", "1", "--no-deps"]);
    if let Some(manifest) = manifest {
        command.arg("--manifest-path").arg(manifest);
    }
    let output = command
        .current_dir(project_root)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            t!(
                "Build.Error.CouldNotStart",
                subcommand = "metadata",
                error = error
            )
            .to_string()
        })?;
    if !output.status.success() {
        return Err(t!(
            "Build.Error.CommandFailed",
            subcommand = "metadata",
            detail = String::from_utf8_lossy(&output.stderr).trim()
        )
        .to_string());
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cargo metadata: {error}"))?;

    let target_directory = metadata["target_directory"]
        .as_str()
        .ok_or("cargo metadata names no target directory")?
        .into();

    let packages = metadata["packages"].as_array();
    let package = packages
        .and_then(|packages| packages.first())
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let package_name = package["name"].as_str().map(str::to_owned);

    let mut binary_names = Vec::new();
    let mut library = None;
    if let Some(targets) = package["targets"].as_array() {
        for target in targets {
            let Some(name) = target["name"].as_str() else {
                continue;
            };
            let kinds: Vec<&str> = target["kind"]
                .as_array()
                .map(|kinds| kinds.iter().filter_map(|kind| kind.as_str()).collect())
                .unwrap_or_default();
            if kinds.contains(&"bin") {
                binary_names.push(name.to_owned());
            } else if kinds
                .iter()
                .any(|kind| matches!(*kind, "lib" | "rlib" | "dylib" | "cdylib" | "staticlib"))
            {
                library = Some(GameLibrary {
                    name: name.to_owned(),
                    crate_types: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
                });
            }
        }
    }
    if binary_names.is_empty() {
        if let Some(name) = &package_name {
            binary_names.push(name.clone());
        }
    }
    // Cargo normalises `my-game` to `my_game` for some target kinds; look for
    // both spellings rather than betting on one.
    for name in binary_names.clone() {
        let alternate = name.replace('-', "_");
        if !binary_names.contains(&alternate) {
            binary_names.push(alternate);
        }
    }

    Ok(CargoLayout {
        target_directory,
        package: GamePackage {
            name: package_name.unwrap_or_default(),
            version: package["version"].as_str().unwrap_or_default().to_owned(),
            binaries: binary_names,
            library,
            metadata: package["metadata"].clone(),
            beside: Vec::new(),
        },
    })
}

/// The folder Cargo puts `platform`'s binaries of `profile` in.
pub fn output_dir(
    target: &Path,
    platform: Option<TargetPlatform>,
    profile: BuildProfile,
) -> PathBuf {
    let mut dir = target.to_path_buf();
    if let Some(triple) = platform.and_then(TargetPlatform::triple) {
        dir.push(triple);
    }
    dir.push(match profile {
        BuildProfile::Debug => "debug",
        BuildProfile::Release | BuildProfile::Shipping => "release",
    });
    dir
}

/// [`output_dir`] for a project, resolving Cargo's target directory first.
pub(crate) fn artifact_dir(
    project_root: &Path,
    platform: Option<TargetPlatform>,
    profile: BuildProfile,
) -> Result<PathBuf, String> {
    let layout = layout(project_root)?;
    Ok(output_dir(&layout.target_directory, platform, profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_layout_reads_back() {
        let layout = CargoLayout {
            target_directory: "t".into(),
            package: GamePackage {
                name: "game".into(),
                version: "1.0.0".into(),
                binaries: vec!["game".into()],
                library: Some(GameLibrary {
                    name: "game".into(),
                    crate_types: vec!["cdylib".into()],
                }),
                metadata: serde_json::json!({"k": 1}),
                beside: Vec::new(),
            },
        };
        assert_eq!(CargoLayout::from_json(&layout.to_json()), Some(layout));
        assert_eq!(CargoLayout::from_json(&serde_json::json!({})), None);
    }

    #[test]
    fn content_goes_beside_the_binary_the_build_makes() {
        let target = Path::new("t");
        assert_eq!(
            output_dir(target, None, BuildProfile::Debug),
            Path::new("t/debug")
        );
        assert_eq!(
            output_dir(target, None, BuildProfile::Shipping),
            Path::new("t/release")
        );
        let linux = Some(TargetPlatform::LinuxX86_64Gnu);
        let triple = TargetPlatform::LinuxX86_64Gnu.triple().unwrap();
        assert_eq!(
            output_dir(target, linux, BuildProfile::Release),
            Path::new("t").join(triple).join("release")
        );
    }
}
