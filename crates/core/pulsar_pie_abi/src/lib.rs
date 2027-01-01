//! Shared C-ABI contract for **Play In Editor** (PiE).
//!
//! The editor (`engine_backend`, the *host*) compiles a user's game project as a
//! platform dynamic library (`cdylib`) and drives it from its own render loop —
//! no separate window, no separate GPU device. This crate defines the exact
//! `#[repr(C)]` structures and function-pointer types that cross the dylib
//! boundary so both sides agree on layout byte-for-byte.
//!
//! ## Safety model
//!
//! * The crate is `#![no_std]` and depends only on [`core::ffi`]. It pulls in no
//!   `wgpu` (or any other) types, so its layout can never drift because a
//!   transitive dependency resolved to a different version on one side.
//! * GPU handles (`wgpu::Device`, `wgpu::Queue`, `wgpu::Texture`) are passed as
//!   opaque `*const c_void`. They are only sound to dereference when **both**
//!   sides linked the *same* `wgpu` version with the *same* toolchain. That is
//!   guaranteed at runtime by the [`PIE_ABI_VERSION`] gate below plus the
//!   workspace pinning both sides to one `wgpu` major and one Helio git rev.
//! * Every `extern "C"` entry point on the game side must wrap its body in
//!   [`core::panic`]/`catch_unwind` (in the game's `std` context) — unwinding
//!   across the FFI boundary is undefined behaviour.
//!
//! ## Handshake
//!
//! 1. Host loads the dylib and calls [`SYM_ABI_VERSION`]; if it does not equal
//!    [`PIE_ABI_VERSION`] the host refuses to load and asks the user to rebuild.
//! 2. Host fills an [`EngineContext`] (project root + a `.level` path written
//!    from the editor's current scene) and calls [`SYM_INIT`]. Under **ABI v2**
//!    the context also carries the host's authoritative world token (see
//!    [`EngineContext::shared_world`]); the game adopts that world instead of
//!    loading its own copy, which is what makes the two-way bridge work.
//!    The game builds its offscreen renderer and writes
//!    [`EngineContext::out_texture`].
//! 3. Each editor frame: host calls [`SYM_TICK`] with the delta time; the game
//!    advances simulation -- acquiring the shared world through the lock
//!    callbacks for exactly its tick slice -- and renders into its offscreen
//!    texture. Editor edits made mid-session are visible to the next tick;
//!    gameplay mutations are visible to the editor's panels and viewport the
//!    same way (subscriptions fire on the one shared world).
//! 4. Host forwards input via [`SYM_INPUT`] and size changes via [`SYM_RESIZE`].
//! 5. On stop the host calls [`SYM_SHUTDOWN`] and then unloads the library.
//!
//! ## The shared-world contract (ABI v2)
//!
//! `EngineContext::shared_world` is a `*const c_void` that both sides
//! reinterpret as `*const RwLock<SceneDb>` (the concrete types live in
//! `engine_backend::scene`, linked identically into host and guest from the
//! same workspace build -- the same single-universe guarantee the raw wgpu
//! handles above rely on). The guest NEVER locks that RwLock directly: all
//! access goes through the phase-boundary lock callbacks, which keeps the
//! LOCKING POLICY owned by the host and lets the host assert the protocol is
//! being followed.
//!
//! Protocol (the full statement of locking rules):
//!
//! 1. **Guest tick slice**: during [`SYM_TICK`] the guest calls
//!    `lock_shared_world(userdata)` once, receives an exclusive
//!    `*mut SceneDb` (as `*mut c_void`), runs simulation + render
//!    preparation against it, and calls `unlock_shared_world(userdata)`
//!    exactly once before returning. The pointer is invalid after unlock --
//!    never cached across slices, never freed.
//! 2. **Host discipline**: the host never holds its own lock across a frame
//!    boundary; every host-side touch of the world is a short scope (this is
//!    already true of the render sync passes). While the guest
//!    holds its slice the host simply doesn't contend.
//! 3. **Non-reentrancy as witness**: a second `lock_shared_world` call while
//!    one slice is open returns null. This makes the callback pair a dynamic
//!    borrow witness: at most one exclusive slice exists at any time, which
//!    is what makes handing the guest `&mut SceneDb` sound rather
//!    than trusting convention.
//!
//! ### FFI safety story for `&mut SceneDb` (decision)
//!
//! Two designs were weighed (issue last checklist item):
//!
//! * *Command queue* -- the guest submits serialized world commands; the host
//!   applies them between frames. Maximally safe, but every property/method
//!   surface doubles into a message type, and latency lands between
//!   submit and apply (violating same-frame visibility).
//! * *Direct exclusive reference under witness* (**chosen**) -- the lock
//!   callback pair IS the witness: it hands out one provably-unaliased
//!   `&mut SceneDb` per tick slice. Soundness rests on three
//!   invariants, all enforced mechanically: (a) the guest runs its slice on
//!   the single thread that owns the embedded game (`thread_local!` GAME,
//!   unchanged); (b) exclusivity is guaranteed by the host's own
//!   RwLock, which the host itself only touches in short scopes; (c)
//!   non-reentrancy is checked, not assumed (null on violation). A command
//!   queue remains the escape hatch if a future multi-threaded guest ever
//!   breaks invariant (a); the ABI would grow a batched-command variant
//!   alongside this one, not replace it.

