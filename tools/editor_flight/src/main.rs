//! Tests the editor's viewport while its camera moves: starts the real editor
//! on each project it is given, flies the camera along stored paths, near and
//! far, and keeps what each frame took and what it looked like.
//!
//! ```text
//! editor_flight --project <dir> --out <dir>                     every flight in `flights/`
//! editor_flight --project <dir> --out <dir> --flight walk       one of them, or a file of your own
//! editor_flight --project <folder of projects> --out <dir>      every project in it, one after the other
//! editor_flight ... --set rendering/tsr_quality=quality         a project setting for this run only
//! ```
//!
//! A flight is a JSON file of the arguments of the editor's `viewport_flight`
//! tool without its `folder` (`.agents/MCP.md`). Those directly in `flights/`
//! are relative to the camera the level opens with, so they fly any level;
//! those in `flights/<project>/` go through places of that project's level
//! and fly it alone (a project is known by its folder's name). Each writes
//! `<out>/<project>/<flight>/` (`flight.json`, `moving_NN.png`,
//! `settled_NN.png`), which `render_regress flight <folder>` measures; the
//! numbers go to stdout, a line a value, for a regression case's `log` metrics.
//!
//! The editor runs in windows behind the others (`.agents/QUIET_LAUNCH.md`)
//! and is closed at the end. It writes into the project it opens and into the
//! user's editor settings, as any editor does: give it a copy of a project
//! that matters.

mod editor;

use clap::Parser;
use editor::Editor;
use engine_fs::virtual_fs;
use pulsar_plugins::PROJECT_FILE;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(about = "Flies the editor's viewport camera along stored paths and measures it")]
struct Cli {
    /// The project to open (its start level is flown), or a folder of
    /// projects: each of them. May be given again.
    #[arg(long = "project", required = true)]
    projects: Vec<PathBuf>,
    /// A new folder for the results.
    #[arg(long)]
    out: PathBuf,
    /// A stored flight by name, or a file. Default: every stored one that
    /// flies the project.
    #[arg(long = "flight")]
    flights: Vec<String>,
    /// The editor (default: `pulsar_engine` beside this program).
    #[arg(long)]
    editor: Option<PathBuf>,
    /// `<page>/<key>=<value>`: a project setting for this run only.
    #[arg(long = "set")]
    settings: Vec<String>,
    /// How long the editor may take to open the level, in seconds.
    #[arg(long, default_value_t = 600)]
    open_limit: u64,
}

/// A flight of `flights/`.
struct Stored {
    /// The one project it flies (its folder's name), if not any.
    project: Option<&'static str>,
    name: &'static str,
    text: &'static str,
}

const STORED: &[Stored] = &[
    Stored {
        project: None,
        name: "walk",
        text: include_str!("../flights/walk.json"),
    },
    Stored {
        project: None,
        name: "climb",
        text: include_str!("../flights/climb.json"),
    },
];

/// The stored flights that fly `project`, its own first.
fn stored(project: &str) -> Vec<&'static Stored> {
    let mut flights: Vec<&Stored> = STORED
        .iter()
        .filter(|flight| flight.project.is_none_or(|only| only == project))
        .collect();
    flights.sort_by_key(|flight| flight.project.is_none());
    flights
}

/// `project`'s flights, by name with their arguments: those `asked` for, or
/// every stored one that flies it.
fn flights(project: &str, asked: &[String]) -> Result<Vec<(String, Value)>> {
    let stored = stored(project);
    let parse = |flight: &Stored| Ok((flight.name.to_owned(), serde_json::from_str(flight.text)?));
    if asked.is_empty() {
        return stored.into_iter().map(parse).collect();
    }
    let find = |asked: &String| {
        if let Some(flight) = stored.iter().find(|flight| flight.name == asked) {
            return parse(flight);
        }
        let path = Path::new(asked);
        if !virtual_fs::is_file(path) {
            let names: Vec<&str> = stored.iter().map(|flight| flight.name).collect();
            let names = names.join(", ");
            return Err(format!("{asked} is neither a file nor one of {names}").into());
        }
        let arguments: Value = serde_json::from_str(&virtual_fs::read_to_string(path)?)
            .map_err(|e| format!("{asked}: {e}"))?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Ok((name.into_owned(), arguments))
    };
    asked.iter().map(find).collect()
}

