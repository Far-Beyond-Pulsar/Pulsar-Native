//! `<game>-server --world`: the whole program, from its command line to its
//! end, twice. It is this test program, started again
//! ([`the_program`]): a process has one project.

use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use super::gateway::{map_text, pawn};
use super::players::project;
use super::zones::land_project;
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
    let setup = |game: &mut TickLoop| {
        game.enable_scripting(Path::new(&root));
        use pulsar_settings::project::multiplayer as keys;
        let settings = engine_state::settings::global_config();
        let settings = settings.owner_handle(keys::NS, keys::OWNER).unwrap();
        settings.set(keys::KEEP_WORLD_S.0, 1_i64).unwrap();
        Ok(())
    };
    let report = serve(options, setup, |_| {});
    println!("report: {}", report.unwrap().to_json());
}

fn program(root: &Path, world: &Path, ticks: u32) -> Command {
    let world = world.display();
    let arguments = format!("--level test.level --port 0 --world {world} --ticks {ticks}");
    program_with(root, &arguments)
}

pub(super) fn program_with(root: &Path, arguments: &str) -> Command {
    let arguments = format!("--content {} {arguments}", root.display());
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
    let give_up = Instant::now() + Duration::from_secs(60);
    // Its log says that it has the file. To try to open the file would be to
    // compete for it: two that open it at once can keep each other out.
    let log = dir.path().join("world.db-wal");
    while !log.exists() {
        assert!(Instant::now() < give_up, "it did not start");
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

/// Stops with the test, however that ends.
pub(super) struct Running(pub std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn run(root: &Path, arguments: &str) -> Running {
    let mut program = program_with(root, arguments);
    let program = program.stdin(Stdio::piped());
    let program = program.stdout(Stdio::null()).stderr(Stdio::null());
    Running(program.spawn().unwrap())
}

#[test]
fn several_programs_have_one_world() {
    let dir = land_project(1);
    let root = dir.path();
    std::fs::write(root.join("zones.json"), map_text()).unwrap();
    std::fs::write(root.join("secret"), "nobody else knows this\n").unwrap();
    let zones = format!(
        "--zones {0}/zones.json --zone-secret-file {0}/secret",
        root.display()
    );
    // Not without a world, nor for someone who does not know the secret.
    let alone = format!("{zones} --zone south");
    let short = format!("--zones {0}/zones.json --gateway 1", root.display());
    for refused in [&alone, &short] {
        assert!(!program_with(root, refused)
            .output()
            .unwrap()
            .status
            .success());
    }
    let zone = |name: &str| {
        let world = root.join(format!("{name}.db"));
        let world = world.display();
        run(
            root,
            &format!("{zones} --zone {name} --world {world} --level test.level"),
        )
    };
    let _others = ["north", "west"].map(zone);
    let mut south = zone("south");
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    let gateway = run(root, &format!("{zones} --gateway 1 --port {port}"));

    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut player = new_game(root);
    install_log(&mut player.scripts.as_ref().unwrap().lock().unwrap());
    player.connect(&format!("127.0.0.1:{port}"), None).unwrap();
    let until = |player: &mut TickLoop, what: &str, done: &dyn Fn(&TickLoop) -> bool| {
        let give_up = Instant::now() + Duration::from_secs(60);
        while !done(player) {
            assert!(Instant::now() < give_up, "timed out: {what}");
            player.tick_once();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    until(&mut player, "they have a character", &|player| {
        pawn(player).is_some()
    });
    let before = pawn(&player);
    // Its zone's server dies, after it kept its world.
    let kept = Instant::now() + Duration::from_secs(3);
    until(&mut player, "a moment", &|_| Instant::now() > kept);
    drop(south);
    south = zone("south");
    let later = Instant::now() + Duration::from_secs(2);
    until(&mut player, "it is back", &|player| {
        Instant::now() > later && player.net_status().peers == 1
    });
    assert_eq!(pawn(&player), before);

    // A zone's world is no whole one.
    drop(south);
    let output = program(root, &root.join("south.db"), 10).output().unwrap();
    assert!(!output.status.success());
    assert!(
        said(&output).contains("give --zones and --zone too"),
        "{}",
        said(&output)
    );
    drop(gateway);
}