#![no_std]
#![warn(clippy::undocumented_unsafe_blocks)]

use core::ffi::c_void;

/// ABI revision. **Bump on any change** to the structs or symbol signatures in
/// this crate. The host compares the value it was compiled against with the
/// value [`SYM_ABI_VERSION`] returns from the loaded library and refuses to run
/// on mismatch.
///
/// History: v1 handed the game a rendered-copy contract (guest-owned world,
/// one-way texture out, explicitly no writeback). v2 adds the
/// shared-world token + lock callbacks below and changes ownership of scene
/// state to the host; the wire structs changed shape, hence the bump.
/// v3 appends [`EngineContext::session_flags`] so the host can tell a
/// hot-reload session (same world, actors re-bound to their existing entities)
/// apart from a fresh play session.
/// v4 appends [`EngineContext::view`]: the editor camera at Play, with an f64
/// eye, which the game's free camera starts from.
/// v5 appends [`EngineContext::session_kind`] (see [`session_kind`]): the host,
/// not the guest, says what kind of session the game is, so the component
/// lifecycle's `SessionKind` is never guessed. A game library built against
/// v4 reports its version through [`SYM_ABI_VERSION`] and the host refuses it
/// ("Rebuild the project"); a v5 library started by a v4 host fails the
/// guest's own `abi_version` check.
/// v6 appends [`EngineContext::level_name_ptr`] (the open level's own path:
/// a script's Load Level of it plays the snapshot) and the
/// [`control::QUIT_REQUESTED`] command (Quit Game stops Play). A v5 library
/// has neither the game instance nor the `game::` natives, so it is refused.
pub const PIE_ABI_VERSION: u64 = 6;

/// Bit flags carried in [`EngineContext::session_flags`].
///
/// Kept in one module so future additions read as a single list; unknown bits
/// must be ignored by the guest (forward compatibility within v3).
pub mod session_flags {
    /// The loaded session is a NATIVE HOT RELOAD: the shared world
    /// already holds this game's entities/components from the previous
    /// session. Project setup must re-bind script/actor registrations to
    /// their existing entities (`TickLoop::register_native_actor` does the matching)
    /// instead of spawning duplicates. The host sets this when it stops a
    /// still-running game before loading the freshly built library.
    pub const RELOAD: u64 = 1 << 0;
}

// ── Log levels (match `tracing`) ────────────────────────────────────────────

pub const LOG_ERROR: u32 = 0;
pub const LOG_WARN: u32 = 1;
pub const LOG_INFO: u32 = 2;
pub const LOG_DEBUG: u32 = 3;
pub const LOG_TRACE: u32 = 4;

// ── Callbacks (game → host) ─────────────────────────────────────────────────
//
// PiE v1 followed another engine's model: the game received the *initial* scene state
// and then ran independently — the editor only displayed its frames. ABI v2
// inverts the ownership: the game operates on the EDITOR's world, so
// besides logging it receives the phase-boundary lock callbacks below.

/// Route a game-side log line into the editor's tracing/log viewer.
///
/// `level` is one of the `LOG_*` constants. The message is UTF-8; the pointer is
/// only valid for the duration of the call.
pub type LogFn =
    extern "C" fn(userdata: *mut c_void, level: u32, msg_ptr: *const u8, msg_len: usize);

/// Acquire the host's authoritative world for ONE guest tick slice.
///
/// Returns an exclusive `*mut SceneDb` (as `*mut c_void`) that is valid
/// until the matching [`UnlockWorldFn`] call, or null if a slice is already
/// open (non-reentrancy witness -- see the module doc's locking protocol).
/// The returned pointer must never be cached past unlock, written through as
/// anything but its true type, or freed.
pub type LockWorldFn = unsafe extern "C" fn(userdata: *mut c_void) -> *mut c_void;

