//! Finding and loading an implementation library, and the two macros at the
//! ends of the boundary.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// An implementation library that was loaded, for the host to log.
#[derive(Debug)]
pub struct LoadedLibrary {
    /// Its stable name, without the platform's prefix and extension.
    pub name: &'static str,
    /// The file that was loaded.
    pub path: PathBuf,
    /// How long finding and loading it took.
    pub took: Duration,
}

/// One API's record of its load and of who wants to hear about it. A library
/// can load before the host has set up logging, so a report registered later
/// is still told; either way it is told once.
pub struct LoadNotice {
    loaded: OnceLock<LoadedLibrary>,
    report: Mutex<Option<fn(&LoadedLibrary)>>,
}

impl LoadNotice {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            loaded: OnceLock::new(),
            report: Mutex::new(None),
        }
    }

    /// Records the load and reports it if a report is registered. The report
    /// runs outside the lock: it may call into the library it is told about.
    pub fn loaded(&self, library: LoadedLibrary) {
        let report = {
            let report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = self.loaded.set(library);
            *report
        };
        if let (Some(report), Some(library)) = (report, self.loaded.get()) {
            report(library);
        }
    }

    /// Registers the report, replacing any earlier one, and calls it at once
    /// if the library is already loaded.
    pub fn on_load(&self, report: fn(&LoadedLibrary)) {
        let library = {
            let mut slot = self.report.lock().unwrap_or_else(PoisonError::into_inner);
            *slot = Some(report);
            self.loaded.get()
        };
        if let Some(library) = library {
            report(library);
        }
    }
}

/// The library `name` beside the executable, or one folder up (a test
/// executable sits in `deps/`). On Android the process's executable is the
/// system's and an app's libraries are found by name alone.
#[cfg(not(target_arch = "wasm32"))]
fn library_path(name: &str) -> PathBuf {
    let file = format!(
        "{}{name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    if cfg!(target_os = "android") {
        return PathBuf::from(file);
    }
    let executable = std::env::current_exe().unwrap_or_default();
    let folder = executable.parent().map(PathBuf::from).unwrap_or_default();
    let beside = folder.join(&file);
    if beside.is_file() {
        return beside;
    }
    match folder.parent().map(|parent| parent.join(&file)) {
        Some(above) if above.is_file() => above,
        _ => beside,
    }
}

/// Loads the library `name` for the life of the process and returns what its
/// entry point `entry` returns. An API cannot work without its implementation,
/// so a failure panics and says why.
///
/// # Safety
///
/// The library is the application's own, and its `entry` is a
/// `fn() -> &'static T` for this `T`. [`export!`](crate::export) makes it one,
/// and the operating system's loader refuses a library linked against another
/// build of the API.
#[cfg(not(target_arch = "wasm32"))]
pub unsafe fn load_library<T: 'static>(
    name: &'static str,
    entry: &str,
) -> (&'static T, LoadedLibrary) {
    let started = Instant::now();
    let path = library_path(name);
    let fail = |error: libloading::Error| -> ! {
        panic!(
            "the implementation library {} did not load: {error}. Build it with the rest of the \
             engine, with the same package selection.",
            path.display()
        )
    };
    // SAFETY: the caller's contract.
    let library = unsafe { libloading::Library::new(&path) }.unwrap_or_else(|e| fail(e));
    // Never unloaded: the table and its functions are used until exit.
    let library: &'static libloading::Library = Box::leak(Box::new(library));
    // SAFETY: the caller's contract.
    let entry =
        unsafe { library.get::<fn() -> &'static T>(entry.as_bytes()) }.unwrap_or_else(|e| fail(e));
    let table = entry();
    let took = started.elapsed();
    (table, LoadedLibrary { name, path, took })
}

/// A browser loads no libraries: the program links its implementation in and
/// calls `install` before the first use.
///
/// # Safety
///
/// None to keep: it always panics. Unsafe to match the native signature.
#[cfg(target_arch = "wasm32")]
pub unsafe fn load_library<T: 'static>(
    name: &'static str,
    _entry: &str,
) -> (&'static T, LoadedLibrary) {
    panic!(
        "the implementation {name} is not installed: a web build links it in and calls \
         `install` before the first use"
    )
}

