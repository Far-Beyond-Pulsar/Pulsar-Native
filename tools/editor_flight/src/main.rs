//! Tests the editor's viewport while its camera moves: starts the real editor
//! on each level of a project it is given, flies the camera along stored
//! paths, near and far, and keeps what each frame took and what it looked like.
//!
//! ```text
//! editor_flight --project <dir> --out <dir>                     every flight in `flights/`
//! editor_flight --project <dir> --out <dir> --flight walk       one of them, or a file of your own
//! editor_flight ... --level scene/hall.level --level scene/town.level   these levels, one after the other
//! editor_flight ... --set rendering/tsr_quality=quality         a project setting for this run only
//! editor_flight ... --smooth                                    the smoothness routes instead
//! editor_flight ... --limit-ms 8.3                              what a frame may take
//! editor_flight ... --play                                      fly the game in Play, not the viewport
//! ```
//!
//! A flight is a JSON file of the arguments of the editor's `viewport_flight`
//! tool without its `folder` (`docs/public/docs/engine-dev/building/mcp.md`). Those directly in `flights/`
//! are relative to the camera the level opens with, so they fly any level;
//! those in a folder there go through places of the levels `STORED` names for
//! them.
//!
//! The smoothness routes (`--smooth`, or named with `--flight`) look for frame
//! spikes: fast motion on the wall clock with no pictures, which would stall
//! the frames. Every flight prints its longest frame, how many are over the
//! limit and the worst of those with what they did.
//!
//! `--play` starts Play on each level, waits for the game to run and flies its
//! free camera along the same paths (a project whose gameplay is scripts; a
//! relative path starts where the level's editor camera is). The game draws
//! one frame a tick, at most the display's refresh.
//!
//! Each writes `<out>/<level>/<flight>/` (`flight.json`, `moving_NN.png`,
//! `settled_NN.png`), which `render_regress flight <folder>` measures; the
//! numbers go to stdout, a line a value, for a regression case's `log` metrics.
//!
//! The editor runs in windows behind the others (`docs/public/docs/engine-dev/building/quiet-launch.md`)
//! and is closed at the end. It writes into the project it opens and into the
//! user's editor settings, as any editor does: give it a copy of a project
//! that matters.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line tool: what it prints is its interface"
)]

mod editor;
mod report;
mod routes;

use clap::Parser;
use editor::Editor;
use engine_fs::virtual_fs;
use report::lines;
use routes::flights;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(about = "Flies the editor's viewport camera along stored paths and measures it")]
struct Cli {
    /// The project to open.
    #[arg(long)]
    project: PathBuf,
    /// A level of it to fly, by its path in the project. May be given again:
    /// each is flown in an editor of its own.
    #[arg(long = "level", default_value = "scene/default.level")]
    levels: Vec<PathBuf>,
    /// A new folder for the results.
    #[arg(long)]
    out: PathBuf,
    /// A stored flight by name, or a file. Default: every stored one that
    /// flies the level.
    #[arg(long = "flight")]
    flights: Vec<String>,
    /// The editor (default: `pulsar_engine` beside this program).
    #[arg(long)]
    editor: Option<PathBuf>,
    /// `<page>/<key>=<value>`: a project setting for this run only.
    #[arg(long = "set")]
    settings: Vec<String>,
    /// Fly the smoothness routes: those of them that fly the level.
    #[arg(long)]
    smooth: bool,
    /// Fly the running game: start Play on each level first, stop it after.
    #[arg(long)]
    play: bool,
    /// A frame longer than this many milliseconds is a spike (default 16.7).
    #[arg(long)]
    limit_ms: Option<f64>,
    /// How long the editor may take to open the level, in seconds.
    #[arg(long, default_value_t = 600)]
    open_limit: u64,
}

/// What a level of `project` is called: its file's name, and the project's
/// for the `default.level` every project has.
fn level_name(project: &Path, level: &Path) -> String {
    let name = level.file_stem().unwrap_or_default();
    let name = match project.file_name() {
        Some(project) if name == "default" => project,
        _ => name,
    };
    name.to_string_lossy().into_owned()
}

/// `project`'s `levels`, by name with their files.
fn levels(project: &Path, levels: &[PathBuf]) -> Result<Vec<(String, PathBuf)>> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for level in levels {
        let file = project.join(level);
        if !virtual_fs::is_file(&file) {
            return Err(format!("{}: no such level", file.display()).into());
        }
        let name = level_name(project, level);
        // Their results would share a folder.
        if found.iter().any(|(other, _)| *other == name) {
            return Err(format!("two levels are named {name}: fly them apart").into());
        }
        found.push((name, file));
    }
    Ok(found)
}

/// `page/key=value` in its parts.
fn setting(text: &str) -> Result<(&str, &str, &str)> {
    let parts = text
        .split_once('=')
        .and_then(|(name, value)| name.split_once('/').map(|(page, key)| (page, key, value)));
    parts.ok_or_else(|| format!("--set {text}: not <page>/<key>=<value>").into())
}

