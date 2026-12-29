//! A project's dedicated server, made from this engine with every plugin a
//! project has, built and run. It takes minutes on a cold target directory, so
//! it is ignored by default. That it holds nothing that draws is
//! `pulsar_project`'s to test (`tests/integration/server_build.rs`).
//!
//! ```text
//! cargo test -p installed_plugins --test integration server_build:: -- --ignored --nocapture
//! ```

use crate::common::session::session;

use std::path::{Path, PathBuf};
use std::process::Command;

use pulsar_project::{sync_with, EngineSdk, SyncOptions};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn engine() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Make the project in `project` from this checkout.
fn generate(project: &Path) {
    if !project.join("Pulsar.toml").exists() {
        write(&project.join("Pulsar.toml"), "");
    }
    let sdk = EngineSdk::at(&engine()).expect("this checkout is an SDK");
    let report = sync_with(project, &sdk, SyncOptions::default()).expect("the project syncs");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
}

fn cargo(project: &Path) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(project);
    command
}

#[test]
#[ignore = "heavy: builds a generated project's server, the engine included"]
fn its_server_runs_a_thousand_ticks() {
    let _session = session();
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
