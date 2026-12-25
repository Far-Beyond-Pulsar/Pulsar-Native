//! What the button shows for a state, and what the Problems panel does. No
//! window is needed for either.

use live_edit_link::{EditResult, PackageResult, Phase, State};
use pulsar_findings::{Category, Finding, Location, Severity};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Look {
    Preparing,
    Building,
    Applying(String),
    /// Nothing waits.
    Ready,
    Waiting(usize),
    /// The compiler or the tool did not take it.
    Errors(usize),
    /// The first edit that needs one.
    NewStart {
        package: String,
        why: String,
    },
}

pub(crate) fn look(state: &State) -> Look {
    match &state.phase {
        Phase::Preparing => return Look::Preparing,
        Phase::Building => return Look::Building,
        Phase::Applying { package } => return Look::Applying(package.clone()),
        Phase::Ready => {}
    }
    let mut errors = false;
    for PackageResult {
        package, result, ..
    } in &state.results
    {
        match result {
            EditResult::NewStart { why } => {
                return Look::NewStart {
                    package: package.clone(),
                    why: why.clone(),
                };
            }
            EditResult::Errors { .. } | EditResult::Failed { .. } => errors = true,
            EditResult::Live { .. } | EditResult::Unused => {}
        }
    }
    match state.waiting.len() {
        count if errors => Look::Errors(count),
        0 => Look::Ready,
        count => Look::Waiting(count),
    }
}

/// One finding for each compile error.
pub(crate) fn findings(state: &State) -> Vec<Finding> {
    let mut findings = Vec::new();
    for PackageResult {
        package, result, ..
    } in &state.results
    {
        let EditResult::Errors { errors, hint } = result else {
            continue;
        };
        for (index, error) in errors.iter().enumerate() {
            let detail = match hint {
                Some(hint) => format!("{hint}\n\n{}", error.rendered),
                None => error.rendered.clone(),
            };
            let mut finding = Finding::new(
                format!("{package}:{index}"),
                Category::Code,
                Severity::Error,
                error.message.clone(),
            )
            .subject(package.clone())
            .detail(detail);
            if let Some(path) = &error.file {
                // Opening does not go to the line yet, so the row says it.
                finding = finding
                    .metric(format!("{}:{}", error.line, error.column))
                    .location(Location::File {
                        path: path.clone(),
                        line: error.line as usize,
                        column: error.column as usize,
                    });
            }
            findings.push(finding);
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use live_edit_link::CompileError;

    fn state(results: Vec<EditResult>, waiting: &[&str]) -> State {
        State {
            phase: Phase::Ready,
            on_save: false,
            waiting: waiting.iter().map(|name| (*name).to_owned()).collect(),
            results: results
                .into_iter()
                .enumerate()
                .map(|(number, result)| PackageResult {
                    package: format!("p{number}"),
                    number: number as u64,
                    result,
                })
                .collect(),
        }
    }

    #[test]
    fn a_new_start_comes_before_errors_and_waiting() {
        let errors = EditResult::Errors {
            errors: vec![CompileError {
                message: "no".into(),
                rendered: "error: no".into(),
                file: Some("a.rs".into()),
                line: 3,
                column: 5,
            }],
            hint: None,
        };
        assert_eq!(look(&state(vec![], &[])), Look::Ready);
        assert_eq!(look(&state(vec![], &["a", "b"])), Look::Waiting(2));
        assert_eq!(look(&state(vec![errors.clone()], &["p0"])), Look::Errors(1));
        let start = EditResult::NewStart { why: "w".into() };
        let both = state(vec![errors, start], &["p0", "p1"]);
        assert!(matches!(look(&both), Look::NewStart { .. }));
        let found = findings(&both);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].metric.as_deref(), Some("3:5"));
    }
}