/// The projects `given` names, by name with their folder: each a project's
/// folder, or a folder of them.
fn projects(given: &[PathBuf]) -> Result<Vec<(String, PathBuf)>> {
    let is_project = |folder: &Path| virtual_fs::is_file(&folder.join(PROJECT_FILE));
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for folder in given {
        let folder = std::path::absolute(folder)?;
        let mut here = Vec::new();
        if is_project(&folder) {
            here.push(folder.clone());
        } else {
            let entries = virtual_fs::list_dir(&folder)?.into_iter();
            here.extend(
                entries
                    .map(|e| folder.join(e.name))
                    .filter(|f| is_project(f)),
            );
            here.sort();
        }
        if here.is_empty() {
            return Err(format!("{}: no project there", folder.display()).into());
        }
        for folder in here {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            if found.iter().any(|(other, _)| *other == name) {
                return Err(format!("two projects are named {name}").into());
            }
            found.push((name.into_owned(), folder));
        }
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

/// A flight's answer as lines of one number each, after its name and leg.
fn lines(name: &str, answer: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let resolution = &answer["resolution"];
    lines.push(format!(
        "[{name}] internal {} output {} upscaling {}",
        resolution["internal"], resolution["output"], resolution["upscaling"]
    ));
    if answer["start"]["settled"] == false {
        lines.push(format!(
            "[{name}] WARNING: its first view never came to rest"
        ));
    }
    for (i, leg) in answer["legs"].as_array().into_iter().flatten().enumerate() {
        let at = format!("[{name}.{i}]");
        lines.push(format!("{at} fps {}", leg["fps"]));
        for (label, times) in [
            ("frame", &leg["interval_ms"]),
            ("cpu", &leg["cpu_ms"]),
            ("gpu", &leg["gpu_ms"]),
        ] {
            for value in ["mean", "p95", "max"] {
                lines.push(format!("{at} {label}_{value}_ms {}", times[value]));
            }
        }
        for pass in leg["gpu_passes"].as_array().into_iter().flatten() {
            lines.push(format!(
                "{at} pass {} {}",
                pass["pass"].as_str().unwrap_or_default(),
                pass["gpu_ms"]
            ));
        }
    }
    for (i, kept) in answer["captures"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if kept["settled"] == false {
            lines.push(format!("[{name}] WARNING: capture {i} never came to rest"));
        }
    }
    lines
}

/// Opens the project at `folder`, sets `settings` for the run and flies
/// `flights`, each into `out/<flight>`.
fn fly(
    cli: &Cli,
    program: &Path,
    (project, folder): &(String, PathBuf),
    flights: Vec<(String, Value)>,
    out: &Path,
) -> Result<()> {
    println!("[{project}] opening {} ...", folder.display());
    let editor = Editor::start(program, folder, Duration::from_secs(cli.open_limit))?;
    for text in &cli.settings {
        let (owner, key, value) = setting(text)?;
        editor.call(
            "level_editor_set_session_setting",
            serde_json::json!({ "owner": owner, "key": key, "value": value }),
        )?;
    }
    for (name, mut arguments) in flights {
        arguments["folder"] = out.join(&name).display().to_string().into();
        let name = format!("{project}/{name}");
        println!("[{name}] flying ...");
        let answer = editor.call("viewport_flight", arguments)?;
        for line in lines(&name, &answer) {
            println!("{line}");
        }
    }
    Ok(())
}

fn run(cli: &Cli) -> Result<()> {
    // Everything that can be wrong with what was asked, before an editor starts.
    for text in &cli.settings {
        setting(text)?;
    }
    let runs = projects(&cli.projects)?
        .into_iter()
        .map(|project| Ok((flights(&project.0, &cli.flights)?, project)))
        .collect::<Result<Vec<_>>>()?;
    virtual_fs::create_dir_all(&cli.out)?;
    let out = std::path::absolute(&cli.out)?;
    let program = match &cli.editor {
        Some(program) => program.clone(),
        None => std::env::current_exe()?
            .with_file_name(format!("pulsar_engine{}", std::env::consts::EXE_SUFFIX)),
    };
    // A project that fails does not keep the others from flying.
    let mut failed = Vec::new();
    for (flights, project) in runs {
        if let Err(error) = fly(cli, &program, &project, flights, &out.join(&project.0)) {
            println!("[{}] FAILED: {error}", project.0);
            failed.push(project.0);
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
    use serde_json::json;

    /// The stored flights keep frames of their whole path, and those that fly
    /// any level start where its camera is.
    #[test]
    fn the_stored_flights_are_whole() {
        for stored in STORED {
            let name = stored.name;
            let flight: Value = serde_json::from_str(stored.text).expect(name);
            let keys = flight["keys"].as_array().expect("keys");
            let seconds: Vec<f64> = keys
                .iter()
                .map(|key| key["seconds"].as_f64().expect("seconds"))
                .collect();
            assert_eq!(seconds[0], 0.0, "{name}");
            assert!(seconds.windows(2).all(|p| p[0] < p[1]), "{name}");
            if stored.project.is_none() {
                assert_eq!(flight["relative"], true, "{name}");
                for axis in ["x", "y", "z", "yaw", "pitch"] {
                    assert_eq!(keys[0][axis].as_f64(), Some(0.0), "{name} {axis}");
                }
            }
            let captures = flight["captures"].as_array().expect("captures");
            assert!(captures.len() >= 4, "{name}");
            assert!(captures.iter().all(|at| at
                .as_f64()
                .is_some_and(|at| at <= seconds[seconds.len() - 1])));
        }
    }

    #[test]
    fn a_project_flies_what_is_asked_or_every_flight_for_it() {
        let names = |asked: &[String]| -> Vec<String> {
            let flights = flights("a project", asked).expect("flights");
            flights.into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(names(&[]), ["walk", "climb"]);
        assert_eq!(names(&["climb".to_owned()]), ["climb"]);
        assert!(flights("a project", &["no such flight".to_owned()]).is_err());
    }

    #[test]
    fn a_folder_of_projects_is_each_of_them() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples");
        let names = |given: &[PathBuf]| -> Vec<String> {
            let found = projects(given).expect("projects");
            found.into_iter().map(|(name, _)| name).collect()
        };
        let one = examples.join("voxel_planet");
        assert_eq!(names(std::slice::from_ref(&one)), ["voxel_planet"]);
        let all = names(std::slice::from_ref(&examples));
        assert!(
            all.len() > 1 && all.contains(&"voxel_planet".to_owned()),
            "{all:?}"
        );
        assert!(
            projects(&[one, examples.clone()]).is_err(),
            "one name twice"
        );
        assert!(projects(&[examples.join("voxel_planet/scene")]).is_err());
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

    #[test]
    fn every_value_is_a_line_a_log_metric_can_find() {
        let spread = json!({ "mean": 10.5, "p50": 10.0, "p95": 14.0, "max": 30.0 });
        let answer = json!({
            "resolution": { "internal": [960, 540], "output": [1920, 1080], "upscaling": "performance" },
            "start": { "settled": true },
            "legs": [{ "fps": 95.2, "interval_ms": spread, "cpu_ms": spread, "gpu_ms": null,
                       "gpu_passes": [{ "pass": "Direct: temporal", "gpu_ms": 0.5 }] }],
            "captures": [{ "settled": true }, { "settled": false }],
        });
        let lines = lines("walk", &answer);
        assert!(lines.contains(&"[walk.0] fps 95.2".to_owned()), "{lines:?}");
        assert!(lines.contains(&"[walk.0] frame_p95_ms 14.0".to_owned()));
        assert!(lines.contains(&"[walk.0] pass Direct: temporal 0.5".to_owned()));
        let warnings: Vec<&String> = lines.iter().filter(|l| l.contains("WARNING")).collect();
        assert_eq!(warnings, ["[walk] WARNING: capture 1 never came to rest"]);
    }
}
