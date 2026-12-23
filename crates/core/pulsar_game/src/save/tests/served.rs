//! `<game>-server --world`: the whole program, from its command line to its
//! end, twice. It is this test program, started again
//! ([`the_program`]): a process has one project.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use super::players::project;
use super::*;
use crate::server::{serve, ServerOptions};

const PROJECT: &str = "PULSAR_SERVED_PROJECT";
const ARGUMENTS: &str = "PULSAR_SERVED_ARGUMENTS";

#[test]
#[ignore = "started by the test that needs a server"]
fn the_program() {
    let root = std::env::var(PROJECT).unwrap();
    let arguments = std::env::var(ARGUMENTS).unwrap();
    let options = ServerOptions::from_args(arguments.split_whitespace()).unwrap();
    let report = serve(options, |game| {
        game.enable_scripting(Path::new(&root));
        Ok(())
    });
    println!("report: {}", report.unwrap().to_json());
}

fn program(root: &Path, world: &Path, ticks: u32) -> Command {
    let arguments = format!(
        "--content {} --level test.level --port 0 --world {} --ticks {ticks}",
        root.display(),
        world.display()
    );
    let mut program = Command::new(std::env::current_exe().unwrap());
    program
        .args(["save::tests::served::the_program", "--exact"])
        .args(["--ignored", "--nocapture"])
        .env(PROJECT, root)
        .env(ARGUMENTS, arguments);
    program
}

fn said(output: &Output) -> String {
    let [out, err] = [&output.stdout, &output.stderr].map(|it| String::from_utf8_lossy(it));
    format!("{out}\n{err}")
}

/// The level that is played, its number, and for how long it was played.
fn kept(world: &Path) -> (String, i64, f64) {
    let mut store = pulsar_world_store::open(&world.display().to_string()).unwrap();
    let session = store.get("session").unwrap().expect("it was kept");
    let session: serde_json::Value = serde_json::from_slice(&session[1..]).unwrap();
    let level = session["played"]["level"].as_str().unwrap().to_owned();
    let number = session["levels"][&level].as_i64().unwrap();
    let played = session["played"]["play_seconds"].as_f64().unwrap();
    (level, number, played)
}

#[test]
fn a_server_program_goes_on_with_its_world() {
    let dir = project();
    let world = dir.path().join("world.db");
    let first = program(dir.path(), &world, 30).output().unwrap();
    assert!(first.status.success(), "{}", said(&first));
    let (level, number, played) = kept(&world);
    assert_eq!(level, "test.level");
    assert!(played > 0.0);

    // One that runs has it alone.
    let mut running = program(dir.path(), &world, 100_000)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let give_up = std::time::Instant::now() + Duration::from_secs(60);
    let is_taken = || pulsar_world_store::open(&world.display().to_string()).is_err();
    while !is_taken() {
        assert!(std::time::Instant::now() < give_up, "it did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let other = program(dir.path(), &world, 30).output().unwrap();
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(!other.status.success());
    assert!(said(&other).contains("--world: "), "{}", said(&other));

    let second = program(dir.path(), &world, 30).output().unwrap();
    assert!(second.status.success(), "{}", said(&second));
    let (level, same, longer) = kept(&world);
    assert_eq!((level.as_str(), same), ("test.level", number), "not anew");
    assert!(longer > played, "{longer} after {played}");
}
