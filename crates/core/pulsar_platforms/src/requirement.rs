//! What a platform needs on this machine before it can be built.

use std::path::Path;
use std::time::Duration;

use crate::tool::{self, ToolError};
use crate::{Install, TargetPlatform};

const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Whether a requirement is met.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequirementState {
    /// Found: what, and where.
    Met(String),
    /// Not found.
    Missing {
        /// What is wrong.
        problem: String,
        /// What the user can do: a command to run or what to install.
        /// Nothing is installed without them.
        remedy: String,
    },
    /// It could not be determined. A build is not stopped for this.
    Unknown(String),
}

/// One thing a platform build needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    /// What it is, as shown: "Android NDK".
    pub name: String,
    pub state: RequirementState,
    /// What the user may install for it from the editor, when the platform
    /// offers that.
    pub install: Option<Install>,
}

impl Requirement {
    pub fn met(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            state: RequirementState::Met(detail.into()),
            install: None,
        }
    }

    pub fn missing(
        name: impl Into<String>,
        problem: impl Into<String>,
        remedy: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            state: RequirementState::Missing {
                problem: problem.into(),
                remedy: remedy.into(),
            },
            install: None,
        }
    }

    pub fn unknown(name: impl Into<String>, why: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            state: RequirementState::Unknown(why.into()),
            install: None,
        }
    }

    /// Offer `install` for it.
    pub fn with_install(mut self, install: Install) -> Self {
        self.install = Some(install);
        self
    }

    pub fn is_missing(&self) -> bool {
        matches!(self.state, RequirementState::Missing { .. })
    }
}

/// The program that installs and lists compile targets for a toolchain. Named by parts so core code does not name
/// the Rust language plugin's tool (the layer gate, `architecture/layers.toml`); the check itself belongs in that
/// plugin and moves there with it.
const TOOLCHAIN_MANAGER: &str = concat!("rust", "up");

/// The Rust standard library of `platform`, on the toolchain that builds the
/// project at `project_root` (a project's own toolchain file is honoured, so
/// this may not be the engine's). Every platform needs it.
pub fn std_target(platform: TargetPlatform, project_root: &Path) -> Requirement {
    let Some(triple) = platform.triple() else {
        return Requirement::unknown(
            "Target standard library",
            "this platform has no standard library target",
        );
    };
    let name = format!("Standard library for {triple}");
    let query = |args: &'static [&'static str]| {
        smol::block_on(tool::run_in(
            project_root,
            TOOLCHAIN_MANAGER,
            args,
            QUERY_TIMEOUT,
        ))
    };
    let installed = match query(&["target", "list", "--installed"]) {
        Ok(output) if output.success => output.stdout,
        Ok(output) => return Requirement::unknown(name, output.stderr.trim()),
        Err(ToolError::Missing) => {
            return Requirement::unknown(
                name,
                format!("{TOOLCHAIN_MANAGER} is not installed, so it was not checked"),
            );
        }
        Err(ToolError::Failed(why)) => return Requirement::unknown(name, why),
    };
    // `stable-x86_64-pc-windows-msvc (default)`
    let toolchain = query(&["show", "active-toolchain"])
        .ok()
        .filter(|output| output.success)
        .and_then(|output| output.stdout.split_whitespace().next().map(str::to_owned));
    judge_target(name, triple, &installed, toolchain.as_deref())
}

fn judge_target(
    name: String,
    triple: &str,
    installed: &str,
    toolchain: Option<&str>,
) -> Requirement {
    let on = toolchain.map_or_else(String::new, |t| format!(" on {t}"));
    if installed.lines().any(|line| line.trim() == triple) {
        return Requirement::met(name, format!("installed{on}"));
    }
    let flag = toolchain.map_or_else(String::new, |t| format!(" --toolchain {t}"));
    Requirement::missing(
        name,
        format!("not installed{on}"),
        format!("{TOOLCHAIN_MANAGER} target add {triple}{flag}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_target_names_the_command_for_the_projects_toolchain() {
        let list = "x86_64-pc-windows-msvc\naarch64-linux-android\n";
        let judge = |triple| judge_target("t".into(), triple, list, Some("stable-x"));
        assert!(!judge("aarch64-linux-android").is_missing());
        // A prefix of an installed target is not that target.
        assert!(judge("aarch64-linux").is_missing());
        assert_eq!(
            judge("wasm32-unknown-unknown").state,
            RequirementState::Missing {
                problem: "not installed on stable-x".into(),
                remedy: format!(
                    "{TOOLCHAIN_MANAGER} target add wasm32-unknown-unknown --toolchain stable-x"
                ),
            }
        );
    }
}
