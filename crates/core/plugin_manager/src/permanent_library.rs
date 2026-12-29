//! Permanent library loading wrapper.
//!
//! This module provides `PermanentLibrary`, a wrapper around `libloading::Library`
//! that prevents dynamic library unloading to eliminate undefined behavior.
//!
//! ## Why This Exists
//!
//! Unloading dynamic libraries that share Rust types with the host application
//! causes undefined behavior:
//!
//! 1. **Drop glue**: `Arc<T>` stores function pointers to `T::drop` in the library
//! 2. **Vtables**: Trait objects store vtable pointers in the library's `.rodata`
//! 3. **Function pointers**: Callbacks and closures point to library code
//!
//! If we call `dlclose`/`FreeLibrary`, all these sections are unmapped, causing
//! segfaults when the pointers are accessed.
//!
//! ## The Solution
//!
//! `PermanentLibrary` wraps the library handle in `ManuallyDrop` and provides no
//! way to unload it. The library stays loaded for the process lifetime, ensuring
//! all pointers remain valid.
//!
//! ## Safety Contract
//!
//! Once a `PermanentLibrary` is created:
//! - The library remains loaded until process termination
//! - All symbols (functions, vtables, drop glue) remain valid
//! - It is safe to store function pointers from the library
//! - It is safe to create `Arc<T>` where `T`'s drop glue is in the library
//! - It is safe to create trait objects whose vtables are in the library
//!
//! ## Example
//!
//! ```rust,ignore
//! use plugin_manager::PermanentLibrary;
//!
//! // Load a plugin library (never unloads!)
//! let lib = PermanentLibrary::new("plugins/my_plugin.dll")?;
//!
//! // Get symbols - they remain valid forever
//! let create_fn: Symbol<PluginCreate> = unsafe { lib.get(b"_plugin_create")? };
//! let plugin = unsafe { create_fn() };
//!
//! // Safe to share Arc across boundary because library never unloads
//! let panel: Arc<dyn PanelView> = plugin.create_editor(...)?;
//! ```

use libloading::{Library, Symbol};
use sha2::{Digest, Sha256};
use std::io::{BufReader, Read};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};

/// Error returned while opening, hashing, or loading a permanent library.
///
/// Keeping these stages distinct preserves the actionable operating-system
/// error instead of reporting an unrelated `libloading::Error` variant for
/// missing or unreadable files.
#[derive(Debug)]
pub enum PermanentLibraryLoadError {
    Open {
        path: PathBuf,
        source: std::io::Error,
    },
    Hash {
        path: PathBuf,
        source: std::io::Error,
    },
    Load {
        path: PathBuf,
        source: libloading::Error,
    },
}

impl std::fmt::Display for PermanentLibraryLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open { path, source } => {
                write!(f, "failed to open library '{}': {source}", path.display())
            }
            Self::Hash { path, source } => {
                write!(f, "failed to hash library '{}': {source}", path.display())
            }
            Self::Load { path, source } => {
                write!(f, "failed to load library '{}': {source}", path.display())
            }
        }
    }
}

impl std::error::Error for PermanentLibraryLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Open { source, .. } | Self::Hash { source, .. } => Some(source),
            Self::Load { source, .. } => Some(source),
        }
    }
}

// ── Safe DLL search path (Windows) ─────────────────────────────────────────────
//
// On Windows, LoadLibraryW searches the current working directory and PATH for
// dependencies before safe system directories. An attacker who can write to CWD
// or any PATH entry can plant a malicious DLL.
//
// SetDefaultDllDirectories restricts the search to:
//   LOAD_LIBRARY_SEARCH_APPLICATION_DIR  — the .exe directory
//   LOAD_LIBRARY_SEARCH_SYSTEM32         — C:\Windows\System32
//
// This prevents DLL hijacking via CWD or PATH.
#[cfg(target_os = "windows")]
fn set_safe_dll_search_path() {
    const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x00000200;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x00000800;
    extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    }
    // SAFETY: `SetDefaultDllDirectories` takes only a flag word and no
    // pointers; the flags are valid `LOAD_LIBRARY_SEARCH_*` values. The result
    // is ignored on purpose: failure only leaves the default search order.
    unsafe {
        SetDefaultDllDirectories(
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
    }
}

// ── Checked, then loaded ───────────────────────────────────────────────────────

