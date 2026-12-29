//! The integrity manifest is checked on a library's bytes before the OS loader
//! sees them: loading a library runs its initializers, so a check made after
//! the load protects nothing.
//!
//! The fixture is a library whose only content is an initializer that creates a
//! marker file. It is compiled here with `rustc`, so each test has its own
//! marker and nothing else can have loaded it. The last test is the control:
//! with the right hash the marker appears, so its absence elsewhere means the
//! library was never loaded.
//!
//! Run: cargo test --release -p plugin_manager --test integrity_before_load

#![expect(clippy::disallowed_methods)]

// Real files: libraries and manifests for the OS loader.
#![allow(clippy::disallowed_methods)]

use plugin_manager::{PluginManager, PluginManagerError};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    dir: tempfile::TempDir,
    library: PathBuf,
    marker: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let marker = dir.path().join("initializer-ran");
        let source = dir.path().join("fixture.rs");
        std::fs::write(
            &source,
            r#"
extern "C" fn initializer() {
    let _ = std::fs::write(env!("PULSAR_INIT_MARKER"), b"ran");
}

#[used]
#[cfg_attr(windows, link_section = ".CRT$XCU")]
#[cfg_attr(target_os = "linux", link_section = ".init_array")]
#[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
static INITIALIZER: extern "C" fn() = initializer;
"#,
        )
        .expect("write the fixture source");
        // The loader keeps the library for the life of the process, so the
        // plugin folder holds only what the loader is given.
        let plugins = dir.path().join("plugins");
        std::fs::create_dir(&plugins).expect("plugin folder");
        let library = plugins.join(format!(
            "{}initializer_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        // Run in the package folder, so rustup picks the pinned toolchain.
        let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("PULSAR_INIT_MARKER", &marker)
            .args(["--edition", "2021", "--crate-type", "cdylib"])
            .args(["--crate-name", "initializer_fixture", "-o"])
            .arg(&library)
            .arg(&source)
            .output()
            .expect("run rustc");
        assert!(
            output.status.success(),
            "rustc failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!marker.exists(), "nothing has loaded the fixture yet");
        Self {
            dir,
            library,
            marker,
        }
    }

    fn manifest(&self, json: &str) {
        std::fs::write(self.library.with_file_name("plugin_integrity.json"), json)
            .expect("write the integrity manifest");
    }

    fn listed_as(&self, sha256: &str) {
        let name = self.library.file_name().unwrap().to_string_lossy();
        self.manifest(&format!(r#"{{"{name}":"{sha256}"}}"#));
    }

    fn sha256(&self) -> [u8; 32] {
        Sha256::digest(std::fs::read(&self.library).expect("read the fixture")).into()
    }

    fn refused(&self) -> PluginManagerError {
        let error = match PluginManager::prepare_plugin(&self.library) {
            Ok(_) => panic!("the library must be refused"),
            Err(error) => error,
        };
        assert!(
            !self.marker.exists(),
            "the refused library's initializer ran (refused with: {error})"
        );
        error
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn same_file(reported: &Path, library: &Path) -> bool {
    reported.canonicalize().ok() == library.canonicalize().ok()
}

#[test]
fn a_wrong_hash_never_runs_the_initializer() {
    let fixture = Fixture::new();
    fixture.listed_as(&"0".repeat(64));
    match fixture.refused() {
        PluginManagerError::IntegrityCheckFailed {
            path,
            expected,
            actual,
        } => {
            assert!(same_file(&path, &fixture.library));
            assert_eq!(expected, [0; 32]);
            assert_eq!(actual, fixture.sha256());
        }
        other => panic!("expected an integrity failure, got: {other}"),
    }
}

#[test]
fn an_unlisted_library_never_runs_the_initializer() {
    let fixture = Fixture::new();
    fixture.manifest("{}");
    match fixture.refused() {
        PluginManagerError::IntegrityCheckFailed { actual, .. } => {
            assert_eq!(actual, fixture.sha256());
        }
        other => panic!("expected an integrity failure, got: {other}"),
    }
}

#[test]
fn without_a_manifest_the_initializer_never_runs() {
    let fixture = Fixture::new();
    let error = fixture.refused();
    assert!(
        error
            .to_string()
            .contains("plugin_integrity.json not found"),
        "{error}"
    );
}

#[test]
fn an_invalid_manifest_hash_never_runs_the_initializer() {
    let fixture = Fixture::new();
    fixture.listed_as("not a hash");
    let error = fixture.refused();
    assert!(error.to_string().contains("Invalid hash"), "{error}");
}

/// The control: the same fixture, listed with its own hash, is loaded and its
/// initializer runs. It is then refused as a plugin, having no entry points.
#[test]
fn the_right_hash_loads_the_library() {
    let fixture = Fixture::new();
    fixture.listed_as(&hex(&fixture.sha256()));
    let error = match PluginManager::prepare_plugin(&fixture.library) {
        Ok(_) => panic!("the fixture is not a plugin"),
        Err(error) => error,
    };
    assert!(fixture.marker.exists(), "the initializer ran ({error})");
    assert!(
        matches!(&error, PluginManagerError::MissingSymbol { symbol, .. } if symbol == "_plugin_version"),
        "{error}"
    );
    // The loaded file cannot be deleted on Windows; leave the folder behind.
    std::mem::forget(fixture.dir);
}