/// Opens `project` on the level `name` at `file`, sets the settings of the run
/// and flies `flights`, each into `out/<flight>`.
fn fly(
    cli: &Cli,
    program: &Path,
    project: &Path,
    (name, file): (&str, &Path),
    flights: Vec<(String, Value)>,
    out: &Path,
) -> Result<()> {
    println!("[{name}] opening {} ...", file.display());
    let limit = Duration::from_secs(cli.open_limit);
    let mut editor = Editor::start(program, project, file, limit)?;
    for text in &cli.settings {
        let (owner, key, value) = setting(text)?;
        editor.call(
            "level_editor_set_session_setting",
            serde_json::json!({ "owner": owner, "key": key, "value": value }),
        )?;
    }
    if cli.play {
        println!("[{name}] starting Play ...");
        editor.play(file, limit)?;
    }
    for (flight, mut arguments) in flights {
        arguments["folder"] = out.join(&flight).display().to_string().into();
        arguments["viewport"] = file.display().to_string().into();
        if let Some(limit) = cli.limit_ms {
            arguments["limit_ms"] = limit.into();
        }
        if cli.play {
            arguments["camera"] = "play".into();
        }
        let flight = format!("{name}/{flight}");
        println!("[{flight}] flying ...");
        let answer = editor.call("viewport_flight", arguments)?;
        for line in lines(&flight, &answer) {
            println!("{line}");
        }
    }
    if cli.play {
        editor.stop(file)?;
    }
    Ok(())
}

fn run(cli: &Cli) -> Result<()> {
    // Everything that can be wrong with what was asked, before an editor starts.
    for text in &cli.settings {
        setting(text)?;
    }
    let project = std::path::absolute(&cli.project)?;
    let runs = levels(&project, &cli.levels)?
        .into_iter()
        .map(|(name, file)| Ok((flights(&name, &cli.flights, cli.smooth)?, name, file)))
        .collect::<Result<Vec<_>>>()?;
    virtual_fs::create_dir_all(&cli.out)?;
    let out = std::path::absolute(&cli.out)?;
    let program = match &cli.editor {
        Some(program) => program.clone(),
        None => std::env::current_exe()?
            .with_file_name(format!("pulsar_engine{}", std::env::consts::EXE_SUFFIX)),
    };
    // A level that fails does not keep the others from flying.
    let mut failed = Vec::new();
    for (flights, name, file) in runs {
        let level = (name.as_str(), file.as_path());
        if let Err(error) = fly(cli, &program, &project, level, flights, &out.join(&name)) {
            println!("[{name}] FAILED: {error}");
            failed.push(name);
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(format!("did not fly to the end: {}", failed.join(", ")).into())
}

fn main() -> std::process::ExitCode {
    match run(&Cli::parse()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("editor_flight: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stored flights keep frames of their whole path, and those that fly
    /// The planet routes keep their heights over the round ground, and are as
    #[test]
    fn a_level_flies_what_is_asked_or_every_flight_for_it() {
        let names = |level: &str, asked: &[&str]| -> Result<Vec<String>> {
            let asked: Vec<String> = asked.iter().map(|&name| name.to_owned()).collect();
            let flights = flights(level, &asked, false)?;
            Ok(flights.into_iter().map(|(name, _)| name).collect())
        };
        assert_eq!(names("a level", &[]).unwrap(), ["walk", "climb"]);
        let sponza = names("intel_sponza_ivy", &[]).unwrap();
        assert_eq!(sponza, ["nave", "aisle", "walk", "climb"]);
        assert_eq!(names("a level", &["climb"]).unwrap(), ["climb"]);
        assert!(names("a level", &["nave"]).is_err(), "through its walls");
        let planet = level_name(
            Path::new("some/voxel_planet"),
            Path::new("scene/default.level"),
        );
        assert_eq!(names(&planet, &[]).unwrap(), ["low", "walk", "climb"]);
        assert!(names("a level", &["no such flight"]).is_err());
        assert_eq!(names("a level", &["turns"]).unwrap(), ["turns"]);
        let smooth = |level: &str| -> Vec<String> {
            let flights = flights(level, &[], true).expect("flights");
            flights.into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(smooth("a level"), ["turns", "dash"]);
        assert_eq!(
            smooth(&planet),
            ["turns", "dash", "cruise", "descent", "updown", "crossing"]
        );
    }

    #[test]
    fn a_level_is_a_file_of_the_project_with_a_name_of_its_own() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples");
        let example = example.join("voxel_planet");
        let level = PathBuf::from("scene/default.level");
        let found = levels(&example, std::slice::from_ref(&level)).expect("its level");
        assert_eq!(found, [("voxel_planet".to_owned(), example.join(&level))]);
        assert!(levels(&example, &[level.clone(), level]).is_err());
        assert!(levels(&example, &["scene/none.level".into()]).is_err());
    }

    #[test]
    fn a_setting_names_its_page_key_and_value() {
        assert_eq!(
            setting("rendering/tsr_quality=quality").expect("a setting"),
            ("rendering", "tsr_quality", "quality")
        );
        assert!(setting("tsr_quality=quality").is_err());
        assert!(setting("rendering/tsr_quality").is_err());
    }
}
