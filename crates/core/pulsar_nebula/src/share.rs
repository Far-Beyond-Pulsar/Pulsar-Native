//! One executor per process, across plugin libraries.
//!
//! A plugin library links its own copy of this crate, with its own lanes,
//! observers and cluster settings: a build run from it would not queue with the
//! others, would not be recorded and would not reach the cluster. The host
//! therefore hands each library its [`run`](crate::run) through the
//! [`ATTACH_SYMBOL`] entry point that `export_plugin_build!` generates, and
//! its [`run_here`](crate::run_here).

use std::sync::atomic::{AtomicPtr, Ordering};

use crate::local::HereWork;
use crate::proto::{BuildId, JobSpec, Outcome};
use crate::{Build, Report};

/// Version of [`HostNebula`]; [`attach`] refuses another.
const ABI_VERSION: u64 = 2;

/// The symbol [`export_attach!`](crate::export_attach) exports.
pub const ATTACH_SYMBOL: &str = "_plugin_attach_nebula";

/// Its signature.
pub type AttachFn = unsafe extern "C" fn(host: *const std::ffi::c_void) -> bool;

/// The host's executor, as functions of the copy that owns it.
pub struct HostNebula {
    abi: u64,
    build_size: usize,
    run: fn(Build<'_>) -> Report,
    run_here: fn(BuildId, JobSpec, HereWork<'_>) -> Outcome,
}

static OWN: HostNebula = HostNebula {
    abi: ABI_VERSION,
    build_size: std::mem::size_of::<Build<'static>>(),
    run: crate::run_own,
    run_here: run_here_own,
};

fn run_here_own(id: BuildId, spec: JobSpec, work: HereWork<'_>) -> Outcome {
    crate::local().run_here(id, spec, work)
}

static ATTACHED: AtomicPtr<HostNebula> = AtomicPtr::new(std::ptr::null_mut());

fn attached() -> Option<&'static HostNebula> {
    // SAFETY: `attach` stores only a pointer to a table that lives for the
    // process.
    unsafe { ATTACHED.load(Ordering::Acquire).as_ref() }
}

/// This copy's own view, to hand a plugin library.
pub fn host() -> &'static HostNebula {
    attached().unwrap_or(&OWN)
}

/// Run builds through `host` from now on. `false` when the host was built from
/// another version of this crate.
///
/// # Safety
///
/// `host` is null or points to a [`HostNebula`] that lives for the rest of the
/// process, and was built by the same compiler from the same sources.
pub unsafe fn attach(host: *const std::ffi::c_void) -> bool {
    // SAFETY: the caller's contract.
    let Some(host) = (unsafe { host.cast::<HostNebula>().as_ref() }) else {
        return false;
    };
    if host.abi != OWN.abi || host.build_size != OWN.build_size {
        return false;
    }
    if !std::ptr::eq(host, &OWN) {
        ATTACHED.store(
            host as *const HostNebula as *mut HostNebula,
            Ordering::Release,
        );
    }
    true
}

pub(crate) fn run(build: Build<'_>) -> Report {
    (host().run)(build)
}

pub(crate) fn run_here(id: BuildId, spec: JobSpec, work: HereWork<'_>) -> Outcome {
    (host().run_here)(id, spec, work)
}

/// Export the entry point that joins a plugin library's builds to the host's.
#[macro_export]
macro_rules! export_attach {
    () => {
        /// # Safety
        ///
        /// `host` is the host's `HostNebula`, alive for the process.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn _plugin_attach_nebula(host: *const ::std::ffi::c_void) -> bool {
            // SAFETY: the caller's contract.
            unsafe { $crate::share::attach(host) }
        }
    };
}
