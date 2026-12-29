//! Project prompt templates: a leading `/name` in the composer expands to the
//! contents of `.pulsar/commands/<name>.md`, so a team can ship reusable prompts
//! with the repository instead of pasting them every time.

use std::path::{Path, PathBuf};

/// Where project commands live, relative to the project root.
const COMMANDS_DIR: &str = ".pulsar/commands";

/// The names available in `root`, sorted; an empty list when there is no folder.
/// Not yet surfaced in the UI — a picker or composer tooltip is the intended home,
/// deferred so this wave stays to expansion.
#[expect(dead_code)]
pub(super) fn available_commands(root: &Path) -> Vec<String> {
    let dir = root.join(COMMANDS_DIR);
    let Ok(entries) = engine_fs::virtual_fs::list_dir(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .into_iter()
        .filter_map(|entry| {
            let path = dir.join(entry.name);
            (path.extension().and_then(|e| e.to_str()) == Some("md")).then(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
            })?
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// What a leading `/name` resolved to.
pub(super) enum CommandExpansion {
    /// Not a command at all: send the text through unchanged.
    NotACommand,
    /// The template's text, ready to send.
    Expanded(String),
    /// A command the project does not have. Reported locally rather than sent to
    /// the model, which would otherwise answer noise as if the user typed it.
    Missing { name: String, expected: PathBuf },
}

/// Expand a leading `/name …` prompt into the template's text with `$ARGUMENTS`
/// replaced by whatever followed the name.
pub(super) fn expand_slash_command(prompt: &str) -> CommandExpansion {
    let trimmed = prompt.trim_start();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    // `splitn` always yields at least one item; the fallback keeps this total.
    let first = parts.next().unwrap_or_default().trim();
    let name = first.strip_prefix('/').unwrap_or_default();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return CommandExpansion::NotACommand;
    }
    let arguments = parts.next().unwrap_or("").trim().to_string();

    let Some(root) = engine_state::get_project_path() else {
        // No project to resolve against: treat it as ordinary text.
        return CommandExpansion::NotACommand;
    };
    let root = Path::new(&root);
    let path = root.join(COMMANDS_DIR).join(format!("{name}.md"));

    // Containment is decided on the parent directory, which exists even when the
    // command file does not: canonicalising a missing file fails closed and would
    // report every unknown command as "outside the project". A name that walks out
    // of `.pulsar/commands` lands outside the checked directory and is refused.
    let dir = root.join(COMMANDS_DIR);
    if !super::context::within_workspace(&dir, root) || !path.starts_with(&dir) {
        return CommandExpansion::Missing {
            name: name.to_string(),
            expected: path,
        };
    }

    match engine_fs::virtual_fs::read_to_string(&path) {
        Ok(template) => CommandExpansion::Expanded(apply_arguments(template.trim(), &arguments)),
        Err(_) => CommandExpansion::Missing {
            name: name.to_string(),
            expected: path,
        },
    }
}

/// A short, platform-correct "expected at" rendering for a missing-command note.
pub(super) fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    // Show the project-relative tail when possible; the full path otherwise.
    match text.rsplit_once("/.pulsar/") {
        Some((_, tail)) => format!(".pulsar/{tail}"),
        None => text,
    }
}

/// Replace every `$ARGUMENTS` occurrence with `arguments`. A template without the
/// placeholder simply ignores them.
fn apply_arguments(template: &str, arguments: &str) -> String {
    if template.contains("$ARGUMENTS") {
        template.replace("$ARGUMENTS", arguments)
    } else {
        template.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_substituted_and_absent_placeholders_ignored() {
        assert_eq!(
            apply_arguments("Fix $ARGUMENTS now", "the login bug"),
            "Fix the login bug now"
        );
        assert_eq!(
            apply_arguments("No placeholder here", "x"),
            "No placeholder here"
        );
        // Multiple occurrences all receive the arguments.
        assert_eq!(
            apply_arguments("$ARGUMENTS and $ARGUMENTS", "a b"),
            "a b and a b"
        );
    }

    #[test]
    fn only_a_leading_slash_word_is_a_command() {
        // Not a command: no slash, or the slash is not at the start.
        assert!(matches!(
            expand_slash_command("plain text"),
            CommandExpansion::NotACommand
        ));
        assert!(matches!(
            expand_slash_command("say /fix later"),
            CommandExpansion::NotACommand
        ));
        // A bare slash or a slash with nothing after it is not a command either.
        assert!(matches!(
            expand_slash_command("/"),
            CommandExpansion::NotACommand
        ));
        assert!(matches!(
            expand_slash_command("//x"),
            CommandExpansion::NotACommand
        ));
    }

    #[test]
    fn a_missing_command_is_reported_not_sent_to_the_model() {
        // With no project open there is nothing to resolve against, so the text goes
        // through; with one, an unknown command must be reported locally rather than
        // expanded into something the model would answer as user input.
        match expand_slash_command("/definitely-not-a-command") {
            CommandExpansion::NotACommand => {
                assert!(engine_state::get_project_path().is_none());
            }
            CommandExpansion::Missing { name, .. } => {
                assert_eq!(name, "definitely-not-a-command");
            }
            CommandExpansion::Expanded(_) => panic!("a command that does not exist cannot expand"),
        }
    }

    #[test]
    fn display_path_prefers_the_project_relative_tail() {
        let path = Path::new("D:/proj/.pulsar/commands/review.md");
        assert_eq!(display_path(path), ".pulsar/commands/review.md");
        // Outside the commands folder the full (separator-normalised) path shows.
        let other = Path::new("D:\\elsewhere\\x.md");
        assert_eq!(display_path(other), "D:/elsewhere/x.md");
    }
}
