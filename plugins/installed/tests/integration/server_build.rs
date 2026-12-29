//! A project's dedicated server, made from this engine with every plugin a
//! project has: it holds nothing that draws, opens a window or plays sound.
//!
//! [`its_server_runs_a_thousand_ticks`] also builds it and runs it (minutes on
//! a cold target directory), so it is ignored by default:
//!
//! ```text
//! cargo test -p installed_plugins --test integration server_build:: -- --ignored --nocapture
//! ```

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use pulsar_project::{sync_with, EngineSdk, SyncOptions, SyncReport};

/// What a server must not be built from. Crates of the renderer that only hold
/// data a component keeps (`helio-mats`, a pass's row defaults) are not here:
/// they need no GPU.
const CLIENT_CRATES: &[&str] = &[
    "ash",
    "cpal",
    "gpui-ce",
    "helio",
    "helio-core",
    "helio-feature-api",
    "naga",
    "openxr",
    "rodio",
    "wgpu",
    "wgpu-core",
    "wgpu-hal",
    "winit",
];

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn engine() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Make the project in `project` from this checkout.
fn generate(project: &Path) -> SyncReport {
    if !project.join("Pulsar.toml").exists() {
        write(&project.join("Pulsar.toml"), "");
    }
    let sdk = EngineSdk::at(&engine()).expect("this checkout is an SDK");
    let report = sync_with(project, &sdk, SyncOptions::default()).expect("the project syncs");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    report
}

fn cargo(project: &Path) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(project);
    command
}

/// The names of the crates the game `package` is built from, with `features`.
fn graph(project: &Path, package: &str, features: &[&str]) -> BTreeSet<String> {
    let output = cargo(project)
        .args(["tree", "-p", package, "-e", "normal", "--prefix", "none"])
        .args(["--format", "{p}"])
        .args(features)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo tree -p {package}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split(' ').next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_projects_server_has_nothing_that_draws() {
    let project = tempfile::tempdir().unwrap();
    let package = generate(project.path()).package;

    let game = graph(project.path(), &package, &[]);
    let server = graph(project.path(), &package, &["--no-default-features"]);
    for shared in ["pulsar_game", "meshes_plugin", "physics_plugin"] {
        assert!(server.contains(shared), "the server lacks {shared}");
    }
    assert!(game.contains("wgpu") && game.contains("winit"));
    let client: Vec<&str> = CLIENT_CRATES
        .iter()
        .copied()
        .filter(|name| server.contains(*name))
        .collect();
    assert!(
        client.is_empty(),
        "the server is built from {client:?}: `cargo tree --no-default-features -p <game> -i \
         <crate>` in a generated project shows what brings each in"
    );
}

#[test]
#[ignore = "heavy: builds a generated project's server, the engine included"]
fn its_server_runs_a_thousand_ticks() {
    // The same folders in every run, so that only the first one is cold.
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("server_build");
    let project = work.join("project");
    let example = engine().join("assets/examples/physics_playground");
    for file in [
        "scene/default.level",
        "assets/physics/playground.physlayers",
    ] {
        write(
            &project.join(file),
            &std::fs::read_to_string(example.join(file)).unwrap(),
        );
    }
    write(
        &project.join(".cargo/config.toml"),
        &format!("[build]\ntarget-dir = {:?}\n", work.join("target")),
    );
    generate(&project);
    let made = pulsar_platforms::entry::prepare_server(&pulsar_platforms::TargetContext {
        platform: engine_state::build_config::TargetPlatform::host().expect("a known host"),
        project_root: &project,
    })
    .expect("the server's package");
    let built = cargo(&project)
        .arg("build")
        .args(made.cargo_args())
        .status()
        .unwrap();
    assert!(built.success(), "the server does not build");

    let output = cargo(&project)
        .args(["run", "--manifest-path"])
        .arg(&made.manifest)
        .args(["--", "--port", "0", "--ticks", "1000", "--content"])
        .arg(&project)
        .args(["--level", "scene/default.level"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("\"frames\":1000"),
        "{said}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
