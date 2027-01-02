//! The render regression suite: a fixed set of cases (scenes, the frames
//! taken of them, the measures) with stored references and numbers, run in
//! every rendering phase's gate so a fault shows the day it is introduced.
//!
//! Each plugin owns its cases: `regression/cases.toml` beside its
//! `pulsar-plugin.toml` names an executable the workspace builds (an
//! example, a harness), its arguments and environment, the frames it writes
//! and the metrics taken from them; `regression/refs/<case>/` holds the
//! stored values (`expect.toml`) and reduced reference images. The tool
//! links no plugin: it runs built executables, however the plugins were
//! linked into them.
//!
//! ```text
//! render_regress list                      the cases
//! render_regress exes [cases]              the one cargo build of the tool and their executables
//! render_regress run [cases]               run, judge, report (exit 1 on a failure)
//! render_regress bless [cases]             new references from --runs runs (3) of this committed build
//! render_regress measure <dir>             a burst's temporal measures (shot_PP_*.png by pose)
//! render_regress flight <dir>              a camera flight's moving frames against the settled ones
//! ```
//!
//! `--lock <script> --who <name>` takes a GPU lock script around each run
//! (`<script> <who> <command...>`), so a full suite interleaves with other
//! users of the GPU.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line tool: what it prints is its interface"
)]

mod expect;
mod frames;
mod manifest;
mod metrics;
mod report;
mod run;
mod suite;

use clap::{Args, Parser, Subcommand};
use engine_fs::virtual_fs;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(about = "The render regression suite")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the cases the plugins contribute.
    List,
    /// Print the one cargo build of this tool, the selected cases'
    /// executables and the implementation libraries they load.
    Exes { cases: Vec<String> },
    /// Run the selected cases (default: every case that is not a reference)
    /// and judge them against their stored values.
    Run {
        cases: Vec<String>,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// Make new stored references and values from several runs of this build.
    Bless {
        cases: Vec<String>,
        /// Runs a case (default: the case's own, 3).
        #[arg(long)]
        runs: Option<u32>,
        #[command(flatten)]
        opts: RunOpts,
    },
    /// A burst's temporal measures: `shot_PP_*.png` grouped by pose, else
    /// every PNG in the folder as one burst.
    Measure { dir: PathBuf },
    /// What moving did in a camera flight's folder (the editor's
    /// `viewport_flight` tool): each `moving_NN.png` against its
    /// `settled_NN.png`, and their mean.
    Flight { dir: PathBuf },
}

#[derive(Args)]
struct RunOpts {
    /// The cargo target folder (default: CARGO_TARGET_DIR, else <repo>/target).
    #[arg(long)]
    target_dir: Option<PathBuf>,
    #[arg(long, default_value = "release")]
    profile: String,
    /// Run the executables in this folder instead (a kept baseline).
    #[arg(long)]
    exe_dir: Option<PathBuf>,
    /// A GPU lock script, run as `<script> <who> <command...>`.
    #[arg(long)]
    lock: Option<PathBuf>,
    #[arg(long, default_value = "render-regress")]
    who: String,
    /// `KEY=VALUE` for every case (an A/B switch).
    #[arg(long = "env")]
    env: Vec<String>,
    /// Where the runs and the report go (default: <target>/render_regress/<command>-<time>).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Keep the captured frames (default: only each image's mean is kept).
    #[arg(long)]
    keep_frames: bool,
    /// Fail a case whose GPU time is above its stored band: for the machine
    /// that blessed the references, with nothing else on it.
    #[arg(long)]
    gpu_times: bool,
    /// Retakes of a run whose burst showed event frames.
    #[arg(long, default_value_t = 1)]
    retakes: u32,
    /// Match case names exactly instead of by prefix (avoids matching sibling
    /// variants or reference cases such as `*_reference` / `*_path_traced`).
    #[arg(long)]
    exact: bool,
}

fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .unwrap_or(manifest)
        .to_path_buf()
}

