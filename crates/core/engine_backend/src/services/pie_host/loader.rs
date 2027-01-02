//! The steps of [`PieHost::load`](super::PieHost::load): the ABI gate, symbol resolution, the init context and the game's event bus.

use std::ffi::c_void;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::Library;
use pulsar_events::gamma::ffi::{ForeignBus, RawBus};
use pulsar_library_image::{MissingSymbols, Provided};
use pulsar_pie_abi::{
    EngineContext as PieContext, FnAbiVersion, FnAssetUpdated, FnControl, FnEventBus,
    FnEventsSnapshot, FnInit, FnInput, FnRequest, FnResize, FnShutdown, FnTakeProblems, FnTick,
    PIE_ABI_VERSION, SYM_ABI_VERSION, SYM_ASSET_UPDATED, SYM_CONTROL, SYM_EVENTS_SNAPSHOT,
    SYM_EVENT_BUS, SYM_INIT, SYM_INPUT, SYM_REQUEST, SYM_RESIZE, SYM_SHUTDOWN, SYM_TAKE_PROBLEMS,
    SYM_TICK,
};

use super::{log_cb, pie_lock_world, pie_unlock_world, sym_name};

/// The game's entry points; the optional ones are missing from games built
/// before they existed.
#[derive(Clone, Copy)]
pub(super) struct EntryPoints {
    pub(super) init: FnInit,
    pub(super) tick: FnTick,
    pub(super) resize: FnResize,
    pub(super) input: FnInput,
    pub(super) shutdown: FnShutdown,
    pub(super) asset_updated: Option<FnAssetUpdated>,
    pub(super) events_snapshot: Option<FnEventsSnapshot>,
    pub(super) request: Option<FnRequest>,
    pub(super) control: Option<FnControl>,
    pub(super) take_problems: Option<FnTakeProblems>,
    pub(super) event_bus: Option<FnEventBus>,
}

/// What the init context points at or carries.
pub(super) struct ContextParams<'a> {
    pub(super) device: &'a Arc<wgpu::Device>,
    pub(super) queue: &'a Arc<wgpu::Queue>,
    pub(super) color_format: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) project_root: &'a str,
    pub(super) scene_path: Option<&'a str>,
    pub(super) userdata: *mut c_void,
    pub(super) shared_world: *const c_void,
    pub(super) reload: bool,
    pub(super) view: Option<crate::subsystems::render::EditorCameraState>,
    pub(super) level_name: Option<&'a str>,
}

