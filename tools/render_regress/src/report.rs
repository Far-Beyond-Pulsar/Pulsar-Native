//! The report: one Markdown file a reviewer reads and a coordinator pastes
//! into a pull request.

use crate::expect::{Check, Verdict};
use crate::suite::Outcome;
use std::fmt::Write as _;

fn number(v: f64) -> String {
    if !v.is_finite() {
        return "none".into();
    }
    let a = v.abs();
    if a == 0.0 {
        "0".into()
    } else if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.3}")
    } else {
        format!("{v:.5}")
    }
}

/// The report for `outcomes`, run on `build`.
pub fn markdown(title: &str, build: &str, outcomes: &[Outcome]) -> String {
    let failed = outcomes.iter().filter(|o| o.failed()).count();
    let seconds: f64 = outcomes.iter().map(|o| o.seconds).sum();
    let mut s = format!(
        "# {title}\n\n{build}\n\n**{}**: {} cases, {} passed, {failed} failed; {:.1} min of runs.\n\n\
         A value passes within its tolerance of the stored reference (`max(3 x noise, resolution)`, \
         the noise measured over the bless runs of one build); a distance to a path tracer's image \
         (`ratio`, `mre`) fails only when it grows. `max` is the case's own bound. Rows marked \
         *report* are GPU times and frame statistics: this machine's only, and a failure only for a \
         GPU time above its band in a run with `--gpu-times`.\n\n",
        if failed == 0 { "PASS" } else { "FAIL" },
        outcomes.len(),
        outcomes.len() - failed,
        seconds / 60.0
    );
    s.push_str("| case | verdict | wall s |\n|---|---|---|\n");
    for o in outcomes {
        let _ = writeln!(
            s,
            "| {} | {} | {:.0} |",
            o.name,
            if o.failed() { "FAIL" } else { "pass" },
            o.seconds
        );
    }
    for o in outcomes {
        let _ = write!(
            s,
            "\n## {} — {}\n\n{}\n\n",
            o.name,
            if o.failed() { "FAIL" } else { "pass" },
            o.guards.trim()
        );
        if o.code != Some(0) {
            let _ = write!(
                s,
                "The run did not finish: exit code {} (127: not started; 124 or none: past its \
                 time limit).\n\n",
                o.code.map_or("none".into(), |c| c.to_string())
            );
        }
        if !o.rows.is_empty() {
            s.push_str("| value | measured | reference | noise | tolerance | verdict |\n|---|---|---|---|---|---|\n");
        }
        for r in &o.rows {
            let (reference, noise, tolerance) = match &r.stored {
                Some(v) => {
                    let tol = match v.check {
                        Check::Below => format!("<= {}", number(v.tolerance)),
                        Check::Truth => format!("no further + {}", number(v.tolerance)),
                        _ => format!("± {}", number(v.tolerance)),
                    };
                    (number(v.reference), number(v.noise), tol)
                }
                None => ("none".into(), "".into(), "".into()),
            };
            let tolerance = match r.limit {
                Some(max) => format!("{tolerance}; max {}", number(max)),
                None => tolerance,
            };
            let verdict = match r.verdict {
                Verdict::Pass => "pass",
                Verdict::Fail => "**FAIL**",
                Verdict::Report => "report",
                Verdict::Above => "report, **above its band**",
            };
            let _ = writeln!(
                s,
                "| {} | {} | {reference} | {noise} | {tolerance} | {verdict} |",
                r.name,
                number(r.measured)
            );
        }
        for note in &o.notes {
            let _ = write!(s, "\n- {note}");
        }
        s.push('\n');
    }
    s
}