/// A library file that has been read but not loaded: the caller checks its
/// hash, then [`load`](Self::load)s it. Nothing of the library runs before
/// `load`, which matters because the OS loader runs its initializers.
///
/// The handle the bytes were read through stays open until the loader is
/// done, so what is loaded is what was checked:
///
/// - **Windows:** the handle shares reading only. Until it closes, the file
///   cannot be written, renamed or deleted, nor a folder above it renamed.
/// - **Linux:** the loader opens `/proc/self/fd/N`, so a file renamed over
///   the path is not loaded. Writing into the same file in place is still
///   possible.
/// - **macOS and others:** the loader opens the path, so a file replaced
///   between the check and the load is loaded unchecked.
///
/// The libraries this one imports are resolved by the OS loader and are not
/// covered.
pub(crate) struct PinnedLibrary {
    path: PathBuf,
    file: std::fs::File,
    bytes: Vec<u8>,
    sha256: [u8; 32],
}

impl PinnedLibrary {
    /// Open `path`, read it and hash what was read.
    // Real machine: opens the native library file itself so it is checked and
    // loaded under one handle (TOCTOU guard); the OS loader needs a real path.
    #[expect(clippy::disallowed_methods)]
    pub(crate) fn open(path: &Path) -> Result<Self, PermanentLibraryLoadError> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            options.share_mode(FILE_SHARE_READ);
        }
        let mut file = options
            .open(path)
            .map_err(|source| PermanentLibraryLoadError::Open {
                path: path.to_path_buf(),
                source,
            })?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|source| PermanentLibraryLoadError::Hash {
                path: path.to_path_buf(),
                source,
            })?;
        let sha256 = Sha256::digest(&bytes).into();
        Ok(Self {
            path: path.to_path_buf(),
            file,
            bytes,
            sha256,
        })
    }

    /// The bytes the hash is of.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// Load the library, permanently. This runs its initializers.
    pub(crate) fn load(self) -> Result<PermanentLibrary, PermanentLibraryLoadError> {
        #[cfg(target_os = "windows")]
        set_safe_dll_search_path();

        let Self {
            path, file, sha256, ..
        } = self;

        #[cfg(target_os = "linux")]
        let load_path = {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
        };
        #[cfg(not(target_os = "linux"))]
        let load_path = path.clone();

        // SAFETY: loading runs the library's initializers, which is the point:
        // plugins are trusted engine extensions, and a caller that has a
        // manifest to check them against does so before this call. A file that
        // is not a valid dynamic library for this platform makes
        // `Library::new` return an error instead.
        let library = unsafe { Library::new(&load_path) }.map_err(|source| {
            PermanentLibraryLoadError::Load {
                path: path.clone(),
                source,
            }
        })?;

        // The loader knows this library by the name `/proc/self/fd/N`, and
        // glibc's dlopen returns an already loaded object whose name matches.
        // Closing the fd would let the next library open as the same `N`, and
        // dlopen would hand back this one instead of loading it (every plugin
        // after the first came back as the first). The library is never
        // unloaded, so its fd stays open for the life of the process too.
        #[cfg(target_os = "linux")]
        std::mem::forget(file);
        // Elsewhere the loader has the file now; release it.
        #[cfg(not(target_os = "linux"))]
        drop(file);

        tracing::info!(
            "Loaded permanent library: {:?} (sha256={:02x?}, will never unload)",
            path,
            sha256
                .iter()
                .map(|b| format!("{:02x}", b))
                .collect::<String>()
        );

        Ok(PermanentLibrary {
            library: ManuallyDrop::new(library),
            path,
            sha256,
        })
    }
}

/// A dynamically loaded library that is NEVER unloaded.
///
/// This wrapper around `libloading::Library` prevents undefined behavior by:
/// 1. Keeping the library loaded for the process lifetime
/// 2. Ensuring all function pointers, vtables, and drop glue remain valid
/// 3. Allowing safe sharing of `Arc<T>` and trait objects across the boundary
///
/// # Safety Contract
///
/// Once a `PermanentLibrary` is created:
/// - The library will remain loaded until process termination
/// - All symbols remain valid indefinitely
/// - It is safe to store function pointers from this library
/// - It is safe to create `Arc<T>` where `T`'s drop glue is in this library
/// - It is safe to create trait objects whose vtables are in this library
///
/// # Memory Leak
///
/// Yes, this "leaks" the library handle. This is intentional and necessary for safety.
/// The OS will clean up the memory when the process exits.
///
/// # Platform Support
///
/// Works on all platforms supported by `libloading`:
/// - Windows: Uses `LoadLibraryW` (never calls `FreeLibrary`)
/// - Linux: Uses `dlopen` (never calls `dlclose`)
/// - macOS: Uses `dlopen` (never calls `dlclose`)
#[derive(Debug)]
pub struct PermanentLibrary {
    /// The underlying library handle.
    ///
    /// SAFETY: Wrapped in `ManuallyDrop` to prevent automatic unloading.
    /// We intentionally leak this to keep the library loaded forever.
    ///
    /// The library contains:
    /// - `.text`: Code (functions, drop glue)
    /// - `.rodata`: Read-only data (vtables, static strings)
    /// - `.data`: Mutable static data
    ///
    /// All of these sections remain mapped for process lifetime.
    library: ManuallyDrop<Library>,