fn git(dir: &Path, args: &[&str]) -> String {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// Whether a checkout's sources differ from its commit. Not its submodules
/// (each is asked itself, and named when off its pin), nor the stored
/// references, which a bless is there to write.
fn changed(dir: &Path) -> bool {
    let refs = format!(":(exclude){}", manifest::REFS_DIR);
    !git(
        dir,
        &[
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--ignore-submodules=all",
            "--",
            ".",
            &refs,
        ],
    )
    .is_empty()
}

/// A repository's commit, `+changes` when its sources differ.
fn commit(dir: &Path) -> String {
    let head = git(dir, &["rev-parse", "--short", "HEAD"]);
    format!("{head}{}", if changed(dir) { " +changes" } else { "" })
}

/// The checkouts a build is made of whose sources differ from their commits:
/// the repository and its submodules.
fn uncommitted(repo: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if changed(repo) {
        found.push("the repository itself".to_owned());
    }
    found.extend(
        git(repo, &["submodule", "status", "--recursive"])
            .lines()
            // `-`: not checked out.
            .filter(|l| !l.starts_with('-'))
            .filter_map(|l| {
                l.trim_start_matches(['+', 'U', ' '])
                    .split_whitespace()
                    .nth(1)
            })
            .filter(|path| changed(&repo.join(path)))
            .map(str::to_owned),
    );
    found
}

/// The build under test: the repository's commit, each case's plugin's,
/// and every submodule off the commit the repository pins, with its own.
fn describe(repo: &Path, cases: &[manifest::Found]) -> String {
    let name = repo.file_name().map_or_else(
        || repo.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut s = format!("Build: {name} {}", commit(repo));
    let mut plugins: Vec<&Path> = cases.iter().map(|f| f.plugin.as_path()).collect();
    plugins.dedup();
    for plugin in plugins {
        let name = plugin.strip_prefix(repo).unwrap_or(plugin);
        let _ = write!(s, "; {} {}", run::slash(name), commit(plugin));
    }
    let off: Vec<String> = git(repo, &["submodule", "status", "--recursive"])
        .lines()
        .filter(|l| l.starts_with('+'))
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(|path| format!("{path} {}", commit(&repo.join(path))))
        .collect();
    if !off.is_empty() {
        let _ = write!(s, ". Submodules off their pins: {}", off.join(", "));
    }
    s
}

fn context(repo: &Path, opts: &RunOpts) -> Result<(run::Context, PathBuf)> {
    let target = opts
        .target_dir
        .clone()
        .or_else(|| std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from))
        .unwrap_or_else(|| repo.join("target"));
    let extra_env = opts
        .env
        .iter()
        .map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .ok_or_else(|| format!("--env {kv}: not KEY=VALUE"))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let lock = match &opts.lock {
        Some(script) if virtual_fs::is_file(script) => {
            Some((run::lock_shell(), script.clone(), opts.who.clone()))
        }
        Some(script) => return Err(format!("no lock script at {}", script.display()).into()),
        None => None,
    };
    let ctx = run::Context {
        repo: repo.to_path_buf(),
        build: target.join(&opts.profile),
        exe_dir: opts.exe_dir.clone(),
        toolchain_lib: run::toolchain_lib(repo),
        lock,
        extra_env,
        cache: target.join("render_regress").join("cache"),
    };
    Ok((ctx, target))
}

fn out_dir(target: &Path, opts: &RunOpts, command: &str) -> PathBuf {
    opts.out.clone().unwrap_or_else(|| {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        target
            .join("render_regress")
            .join(format!("{command}-{secs}"))
    })
}

fn main() {
    let code = match real_main() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("render_regress: {error}");
            2
        }
    };
    std::process::exit(code);
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    let repo = repo_root();
    let all = manifest::discover(&repo)?;
    match cli.command {
        Cmd::List => {
            for f in &all {
                println!(
                    "{}{}  ({}, {})\n    {}",
                    f.case.name,
                    if f.case.reference_only {
                        " [reference]"
                    } else if !f.case.gate {
                        " [not in the gate]"
                    } else {
                        ""
                    },
                    run::slash(f.plugin.strip_prefix(&repo).unwrap_or(&f.plugin)),
                    f.case.exe,
                    f.case.guards.trim().replace('\n', "\n    ")
                );
            }
            Ok(0)
        }
        Cmd::Exes { cases } => {
            println!(
                "{}",
                build_command(&manifest::select(&all, &cases, false)?)?
            );
            Ok(0)
        }
        Cmd::Measure { dir } => measure_dir(&dir),
        Cmd::Flight { dir } => measure_flight(&dir),
        Cmd::Run { cases, opts } => run_cases(
            &repo,
            &all,
            &manifest::select(&all, &cases, opts.exact)?,
            &opts,
        ),
        Cmd::Bless { cases, runs, opts } => {
            let mut picked = manifest::select(&all, &cases, opts.exact)?;
            // References first: other cases compare against them.
            picked.sort_by_key(|f| !f.case.reference_only);
            bless_cases(&repo, &all, &picked, runs, &opts)
        }
    }
}