/// Close the slice opened by [`LockWorldFn`]. Passing a userdata other than
/// the one handed at init is a contract violation; unlocking an un-opened
/// slice is tolerated (idempotent) so early-error paths can't wedge the host.
pub type UnlockWorldFn = unsafe extern "C" fn(userdata: *mut c_void);

// ── EngineContext (host → game) ─────────────────────────────────────────────

/// Everything the host hands the embedded game at init time, plus the one field
/// (`out_texture`) the game fills in for the host to read afterwards.
///
/// `#[repr(C)]`: field order and layout are part of the ABI — only append new
/// fields at the end and bump [`PIE_ABI_VERSION`].
#[repr(C)]
pub struct EngineContext {
    /// Must equal [`PIE_ABI_VERSION`]; lets the game double-check the struct it
    /// was handed matches what it was compiled against.
    pub abi_version: u64,

    /// `*const wgpu::Device` — the editor's (GPUI's) device. Borrowed; the game
    /// must not drop it. Valid until [`SYM_SHUTDOWN`] returns.
    pub device: *const c_void,
    /// `*const wgpu::Queue` for the same device. Borrowed.
    pub queue: *const c_void,
    /// `wgpu::TextureFormat` reinterpreted as `u32` — the color format the host
    /// viewport expects the game's `out_texture` to use.
    pub color_format: u32,
    /// Initial render target size in physical pixels.
    pub width: u32,
    pub height: u32,

    /// UTF-8 path to the game project root (the directory containing its
    /// `Cargo.toml` and `.pulsar/` settings tree). Valid only for the duration
    /// of the [`SYM_INIT`] call; the game copies what it needs.
    pub project_root_ptr: *const u8,
    pub project_root_len: usize,

    /// UTF-8 path to the `.level` file the game should load. The editor writes
    /// its *current* `SceneDb` to a temp `.level` before Play so unsaved edits
    /// are reflected. Valid only for the duration of the [`SYM_INIT`] call.
    pub scene_path_ptr: *const u8,
    pub scene_path_len: usize,

    /// Opaque host handle echoed back into the log callback.
    pub userdata: *mut c_void,
    /// Log callback (game → editor).
    pub log: LogFn,

    /// Filled by the game during [`SYM_INIT`]: `*const wgpu::Texture` for the
    /// offscreen render target the game draws into each tick. The host samples
    /// this into its viewport. Null until init succeeds. Because both sides share
    /// the same `wgpu::Device`, no cross-device import is needed.
    pub out_texture: *const c_void,

    // ── ABI v2 additions: the shared-world token ────────────────────
    /// The host's authoritative world: `*const RwLock<SceneDb>` (the
    /// allocation behind the host's `Arc`, which outlives the whole PIE
    /// session). Under v2 this is non-null and OWNERSHIP OF SCENE STATE stays
    /// with the host -- the guest adopts it (via the documented single-count
    /// `Arc` transfer) instead of loading its own copy, and must not hydrate
    /// a level file into it again. Never dereference directly; go through
    /// [`lock_shared_world`]/[`unlock_shared_world`] per the locking protocol.
    /// Null only in legacy/v1 contexts (rejected by the version gate).
    pub shared_world: *const c_void,
    /// Acquire one exclusive tick slice of [`shared_world`]. See
    /// [`LockWorldFn`] and the module doc's locking protocol.
    pub lock_shared_world: LockWorldFn,
    /// Release the slice. See [`UnlockWorldFn`].
    pub unlock_shared_world: UnlockWorldFn,

    // ── ABI v3 additions: session kind ──────────────────────────────
    /// Bit set of [`session_flags`] describing what kind of session this is.
    /// Zero = a fresh play session (the shared world starts empty or with
    /// whatever the host hydrated). `session_flags::RELOAD` = native
    /// hot-reload: the world carries this project's entities from a previous
    /// session and actor registration must re-bind, not re-spawn.
    pub session_flags: u64,

    // ── ABI v4 additions: the editor view ──────────────────────────────────
    /// Where the editor camera was when Play was pressed; the game's free
    /// camera starts there.
    pub view: PieView,

    // ── ABI v5 additions: the session kind ─────────────────────────────────
    /// One of the [`session_kind`] constants: what kind of session the host
    /// is starting. The embedded game today is always
    /// [`session_kind::PLAY_IN_EDITOR`]; the guest rejects a value it does
    /// not know instead of guessing.
    pub session_kind: u32,
    pub _reserved: u32,

