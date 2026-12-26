//! The whole tool on a small program of three crates, which says what it does.
#![allow(clippy::disallowed_methods)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use live_edit_link::{EditResult, Phase, State, ToEditor, ToTool, VERSION, receive, send};

const PATIENCE: Duration = Duration::from_secs(30);

const FILES: [(&str, &str); 8] = [
    (
        "Cargo.toml",
        r#"
[workspace]
members = ["program", "door", "handle"]
resolver = "3"

# Has the compiler divide even a small crate, as it does a large one.
[profile.release]
incremental = true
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
        // Like that of `ring`, which much of the editor stands on.
        "handle/build.rs",
        r#"
fn main() {
    println!("cargo::rerun-if-env-changed=CARGO_PKG_NAME");
}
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

mod sign {
    struct Material {
        name: &'static str,
    }

    const MATERIALS: &[Material; 2] = &[Material { name: "wood" }, Material { name: "tin" }];

    pub fn told(times: usize) -> String {
        format!("the sign is {}", MATERIALS[times % 2].name)
    }
}

/// Optimised, it has a copy of `told`, and a constant from another object.
#[inline(never)]
pub fn told(times: usize) -> String {
    sign::told(times) + "!"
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
        r##"
use std::io::{Read as _, Write as _};
use std::time::Duration;

fn main() {
    println!("goes on from {:?}", std::env::var("PULSAR_CONTINUE_FROM").ok());
    if let Ok(link) = std::env::var("PULSAR_LIVE_EDIT") {
        std::fs::write("link", link).unwrap();
    }
    std::thread::spawn(serve);
    std::panic::set_hook(Box::new(|_| ()));
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(1));
    });
    let door = door::Door::new("front");
    let mut turned = 0;
    loop {
        turned = handle::turned(turned);
        println!("{}", door.open());
        println!("{}", door::told(1));
        println!("{} and new: {}", door::stuck(), (door::Door::new("new").on_open)("x"));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the tool asks of the editor, over the same protocol.
fn serve() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let folder = std::path::PathBuf::from(std::env::var("ENDPOINTS").unwrap());
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join(format!("endpoint-{}.json", std::process::id()));
    let endpoint = format!("{{\"url\":\"http://{address}/mcp\",\"token\":\"t\"}}");
    std::fs::write(&file, endpoint).unwrap();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let mut asked = [0; 4096];
        let size = stream.read(&mut asked).unwrap();
        let asked = String::from_utf8_lossy(&asked[..size]).into_owned();
        let ends = asked.contains("editor_hand_over");
        let is_busy = ends && std::path::Path::new("busy").exists();
        let answer = if is_busy {
            r#"{"result":{"isError":true,"content":[{"text":"save Hero.class first"}]}}"#
        } else {
            r#"{"result":{"structuredContent":{"project":null}}}"#
        };
        write!(stream, "HTTP/1.1 200 OK\r\n\r\n{answer}").unwrap();
        if ends && !is_busy {
            drop(stream);
            std::fs::remove_file(&file).unwrap();
            std::process::exit(0);
        }
    }
}
"##,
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
            .env_remove("CARGO_INCREMENTAL")
            .env("RUST_LOG", "debug")
            .env("NO_COLOR", "1")
            .env(
                "ENDPOINTS",
                pulsar_install_layout::appdata_dir().join("mcp"),
            )
            .stdin(Stdio::piped())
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

    fn press_enter(&self) {
        let mut stdin = self.tool.stdin.as_ref().unwrap();
        stdin.write_all(b"\n").unwrap();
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

/// The same build, started from a terminal, finds everything built.
fn builds_nothing_again(folder: &Path, arguments: &[&str]) {
    let mut cargo = Command::new("cargo");
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("CARGO_PKG_")) {
        cargo.env_remove(name);
    }
    let output = cargo
        .arg("build")
        .args(arguments)
        .current_dir(folder)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_INCREMENTAL")
        .output()
        .unwrap();
    let words = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{words}");
    assert!(!words.contains("Compiling"), "{words}");
}