/// The API end, invoked once, in a module of its own (conventionally
/// `boundary`). Defines the root table `Api`, `api()`, `install()` and the
/// build check.
///
/// The implementation is the cdylib `library`, loaded by the first call. A
/// program that links its implementation in (a static build) calls `install`
/// with its table before anything else.
#[macro_export]
macro_rules! load {
    (
        library: $library:literal,
        entry: $entry:ident,
        $(#[$meta:meta])*
        pub struct Api {
            $($(#[$field_meta:meta])* pub $field:ident: $table:ty),* $(,)?
        }
    ) => {
        $(#[$meta])*
        pub struct Api {
            $($(#[$field_meta])* pub $field: $table,)*
        }

        static API: ::std::sync::atomic::AtomicPtr<Api> =
            ::std::sync::atomic::AtomicPtr::new(::std::ptr::null_mut());

        static NOTICE: $crate::LoadNotice = $crate::LoadNotice::new();

        pub use $crate::LoadedLibrary;

        /// Has `report` told once when this API's implementation library is
        /// loaded: at once if it already is. A linked-in implementation
        /// (`install`) is not a load and is not reported.
        pub fn on_load(report: fn(&LoadedLibrary)) {
            NOTICE.on_load(report);
        }

        /// The implementation's table, loading the library on the first call.
        #[inline(always)]
        pub fn api() -> &'static Api {
            let api = API.load(::std::sync::atomic::Ordering::Acquire);
            if api.is_null() {
                load()
            } else {
                // SAFETY: only `install` and `load` store here, tables that
                // live for the process.
                unsafe { &*api }
            }
        }

        /// Gives the API an implementation that is part of this program. Call
        /// it before the first use; it panics if a table is already in place.
        pub fn install(table: &'static Api) {
            let previous = API.compare_exchange(
                ::std::ptr::null_mut(),
                ::std::ptr::from_ref(table).cast_mut(),
                ::std::sync::atomic::Ordering::AcqRel,
                ::std::sync::atomic::Ordering::Acquire,
            );
            assert!(previous.is_ok(), "an implementation is already installed");
        }

        #[cold]
        #[inline(never)]
        fn load() -> &'static Api {
            static ONCE: ::std::sync::Once = ::std::sync::Once::new();
            ONCE.call_once(|| {
                if API.load(::std::sync::atomic::Ordering::Acquire).is_null() {
                    // SAFETY: this application's own library, whose entry
                    // `export!` generates for this `Api`.
                    let (table, library) = unsafe {
                        $crate::load_library::<Api>($library, ::std::stringify!($entry))
                    };
                    install(table);
                    // After `install`: a report that calls back into this API
                    // finds the table instead of waiting for this load.
                    NOTICE.loaded(library);
                }
            });
            // SAFETY: a table is in place once `call_once` returns.
            unsafe { &*API.load(::std::sync::atomic::Ordering::Acquire) }
        }

        /// Does nothing. The implementation calls it, so that it imports a
        /// symbol carrying this crate's hash from the shared library and the
        /// operating system's loader has something to compare.
        #[inline(never)]
        pub fn require_this_build() {
            ::std::hint::black_box(());
        }
    };
}

/// The implementation end, invoked once at the implementation crate's root:
/// exports `entry`, returning the root table `value`. The path is the API
/// crate's module that invoked [`load!`](crate::load).
///
/// ```ignore
/// pulsar_boundary::export!(scenedb_impl_api, pulsar_scenedb::boundary, API);
/// ```
#[macro_export]
macro_rules! export {
    ($entry:ident, $($boundary:ident)::+, $value:path) => {
        #[no_mangle]
        pub fn $entry() -> &'static $($boundary)::+::Api {
            $($boundary)::+::require_this_build();
            &$value
        }
    };
}