    // ── ABI v6 additions: the open level ───────────────────────────────────
    /// UTF-8 project-relative path of the level the editor has open, whose
    /// current content (unsaved edits included) is the file at
    /// [`Self::scene_path_ptr`] and in the shared world. Null for a
    /// never-saved level. Valid only for the duration of the [`SYM_INIT`]
    /// call.
    pub level_name_ptr: *const u8,
    pub level_name_len: usize,
}

/// Values of [`EngineContext::session_kind`], mirroring
/// `pulsar_component_lifecycle::SessionKind` (this crate is `no_std` and
/// depends on nothing, so the mapping lives in the guest's `embed.rs`).
/// Never renumber: append.
pub mod session_kind {
    pub const EDITOR: u32 = 0;
    pub const PLAY_IN_EDITOR: u32 = 1;
    pub const STANDALONE: u32 = 2;
    pub const HEADLESS: u32 = 3;
}

/// A camera pose handed host → game ([`EngineContext::view`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PieView {
    /// The eye in world space, f64: a planet's surface is millions of metres
    /// from the origin.
    pub position: [f64; 3],
    /// World-space yaw (about +Y, 0 = -Z) and pitch, in radians.
    pub yaw: f32,
    pub pitch: f32,
    /// `1` when this pose is set, `0` when the host has none.
    pub present: u32,
    pub _reserved: u32,
}

// ── Input (host → game) ─────────────────────────────────────────────────────

/// Discriminant for [`InputEvent::kind`].
pub mod input_kind {
    pub const MOUSE_MOVE: u32 = 0;
    pub const MOUSE_BUTTON: u32 = 1;
    pub const MOUSE_WHEEL: u32 = 2;
    pub const KEY: u32 = 3;
    /// A character the player typed. A game built before this kind ignores it.
    pub const TEXT: u32 = 4;
}

/// A single input event forwarded from the editor's input abstraction. Kept flat
/// and `#[repr(C)]` so no platform-specific handling leaks into the game lib.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InputEvent {
    /// One of the [`input_kind`] constants.
    pub kind: u32,
    /// Cursor position in normalized viewport coordinates (0..1), for
    /// `MOUSE_MOVE` / `MOUSE_BUTTON`.
    pub x: f32,
    pub y: f32,
    /// Mouse button index (`MOUSE_BUTTON`), virtual key code (`KEY`) or Unicode
    /// scalar value (`TEXT`).
    pub button_or_key: u32,
    /// `1` = pressed/down, `0` = released/up. Unused for move, wheel and text.
    pub pressed: u32,
    /// Scroll delta for `MOUSE_WHEEL`.
    pub delta: f32,
}

// ── Exported-symbol signatures (used by the host loader) ────────────────────

/// `extern "C" fn() -> u64` — returns [`PIE_ABI_VERSION`] the lib was built with.
pub type FnAbiVersion = unsafe extern "C" fn() -> u64;
/// `extern "C" fn(*mut EngineContext) -> u32` — `1` on success, `0` on failure.
pub type FnInit = unsafe extern "C" fn(*mut EngineContext) -> u32;
/// `extern "C" fn(delta_seconds: f32)` — advance to now (the game keeps its
/// own clock: none, one or several fixed steps) + render one frame, unless
/// [`control::SET_DRAWING`] turned drawing off.
pub type FnTick = unsafe extern "C" fn(f32);
/// `extern "C" fn(width: u32, height: u32)` — resize the offscreen target.
pub type FnResize = unsafe extern "C" fn(u32, u32);
/// `extern "C" fn(*const InputEvent)` — forward one input event.
pub type FnInput = unsafe extern "C" fn(*const InputEvent);
/// `extern "C" fn()` — tear down world + renderer before the lib is unloaded.
pub type FnShutdown = unsafe extern "C" fn();
/// `extern "C" fn(kind, kind_len, id, id_len, path, path_len)` — an asset was
/// updated in the editor. `kind` is the JSON form of
/// `ui_types_common::AssetKind` (e.g. `"Blueprint"`); `id`/`path` are UTF-8
/// and may be null/empty. OPTIONAL: hosts resolve it with a fallback, so
/// games built before it existed still load (no ABI version bump).
pub type FnAssetUpdated =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *const u8, usize);

/// Optional: `extern "C" fn(out, capacity) -> len` — the game's event hub
/// debug snapshot (`pulsar_events::EventsSnapshot` as UTF-8 JSON: recent
/// events, channels, subscriber counts) for the editor's PIE events panel.
/// Writes it to `out` only if `len <= capacity`; returns `len` (0 when no
/// game is running). Call with capacity 0 to size the buffer.
pub type FnEventsSnapshot = unsafe extern "C" fn(*mut u8, usize) -> usize;