fn takes_edits(arguments: &[&str]) {
    let run = Run::new(arguments);
    run.says("Ready");
    builds_nothing_again(run.folder.path(), arguments);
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

    run.says("the sign is tin!");
    run.edit("door/src/lib.rs", "+ \"!\"", "+ \"?\"");
    run.says("door: live");
    run.says("the sign is tin?");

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
    run.says("the struct Door in lib.rs changed");
    run.edit(
        "door/src/lib.rs",
        "pub name: String, pub locked: bool,",
        "pub name: String,",
    );
    run.says("door: nothing");
    run.says("is open: front 96 wide, a steel one rings 5");

    // A new start takes that too, once the program lets go of what is open.
    run.edit(
        "door/src/lib.rs",
        "pub name: String,",
        "pub name: String, pub locked: bool,",
    );
    run.says("door needs a new start");
    write(&run.path("busy"), "");
    run.edit(
        "door/src/lib.rs",
        "name: name.to_owned(),",
        "name: name.to_owned(), locked: true,",
    );
    run.says("door needs a new start");
    run.press_enter();
    run.says("The editor goes on: save Hero.class first");
    std::fs::remove_file(run.path("busy")).unwrap();
    run.press_enter();
    let from = run.says("goes on from Some");
    assert!(from.contains("live_edit_work"), "{from}");
    run.says("Ready");
    run.edit("handle/src/lib.rs", "a steel one", "gold");
    run.says("handle: live");
    // The door is new as well, with the closure of now.
    run.says("is open: front 96 wide, gold sings FRONT");
}

#[test]
fn a_program_takes_edits_while_it_runs() {
    takes_edits(&["-p", "program"]);
}

#[test]
fn an_optimised_program_takes_edits_while_it_runs() {
    takes_edits(&["-p", "program", "--release"]);
}

/// The test in the editor's place: what its Reload Code button says and hears.
struct Button {
    to: TcpStream,
    from: BufReader<TcpStream>,
}

impl Button {
    fn connect(run: &Run) -> Self {
        let link = std::fs::read_to_string(run.path("link")).unwrap();
        let (address, token) = link.split_once(' ').unwrap();
        let mut to = TcpStream::connect(address).unwrap();
        to.set_read_timeout(Some(PATIENCE)).unwrap();
        let hello = ToTool::Hello {
            token: token.to_owned(),
            version: VERSION,
        };
        send(&mut to, &hello).unwrap();
        let from = BufReader::new(to.try_clone().unwrap());
        Self { to, from }
    }

    fn says(&mut self, message: &ToTool) {
        send(&mut self.to, message).unwrap();
    }

    #[track_caller]
    fn hears(&mut self, wanted: impl Fn(&ToEditor) -> bool) -> ToEditor {
        loop {
            let message = receive(&mut self.from).unwrap().expect("the tool is gone");
            if wanted(&message) {
                return message;
            }
        }
    }

    #[track_caller]
    fn state(&mut self, wanted: impl Fn(&State) -> bool) {
        self.hears(|message| matches!(message, ToEditor::State(state) if wanted(state)));
    }
}

fn result<'a>(state: &'a State, package: &str) -> Option<&'a EditResult> {
    let found = state.results.iter().find(|one| one.package == package);
    found.map(|one| &one.result)
}

