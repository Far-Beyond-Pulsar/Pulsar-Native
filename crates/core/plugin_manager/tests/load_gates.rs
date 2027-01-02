//! What a plugin library is asked before its plugins are taken, and what stops
//! the load. Each library is compiled here with `rustc`: it answers one way,
//! and leaves a file behind for each entry point that was called.

// Real files: libraries for the OS loader.
#![expect(clippy::disallowed_methods)]

use plugin_editor_api::VersionInfo;
use plugin_manager::{PluginManager, PluginManagerError};
use std::path::PathBuf;
use std::process::Command;

struct Library {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl Library {
    /// A library that exports `functions` and nothing else.
    fn new(functions: &[String]) -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let source = dir.path().join("fixture.rs");
        let prelude = r#"
#[repr(C)]
pub struct Version { engine: [u32; 3], rustc: u64 }
#[repr(C)]
pub struct Export { abi: u64, plugins: *const u64, len: usize }
fn called(entry: &str) {
    let _ = std::fs::write(format!("{}/{entry}", env!("PULSAR_CALLED")), b"");
}
"#;
        std::fs::write(&source, format!("{prelude}{}", functions.concat()))
            .expect("write the fixture source");
        let path = dir.path().join(format!(
            "{}gate_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        // Run in the package folder, so rustup picks the pinned toolchain.
        let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("PULSAR_CALLED", dir.path())
            .args(["--edition", "2021", "--crate-type", "cdylib"])
            .args(["--crate-name", "gate_fixture", "-o"])
            .arg(&path)
            .arg(&source)
            .output()
            .expect("run rustc");
        assert!(
            output.status.success(),
            "rustc failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self { dir, path }
    }

    fn was_called(&self, entry: &str) -> bool {
        self.dir.path().join(entry).exists()
    }

    fn load(&self) -> Result<Vec<String>, PluginManagerError> {
        PluginManager::load_builders(&self.path)
    }
}

fn version(version: VersionInfo) -> String {
    let [major, minor, patch] = version.engine_version;
    let rustc = version.rustc_version_hash;
    format!(
        r#"
#[no_mangle]
pub extern "C" fn _plugin_version() -> Version {{
    Version {{ engine: [{major}, {minor}, {patch}], rustc: {rustc} }}
}}
"#
    )
}

/// An entry point that attaches the host's state, answering `takes`.
fn attach(symbol: &str, takes: bool) -> String {
    format!(
        r#"
#[no_mangle]
pub extern "C" fn {symbol}(_host: *const std::ffi::c_void) -> bool {{
    called("{symbol}");
    {takes}
}}
"#
    )
}

/// A plugin export that holds no plugin, of layout `abi`, answering `built`.
fn export(abi: u64, built: bool) -> String {
    format!(
        r#"
/// # Safety
///
/// `out` is valid for a write.
#[no_mangle]
pub unsafe extern "C" fn _pulsar_plugins_export(out: *mut Export) -> bool {{
    called("export");
    let plugins = std::ptr::NonNull::<u64>::dangling().as_ptr();
    unsafe {{ out.write(Export {{ abi: {abi}, plugins, len: 0 }}) }};
    {built}
}}
"#
    )
}

const PARKING_LOT: &str = "_plugin_attach_parking_lot";
const WORLD_RUNTIME: &str = "_plugin_attach_world_runtime";

fn good_export() -> String {
    export(pulsar_plugins::library::LIBRARY_ABI, true)
}

#[test]
fn a_library_without_the_optional_entry_points_loads() {
    let library = Library::new(&[version(VersionInfo::current()), good_export()]);
    assert_eq!(library.load().expect("loads"), Vec::<String>::new());
    assert!(library.was_called("export"));
}

#[test]
fn another_compiler_or_engine_major_is_refused_before_anything_else_is_called() {
    let current = VersionInfo::current();
    let mut compiler = current;
    compiler.rustc_version_hash ^= 1;
    let mut engine = current;
    engine.engine_version[0] += 1;
    for other in [compiler, engine] {
        let library = Library::new(&[version(other), attach(PARKING_LOT, true), good_export()]);
        match library.load() {
            Err(PluginManagerError::VersionMismatch { expected, actual }) => {
                assert_eq!((expected, actual), (current, other));
            }
            result => panic!("expected a version mismatch, got {result:?}"),
        }
        assert!(!library.was_called(PARKING_LOT));
        assert!(!library.was_called("export"));
    }
}

/// The parking lot is shared first: a thread the library parks before that is
/// never woken by the host.
#[test]
fn a_refused_parking_lot_stops_the_load_there() {
    let library = Library::new(&[
        version(VersionInfo::current()),
        attach(PARKING_LOT, false),
        attach(WORLD_RUNTIME, true),
        good_export(),
    ]);
    let result = library.load();
    assert!(
        matches!(result, Err(PluginManagerError::ParkingLotRefused { .. })),
        "{result:?}"
    );
    assert!(library.was_called(PARKING_LOT));
    assert!(!library.was_called(WORLD_RUNTIME));
    assert!(!library.was_called("export"));
}

#[test]
fn refused_world_runtimes_stop_the_load_before_the_plugins_are_built() {
    let library = Library::new(&[
        version(VersionInfo::current()),
        attach(PARKING_LOT, true),
        attach(WORLD_RUNTIME, false),
        good_export(),
    ]);
    let result = library.load();
    assert!(
        matches!(result, Err(PluginManagerError::WorldRuntimeRefused { .. })),
        "{result:?}"
    );
    assert!(library.was_called(PARKING_LOT));
    assert!(!library.was_called("export"));
}

#[test]
fn a_library_whose_export_cannot_be_taken_is_refused() {
    for (exports, why) in [
        (String::new(), "it has none"),
        (
            export(pulsar_plugins::library::LIBRARY_ABI, false),
            "building the plugins panicked",
        ),
        (
            export(pulsar_plugins::library::LIBRARY_ABI + 1, true),
            "another engine version",
        ),
    ] {
        let library = Library::new(&[version(VersionInfo::current()), exports]);
        match library.load() {
            Err(PluginManagerError::PluginCreationFailed { message }) => {
                assert!(message.contains(why), "{message}");
            }
            result => panic!("expected a refusal saying {why}, got {result:?}"),
        }
    }
}
