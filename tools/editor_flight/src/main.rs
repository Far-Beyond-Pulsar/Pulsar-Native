//! Tests the editor's viewport while its camera moves: starts the real editor
//! on each level of a project it is given, flies the camera along stored
//! paths, near and far, and keeps what each frame took and what it looked like.
//!
//! ```text
//! editor_flight --project <dir> --out <dir>                     every flight in `flights/`
//! editor_flight --project <dir> --out <dir> --flight walk       one of them, or a file of your own
//! editor_flight ... --level scene/hall.level --level scene/town.level   these levels, one after the other
//! editor_flight ... --set rendering/tsr_quality=quality         a project setting for this run only
//! ```
//!
//! A flight is a JSON file of the arguments of the editor's `viewport_flight`
//! tool without its `folder` (`docs/public/docs/engine-dev/building/mcp.md`). Those directly in `flights/`
//! are relative to the camera the level opens with, so they fly any level;
//! those in a folder there go through places of the levels `STORED` names for
//! them. Each writes `<out>/<level>/<flight>/` (`flight.json`, `moving_NN.png`,
//! `settled_NN.png`), which `render_regress flight <folder>` measures; the
//! numbers go to stdout, a line a value, for a regression case's `log` metrics.
//!
//! The editor runs in windows behind the others (`docs/public/docs/engine-dev/building/quiet-launch.md`)
//! and is closed at the end. It writes into the project it opens and into the
//! user's editor settings, as any editor does: give it a copy of a project
//! that matters.

mod editor;

use clap::Parser;
use editor::Editor;
use engine_fs::virtual_fs;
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
    /// How long the editor may take to open the level, in seconds.
    #[arg(long, default_value_t = 600)]
    open_limit: u64,
}

/// A flight of `flights/`.
struct Stored {
    /// The levels it goes through places of, by name ([`level_name`]); none
    /// for a flight relative to the camera, which flies any.
    levels: &'static [&'static str],
    name: &'static str,
    text: &'static str,
}

/// The levels of Intel's Sponza, which stand in one place: its base scene and
/// the same with each add-on.
const INTEL_SPONZA: &[&str] = &[
    "intel_sponza",
    "intel_sponza_candles",
    "intel_sponza_curtains",
    "intel_sponza_flood",
    "intel_sponza_ivy",
    "intel_sponza_knight",
    "intel_sponza_trees",
];

const STORED: &[Stored] = &[
    // The length of the nave: the far view, a stop half a metre from a
    // column, a step sideways past it, a stop at a curtain, the head turned.
    Stored {
        levels: INTEL_SPONZA,
        name: "nave",
        text: include_str!("../flights/intel_sponza/nave.json"),
    },
    // The shaded aisle behind the curtains.
    Stored {
        levels: INTEL_SPONZA,
        name: "aisle",
        text: include_str!("../flights/intel_sponza/aisle.json"),
    },
    // `assets/examples/voxel_planet`: 160 m over grass at 20 m/s, at eye
    // height, a slight turn halfway.
    Stored {
        levels: &["voxel_planet"],
        name: "low",
        text: include_str!("../flights/voxel_planet/low.json"),
    },
    Stored {
        levels: &[],
        name: "walk",
        text: include_str!("../flights/walk.json"),
    },
    Stored {
        levels: &[],
        name: "climb",
        text: include_str!("../flights/climb.json"),
    },
];