#[test]
fn a_program_takes_edits_when_its_button_asks() {
    let run = Run::new(&["-p", "program"]);
    run.says("Ready");
    run.says("opened front 80 wide, brass rings 5");
    let mut button = Button::connect(&run);
    button.state(|state| state.phase == Phase::Ready && state.on_save);
    button.says(&ToTool::OnSave(false));
    button.state(|state| !state.on_save);

    // A save waits, and two go in at once.
    run.edit("handle/src/lib.rs", "\"brass\"", "\"a steel one\"");
    run.edit("door/src/lib.rs", "WIDTH: u32 = 80", "WIDTH: u32 = 95");
    button.state(|state| state.waiting == ["door", "handle"] && state.results.is_empty());
    button.says(&ToTool::Apply);
    button.state(|state| {
        state.waiting.is_empty()
            && matches!(result(state, "door"), Some(EditResult::Live { .. }))
            && matches!(result(state, "handle"), Some(EditResult::Live { .. }))
    });
    run.says("opened front 95 wide, a steel one rings 5");

    // What does not compile stays, and goes in once it is right.
    run.edit("door/src/lib.rs", "    WIDTH\n", "    \"WIDTH\"\n");
    button.state(|state| state.waiting == ["door"]);
    button.says(&ToTool::Apply);
    button.state(|state| {
        let Some(EditResult::Errors { errors, .. }) = result(state, "door") else {
            return false;
        };
        let named = errors[0].file.as_ref().is_some_and(|file| file.is_file());
        state.waiting == ["door"] && named && errors[0].line > 0
    });
    run.edit("door/src/lib.rs", "    \"WIDTH\"\n", "    WIDTH + 1\n");
    button.says(&ToTool::Apply);
    button.state(|state| state.waiting.is_empty());
    run.says("opened front 96 wide");

    // A function that is new in one crate is not there for another's edit.
    run.edit(
        "handle/src/lib.rs",
        "pub fn turned",
        "pub fn shade() -> u32 { 1 }\n\npub fn turned",
    );
    run.edit("door/src/lib.rs", "WIDTH + 1", "WIDTH + handle::shade()");
    button.state(|state| state.waiting == ["door"]);
    button.says(&ToTool::Apply);
    button.state(|state| {
        matches!(
            result(state, "door"),
            Some(EditResult::Errors { hint: Some(hint), .. }) if hint.contains("handle")
        )
    });

    // A new start: refused, then taken.
    write(&run.path("busy"), "");
    button.says(&ToTool::Restart);
    button.hears(
        |message| matches!(message, ToEditor::RestartRefused(why) if why.contains("Hero.class")),
    );
    std::fs::remove_file(run.path("busy")).unwrap();
    button.says(&ToTool::Restart);
    run.says("goes on from Some");
    run.says("Ready");
    // The next editor hears that edits are still held.
    let mut button = Button::connect(&run);
    button.state(|state| state.phase == Phase::Ready && !state.on_save && state.waiting.is_empty());
}

#[test]
fn a_held_edit_waits_only_while_it_is_one_and_somebody_can_ask() {
    let run = Run::new(&["-p", "program"]);
    run.says("Ready");
    let mut button = Button::connect(&run);
    // Longer than the tool waits for a greeting: it still listens.
    std::thread::sleep(Duration::from_secs(3));
    button.says(&ToTool::OnSave(false));
    button.state(|state| !state.on_save);

    // Taken back, or no code: it does not wait. The handle tells that the door was
    // looked at.
    run.edit("door/src/lib.rs", "WIDTH: u32 = 80", "WIDTH: u32 = 95");
    button.state(|state| state.waiting == ["door"]);
    run.edit("door/src/lib.rs", "WIDTH: u32 = 95", "WIDTH: u32 = 80");
    button.state(|state| state.waiting.is_empty());
    run.edit("door/src/lib.rs", "fn wide()", "// How wide.\nfn wide()");
    run.edit("handle/src/lib.rs", "\"brass\"", "\"a steel one\"");
    button.state(|state| state.waiting == ["handle"]);

    // What needs a new start does not keep the other from going in.
    run.edit(
        "door/src/lib.rs",
        "pub name: String,",
        "pub name: String,\n    pub old: bool,",
    );
    run.edit(
        "door/src/lib.rs",
        "name: name.to_owned(),",
        "name: name.to_owned(),\n            old: true,",
    );
    button.state(|state| state.waiting == ["door", "handle"]);
    button.says(&ToTool::Apply);
    button.state(|state| {
        state.phase == Phase::Ready
            && state.waiting == ["door"]
            && matches!(result(state, "door"), Some(EditResult::NewStart { .. }))
            && matches!(result(state, "handle"), Some(EditResult::Live { .. }))
    });
    run.says("a steel one rings 5");

    // Another edit of it was not tried yet.
    run.edit("door/src/lib.rs", "\n    pub old: bool,", "");
    button.state(|state| state.waiting == ["door"] && result(state, "door").is_none());
    run.edit("door/src/lib.rs", "\n            old: true,", "");
    button.state(|state| state.waiting.is_empty());

    // With the button gone nobody could ask: what waits goes in, and what comes.
    run.edit("door/src/lib.rs", "WIDTH: u32 = 80", "WIDTH: u32 = 96");
    button.state(|state| state.waiting == ["door"]);
    drop(button);
    run.says("opened front 96 wide");
    run.edit("door/src/lib.rs", "WIDTH: u32 = 96", "WIDTH: u32 = 97");
    run.says("opened front 97 wide");
}