/// Optional: `extern "C" fn(cmd, arg) -> u64` — simulation control
/// for the editor's pause / step buttons. `cmd` is one of the [`control`]
/// constants; unknown commands return 0.
pub type FnControl = unsafe extern "C" fn(u32, u64) -> u64;

/// Commands for [`FnControl`].
pub mod control {
    /// Pause the simulation (rendering continues). Returns 1.
    pub const PAUSE: u32 = 1;
    /// Resume. Returns 1.
    pub const RESUME: u32 = 2;
    /// While paused, run `arg` more frames (one per tick). Returns 1 if
    /// paused (the steps were queued), 0 otherwise.
    pub const STEP: u32 = 3;
    /// Returns 1 while paused, 0 while running.
    pub const IS_PAUSED: u32 = 4;
    /// Returns the number of simulation frames run so far.
    pub const FRAME: u32 = 5;
    /// Returns 1 once the game asked to quit (`game::quit`): the host stops
    /// Play.
    pub const QUIT_REQUESTED: u32 = 6;
    /// Whether a tick also draws: `arg` 0 while nothing shows the game (the
    /// simulation goes on), 1 to draw again. Returns 1. A game that does not
    /// know it returns 0 and keeps drawing.
    pub const SET_DRAWING: u32 = 7;
}

/// Optional: `extern "C" fn(out, capacity) -> len` — the script
/// problems (errors, link errors, dropped waiting calls) the game raised
/// since the last successful call, as a UTF-8 JSON array of
/// `pulsar_events::ScriptProblem`. Returns the length; the problems are
/// written to `out` and forgotten only if `len <= capacity` (call with
/// capacity 0 to size the buffer). 0 means no problems.
pub type FnTakeProblems = unsafe extern "C" fn(*mut u8, usize) -> usize;

/// Optional: `extern "C" fn(out, out_size) -> u32` — write a Gamma
/// `gamma::ffi::RawBus` exporting the session's event hub to `out`, which
/// points to `out_size` bytes (must be `size_of::<RawBus>()`). Returns 1 on
/// success; the caller then owns one strong reference (wrap it in a
/// `ForeignBus`) and must drop it, and everything made through it, before
/// [`SYM_SHUTDOWN`].
pub type FnEventBus = unsafe extern "C" fn(*mut c_void, usize) -> u32;

/// Success/failure sentinel for [`FnInit`].
pub const INIT_OK: u32 = 1;
pub const INIT_ERR: u32 = 0;

// Exported symbol names the host resolves. Keep in sync with the `#[no_mangle]`
// functions the generated `lib.rs` defines.
pub const SYM_ABI_VERSION: &[u8] = b"pulsar_pie_abi_version";
pub const SYM_INIT: &[u8] = b"pulsar_pie_init";
pub const SYM_TICK: &[u8] = b"pulsar_pie_tick";
pub const SYM_RESIZE: &[u8] = b"pulsar_pie_resize";
pub const SYM_INPUT: &[u8] = b"pulsar_pie_input";
pub const SYM_SHUTDOWN: &[u8] = b"pulsar_pie_shutdown";
/// Optional; see [`FnAssetUpdated`].
pub const SYM_ASSET_UPDATED: &[u8] = b"pulsar_pie_asset_updated";
/// Optional; see [`FnEventsSnapshot`].
pub const SYM_EVENTS_SNAPSHOT: &[u8] = b"pulsar_pie_events_snapshot";
/// Optional; see [`FnControl`].
pub const SYM_CONTROL: &[u8] = b"pulsar_pie_control";
/// Optional; see [`FnTakeProblems`].
pub const SYM_TAKE_PROBLEMS: &[u8] = b"pulsar_pie_take_problems";
/// Optional; see [`FnEventBus`].
pub const SYM_EVENT_BUS: &[u8] = b"pulsar_pie_event_bus";
/// Optional; see [`FnRequest`].
pub const SYM_REQUEST: &[u8] = b"pulsar_pie_request";

/// Takes the answer to a [`FnRequest`]; the bytes are read during the call.
pub type ReplyFn = unsafe extern "C" fn(userdata: *mut c_void, answer: *const u8, len: usize);

/// Ask the running game something (UTF-8 JSON), between two of its frames.
/// The answer goes to `reply`, once, or not at all when no game runs.
pub type FnRequest = unsafe extern "C" fn(
    request: *const u8,
    len: usize,
    userdata: *mut c_void,
    reply: ReplyFn,
);