/// Why the game library `dylib_path` did not load: the operating system's words, and the
/// libraries or symbols it imports that this editor does not have.
pub(super) fn explain_load_error(dylib_path: &Path, error: &libloading::Error) -> String {
    // The OS error itself ("procedure not found", 127) is the source on Windows.
    let os_message = match std::error::Error::source(error) {
        Some(source) => format!("{error}: {source}"),
        None => error.to_string(),
    };
    // Where the loader looks for a library a DLL imports: the editor's own
    // folder, the system's, then PATH. Not the game library's folder: what is
    // loaded is a copy in the temp directory (`loaded::copy_to_load`), and the build's
    // own shared libraries beside the original would hide the mismatch.
    let editor = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let system = std::env::var_os("SystemRoot").map(|root| Path::new(&root).join("System32"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let (absent, stale) = missing_imports(
        dylib_path,
        editor.as_deref(),
        system.as_deref(),
        std::env::split_paths(&path),
    );
    load_error_text(&os_message, &absent, &stale)
}

/// What the game library at `dylib_path` imports that the loader does not find
/// (`pulsar_library_image::diagnose`).
// std::fs allowed: build artifacts and shared libraries on the real disk, not project files
#[expect(clippy::disallowed_methods)]
fn missing_imports(
    dylib_path: &Path,
    editor: Option<&Path>,
    system: Option<&Path>,
    path: impl Iterator<Item = PathBuf>,
) -> (Vec<String>, Vec<MissingSymbols>) {
    let Ok(game) = std::fs::read(dylib_path) else {
        return Default::default();
    };
    let path: Vec<PathBuf> = path.collect();
    pulsar_library_image::diagnose(&game, |name| {
        let read = |file: PathBuf| std::fs::read(file).map_or(Provided::Unread, Provided::File);
        let in_dir = |dir: &Path| Some(dir.join(name)).filter(|file| file.is_file());
        if let Some(file) = editor.and_then(in_dir) {
            return read(file);
        }
        // API sets are names the loader resolves itself, with no file.
        let lower = name.to_ascii_lowercase();
        let api_set = lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-");
        if api_set || system.and_then(in_dir).is_some() {
            return Provided::System;
        }
        path.iter()
            .find_map(|dir| in_dir(dir))
            .map_or(Provided::Absent, read)
    })
}

fn load_error_text(os_message: &str, absent: &[String], stale: &[MissingSymbols]) -> String {
    let mut out = format!("Failed to load game library: {os_message}.");
    for library in stale {
        let crates = match library.crates.as_slice() {
            [] => String::new(),
            [one] => format!(" of the crate {one}"),
            many => format!(" of the crates {}", many.join(", ")),
        };
        let _ = write!(
            out,
            " It imports {} symbol(s){crates} that this editor's {} does not export (the first: \
             {}).",
            library.total, library.library, library.first[0]
        );
    }
    if !absent.is_empty() {
        let _ = write!(
            out,
            " It imports {}, which is not beside the editor.",
            absent.join(", ")
        );
    }
    if !absent.is_empty() || !stale.is_empty() {
        out.push_str(
            " The game and this editor were built against different builds of the engine's shared \
             libraries. Symbol names depend on the cargo workspace a crate is built in, not only \
             on its source, and Play builds a project's Rust code in the project's own workspace, \
             so rebuilding does not help: run the game with Build & Run.",
        );
    }
    out
}

/// Connects the game library to this process, before any of its code but the
/// version it reports ([`check_abi_version`]) runs.
///
/// The library is a second copy of the engine's crates working on the
/// editor's GPU device and world. It shares this process's parking lot, so a
/// thread parked in one copy on a lock the two share (the device's, say) is
/// woken by the other's unlock, and Helio's runtime, so its renderer's
/// threads and pipeline builds are the editor's tasks, as a plugin
/// library's are (`plugin_manager::attach`).
pub(super) unsafe fn attach_host_runtimes(lib: &Library) -> Result<(), String> {
    const REBUILD: &str = "Rebuild the game library (its src/lib.rs must call \
                           pulsar_game::export_pie_runtime_attach!()).";
    let parking: parking_lot_core::AttachFn =
        // SAFETY: the caller passes a game library of this ABI, where this symbol is
        // `export_attach!`'s, of type `AttachFn`.
        unsafe { required(lib, parking_lot_core::ATTACH_SYMBOL.as_bytes()) }
            .map_err(|error| format!("{error}. {REBUILD}"))?;
    // SAFETY: the symbol is the library's parking lot entry point, and the
    // host never unloads the library.
    if !unsafe { parking_lot_core::share_with(parking) } {
        return Err(format!(
            "The game library refused the editor's parking lot. {REBUILD}"
        ));
    }
    let helio: helio_core::runtime::AttachFn =
        // SAFETY: as above, `export_runtime_attach!`'s symbol, of type `AttachFn`.
        unsafe { required(lib, helio_core::runtime::ATTACH_SYMBOL.as_bytes()) }
            .map_err(|error| format!("{error}. {REBUILD}"))?;
    // SAFETY: as above, the library's Helio entry point.
    if !unsafe { helio_core::runtime::share_with(helio) } {
        return Err(format!(
            "The game library refused the editor's renderer runtime. {REBUILD}"
        ));
    }
    // The editor's mounted packages, for the game's reads of `plugins/...`.
    // A game built before the entry point still loads, without them.
    use engine_fs::virtual_fs::mounts;
    // SAFETY: as above, `export_mounts_attach!`'s symbol, of type `AttachFn`.
    match unsafe { required::<mounts::AttachFn>(lib, mounts::ATTACH_SYMBOL.as_bytes()) } {
        // SAFETY: the library's mounts entry point; the table lives for the process.
        Ok(attach) if !unsafe { attach(mounts::export_host_mounts()) } => {
            tracing::error!("The game library refused the editor's mounts. {REBUILD}");
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!("{error}: the game sees no project packages. {REBUILD}");
        }
    }
    Ok(())
}

/// Fails when the library was built against another ABI version.
pub(super) unsafe fn check_abi_version(lib: &Library) -> Result<(), String> {
    // SAFETY: a game library exports this symbol as an `FnAbiVersion` in every version of the ABI.
    let abi_version: FnAbiVersion = *unsafe { lib.get(SYM_ABI_VERSION) }
        .map_err(|e| format!("Missing symbol {}: {e}", sym_name(SYM_ABI_VERSION)))?;
    // SAFETY: it takes nothing and returns the number; the caller keeps the library loaded.
    let lib_abi = unsafe { abi_version() };
    if lib_abi != PIE_ABI_VERSION {
        return Err(if lib_abi < PIE_ABI_VERSION {
            format!(
                "Game was built against PiE ABI v{lib_abi}, editor expects v{PIE_ABI_VERSION}. \
                 Rebuild the project (Build Core)."
            )
        } else {
            format!(
                "Game was built against PiE ABI v{lib_abi}, editor expects v{PIE_ABI_VERSION}. \
                 Update Pulsar (the game library is newer than this editor)."
            )
        });
    }
    Ok(())
}

/// A required symbol of the library, copied out as a plain `fn` pointer.
unsafe fn required<T: Copy>(lib: &Library, sym: &[u8]) -> Result<T, String> {
    // SAFETY: the caller names the symbol's real type as `T`.
    Ok(*unsafe { lib.get::<T>(sym) }
        .map_err(|e| format!("Missing symbol {}: {e}", sym_name(sym)))?)
}

/// An optional symbol of the library, copied out as a plain `fn` pointer.
unsafe fn optional<T: Copy>(lib: &Library, sym: &[u8]) -> Option<T> {
    // SAFETY: the caller names the symbol's real type as `T`.
    unsafe { lib.get::<T>(sym) }.ok().map(|symbol| *symbol)
}

/// Resolves every entry point after the ABI gate.
pub(super) unsafe fn resolve_entry_points(lib: &Library) -> Result<EntryPoints, String> {
    // SAFETY: the caller has checked the ABI version, and under that version
    // each symbol has the type of the field it fills (`pulsar_pie_abi`).
    let entry_points = unsafe {
        EntryPoints {
            init: required(lib, SYM_INIT)?,
            tick: required(lib, SYM_TICK)?,
            resize: required(lib, SYM_RESIZE)?,
            input: required(lib, SYM_INPUT)?,
            shutdown: required(lib, SYM_SHUTDOWN)?,
            asset_updated: optional(lib, SYM_ASSET_UPDATED),
            events_snapshot: optional(lib, SYM_EVENTS_SNAPSHOT),
            request: optional(lib, SYM_REQUEST),
            control: optional(lib, SYM_CONTROL),
            take_problems: optional(lib, SYM_TAKE_PROBLEMS),
            event_bus: optional(lib, SYM_EVENT_BUS),
        }
    };
    Ok(entry_points)
}

/// The context handed to the game's `init`. Boxed so its address stays fixed
/// while the game holds `&mut *ctx`.
pub(super) fn build_context(params: &ContextParams<'_>) -> Box<PieContext> {
    Box::new(PieContext {
        abi_version: PIE_ABI_VERSION,
        device: Arc::as_ptr(params.device) as *const c_void,
        queue: Arc::as_ptr(params.queue) as *const c_void,
        color_format: params.color_format,
        width: params.width.max(1),
        height: params.height.max(1),
        project_root_ptr: params.project_root.as_ptr(),
        project_root_len: params.project_root.len(),
        scene_path_ptr: params
            .scene_path
            .map(|s| s.as_ptr())
            .unwrap_or(std::ptr::null()),
        scene_path_len: params.scene_path.map(|s| s.len()).unwrap_or(0),
        userdata: params.userdata,
        log: log_cb,
        out_texture: std::ptr::null(),
        shared_world: params.shared_world,
        lock_shared_world: pie_lock_world,
        unlock_shared_world: pie_unlock_world,
        session_flags: if params.reload {
            pulsar_pie_abi::session_flags::RELOAD
        } else {
            0
        },
        view: params
            .view
            .map_or_else(Default::default, |view| pulsar_pie_abi::PieView {
                position: view.position,
                yaw: view.yaw,
                pitch: view.pitch,
                present: 1,
                _reserved: 0,
            }),
        // The game is a session of its own on the editor's world: the
        // host says so (ABI v5), the guest never guesses.
        session_kind: pulsar_pie_abi::session_kind::PLAY_IN_EDITOR,
        _reserved: 0,
        level_name_ptr: params.level_name.map_or(std::ptr::null(), str::as_ptr),
        level_name_len: params.level_name.map_or(0, str::len),
    })
}

/// The game's hub for editor plugins, for the session.
pub(super) unsafe fn export_session_bus(event_bus: Option<FnEventBus>) -> Option<ForeignBus> {
    event_bus.and_then(|export| {
        let mut raw = std::mem::MaybeUninit::<RawBus>::uninit();
        // SAFETY: `export` is the game's `FnEventBus`. `raw` is writable for the size passed with
        // it, which the game checks before writing.
        let ok = unsafe {
            export(
                raw.as_mut_ptr() as *mut c_void,
                std::mem::size_of::<RawBus>(),
            )
        };
        if ok != 1 {
            return None;
        }
        // SAFETY: the game wrote a fresh export whose reference we own.
        match unsafe { ForeignBus::from_raw(raw.assume_init()) } {
            Ok(bus) => Some(bus),
            Err(error) => {
                tracing::warn!(
                    "PiE: the game's event bus speaks another Gamma FFI version: {error:?}"
                );
                None
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_library_image::testing::fake_pe;

    const APPLY: &str = "_RNvCsdAnkyP8NXwL_17pulsar_reflection27apply_scene_props_for_class";

    #[test]
    fn a_game_built_against_other_engine_libraries_is_told_which_crate_differs() {
        let dir = tempfile::tempdir().unwrap();
        let (editor, game) = (dir.path().join("editor"), dir.path().join("game"));
        std::fs::create_dir_all(&editor).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        // The game's own build of the library has the symbol; the editor's does not.
        std::fs::write(
            game.join("reflection_dylib.dll"),
            fake_pe(&["kept", APPLY], &[]),
        )
        .unwrap();
        std::fs::write(editor.join("reflection_dylib.dll"), fake_pe(&["kept"], &[])).unwrap();
        let library = game.join("my_game.dll");
        std::fs::write(
            &library,
            fake_pe(
                &[],
                &[
                    ("reflection_dylib.dll", &["kept", APPLY]),
                    ("gone_dylib.dll", &["x"]),
                    ("api-ms-win-core-synch-l1-2-0.dll", &["WakeByAddressAll"]),
                ],
            ),
        )
        .unwrap();

        let (absent, stale) = missing_imports(&library, Some(&editor), None, std::iter::empty());
        assert_eq!(absent, ["gone_dylib.dll"]);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].crates, ["pulsar_reflection"]);

        let text = load_error_text("LoadLibraryExW failed", &absent, &stale);
        for part in [
            "Failed to load game library: LoadLibraryExW failed.",
            "1 symbol(s) of the crate pulsar_reflection",
            "this editor's reflection_dylib.dll does not export",
            "gone_dylib.dll, which is not beside the editor",
            "run the game with Build & Run",
        ] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
    }

    #[test]
    fn a_file_that_is_no_library_keeps_the_plain_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my_game.dll");
        std::fs::write(&file, b"not a library").unwrap();
        // The operating system's own refusal, through the real call.
        // SAFETY: the file is no library, so nothing of it is loaded or run.
        let error = unsafe { Library::new(&file) }.expect_err("not loadable");
        let text = explain_load_error(&file, &error);
        assert!(text.starts_with("Failed to load game library: "), "{text}");
        assert!(
            !text.contains("build both"),
            "nothing was diagnosed: {text}"
        );
    }
}
