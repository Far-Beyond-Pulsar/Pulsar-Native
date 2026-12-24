//! The whole tool on a small program of three crates, which says what it does.
#![allow(clippy::disallowed_methods)]

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(60);

const FILES: [(&str, &str); 7] = [
    (
        "Cargo.toml",
        r#"
[workspace]
members = ["program", "door", "handle"]
resolver = "3"
"#,
    ),
    (
        "handle/Cargo.toml",
        r#"
[package]
name = "handle"
version = "0.1.0"
edition = "2024"
"#,
    ),
    (
        "handle/src/lib.rs",
        r#"
// Others would have a copy of a function this short when they are optimised.
#[inline(never)]
pub fn colour() -> &'static str {
    "brass"
}

pub fn turned(times: u32) -> u32 {
    times + 1
}
"#,
    ),
    (
        "door/Cargo.toml",
        r#"
[package]
name = "door"
version = "0.1.0"
edition = "2024"

[dependencies]
handle = { path = "../handle" }
"#,
    ),
    (
        "door/src/lib.rs",
        r#"
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

static OPENED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static KNOCKS: Cell<u32> = const { Cell::new(0) };
}

const WIDTH: u32 = 80;

pub struct Door {
    pub name: String,
    pub on_open: Box<dyn Fn(&str) -> String>,
}

impl Door {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            on_open: ringing(name),
        }
    }

    pub fn open(&self) -> String {
        let times = OPENED.fetch_add(1, Ordering::Relaxed) + 1;
        let knocks = KNOCKS.with(|knocks| {
            knocks.set(knocks.get() + 1);
            knocks.get()
        });
        assert_eq!(times, knocks);
        format!("opened {} {} wide, {}", self.name, wide(), (self.on_open)(handle::colour()))
    }
}

fn ringing(name: &str) -> Box<dyn Fn(&str) -> String> {
    let bell = name.len();
    Box::new(move |colour| format!("{colour} rings {bell}"))
}

fn wide() -> u32 {
    WIDTH
}

/// Whether a panic still finds its way out.
pub fn stuck() -> String {
    let result = std::panic::catch_unwind(|| {
        let _held = Held;
        fail(3)
    });
    match result {
        Ok(()) => "free".to_owned(),
        Err(why) => format!("stuck: {}", why.downcast_ref::<String>().unwrap()),
    }
}

struct Held;

impl Drop for Held {
    fn drop(&mut self) {
        KNOCKS.with(|_| ());
    }
}

fn fail(times: u32) {
    if times > 0 {
        std::panic::panic_any(format!("after {times}"));
    }
}
"#,
    ),
    (
        "program/Cargo.toml",
        r#"
[package]
name = "program"
version = "0.1.0"
edition = "2024"

[dependencies]
door = { path = "../door" }
handle = { path = "../handle" }
"#,
    ),
    (
        "program/src/main.rs",
        r#"
use std::time::Duration;

fn main() {
    std::panic::set_hook(Box::new(|_| ()));
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(1));
    });
    let door = door::Door::new("front");
    let mut turned = 0;
    loop {
        turned = handle::turned(turned);
        println!("{}", door.open());
        println!("{} and new: {}", door::stuck(), (door::Door::new("new").on_open)("x"));
        std::thread::sleep(Duration::from_millis(20));
    }
}
"#,
    ),
];

/// The tool with the program under it.
struct Run {
    folder: tempfile::TempDir,
    tool: Child,
    lines: Receiver<String>,
}