/// One `cargo build` of this tool, the cases' executables (a package's
/// targets together) and the implementation libraries the workspace's
/// programs load at run time, with the features this package selection gives
/// them (`plugin_builder::implementation_arguments`). The shared libraries
/// are built once for a selection, so programs that run together come from
/// one build. `--lib` builds the implementation libraries, which no target
/// here depends on.
fn build_command(cases: &[manifest::Found]) -> Result<String> {
    let mut packages: Vec<(String, Vec<String>)> = Vec::new();
    for f in cases {
        let target = format!(
            "--{} {}",
            if f.case.example { "example" } else { "bin" },
            f.case.exe
        );
        match packages.iter_mut().find(|(p, _)| *p == f.case.package) {
            Some((_, targets)) if !targets.contains(&target) => targets.push(target),
            Some(_) => {}
            None => packages.push((f.case.package.clone(), vec![target])),
        }
    }
    let tool = env!("CARGO_PKG_NAME");
    let mut selection = vec![tool];
    selection.extend(packages.iter().map(|(package, _)| package.as_str()));
    let examples = cases.iter().any(|f| f.case.example);
    let implementation = plugin_builder::implementation_arguments(&selection, examples)?;
    let mut s = format!(
        "cargo build --release --locked -p {tool} --bin {tool} {} --lib",
        implementation.join(" "),
    );
    for (package, targets) in packages {
        let _ = write!(s, " -p {package} {}", targets.join(" "));
    }
    Ok(s)
}

fn run_cases(
    repo: &Path,
    all: &[manifest::Found],
    picked: &[manifest::Found],
    opts: &RunOpts,
) -> Result<i32> {
    let (ctx, target) = context(repo, opts)?;
    let out = out_dir(&target, opts, "run");
    virtual_fs::create_dir_all(&out)?;
    let mut outcomes = Vec::new();
    for found in picked {
        let case_out = out.join(&found.case.name);
        println!("render_regress: {} ...", found.case.name);
        let outcome =
            suite::run_measured(&ctx, all, found, &case_out, opts.keep_frames, opts.retakes)
                .and_then(|(ran, m, notes)| {
                    suite::judge(found, &case_out, &ran, m, notes, opts.gpu_times)
                })
                .unwrap_or_else(|error| suite::Outcome::error(found, &error.to_string()));
        println!(
            "render_regress: {} {} ({:.0} s)",
            found.case.name,
            if outcome.failed() { "FAIL" } else { "pass" },
            outcome.seconds
        );
        outcomes.push(outcome);
    }
    let text = report::markdown(
        "Render regression report",
        &describe(repo, picked),
        &outcomes,
    );
    let path = out.join("report.md");
    virtual_fs::write_file(&path, text.as_bytes())?;
    println!(
        "{text}
render_regress: report {}",
        path.display()
    );
    Ok(i32::from(outcomes.iter().any(suite::Outcome::failed)))
}

fn bless_cases(
    repo: &Path,
    all: &[manifest::Found],
    picked: &[manifest::Found],
    runs: Option<u32>,
    opts: &RunOpts,
) -> Result<i32> {
    // A stored reference names the build it came from: one nobody can check
    // out again explains nothing when the case fails later.
    if opts.exe_dir.is_some() {
        return Err("bless takes the checkout's own build, not `--exe-dir`".into());
    }
    let changed = uncommitted(repo);
    if !changed.is_empty() {
        return Err(format!(
            "bless takes a committed build; uncommitted changes in: {}",
            changed.join(", ")
        )
        .into());
    }
    let (ctx, target) = context(repo, opts)?;
    let out = out_dir(&target, opts, "bless");
    virtual_fs::create_dir_all(&out)?;
    let build = describe(repo, picked);
    let mut outcomes = Vec::new();
    for found in picked {
        let n = runs.unwrap_or(found.case.runs).max(1);
        let outcome = bless_one(&ctx, all, found, n, &out, &build, opts)
            .unwrap_or_else(|error| suite::Outcome::error(found, &error.to_string()));
        outcomes.push(outcome);
    }
    let text = report::markdown("Render regression references (bless)", &build, &outcomes);
    let path = out.join("report.md");
    virtual_fs::write_file(&path, text.as_bytes())?;
    println!(
        "{text}
render_regress: report {}",
        path.display()
    );
    Ok(i32::from(outcomes.iter().any(suite::Outcome::failed)))
}

