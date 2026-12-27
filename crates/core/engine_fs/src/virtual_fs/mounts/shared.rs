//! One table of mounts per process, across plugin libraries.
//!
//! A plugin library links its own copy of this crate, so it would otherwise
//! have its own list of mounted projects and package folders, and find nothing
//! at the paths the host mounted. The host hands every library its table
//! ([`export_host_mounts`], through the [`ATTACH_SYMBOL`] entry point
//! [`export_mounts_attach!`](crate::export_mounts_attach) generates) before the
//! library runs any code of its own.
//!
//! Only plain data is shared: paths, ids and folder sources that are a
//! directory. Each copy reads with its own code.

use std::sync::OnceLock;

use parking_lot::RwLock;

use super::packages::DirectoryFolder;
use super::projects::ProjectRoot;

/// What the copies share.
#[derive(Default)]
pub(super) struct MountTable {
    pub(super) projects: RwLock<Vec<ProjectRoot>>,
}

fn own() -> &'static MountTable {
    static OWN: OnceLock<MountTable> = OnceLock::new();
    OWN.get_or_init(Default::default)
}

/// The host's table, bound in a plugin library's copy of this crate.
static HOST_TABLE: OnceLock<&'static MountTable> = OnceLock::new();

/// The table in effect: in a plugin library, the host's once attached.
pub(super) fn table() -> &'static MountTable {
    HOST_TABLE.get().copied().unwrap_or_else(own)
}

/// The symbol [`export_mounts_attach!`](crate::export_mounts_attach) exports.
pub const ATTACH_SYMBOL: &str = "_plugin_attach_mounts";

/// Its signature: attach to the host's table, `true` on success.
pub type AttachFn = unsafe extern "C" fn(host: *const std::ffi::c_void) -> bool;

/// What the host hands a library: its table, with the layout it was built
/// with.
#[repr(C)]
struct HostMounts {
    layout: u64,
    table: *const MountTable,
}

// SAFETY: `table` points to a `static` that is never moved or dropped, and
// `MountTable` is `Sync`.
unsafe impl Send for HostMounts {}
// SAFETY: as above.
unsafe impl Sync for HostMounts {}

/// Changes when the shared types do in a way their sizes show; the number
/// is raised by hand for one they do not show.
fn layout() -> u64 {
    const VERSION: u64 = 1;
    (VERSION << 48)
        | ((std::mem::size_of::<MountTable>() as u64) << 32)
        | ((std::mem::size_of::<ProjectRoot>() as u64) << 16)
        | std::mem::size_of::<DirectoryFolder>() as u64
}

/// The host's table for a plugin library. It lives for the process.
pub fn export_host_mounts() -> *const std::ffi::c_void {
    static EXPORTED: OnceLock<HostMounts> = OnceLock::new();
    let exported = EXPORTED.get_or_init(|| HostMounts {
        layout: layout(),
        table: std::ptr::from_ref(table()),
    });
    std::ptr::from_ref(exported).cast()
}

/// Bind this copy of the crate (a plugin library's) to the host's table.
/// `false` when `host` is null or was built with another layout.
///
/// # Safety
///
/// `host` is null or a pointer from the host's [`export_host_mounts`].
#[doc(hidden)]
pub unsafe fn attach_exported(host: *const std::ffi::c_void) -> bool {
    // SAFETY: the caller's contract.
    let Some(host) = (unsafe { host.cast::<HostMounts>().as_ref() }) else {
        return false;
    };
    if host.layout != layout() || host.table.is_null() {
        return false;
    }
    // SAFETY: the host's table lives for the process, and the layout matches.
    let _ = HOST_TABLE.set(unsafe { &*host.table });
    true
}

/// Export `_plugin_attach_mounts` from a plugin or game library.
/// `plugin_editor_api::export_plugin!` and
/// `pulsar_game::export_pie_runtime_attach!` invoke it.
#[macro_export]
macro_rules! export_mounts_attach {
    () => {
        /// Bind this library's copy of `engine_fs` to the host's mounts.
        ///
        /// # Safety
        ///
        /// `host` is the host's exported table, alive for the process.
        #[no_mangle]
        pub unsafe extern "C" fn _plugin_attach_mounts(host: *const ::std::ffi::c_void) -> bool {
            // A panic must not unwind across the FFI boundary.
            ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                // SAFETY: the caller's contract.
                unsafe { $crate::virtual_fs::mounts::attach_exported(host) }
            }))
            .unwrap_or(false)
        }
    };
}
