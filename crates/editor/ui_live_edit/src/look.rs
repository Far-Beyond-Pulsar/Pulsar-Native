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
    /// The compiler or the tool did not take some of these.
    Errors(usize),
    /// All that waits needs one.
    NewStart,
}

pub(crate) fn look(state: &State) -> Look {
    match &state.phase {
        Phase::Preparing => return Look::Preparing,
        Phase::Building => return Look::Building,
        Phase::Applying { package } => return Look::Applying(package.clone()),
        Phase::Ready => {}
    }
    // An edit that needs a new start does not keep the others from going in.
    let (mut starts, mut errors) = (0, false);
    for PackageResult { result, .. } in waiting_results(state) {
        match result {
            EditResult::NewStart { .. } => starts += 1,
            EditResult::Errors { .. } | EditResult::Failed { .. } => errors = true,
            EditResult::Live { .. } | EditResult::Unused => {}
        }
    }
    match state.waiting.len().saturating_sub(starts) {
        0 if starts > 0 => Look::NewStart,
        0 => Look::Ready,
        count if errors => Look::Errors(count),
        count => Look::Waiting(count),
    }
}

/// Every edit that needs a new start, and why.
pub(crate) fn reasons(state: &State) -> Vec<String> {
    waiting_results(state)
        .filter_map(|one| match &one.result {
            EditResult::NewStart { why } => Some(format!("{}: {why}", one.package)),
            _ => None,
        })
        .collect()
}

fn waiting_results(state: &State) -> impl Iterator<Item = &PackageResult> {
    let results = state.results.iter();
    results.filter(|one| state.waiting.contains(&one.package))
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
    fn a_new_start_is_offered_once_nothing_else_can_go_in() {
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
        // Not tried yet, or did not compile: that goes first.
        let one = state(vec![start.clone()], &["p0", "other"]);
        assert_eq!(look(&one), Look::Waiting(1));
        let all = state(vec![start.clone(), start.clone()], &["p0", "p1"]);
        assert_eq!(look(&all), Look::NewStart);
        assert_eq!(reasons(&all), ["p0: w", "p1: w"]);
        let both = state(vec![errors, start], &["p0", "p1"]);
        assert_eq!(look(&both), Look::Errors(1));
        assert_eq!(reasons(&both), ["p1: w"]);
        let found = findings(&both);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].metric.as_deref(), Some("3:5"));
    }
}
