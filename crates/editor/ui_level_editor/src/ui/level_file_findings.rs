//! Problems panel findings for the files of a level (`level_files`):
//! what somebody has to look at, most often after a merge.

use std::path::Path;

use level_files::Problem;
use pulsar_findings::{Action, Category, Finding, Severity};

/// Files listed one by one; the rest are summed up.
const LISTED: usize = 50;

pub(super) fn source(level: &Path) -> String {
    format!("Level files#{}", level.display())
}

/// What is wrong with the files of the level `path`. It reads them all.
pub(super) fn findings(path: &Path) -> Vec<Finding> {
    // First: reading them is what finds a save that was interrupted.
    let mut findings = of_objects(path);
    // Of a level in one file too: it may have been about to be split.
    findings.extend(of_unfinished_saves(path));
    findings
}

fn of_unfinished_saves(path: &Path) -> Option<Finding> {
    let files = level_files::unfinished_saves(path);
    if files.is_empty() {
        return None;
    }
    let files: Vec<_> = files.iter().map(|it| it.display().to_string()).collect();
    let finding = Finding::new(
        "unfinished-save",
        Category::Project,
        Severity::Error,
        "A save of this level was interrupted and is not finished",
    );
    let detail = format!("The level's files had changed since, so they were left alone: some may be from that save and some from before it. What it was to write is in {}. Delete that when nothing in it is needed.", files.join(", "));
    Some(finding.detail(detail).subject(subject(path)))
}

fn of_objects(path: &Path) -> Vec<Finding> {
    // One that was never saved has none.
    if !engine_fs::virtual_fs::is_file(path) {
        return Vec::new();
    }
    match level_files::read(path) {
        Ok(read) => listed(path, &read.problems),
        Err(error) => vec![Finding::new(
            "level",
            Category::Project,
            Severity::Error,
            "The level cannot be read",
        )
        .detail(format!("{error:#}"))
        .subject(subject(path))],
    }
}

fn subject(level: &Path) -> String {
    let name = level.file_stem().unwrap_or_default().to_string_lossy();
    format!("Level files: {name}")
}

fn listed(level: &Path, problems: &[Problem]) -> Vec<Finding> {
    let mut findings: Vec<Finding> = problems.iter().take(LISTED).map(describe).collect();
    if problems.len() > LISTED {
        findings.push(Finding::new(
            "more",
            Category::Project,
            Severity::Warning,
            format!("{} more problems", problems.len() - LISTED),
        ));
    }
    let subject = subject(level);
    let all = findings.into_iter();
    all.map(|finding| finding.subject(subject.clone()))
        .collect()
}

fn describe(problem: &Problem) -> Finding {
    let finding = |key: String, severity, title: String, detail: String| {
        Finding::new(key, Category::Project, severity, title).detail(detail)
    };
    let open = |finding: Finding, file: &Path| {
        let path = file.to_path_buf();
        finding.action(
            "Open the file",
            Action::OpenFile {
                path,
                line: 1,
                column: 1,
            },
        )
    };
    let name = |file: &Path| {
        let name = file.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    match problem {
        Problem::Unreadable { file, error } => {
            let title = format!("An object is not in the level: {} cannot be read", name(file));
            let detail = format!("{error}. Repair the file, or take it from version control, and open the level again. A save leaves the file as it is.");
            let key = format!("unreadable|{}", file.display());
            open(finding(key, Severity::Error, title, detail), file)
        }
        Problem::Duplicate { file, id } => {
            let title = format!("{} is a second file of one object", name(file));
            let detail = format!("The object {id} is in its own file too, and that one is used. Delete this file if nothing in it is needed.");
            let key = format!("duplicate|{}", file.display());
            open(finding(key, Severity::Warning, title, detail), file)
        }
        Problem::NoParent { id, parent } => finding(
            format!("no-parent|{id}"),
            Severity::Warning,
            format!("The parent of the object {id} is not in the level"),
            format!("It was under {parent}, and is at the top of the level now."),
        ),
        Problem::SharedId { id, name, own } => finding(
            format!("shared-id|{own}"),
            Severity::Warning,
            format!("Two objects have the id {id}"),
            format!("Most often two people added one each. {name} is {own} now, and is saved so. What named it by the old id names the other object: check links to it."),
        ),
        Problem::UnderItself { id, parent } => finding(
            format!("under-itself|{id}"),
            Severity::Warning,
            format!("The object {id} is under itself"),
            format!("Its parent {parent} is under it, so it is at the top of the level now. Two people may have moved the two at once."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_file_is_listed_and_a_level_in_one_file_has_none() {
        let folder = tempfile::tempdir().unwrap();
        let level = folder.path().join("town.level");
        std::fs::write(&level, r#"{"version":"2.3","objects":[]}"#).unwrap();
        assert!(findings(&level).is_empty());

        std::fs::write(&level, r#"{"version":"3.0"}"#).unwrap();
        let part = folder.path().join("town.objects/ab");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("ab12.object"), "<<<<<<< ours").unwrap();
        let found = findings(&level);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Error);
        assert!(found[0].title.contains("ab12.object"), "{}", found[0].title);
    }

    #[test]
    fn a_save_that_is_not_finished_is_listed_until_its_file_is_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let level = folder.path().join("town.level");
        let objects = folder.path().join("town.objects");
        std::fs::create_dir_all(&objects).unwrap();
        let kept = objects.join("save.journal.old");
        for header in [r#"{"version":"2.3","objects":[]}"#, r#"{"version":"3.0"}"#] {
            std::fs::write(&level, header).unwrap();
            std::fs::write(&kept, "{}").unwrap();
            let found = findings(&level);
            assert_eq!(found.len(), 1, "{header}");
            assert_eq!(found[0].key, "unfinished-save");
            std::fs::remove_file(&kept).unwrap();
            assert!(findings(&level).is_empty(), "{header}");
        }
    }

    #[test]
    fn a_long_list_is_cut() {
        let problem = |n: usize| Problem::NoParent {
            id: format!("{n}"),
            parent: "gone".into(),
        };
        let problems: Vec<Problem> = (0..LISTED + 7).map(problem).collect();
        let found = listed(Path::new("town.level"), &problems);
        assert_eq!(found.len(), LISTED + 1);
        assert_eq!(found[LISTED].title, "7 more problems");
    }
}