impl Run {
    fn new(arguments: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for (path, text) in FILES {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut tool = Command::new(env!("CARGO_BIN_EXE_live_edit"))
            .args(["--program", "program", "--build"])
            .arg(arguments.join(" "))
            .current_dir(folder.path())
            .env_remove("CARGO_TARGET_DIR")
            .env("RUST_LOG", "debug")
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (send, lines) = channel();
        let output = BufReader::new(tool.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            folder,
            tool,
            lines,
        }
    }

    /// Wait for a line with `words` in it.
    #[track_caller]
    fn says(&self, words: &str) -> String {
        let started = Instant::now();
        let mut last = Vec::new();
        while started.elapsed() < PATIENCE {
            match self.lines.recv_timeout(Duration::from_secs(1)) {
                Ok(line) if line.contains(words) => return line,
                Ok(line) => last.push(line),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        // What the tool says first, then the program.
        let (tool, program): (Vec<_>, Vec<_>) = last.into_iter().partition(|line| {
            [" INFO ", " WARN ", "ERROR ", "DEBUG "]
                .iter()
                .any(|level| line.contains(level))
        });
        let program = &program[program.len().saturating_sub(4)..];
        let last = [&tool[..], program].concat().join("\n");
        panic!("nothing said `{words}`, but:\n{last}");
    }

    fn path(&self, file: &str) -> PathBuf {
        self.folder.path().join(file)
    }

    #[track_caller]
    fn edit(&self, file: &str, from: &str, to: &str) {
        let path = self.path(file);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{file} has no `{from}`");
        write(&path, &text.replace(from, to));
    }
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

impl Drop for Run {
    fn drop(&mut self) {
        // It ends the program with it.
        drop(self.tool.stdin.take());
        let _ = self.tool.kill();
        let _ = self.tool.wait();
    }
}

fn takes_edits(arguments: &[&str]) {
    let run = Run::new(arguments);
    run.says("Ready");
    run.says("opened front 80 wide, brass rings 5");
    run.says("stuck: after 3 and new: x rings 3");

    // A function that others call, in the same crate and in another.
    run.edit("handle/src/lib.rs", "\"brass\"", "\"a steel one\"");
    run.says("handle: live");
    run.says("opened front 80 wide, a steel one rings 5");

    // One that keeps what is in statics and thread locals.
    run.edit(
        "door/src/lib.rs",
        "\"opened {} {} wide",
        "\"is open: {} {} wide",
    );
    run.says("door: live");
    run.says("is open: front 80 wide, a steel one rings 5");

    // A closure: who has the old one keeps it, and the next one is new.
    run.edit(
        "door/src/lib.rs",
        "let bell = name.len();\n    Box::new(move |colour| format!(\"{colour} rings {bell}\"))",
        "let bell = name.to_uppercase();\n    Box::new(move |colour| format!(\"{colour} sings {bell}\"))",
    );
    run.says("door: live");
    run.says("stuck: after 3 and new: x sings NEW");
    run.says("is open: front 80 wide, a steel one rings 5");

    // A panic passes through new code, and what it holds is let go.
    run.edit(
        "door/src/lib.rs",
        "\"after {times}\"",
        "\"after all of {times}\"",
    );
    run.says("door: live");
    run.says("stuck: after all of 3 and new");

    // A constant is worth something else in every function that has it.
    run.edit("door/src/lib.rs", "WIDTH: u32 = 80", "WIDTH: u32 = 95");
    run.says("door: live");
    run.says("is open: front 95 wide, a steel one rings 5");

    // What does not compile, or cannot go in, is said, and changes nothing.
    run.edit("door/src/lib.rs", "    WIDTH\n", "    \"WIDTH\"\n");
    run.says("door does not compile");
    run.edit("door/src/lib.rs", "    \"WIDTH\"\n", "    WIDTH + 1\n");
    run.says("door: live");
    run.says("is open: front 96 wide, a steel one rings 5");
    run.edit(
        "door/src/lib.rs",
        "pub name: String,",
        "pub name: String, pub locked: bool,",
    );
    run.says("door needs a new start: the struct Door");
    run.edit(
        "door/src/lib.rs",
        "pub name: String, pub locked: bool,",
        "pub name: String,",
    );
    run.says("door: nothing");
    run.says("is open: front 96 wide, a steel one rings 5");
}

#[test]
fn a_program_takes_edits_while_it_runs() {
    takes_edits(&["-p", "program"]);
}

#[test]
fn an_optimised_program_takes_edits_while_it_runs() {
    takes_edits(&["-p", "program", "--release"]);
}