    /// Path to the library (for debugging/logging).
    path: PathBuf,

    /// SHA-256 digest of the library file at load time.
    /// Used for integrity verification; checked against manifests.
    sha256: [u8; 32],
}

impl PermanentLibrary {
    /// Load a library and mark it as permanent (never unloaded).
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the dynamic library (.dll/.so/.dylib)
    ///
    /// # Returns
    ///
    /// Returns `Ok(PermanentLibrary)` if the library was loaded successfully.
    ///
    /// # Errors
    ///
    /// Returns `Err` if:
    /// - The file does not exist
    /// - The file is not a valid dynamic library
    /// - The library architecture doesn't match (e.g., loading 32-bit lib in 64-bit process)
    /// - The library has missing dependencies
    /// - The OS denies permission to load the library
    ///
    /// # Safety
    ///
    /// This function is safe to call, but the library code itself must be trusted.
    /// The library will be loaded once and never unloaded.
    ///
    /// # Platform-Specific Behavior
    ///
    /// **Windows:**
    /// - Uses `LoadLibraryW` to load the library
    /// - Searches in: executable dir, system dirs, PATH
    /// - Dependencies must be in same directory or on PATH
    ///
    /// **Linux:**
    /// - Uses `dlopen` with `RTLD_LAZY | RTLD_LOCAL`
    /// - Searches in: LD_LIBRARY_PATH, DT_RPATH, DT_RUNPATH, /lib, /usr/lib
    /// - Dependencies resolved via `DT_NEEDED` entries
    ///
    /// **macOS:**
    /// - Uses `dlopen` with `RTLD_LAZY | RTLD_LOCAL`
    /// - Searches in: DYLD_LIBRARY_PATH, @rpath, @executable_path, /usr/lib
    /// - Dependencies use install names (check with `otool -L`)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let lib = PermanentLibrary::new("plugins/example.dll")?;
    /// // Library is now loaded and will stay loaded until process exits
    /// ```
    pub fn new(path: impl AsRef<Path>) -> Result<Self, PermanentLibraryLoadError> {
        PinnedLibrary::open(path.as_ref())?.load()
    }

    /// Compute the SHA-256 digest of a file on disk.
    ///
    /// This uses a streaming approach with `BufReader` to avoid reading the entire
    /// file into memory at once, which prevents Out-Of-Memory (OOM) errors for large
    /// plugin libraries.
    // Real machine: opens the native library file itself so it is hashed and loaded
    // from the same handle (TOCTOU guard); the OS loader needs a real path.
    #[expect(clippy::disallowed_methods)]
    fn compute_file_hash(path: &Path) -> Result<[u8; 32], std::io::Error> {
        let file = std::fs::File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 8192]; // 8KB buffer

        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }

        Ok(hasher.finalize().into())
    }

    /// Get a symbol from the library.
    ///
    /// # Type Parameter
    ///
    /// `T` is the type of the symbol. For functions, this is typically the function
    /// signature. For example:
    /// - `extern "C" fn() -> i32` for a C function returning int
    /// - `extern "C" fn(*const u8) -> *mut Foo` for a constructor
    ///
    /// # Arguments
    ///
    /// * `symbol` - The symbol name as a byte string (e.g., `b"my_function"`)
    ///
    /// # Returns
    ///
    /// Returns `Ok(Symbol<T>)` if the symbol exists and has the correct type.
    ///
    /// # Errors
    ///
    /// Returns `Err` if:
    /// - The symbol does not exist in the library
    /// - The symbol name is not valid UTF-8 or contains null bytes
    ///
    /// # Safety
    ///
    /// The caller must ensure:
    /// 1. The symbol name is correct and exists in the library
    /// 2. The symbol type `T` matches the actual symbol type in the library
    /// 3. The symbol is safe to call/use according to its contract
    ///
    /// Because the library is never unloaded, the returned symbol reference
    /// is valid for the entire process lifetime. This means:
    /// - Function pointers can be stored indefinitely
    /// - Data pointers remain valid
    /// - You can create `'static` references (but be careful!)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Get a function symbol
    /// let create_fn: Symbol<extern "C" fn() -> *mut Plugin> = unsafe {
    ///     lib.get(b"plugin_create")?
    /// };
    ///
    /// // Call it (symbol is always valid because library never unloads)
    /// let plugin = unsafe { create_fn() };
    /// ```
    pub unsafe fn get<T>(&self, symbol: &[u8]) -> Result<Symbol<'_, T>, libloading::Error> {
        // SAFETY: Caller ensures:
        // 1. Symbol exists and name is correct
        // 2. Type T matches the actual symbol type
        // 3. Using the symbol is safe according to its contract
        //
        // The symbol will remain valid forever because we never unload the library.
        // ManuallyDrop prevents the library from being dropped, so dlclose/FreeLibrary
        // is never called.
        self.library.get(symbol)
    }

    /// Get the library path.
    ///
    /// This returns the path that was used to load the library.
    /// Useful for logging and debugging.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Return the SHA-256 digest of the library file at load time.
    pub fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }

    /// Verify the library file's current on-disk hash matches the hash
    /// that was computed when the library was first loaded.
    ///
    /// A mismatch indicates the file has been tampered with since loading
    /// (e.g. a TOCTOU replacement on disk).
    pub fn verify_integrity(&self) -> Result<(), IntegrityError> {
        let current = Self::compute_file_hash(&self.path)
            .map_err(|e| IntegrityError::Io(self.path.clone(), e))?;
        if current != self.sha256 {
            return Err(IntegrityError::HashMismatch {
                path: self.path.clone(),
                expected: self.sha256,
                actual: current,
            });
        }
        Ok(())
    }
}

