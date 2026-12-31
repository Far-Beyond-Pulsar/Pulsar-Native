//! What a build script depends on is resolved for the pretended host, whatever machine runs the test.

use std::path::Path;
use std::process::Command;

use engine_fs::virtual_fs;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        virtual_fs::create_dir_all(parent).expect("fixture directory");
    }
    virtual_fs::write_file(path, text.as_bytes()).expect("fixture file");
}

fn package(dir: &Path, name: &str, rest: &str) {
    write(
        &dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}"),
    );
    write(&dir.join("src").join("lib.rs"), "");
}

#[test]
fn build_dependencies_follow_the_pretended_host() {
    // `app` has a build dependency whose own dependency exists on Windows only.
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("host_independence");
    package(
        &root,
        "app",
        "[workspace]\n[build-dependencies]\ntool = { path = \"tool\" }\n",
    );
    package(
        &root.join("tool"),
        "tool",
        "[target.'cfg(windows)'.dependencies]\nwindows_only = { path = \"../windows_only\" }\n",
    );
    package(&root.join("windows_only"), "windows_only", "");

    let tree = |host: &str| {
        let mut command = Command::new(env!("CARGO"));
        command.current_dir(&root).args([
            "tree",
            "--offline",
            "--color",
            "never",
            "--prefix",
            "none",
            // The target side stays the same: only the host differs.
            "--target",
            "x86_64-unknown-linux-gnu",
        ]);
        hack_gen::pretend_host(
            &mut command,
            Path::new(env!("CARGO_BIN_EXE_hack_gen")),
            host,
        );
        let output = command.output().expect("cargo runs");
        assert!(
            output.status.success(),
            "cargo tree failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let windows = tree("x86_64-pc-windows-msvc");
    let linux = tree("x86_64-unknown-linux-gnu");
    assert!(windows.contains("windows_only"), "{windows}");
    assert!(!linux.contains("windows_only"), "{linux}");
}
