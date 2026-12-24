//! Tests the editor's viewport while its camera moves: starts the real editor
//! on a project, flies the camera along stored paths, near and far, and keeps
//! what each frame took and what it looked like.
//!
//! ```text
//! editor_flight --project <dir> --out <dir>                     every flight in `flights/`
//! editor_flight --project <dir> --out <dir> --flight walk       one of them, or a file of your own
//! editor_flight ... --set rendering/tsr_quality=quality         a project setting for this run only
//! ```
//!
//! A flight is a JSON file of the arguments of the editor's `viewport_flight`
//! tool without its `folder` (`.agents/MCP.md`). The stored ones are relative
//! to the camera the level opens with, so they fly any level. Each writes
//! `<out>/<flight>/` (`flight.json`, `moving_NN.png`, `settled_NN.png`), which
//! `render_regress flight <folder>` measures; the numbers go to stdout, a
//! line a value, for a regression case's `log` metrics.
//!
//! The editor runs in windows behind the others (`.agents/QUIET_LAUNCH.md`)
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
    /// The project to open: its start level is flown.
    #[arg(long)]
    project: PathBuf,
    /// A new folder for the results.
    #[arg(long)]
    out: PathBuf,
    /// A flight of `flights/` by name, or a file. Default: every one there.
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

/// The stored flights, by name.
const STORED: &[(&str, &str)] = &[
    ("walk", include_str!("../flights/walk.json")),
    ("climb", include_str!("../flights/climb.json")),
];

/// A flight's name and arguments.
fn flight(asked: &str) -> Result<(String, Value)> {
    if let Some((name, text)) = STORED.iter().find(|(name, _)| *name == asked) {
        return Ok(((*name).to_owned(), serde_json::from_str(text)?));
    }
    let path = Path::new(asked);
    if !virtual_fs::is_file(path) {
        let names: Vec<&str> = STORED.iter().map(|(name, _)| *name).collect();
        return Err(format!("{asked} is neither a file nor one of {}", names.join(", ")).into());
    }
    let arguments: Value = serde_json::from_str(&virtual_fs::read_to_string(path)?)
        .map_err(|e| format!("{asked}: {e}"))?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    Ok((name.into_owned(), arguments))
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

fn run(cli: &Cli) -> Result<()> {
    let asked: Vec<String> = if cli.flights.is_empty() {
        STORED.iter().map(|(name, _)| (*name).to_owned()).collect()
    } else {
        cli.flights.clone()
    };
    let flights = asked
        .iter()
        .map(|asked| flight(asked))
        .collect::<Result<Vec<_>>>()?;
    let settings = cli
        .settings
        .iter()
        .map(|text| setting(text))
        .collect::<Result<Vec<_>>>()?;
    virtual_fs::create_dir_all(&cli.out)?;
    let out = std::path::absolute(&cli.out)?;
    let program = match &cli.editor {
        Some(program) => program.clone(),
        None => std::env::current_exe()?
            .with_file_name(format!("pulsar_engine{}", std::env::consts::EXE_SUFFIX)),
    };
    let editor = Editor::start(
        &program,
        &std::path::absolute(&cli.project)?,
        Duration::from_secs(cli.open_limit),
    )?;
    for (owner, key, value) in settings {
        editor.call(
            "level_editor_set_session_setting",
            serde_json::json!({ "owner": owner, "key": key, "value": value }),
        )?;
    }
    for (name, mut arguments) in flights {
        arguments["folder"] = out.join(&name).display().to_string().into();
        println!("[{name}] flying ...");
        let answer = editor.call("viewport_flight", arguments)?;
        for line in lines(&name, &answer) {
            println!("{line}");
        }
    }
    Ok(())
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

    /// The stored flights start where the level's camera is and keep frames of
    /// their whole path.
    #[test]
    fn the_stored_flights_are_whole() {
        for (name, _) in STORED {
            let (_, flight) = flight(name).expect(name);
            assert_eq!(flight["relative"], true, "{name}");
            let keys = flight["keys"].as_array().expect("keys");
            let seconds: Vec<f64> = keys
                .iter()
                .map(|key| key["seconds"].as_f64().expect("seconds"))
                .collect();
            assert_eq!(seconds[0], 0.0, "{name}");
            assert!(seconds.windows(2).all(|p| p[0] < p[1]), "{name}");
            for axis in ["x", "y", "z", "yaw", "pitch"] {
                assert_eq!(keys[0][axis].as_f64(), Some(0.0), "{name} {axis}");
            }
            let captures = flight["captures"].as_array().expect("captures");
            assert!(captures.len() >= 4, "{name}");
            assert!(captures.iter().all(|at| at
                .as_f64()
                .is_some_and(|at| at <= seconds[seconds.len() - 1])));
        }
        assert!(flight("no such flight").is_err());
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