/// Blesses one case from `n` runs; the last run judged against what was
/// just stored is the bless's report.
fn bless_one(
    ctx: &run::Context,
    all: &[manifest::Found],
    found: &manifest::Found,
    n: u32,
    out: &Path,
    build: &str,
    opts: &RunOpts,
) -> Result<suite::Outcome> {
    if n < 3 && !found.case.reference_only {
        println!(
            "render_regress: {}: {n} runs measure no usable noise floor (3 or more)",
            found.case.name
        );
    }
    let mut measured = Vec::new();
    let mut last = None;
    let mut seconds = 0.0;
    let mut excluded = Vec::new();
    let mut k = 0;
    // A run the others disagree with is set aside and another taken in its
    // place (as many as the runs asked for at most).
    while measured.len() < n as usize {
        if k >= 2 * n {
            return Err(format!("the runs keep disagreeing: {}", excluded.join("; ")).into());
        }
        let case_out = out.join(format!("{}_{k}", found.case.name));
        println!(
            "render_regress: bless {} run {} ...",
            found.case.name,
            k + 1
        );
        let (ran, m, _) =
            suite::run_measured(ctx, all, found, &case_out, opts.keep_frames, opts.retakes)?;
        seconds += ran.seconds;
        let m = m.ok_or_else(|| {
            format!(
                "run {} did not finish (exit {:?}): see {}",
                k + 1,
                ran.code,
                case_out.join("log.txt").display()
            )
        })?;
        measured.push(m);
        last = Some((ran, case_out));
        k += 1;
        if measured.len() == n as usize {
            if let Some((i, why)) = suite::outlier(&measured)? {
                println!(
                    "render_regress: {}: a run set aside: {why}",
                    found.case.name
                );
                excluded.push(why);
                measured.remove(i);
            }
        }
    }
    let expect = suite::bless(found, &measured, build, excluded.clone())?;
    println!(
        "render_regress: blessed {} ({} values)",
        found.case.name,
        expect.values.len()
    );
    let (ran, case_out) = last.ok_or("no runs")?;
    let mut outcome = suite::judge(found, &case_out, &ran, measured.pop(), Vec::new(), false)?;
    outcome.seconds = seconds;
    outcome
        .notes
        .push(format!("blessed from {n} runs ({:.1} min)", seconds / 60.0));
    for why in excluded {
        outcome.notes.push(format!(
            "a run set aside (it disagreed with the others): {why}"
        ));
    }
    Ok(outcome)
}

/// A measurement's values on one line.
fn line(values: &[(&str, f64)]) -> String {
    let each: Vec<String> = values.iter().map(|(n, v)| format!("{n} {v:.5}")).collect();
    each.join(", ")
}

/// `flight <dir>`: what moving did to each captured frame.
fn measure_flight(dir: &Path) -> Result<i32> {
    let moving = frames::matching(dir, "moving_*.png")?;
    if moving.is_empty() {
        return Err(format!("{} holds no moving_NN.png", dir.display()).into());
    }
    let pairs = metrics::moving_pairs(&moving, &frames::matching(dir, "settled_*.png")?)?;
    for (file, values) in moving.iter().zip(&pairs) {
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        println!("{name}: {}", line(values));
    }
    println!("mean: {}", line(&metrics::mean_of(&pairs)));
    Ok(0)
}

/// `measure <dir>`: the temporal measures of the bursts in a folder.
fn measure_dir(dir: &Path) -> Result<i32> {
    let all = frames::matching(dir, "*.png")?;
    let mut groups: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for file in all {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let key = name
            .strip_prefix("shot_")
            .and_then(|rest| rest.get(..2))
            .map_or_else(|| "burst".to_owned(), |pose| format!("pose {pose}"));
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, files)) => files.push(file),
            None => groups.push((key, vec![file])),
        }
    }
    for (key, files) in groups {
        let burst = frames::load_all(&files)?;
        let values = metrics::temporal(&burst)?;
        println!("{key} ({} frames): {}", files.len(), line(&values));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> RunOpts {
        RunOpts {
            target_dir: None,
            profile: "release".into(),
            exe_dir: None,
            lock: None,
            who: "test".into(),
            env: Vec::new(),
            out: None,
            keep_frames: false,
            gpu_times: false,
            retakes: 0,
            exact: false,
        }
    }

    fn run(dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(done.success(), "git {args:?}");
    }

    /// A new reference must never hide a change that nobody can check out again.
    #[test]
    fn bless_refuses_a_build_that_is_not_committed() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let file = dir.join("shader.wgsl");
        run(dir, &["init", "-q"]);
        virtual_fs::write_file(&file, b"one").unwrap();
        run(dir, &["add", "shader.wgsl"]);
        run(dir, &["commit", "-qm", "one"]);
        assert!(uncommitted(dir).is_empty());

        virtual_fs::write_file(&file, b"two").unwrap();
        let refused = bless_cases(dir, &[], &[], None, &opts()).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("uncommitted changes in: the repository itself"),
            "{refused}"
        );

        let kept = RunOpts {
            exe_dir: Some(dir.to_path_buf()),
            ..opts()
        };
        assert!(bless_cases(dir, &[], &[], None, &kept).is_err());
    }
}
