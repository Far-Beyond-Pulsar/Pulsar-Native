use plugin_editor_api::VersionInfo;
use std::ffi::c_void;

#[no_mangle]
pub extern "C" fn _plugin_version() -> VersionInfo {
    VersionInfo::current()
}

#[no_mangle]
pub extern "C" fn _plugin_create(_app: *const c_void) -> *mut c_void {
    std::ptr::null_mut()
}

#[no_mangle]
pub extern "C" fn _plugin_init_globals(_theme: *const c_void) {}

// The host event bus entry point every `export_plugin!` plugin exports (#930).
plugin_editor_api::pulsar_events::export_host_bus_attach!();

// The world runtime entry point every `export_plugin!` plugin exports (#1083).
plugin_editor_api::pulsar_world_registry::export_world_runtime_attach!();

// The mounts entry point every `export_plugin!` plugin exports, and a read
// with this library's own copy of `engine_fs` (`tests/integration/library_mounts.rs`).
plugin_editor_api::engine_fs::export_mounts_attach!();

/// Whether this library reads `expected` at the UTF-8 path given.
///
/// # Safety
///
/// Both pointers are valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn _fixture_reads(
    path: *const u8,
    path_len: usize,
    expected: *const u8,
    expected_len: usize,
) -> bool {
    // SAFETY: the caller's contract.
    let (path, expected) = unsafe {
        (
            std::slice::from_raw_parts(path, path_len),
            std::slice::from_raw_parts(expected, expected_len),
        )
    };
    std::str::from_utf8(path).is_ok_and(|path| {
        plugin_editor_api::engine_fs::virtual_fs::read_file(std::path::Path::new(path))
            .is_ok_and(|bytes| bytes == expected)
    })
}
