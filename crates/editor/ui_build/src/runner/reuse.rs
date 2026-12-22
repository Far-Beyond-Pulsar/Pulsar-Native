//! Skipping the Rust build when nothing it reads has changed since the last
//! one (`pulsar_project::native`, which decides): no Cargo process is started
//! and what the build left is used as it is. Only for this machine's builds,
//! whose tools Cargo itself tracks no further than we do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use engine_fs::virtual_fs;
use engine_state::build_config::{BuildProfile, TargetPlatform};
use pulsar_project::native::{self, Build, Snapshot, Stamp};
use serde_json::{Value, json};

use super::output::CargoLayout;
use super::plan::{Invocation, Plan, Step};

/// What an earlier build left that this one would make again.
pub(super) struct Reused {
    /// The arguments that build gave Cargo, the platform's included.
    pub args: Vec<String>,
    pub manifest: Option<PathBuf>,
    pub layout: CargoLayout,
}

/// One platform's build, and the record of the last one.
pub(super) struct Reuse {
    project_root: PathBuf,
    path: PathBuf,
    build: Build,
    previous: Option<Stamp>,
}

impl Reuse {
    /// `None` when this build has to run whatever was built before: a plan
    /// that updates or cleans, a target for another machine, or arguments
    /// that read files of their own. `invocation` is as the platform was
    /// about to prepare it.
    pub(super) fn new(
        plan: &Plan,
        platform: Option<TargetPlatform>,
        invocation: &Invocation,
        project_root: &Path,
    ) -> Option<Self> {
        if !eligible(plan, platform, invocation, TargetPlatform::host()) || virtual_fs::is_remote()
        {
            return None;
        }
        let toolchain = match toolchain(invocation, project_root) {
            Ok(toolchain) => toolchain,
            Err(error) => {
                tracing::info!(target: "build", "Running Cargo: {error}");
                return None;
            }
        };
        let mut env: BTreeMap<String, String> = std::env::vars_os()
            .map(|(name, value)| {
                (
                    name.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect();
        env.extend(invocation.envs.iter().cloned());
        let tools = std::env::current_exe()
            .into_iter()
            .chain(
                plugin_manager::load_report()
                    .libraries
                    .into_iter()
                    .map(|library| library.path),
            )
            .filter(|path| virtual_fs::is_file(path))
            .collect();
        let profile = match plan.profile {
            BuildProfile::Debug => "debug",
            BuildProfile::Release | BuildProfile::Shipping => "release",
        };
        let target = platform.map_or("host", TargetPlatform::id);
        let path = native::stamp_path(project_root, target, profile);
        Some(Self {
            previous: Stamp::read(&path),
            project_root: project_root.to_path_buf(),
            path,
            build: Build {
                command: format!(
                    "{} {:?} {:?} {target}",
                    invocation.subcommand, invocation.args, invocation.envs
                ),
                toolchain,
                env,
                tools,
            },
        })
    }

    /// The last build, when building again would make the same. Says in the
    /// log what differs when not.
    pub(super) fn reusable(&self) -> Option<Reused> {
        let Some(stamp) = &self.previous else {
            tracing::info!(target: "build", "Running Cargo: no record of an earlier build");
            return None;
        };
        let found = native::check(&self.build, &self.project_root, stamp)
            .and_then(|()| read_data(&stamp.data).ok_or_else(|| "its record is incomplete".into()));
        match found {
            Ok(reused) => {
                tracing::info!(
                    target: "build",
                    "Nothing the Rust build reads has changed: Cargo is not run"
                );
                Some(reused)
            }
            Err(reason) => {
                tracing::info!(target: "build", "Running Cargo: {reason}");
                None
            }
        }
    }

    /// Before Cargo runs: forget the last build, which it is about to
    /// overwrite, and read the inputs as it will find them.
    pub(super) fn snapshot(&self, manifest: Option<&Path>) -> Option<Snapshot> {
        if virtual_fs::is_file(&self.path) {
            if let Err(error) = virtual_fs::delete_path(&self.path) {
                tracing::warn!(target: "build", "{}: {error}", self.path.display());
            }
        }
        native::snapshot(
            &self.project_root,
            manifest.and_then(Path::parent),
            self.previous.as_ref(),
        )
        .map_err(|error| tracing::info!(target: "build", "This build is not recorded: {error}"))
        .ok()
    }

    /// Record the build that just succeeded.
    pub(super) fn record(
        &self,
        before: Snapshot,
        args: &[String],
        manifest: Option<&Path>,
        messages: &[Value],
        layout: &CargoLayout,
    ) {
        let workspace = manifest
            .and_then(Path::parent)
            .unwrap_or(&self.project_root);
        let data = json!({
            "args": args,
            "manifest": manifest,
            "layout": layout.to_json(),
        });
        let written = native::record(
            &self.build,
            &self.project_root,
            before,
            workspace,
            messages,
            data,
        )
        .and_then(|stamp| stamp.write(&self.path));
        if let Err(error) = written {
            tracing::info!(target: "build", "This build is not recorded: {error}");
        }
    }
}

fn read_data(data: &Value) -> Option<Reused> {
    Some(Reused {
        args: data["args"]
            .as_array()?
            .iter()
            .map(|arg| arg.as_str().map(str::to_owned))
            .collect::<Option<_>>()?,
        manifest: data["manifest"].as_str().map(PathBuf::from),
        layout: CargoLayout::from_json(&data["layout"])?,
    })
}

fn eligible(
    plan: &Plan,
    platform: Option<TargetPlatform>,
    invocation: &Invocation,
    host: Option<TargetPlatform>,
) -> bool {
    let asks_for_fresh = plan
        .steps
        .iter()
        .any(|step| matches!(step, Step::Update(_) | Step::Clean(_)));
    let reads_more = invocation
        .args
        .iter()
        .any(|arg| arg.starts_with("--config") || arg.starts_with("-Z"));
    !asks_for_fresh && !reads_more && (platform.is_none() || platform == host)
}

/// `rustc -vV` as Cargo would run it here.
fn toolchain(invocation: &Invocation, project_root: &Path) -> Result<String, String> {
    let set = invocation
        .envs
        .iter()
        .find(|(name, _)| name == "RUSTC")
        .map(|(_, value)| value.clone().into());
    let rustc = set
        .or_else(|| std::env::var_os("RUSTC"))
        .unwrap_or_else(|| "rustc".into());
    let output = Command::new(rustc)
        .arg("-vV")
        .envs(invocation.envs.iter().map(|(k, v)| (k, v)))
        .current_dir(project_root)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("rustc -vV: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "rustc -vV: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use engine_state::build_config::BuildConfiguration;

    use super::*;

    #[test]
    fn only_this_machines_plain_builds_may_be_skipped() {
        let host = Some(TargetPlatform::WindowsX86_64Msvc);
        let mut config = BuildConfiguration::new("t");
        config.steps.build = true;
        config.steps.update = false;
        config.steps.clean = false;
        let plan = super::super::plan::plan(&config, host).unwrap();
        let invocation = plan
            .steps
            .iter()
            .find_map(|step| match step {
                Step::Build { invocation, .. } => Some(invocation.clone()),
                _ => None,
            })
            .unwrap();
        assert!(eligible(&plan, None, &invocation, host));
        assert!(eligible(&plan, host, &invocation, host));
        let android = Some(TargetPlatform::AndroidAarch64);
        assert!(!eligible(&plan, android, &invocation, host));

        let mut reads_a_file = invocation.clone();
        reads_a_file.args.push("--config=extra.toml".into());
        assert!(!eligible(&plan, None, &reads_a_file, host));

        let mut fresh = plan.clone();
        fresh.steps.push(Step::Clean(invocation.clone()));
        assert!(!eligible(&fresh, None, &invocation, host));
    }
}
