//! Command-line argument and URI parsing for Pulsar Engine
//
// This module handles parsing of command-line arguments and URI launch commands.

use crate::uri;
use std::path::PathBuf;

const PROJECT_PATH_FLAG: &str = "--project-path";
const LEVEL_FLAG: &str = "--level";
const SKIP_NOTICE_FLAG: &str = "--skip-compatibility-notice";
/// Set to anything but empty, `0` or `false` to act as [`SKIP_NOTICE_FLAG`].
const SKIP_NOTICE_ENV: &str = "PULSAR_SKIP_COMPATIBILITY_NOTICE";
const TRUST_PROJECT_FLAG: &str = "--trust-project";

/// Result of parsing command-line arguments.
#[derive(Clone)]
pub struct ParsedArgs {
    pub verbose: bool,
    pub project_path: Option<PathBuf>,
    /// The level to open instead of the project's default one, absolute or
    /// relative to the project.
    pub level: Option<PathBuf>,
    /// A scripted run: log the startup compatibility notice instead of showing it, and do not ask
    /// whether to continue without a discrete GPU.
    pub skip_compatibility_notice: bool,
    /// Open the `--project-path` project without asking whether it is
    /// trusted, for this run. A command-line flag only.
    pub trust_project: bool,
    pub uri_command: Option<uri::UriCommand>,
}

/// Parse command-line arguments and URI launch command.
pub fn parse_args() -> ParsedArgs {
    let args: Vec<String> = std::env::args().collect();
    let verbose = args.iter().any(|a| a == "-v" || a == "--verbose");
    let project_path = parse_path(&args, PROJECT_PATH_FLAG);
    let level = parse_path(&args, LEVEL_FLAG);
    let skip_compatibility_notice =
        skips_compatibility_notice(&args, std::env::var(SKIP_NOTICE_ENV).ok().as_deref());
    let trust_project = args.iter().any(|a| a == TRUST_PROJECT_FLAG);
    let uri_command = uri::parse_launch_args().unwrap_or_default();
    ParsedArgs {
        verbose,
        project_path,
        level,
        skip_compatibility_notice,
        trust_project,
        uri_command,
    }
}

/// The path given as `<flag> <path>` or `<flag>=<path>`.
fn parse_path(args: &[String], flag: &str) -> Option<PathBuf> {
    args.iter().enumerate().find_map(|(index, arg)| {
        if arg == flag {
            return args
                .get(index + 1)
                .filter(|value| !value.starts_with('-'))
                .map(PathBuf::from);
        }

        arg.strip_prefix(flag)?.strip_prefix('=').map(PathBuf::from)
    })
}

fn skips_compatibility_notice(args: &[String], env: Option<&str>) -> bool {
    args.iter().any(|arg| arg == SKIP_NOTICE_FLAG)
        || env.is_some_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{parse_path, skips_compatibility_notice, LEVEL_FLAG, PROJECT_PATH_FLAG};
    use std::path::PathBuf;

    fn parse_project_path(args: &[String]) -> Option<PathBuf> {
        parse_path(args, PROJECT_PATH_FLAG)
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn parses_project_path_flag() {
        assert_eq!(
            parse_project_path(&args(&[
                "pulsar_engine",
                "--project-path",
                "C:/Projects/demo"
            ])),
            Some(PathBuf::from("C:/Projects/demo"))
        );
    }

    #[test]
    fn parses_project_path_equals_form() {
        assert_eq!(
            parse_project_path(&args(&["pulsar_engine", "--project-path=C:/Projects/demo"])),
            Some(PathBuf::from("C:/Projects/demo"))
        );
    }

    #[test]
    fn leaves_project_path_unset_without_flag() {
        assert_eq!(
            parse_project_path(&args(&["pulsar_engine", "--verbose"])),
            None
        );
    }

    #[test]
    fn leaves_project_path_unset_when_flag_has_no_value() {
        assert_eq!(
            parse_project_path(&args(&["pulsar_engine", "--project-path", "--verbose"])),
            None
        );
    }

    #[test]
    fn parses_the_level_beside_the_project() {
        let given = args(&[
            "pulsar_engine",
            "--project-path",
            "demo",
            "--level=scene/hall.level",
        ]);
        assert_eq!(parse_project_path(&given), Some(PathBuf::from("demo")));
        assert_eq!(
            parse_path(&given, LEVEL_FLAG),
            Some(PathBuf::from("scene/hall.level"))
        );
    }

    #[test]
    fn skips_the_notice_by_flag_or_environment() {
        let plain = args(&["pulsar_engine"]);
        let flagged = args(&["pulsar_engine", "--skip-compatibility-notice"]);
        assert!(skips_compatibility_notice(&flagged, None));
        assert!(skips_compatibility_notice(&plain, Some("1")));
        for off in [None, Some(""), Some("0"), Some("FALSE")] {
            assert!(!skips_compatibility_notice(&plain, off), "{off:?}");
        }
    }
}
