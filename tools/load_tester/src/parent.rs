//! The run: finds what the install ships, starts the test processes and
//! reports.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use pulsar_install_layout::{plugin_library_extension, InstallLayout};

use crate::registrations::Report;
use crate::report::{is_refusal, Outcome, Status};
use crate::{child, Options};

pub fn run(options: &Options) -> ExitCode {
    let plugins = libraries(&InstallLayout::new(&options.install).plugins_dir(), options);
    println!(
        "install {}: {} plugin librar(ies)",
        options.install.display(),
        plugins.len()
    );
    if plugins.is_empty() {
        println!("FAILED: nothing to test");
        return ExitCode::FAILURE;
    }

    let mut alone = Vec::new();
    // The registration check of each process that finished, by what it loaded.
    let mut registrations = Vec::new();
    for library in &plugins {
        let (outcomes, report) = in_a_process(std::slice::from_ref(library), options);
        for outcome in outcomes {
            print("alone", &outcome);
            if let Some(report) = &report {
                println!(
                    "{:>8}  registrations {}: {}",
                    "alone",
                    outcome.file,
                    report.summary()
                );
                registrations.push((outcome.file.clone(), report.clone()));
            }
            alone.push(outcome);
        }
    }
    let together = if plugins.len() > 1 {
        let (outcomes, report) = in_a_process(&plugins, options);
        if let Some(report) = report {
            println!("together  registrations: {}", report.summary());
            registrations.push(("together".to_owned(), report));
        }
        for outcome in &outcomes {
            // Said once above if it is the same.
            if outcome.status == Status::Failed || outcome.status == Status::NeedsDependency {
                print("together", outcome);
            }
        }
        outcomes
    } else {
        Vec::new()
    };

    let mut failures = failures(&alone, &together);
    failures.extend(registration_failures(&registrations, !plugins.is_empty()));
    if let Some(file) = &options.report {
        let report = serde_json::json!({
            "alone": alone, "together": together, "failures": failures,
            "registrations": registrations.iter().cloned()
                .collect::<std::collections::BTreeMap<_, _>>(),
        });
        if let Err(error) = std::fs::write(file, report.to_string()) {
            println!("FAILED: could not write {}: {error}", file.display());
            return ExitCode::FAILURE;
        }
    }
    if failures.is_empty() {
        println!("PASSED: {} plugin librar(ies) load", plugins.len());
        ExitCode::SUCCESS
    } else {
        println!("FAILED: {}", failures.join(", "));
        ExitCode::FAILURE
    }
}

/// The processes whose registries did not answer for what their libraries
/// registered. A run in which no library added anything checked nothing, and
/// fails too.
fn registration_failures(reports: &[(String, Report)], any_plugins: bool) -> Vec<String> {
    let mut failed: Vec<String> = reports
        .iter()
        .filter(|(_, report)| report.missing_total() > 0)
        .map(|(loaded, _)| format!("registrations ({loaded})"))
        .collect();
    if any_plugins && reports.iter().all(|(_, report)| report.added_total() == 0) {
        failed.push("registrations (no library added any: nothing was checked)".to_owned());
    }
    failed
}

/// The files that failed. Needing a dependency is a failure only when the run
/// with every library has it too (or there is no such run).
fn failures(alone: &[Outcome], together: &[Outcome]) -> Vec<String> {
    let mut failed: Vec<String> =
        alone
            .iter()
            .filter(|outcome| match outcome.status {
                Status::Failed => true,
                Status::NeedsDependency => together.is_empty(),
                Status::Loaded | Status::Linked => false,
            })
            .chain(together.iter().filter(|outcome| {
                matches!(outcome.status, Status::Failed | Status::NeedsDependency)
            }))
            .map(|outcome| outcome.file.clone())
            .collect();
    failed.sort();
    failed.dedup();
    failed
}

fn print(run: &str, outcome: &Outcome) {
    println!(
        "{run:>8}  {:<16} {:<40} {}",
        format!("{:?}", outcome.status),
        outcome.file,
        outcome.detail
    );
}

fn libraries(folder: &Path, options: &Options) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e == plugin_library_extension())
        })
        .filter(|path| {
            options.only.as_ref().is_none_or(|only| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains(only.as_str()))
            })
        })
        .collect();
    found.sort();
    found
}

