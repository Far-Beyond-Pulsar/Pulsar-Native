//! Running a device tool with a time limit.
//!
//! `adb` and `xcrun` can wait for a server or a device that never answers, so
//! every run is bounded: after the limit the child is killed. The output is
//! read while the child runs, so a long listing cannot fill a pipe and stall
//! it.

use std::ffi::{OsStr, OsString};
use std::time::Duration;

use smol::process::{Command, Stdio};

/// What a tool printed and how it ended.
#[derive(Debug)]
pub struct ToolOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Why a tool gave no output.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolError {
    /// It is not installed.
    Missing,
    /// It could not run or did not finish in time.
    Failed(String),
}

/// A command for `program` as the editor runs tools: with no input and no
/// console window of its own, and stopped when dropped. For a program whose
/// output is followed ([`crate::follow`]).
pub fn command(program: impl AsRef<OsStr>, args: &[&str]) -> Command {
    let mut command = Command::new(program.as_ref());
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    {
        use smol::process::windows::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

async fn bounded<T>(
    program: &OsStr,
    limit: Duration,
    run: impl Future<Output = std::io::Result<T>>,
) -> Result<T, ToolError> {
    let name = program.to_string_lossy().into_owned();
    let finished = async {
        run.await.map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ToolError::Missing,
            _ => ToolError::Failed(format!("could not run {name}: {error}")),
        })
    };
    let timed_out = async {
        smol::Timer::after(limit).await;
        Err(ToolError::Failed(format!(
            "{} did not answer within {} s",
            program.to_string_lossy(),
            limit.as_secs()
        )))
    };
    smol::future::or(finished, timed_out).await
}

/// [`run`] in `folder`.
pub async fn run_in(
    folder: &std::path::Path,
    program: impl AsRef<OsStr>,
    args: &[&str],
    limit: Duration,
) -> Result<ToolOutput, ToolError> {
    let program: OsString = program.as_ref().to_owned();
    let mut command = command(&program, args);
    command.current_dir(folder);
    let output = bounded(&program, limit, command.output()).await?;
    Ok(ToolOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// [`run_in`] with `env` set for it as well: a packaging tool that runs for
/// minutes and is told where its toolchain is.
pub async fn run_with(
    folder: &std::path::Path,
    env: &[(String, String)],
    program: impl AsRef<OsStr>,
    args: &[&str],
    limit: Duration,
) -> Result<ToolOutput, ToolError> {
    let program: OsString = program.as_ref().to_owned();
    let mut command = command(&program, args);
    command.current_dir(folder);
    command.envs(env.iter().map(|(name, value)| (name, value)));
    let output = bounded(&program, limit, command.output()).await?;
    Ok(ToolOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Run `program` and collect what it prints. A non-zero exit is not an error
/// here (callers probe); see [`run_ok`].
pub async fn run(
    program: impl AsRef<OsStr>,
    args: &[&str],
    limit: Duration,
) -> Result<ToolOutput, ToolError> {
    let program: OsString = program.as_ref().to_owned();
    let output = bounded(&program, limit, command(&program, args).output()).await?;
    Ok(ToolOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Run `program` without reading it: for a command that leaves a server behind
/// that would hold the output pipes open. Returns whether it succeeded.
pub async fn run_quiet(
    program: impl AsRef<OsStr>,
    args: &[&str],
    limit: Duration,
) -> Result<bool, ToolError> {
    let program: OsString = program.as_ref().to_owned();
    let mut command = command(&program, args);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    Ok(bounded(&program, limit, command.status()).await?.success())
}

/// Why a tool that had to succeed did not.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolFailure {
    /// It is not installed, named as it was called.
    Missing(String),
    /// It ran and did not succeed, in its own words (or did not finish).
    Failed(String),
}

impl std::fmt::Display for ToolFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(name) => write!(f, "{name} is not installed"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ToolFailure {}

/// Run a tool that must succeed, returning what it printed.
pub async fn run_ok(
    program: impl AsRef<OsStr>,
    args: &[&str],
    limit: Duration,
) -> Result<String, ToolFailure> {
    let name = program.as_ref().to_string_lossy().into_owned();
    match run(program, args, limit).await {
        Ok(output) if output.success => Ok(output.stdout.trim().to_owned()),
        Ok(output) => {
            let said = match output.stderr.trim() {
                "" => output.stdout.trim(),
                error => error,
            };
            Err(ToolFailure::Failed(format!("{name} failed: {said}")))
        }
        Err(ToolError::Missing) => Err(ToolFailure::Missing(name)),
        Err(ToolError::Failed(why)) => Err(ToolFailure::Failed(why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tool_is_told_apart() {
        let result = smol::block_on(run("no-such-tool-xyz", &[], Duration::from_secs(5)));
        assert_eq!(result.unwrap_err(), ToolError::Missing);
    }

    #[test]
    fn a_long_listing_does_not_stall() {
        // Far more than a pipe holds.
        #[cfg(windows)]
        let (program, args) = (
            "cmd",
            ["/C", "for /L %i in (1,1,20000) do @echo 0123456789012345"],
        );
        #[cfg(not(windows))]
        let (program, args) = ("sh", ["-c", "yes 0123456789012345 | head -n 20000"]);
        let output = smol::block_on(run(program, &args, Duration::from_secs(60))).unwrap();
        assert!(output.success);
        assert_eq!(output.stdout.lines().count(), 20000);
    }

    #[test]
    fn a_tool_that_never_ends_is_given_up_on() {
        #[cfg(windows)]
        let (program, args) = ("ping", ["-n", "60", "127.0.0.1"]);
        #[cfg(not(windows))]
        let (program, args) = ("sleep", ["60"]);
        let result = smol::block_on(run(program, &args, Duration::from_millis(200)));
        assert!(matches!(result, Err(ToolError::Failed(_))));
    }
}