/// Errors produced by [`PermanentLibrary::verify_integrity`].
#[derive(Debug)]
pub enum IntegrityError {
    /// Could not read the library file from disk.
    Io(PathBuf, std::io::Error),
    /// The on-disk hash differs from the load-time hash —
    /// the file was modified after loading.
    HashMismatch {
        path: PathBuf,
        expected: [u8; 32],
        actual: [u8; 32],
    },
}

impl std::fmt::Display for IntegrityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IntegrityError::Io(path, e) => {
                write!(f, "Failed to read '{}': {}", path.display(), e)
            }
            IntegrityError::HashMismatch {
                path,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "Integrity check failed for '{}': expected {:02x?}, got {:02x?}",
                    path.display(),
                    expected
                        .iter()
                        .map(|b| format!("{:02x}", b))
                        .collect::<String>(),
                    actual
                        .iter()
                        .map(|b| format!("{:02x}", b))
                        .collect::<String>(),
                )
            }
        }
    }
}

impl std::error::Error for IntegrityError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IntegrityError::Io(_, e) => Some(e),
            IntegrityError::HashMismatch { .. } => None,
        }
    }
}

// NO Drop IMPLEMENTATION
//
// This is intentional and critical for safety!
//
// If we implemented Drop and called dlclose/FreeLibrary:
// 1. All function pointers from this library become dangling
// 2. All vtables for trait objects become invalid
// 3. All Arc<T> drop glue pointers become invalid
// 4. SEGFAULT when any of these are accessed
//
// By NOT implementing Drop:
// 1. ManuallyDrop prevents the library from being dropped
// 2. The library stays loaded until process termination
// 3. OS cleans up the memory when process exits
// 4. All pointers remain valid for process lifetime
//
// This is not a bug - it's the core safety mechanism!

#[cfg(test)]
mod tests {
    use super::*;

    /// What was checked cannot be swapped for something else before it is
    /// loaded.
    #[test]
    #[cfg(target_os = "windows")]
    #[allow(clippy::disallowed_methods)] // real files, for the OS's sharing rules
    fn a_pinned_library_cannot_be_changed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("plugins");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("pinned.dll");
        std::fs::write(&path, b"checked").unwrap();
        let other = folder.join("other.dll");
        std::fs::write(&other, b"swapped").unwrap();

        let pinned = PinnedLibrary::open(&path).unwrap();
        assert_eq!(pinned.bytes(), b"checked");
        assert!(std::fs::write(&path, b"swapped").is_err(), "written");
        assert!(std::fs::rename(&other, &path).is_err(), "replaced");
        assert!(
            std::fs::rename(&path, folder.join("moved.dll")).is_err(),
            "moved"
        );
        assert!(std::fs::remove_file(&path).is_err(), "deleted");
        assert!(
            std::fs::rename(&folder, dir.path().join("elsewhere")).is_err(),
            "its folder moved"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"checked", "still readable");

        drop(pinned);
        std::fs::write(&path, b"changed").unwrap();
    }

    #[test]
    fn test_permanent_library_size() {
        // Ensure PermanentLibrary is reasonably small
        // (just a ManuallyDrop wrapper + PathBuf)
        assert!(
            std::mem::size_of::<PermanentLibrary>() < 128,
            "PermanentLibrary should be small"
        );
    }

    #[test]
    fn test_permanent_library_debug() {
        // Ensure Debug implementation exists (useful for logging)
        let _path = PathBuf::from("test.dll");
        // Can't actually create one without a real DLL, but we can
        // verify the type implements Debug
        fn assert_debug<T: std::fmt::Debug>() {}
        assert_debug::<PermanentLibrary>();
    }
}