/// Loads `libraries` in one child process. Every library gets an outcome, also
/// when the process dies or hangs; the registration report comes only from a
/// process that got that far.
fn in_a_process(libraries: &[PathBuf], options: &Options) -> (Vec<Outcome>, Option<Report>) {
    // The run with every library has their whole time.
    let timeout = if libraries.len() > 1 {
        options.timeout * 3
    } else {
        options.timeout
    };
    let names: Vec<String> = libraries
        .iter()
        .filter_map(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .collect();
    let fail_all = |reason: String| {
        let outcomes = names
            .iter()
            .map(|name| Outcome::new(name, Status::Failed, &reason))
            .collect::<Vec<_>>();
        (outcomes, None)
    };
    let spawned = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg(child::FLAG)
            .args(options.lazy_registries.then_some(child::LAZY_FLAG))
            .args(libraries)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    });
    let mut process = match spawned {
        Ok(process) => process,
        Err(error) => return fail_all(format!("could not start a test process: {error}")),
    };
    // Read on threads, so a full pipe never looks like a hang.
    let stdout = drain(process.stdout.take());
    let stderr = drain(process.stderr.take());
    let started = Instant::now();
    let status = loop {
        match process.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = process.kill();
                let _ = process.wait();
                break None;
            }
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();

    let ended = match status {
        None => format!("did not finish in {}s", timeout.as_secs()),
        Some(status) => format!("the test process ended with {status}"),
    };
    let clean = status.is_some_and(|status| status.success());
    let report = stdout.lines().find_map(Report::parse);
    (judge(&names, &stdout, &stderr, clean, &ended), report)
}

fn judge(names: &[String], stdout: &str, stderr: &str, clean: bool, ended: &str) -> Vec<Outcome> {
    let said: Vec<Outcome> = stdout.lines().filter_map(Outcome::parse).collect();
    let last_step = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with("loading ") || line.starts_with("installing "))
        .unwrap_or("before any library");
    let refusals: Vec<&str> = stderr.lines().filter(|line| is_refusal(line)).collect();
    names
        .iter()
        .map(|name| {
            let outcome = said.iter().find(|outcome| &outcome.file == name);
            // A refusal is the library's whose path or name the line carries; with
            // one library in the process, every one is its own.
            let own: Vec<&str> = refusals
                .iter()
                .copied()
                .filter(|line| names.len() == 1 || line.contains(name.as_str()))
                .collect();
            match outcome {
                Some(outcome) if outcome.status == Status::Loaded && !own.is_empty() => {
                    Outcome::new(name, Status::Failed, own.join(" | "))
                }
                Some(outcome) if clean => outcome.clone(),
                // It reported, then the process died: not a pass.
                Some(outcome) if outcome.status == Status::Failed => outcome.clone(),
                _ => Outcome::new(
                    name,
                    Status::Failed,
                    format!(
                        "{ended} ({last_step}) {}",
                        stderr.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
                    ),
                ),
            }
        })
        .collect()
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        vec!["a.dll".into()]
    }

    fn loaded() -> String {
        Outcome::new("a.dll", Status::Loaded, "a").line()
    }

    #[test]
    fn a_clean_load_passes() {
        let judged = judge(&names(), &loaded(), "", true, "ended");
        assert_eq!(judged[0].status, Status::Loaded);
    }

    #[test]
    fn a_crash_or_silence_fails_and_names_the_step() {
        let judged = judge(&names(), "installing a.dll", "", false, "ended with 5");
        assert_eq!(judged[0].status, Status::Failed);
        assert!(judged[0].detail.contains("installing a.dll"));
        let judged = judge(&names(), &loaded(), "", false, "ended with 5");
        assert_eq!(judged[0].status, Status::Failed);
        assert_eq!(
            judge(&names(), "", "", true, "ended")[0].status,
            Status::Failed
        );
    }

    #[test]
    fn a_logged_refusal_fails_a_library_that_loaded() {
        let judged = judge(
            &names(),
            &loaded(),
            "WARN refused the host profiler",
            true,
            "",
        );
        assert_eq!(judged[0].status, Status::Failed);
    }

    #[test]
    fn a_missing_registration_fails_and_so_does_checking_nothing() {
        let mut report = Report::default();
        assert_eq!(
            registration_failures(&[("a.dll".into(), report.clone())], true).len(),
            1,
            "nothing added"
        );
        report.added.insert("class".into(), 1);
        assert!(registration_failures(&[("a.dll".into(), report.clone())], true).is_empty());
        report.missing.insert("class".into(), 1);
        assert_eq!(
            registration_failures(&[("a.dll".into(), report)], true),
            ["registrations (a.dll)"]
        );
        assert!(registration_failures(&[], false).is_empty());
    }

    #[test]
    fn a_dependency_only_fails_if_it_stays_unmet_together() {
        let needs = vec![Outcome::new("a.dll", Status::NeedsDependency, "")];
        let loaded = vec![Outcome::new("a.dll", Status::Loaded, "")];
        assert!(failures(&needs, &loaded).is_empty());
        assert_eq!(failures(&needs, &needs), ["a.dll"]);
        assert_eq!(failures(&needs, &[]), ["a.dll"]);
    }
}
