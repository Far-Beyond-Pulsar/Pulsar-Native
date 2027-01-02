//! Edits reach a game while it runs, and its state stays: the built tool is
//! given a project, and the project's code is changed under it.
//!
//! It builds the project's whole game, which takes minutes and several
//! gigabytes, so it runs only when asked for:
//!
//! ```text
//! cargo test -p hot_reload --test patch_running_game -- --ignored --nocapture
//! ```
//!
//! The game is built as the test is: with `--release` it is a release build,
//! which is what Build & Run makes. The "Hot reload" workflow runs it that way
//! on Linux and Windows.

#![expect(clippy::disallowed_methods)]

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// A first build of a game is slow on a small computer.
const FIRST_BUILD: Duration = Duration::from_secs(7200);
const EDIT: Duration = Duration::from_secs(600);

/// A class that says what it has counted: `counted` is kept by a save,
/// `session` is not.
fn probe(version: u32, extra_field: &str) -> String {
    format!(
        r#"use pulsar::prelude::*;

#[pulsar::class]
pub struct Probe {{
    #[property]
    pub counted: i32,
    session: i32,
    {extra_field}
}}

impl Class for Probe {{
    fn tick(&mut self, _cx: &mut Cx, _delta_seconds: f32) {{
        self.counted += 1;
        self.session += 1;
        if self.session % 20 == 0 {{
            println!("PROBE v{version} counted={{}} session={{}}", self.counted, self.session);
        }}
        // The test ends the game with this file, in its working folder.
        if std::path::Path::new("stop").exists() {{
            std::process::exit(0);
        }}
        // A game without a window runs as fast as it can.
        std::thread::sleep(std::time::Duration::from_millis(10));
    }}
}}
"#
    )
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn project(root: &Path) {
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Hot Probe\"\nversion = \"0.1.0\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/default.level", "levels": [] }"#,
    );
    let level = r#"{ "version": "2.2", "objects": [{
        "id": "probe", "name": "Probe", "object_type": "Empty",
        "transform": { "position": [0, 0, 0], "rotation": [0, 0, 0], "scale": [1, 1, 1] },
        "parent": null, "visible": true, "locked": false, "props": {} }],
      "components": { "probe": [{ "class_name": "ClassInstance", "enabled": true,
        "data": { "class": "", "class_name": "Probe" } }] },
      "metadata": {} }"#;
    write(&root.join("scene/default.level"), level);
    write(&root.join("src/probe.rs"), &probe(1, ""));
}

/// The tool and the game it started, which share its output.
struct Tool {
    process: Child,
    /// The file that tells the game to end.
    stop: std::path::PathBuf,
    lines: Receiver<String>,
}

impl Tool {
    fn start(project: &Path) -> Self {
        let profile: &[&str] = if cfg!(debug_assertions) {
            &["--debug"]
        } else {
            &[]
        };
        let mut process = Command::new(env!("CARGO_BIN_EXE_hot_reload"))
            .arg(project)
            .args(profile)
            .args(["--", "--headless", "--frames", "1000000"])
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the tool starts");
        let (send, lines) = channel();
        let read = |from: Box<dyn Read + Send>, send: std::sync::mpsc::Sender<String>| {
            std::thread::spawn(move || {
                for line in BufReader::new(from).lines().map_while(Result::ok) {
                    println!("{line}");
                    if send.send(line).is_err() {
                        break;
                    }
                }
            });
        };
        read(Box::new(process.stdout.take().unwrap()), send.clone());
        read(Box::new(process.stderr.take().unwrap()), send);
        Self {
            process,
            stop: project.join("stop"),
            lines,
        }
    }

    /// The next line that holds `text`.
    fn wait_for(&self, text: &str, patience: Duration) -> String {
        let until = Instant::now() + patience;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(text) => return line,
                Ok(_) => {}
                Err(error) => panic!("no line with `{text}`: {error}"),
            }
        }
    }

    /// `counted` and `session` of the next report of version `version`.
    fn report(&self, version: u32, patience: Duration) -> (i32, i32) {
        let line = self.wait_for(&format!("PROBE v{version} "), patience);
        let number = |name: &str| {
            let after = line.split(name).nth(1).expect(name);
            after.split_whitespace().next().unwrap().parse().unwrap()
        };
        (number("counted="), number("session="))
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        // Stopping the tool alone would leave the game running. The tool ends
        // by itself once its game has.
        let _ = std::fs::write(&self.stop, "");
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until && matches!(self.process.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
#[ignore = "builds a whole game; see the module's comment"]
fn edits_reach_a_running_game_and_its_state_stays() {
    let folder = tempfile::tempdir().unwrap();
    project(folder.path());
    let source = folder.path().join("src/probe.rs");
    let tool = Tool::start(folder.path());
    let (counted, session) = tool.report(1, FIRST_BUILD);
    tool.wait_for("Following src/", EDIT);

    // A function's body: patched into the game, whose memory is untouched.
    write(&source, &probe(2, ""));
    let (patched, patched_session) = tool.report(2, EDIT);
    assert!(patched > counted, "{patched} after {counted}");
    assert!(patched_session > session, "the game was not restarted");

    // Code that does not compile: said so, and the old code runs on.
    write(
        &source,
        &probe(2, "").replace("self.session += 1;", "self.sesion += 1;"),
    );
    tool.wait_for("It does not compile", EDIT);
    let (still, still_session) = tool.report(2, EDIT);
    assert!(still > patched && still_session > patched_session);

    // A new field: the objects in memory have no room for it, so the game
    // saves, starts again and continues from the save.
    write(&source, &probe(3, "added: i32,"));
    let why = tool.wait_for("Starting again: ", EDIT);
    println!("restart: {why}");
    let (restarted, restarted_session) = tool.report(3, EDIT);
    assert!(restarted > still, "a saved field is kept: {restarted}");
    assert!(
        restarted_session < still_session,
        "a field that is not saved starts over: {restarted_session}"
    );
}