/// The flights of `level` ([`level_name`]), by name with their arguments:
/// those `asked` for, or every stored one that flies it.
fn flights(level: &str, asked: &[String]) -> Result<Vec<(String, Value)>> {
    let stored: Vec<&Stored> = STORED
        .iter()
        .filter(|flight| flight.levels.is_empty() || flight.levels.contains(&level))
        .collect();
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

/// A flight's answer as lines of one number each, after its name and leg.
fn lines(name: &str, answer: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let resolution = &answer["resolution"];
    lines.push(format!(
        "[{name}] internal {} output {} upscaling {}",
        resolution["internal"], resolution["output"], resolution["upscaling"]
    ));
    lines.push(format!(
        "[{name}] fps_limit {} present_mode {}",
        answer["fps_limit"], answer["present_mode"]
    ));
    for reason in answer["suspect"].as_array().into_iter().flatten() {
        lines.push(format!(
            "[{name}] WARNING: suspect run, {}",
            reason.as_str().unwrap_or_default()
        ));
    }
    if answer["start"]["settled"] == false {
        lines.push(format!(
            "[{name}] WARNING: its first view never came to rest"
        ));
    }
    for (i, leg) in answer["legs"].as_array().into_iter().flatten().enumerate() {
        let at = format!("[{name}.{i}]");
        lines.push(format!("{at} fps {}", leg["fps"]));
        let scale = &leg["render_scale"];
        lines.push(format!("{at} render_scale_min {}", scale["min"]));
        lines.push(format!("{at} render_scale_max {}", scale["max"]));
        lines.push(format!("{at} compiling_frames {}", leg["compiling_frames"]));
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
    let editor = Editor::start(program, project, file, limit)?;
    for text in &cli.settings {
        let (owner, key, value) = setting(text)?;
        editor.call(
            "level_editor_set_session_setting",
            serde_json::json!({ "owner": owner, "key": key, "value": value }),
        )?;
    }
    for (flight, mut arguments) in flights {
        arguments["folder"] = out.join(&flight).display().to_string().into();
        arguments["viewport"] = file.display().to_string().into();
        let flight = format!("{name}/{flight}");
        println!("[{flight}] flying ...");
        let answer = editor.call("viewport_flight", arguments)?;
        for line in lines(&flight, &answer) {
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
    let project = std::path::absolute(&cli.project)?;
    let runs = levels(&project, &cli.levels)?
        .into_iter()
        .map(|(name, file)| Ok((flights(&name, &cli.flights)?, name, file)))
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
            if stored.levels.is_empty() {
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
    fn a_level_flies_what_is_asked_or_every_flight_for_it() {
        let names = |level: &str, asked: &[&str]| -> Result<Vec<String>> {
            let asked: Vec<String> = asked.iter().map(|&name| name.to_owned()).collect();
            let flights = flights(level, &asked)?;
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

    #[test]
    fn every_value_is_a_line_a_log_metric_can_find() {
        let spread = json!({ "mean": 10.5, "p50": 10.0, "p95": 14.0, "max": 30.0 });
        let answer = json!({
            "resolution": { "internal": [960, 540], "output": [1920, 1080], "upscaling": "performance" },
            "fps_limit": 60.0,
            "present_mode": "fifo",
            "suspect": ["capped: by a test"],
            "start": { "settled": true },
            "legs": [{ "fps": 95.2, "interval_ms": spread, "cpu_ms": spread, "gpu_ms": null,
                       "gpu_passes": [{ "pass": "Direct: temporal", "gpu_ms": 0.5 }],
                       "render_scale": { "min": 0.5, "max": 0.75 }, "compiling_frames": 0 }],
            "captures": [{ "settled": true }, { "settled": false }],
        });
        let lines = lines("walk", &answer);
        assert!(lines.contains(&"[walk.0] fps 95.2".to_owned()), "{lines:?}");
        assert!(lines.contains(&"[walk.0] frame_p95_ms 14.0".to_owned()));
        assert!(lines.contains(&"[walk] fps_limit 60.0 present_mode \"fifo\"".to_owned()));
        assert!(lines.contains(&"[walk.0] render_scale_min 0.5".to_owned()));
        assert!(lines.contains(&"[walk.0] pass Direct: temporal 0.5".to_owned()));
        let warnings: Vec<&String> = lines.iter().filter(|l| l.contains("WARNING")).collect();
        assert_eq!(
            warnings,
            [
                "[walk] WARNING: suspect run, capped: by a test",
                "[walk] WARNING: capture 1 never came to rest"
            ]
        );
    }
}
