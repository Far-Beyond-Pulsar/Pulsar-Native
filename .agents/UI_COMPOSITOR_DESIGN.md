# UI compositor thread (D1, phase P1): design

Status (2026-12-25): **steps 0 to 3 built.** The compositor thread runs where the
setting `editor.ui.compositor_thread` is on (on by default on Windows, the only
platform with it; a change needs a restart; `crates/core/engine/src/compositor.rs`).
The "As built" sections below describe them; sections 2-4 describe the code
before. Written 2026-12-19. Implements section 4.5 of
[`UI_REFACTOR_PLAN.md`](UI_REFACTOR_PLAN.md) over today's scene. The open
trade-offs in section 12 need their own confirmation; T1 has it.

Paths are relative to `crates/ui/wgpui/src` unless they start with `crates/`.
Line numbers are from 2026-12-19. Anything marked **(unverified)** was not
checked in code or by running it. Nothing was built or run for this document.

## 1. Recommended design in one page

- One **compositor core** owns every window's swapchain and `WgpuRenderer`.
  It has two drivers: **inline** (runs on the calling thread; web, tests, kill
  switch) and **threaded** (one thread, "UI compositor").
- The UI thread hands over an immutable `Arc<Scene>` in a **frame packet**
  (no primitive is copied) and never calls acquire, submit, present or
  `Surface::configure`.
- Surface producers (Helio) wake the compositor **directly**, not through the
  winit event loop. The compositor redraws the scene it already holds with the
  new surface texture. This is what meets the gate: a stalled UI thread is not
  in the path.
- The UI is **paced by the compositor**: it builds a new scene only when the
  previous packet was taken.
- The compositor **acquires first, then takes the newest packet and surface
  frames** (late latch).
- Atlas pages are **retired by epoch**, never destroyed while a frame the
  compositor may still draw names them.
- Feedback (re-record requests, retired scenes, captures, loss) returns by a
  queue plus an event-loop wake. The UI never blocks on the compositor, except
  bounded waits at window close and shutdown.

## As built: steps 0-2 (2026-12-19)

Sections 2-4 describe the code **before** these steps; where they differ, this
section is right.

**Step 0, measurement.**

- `present_timing` (public): a ring of the last 16 384 presents (time, present
  call duration, new surface frames shown). Off unless `WGPUI_PRESENT_TIMING=1`
  or `present_timing::set_enabled(true)`; then one mutex push per present.
- `debug_ui_stall` (public): `WGPUI_DEBUG_UI_STALL_MS=<ms>[:<every ms>]`
  (default every 500 ms) sleeps the UI thread at the start of a window frame
  (`RedrawRequested`); `debug_ui_stall::set` changes it at run time.
- `examples/learn/compositor_gate.rs`: the editor's viewport pattern without the
  editor (a producer thread, one unconsumed frame, 100 ms consumer wait, a
  frame pump calling `refresh_buffers`), prints the gate numbers. Baseline,
  debug build, 4090, 8 s each, inline driver (behaves as before step 1):

  | | unstalled | 50 ms every 500 ms |
  |---|---|---|
  | viewport presents (new surface frame) | p50 6.07, p95 8.54, p99 10.05, max 11.72 ms | p50 6.07, p95 8.30, **p99 52.55, max 53.71 ms** |
  | producer frame spacing | p50 6.05, p95 8.44, max 11.41 ms | p95 8.36, **max 54.09 ms**, 16 gaps >= 40 ms |
  | producer `queue.submit` | p99 0.94, max 1.50 ms | p99 0.84, max 2.10 ms |
  | present call | p99 0.78, max 1.31 ms | p99 0.69, max 1.04 ms |

  Every injected stall is a viewport gap: the gate fails today, as expected.
- Locking: answered by reading (section "Locking" below). Measured only at this
  example's load: no submit took longer than 2.1 ms next to presents of up to
  1.3 ms. Not measured with Helio-sized encoders or a `profile-tracy` build.

**Step 1, inline core.**

- `platform/cross/compositor.rs`: `Compositor` (one per platform, every
  window's `CompositorTarget` by key) and `CompositorTarget` (renderer +
  swapchain, one pending packet, feedback queue). `CrossWindowInner` holds only
  a key; dropping it removes the target first.
- `frame_packet.rs`: `FramePacket` (shared `Arc<Scene>`, epoch = scene
  generation, exports with region snapshots, captures, pool), `FrameScene`
  (the frame's scene: built in place, `Deref` to `Scene`, panics if changed
  while shared), the scene pool (two `Arc<Scene>` at most, shared by a
  window's two frames), `RendererRequests`.
- `PlatformWindow`: `draw` + `set_texture_exports` became `submit_frame`;
  `take_slab_rerecord_requests` + `take_dead_atlas_page_requests` became
  `take_renderer_requests` (drains the feedback queue and requests the renderer
  posted outside a frame, e.g. on resize).
- `WgpuRenderer::draw` split into `acquire` and `render`; `draw` stays for
  callers with their own renderer (acquire, reclaim, render). The core
  acquires first, then takes the pending packet (late latch).
- Tests and the headless renderer (`HeadlessWindow`, the oracle, the layer
  flicker tests) present through `CompositorTarget`.
- Deleted: `blit_surfaces_direct`, `get_pending_surfaces` (renderer and
  registry), `surface_bounds_cache`, `SurfaceBoundsEntry`, `layout_version`,
  `WGPUI_FAST_SURFACE_BLIT`. Kept: `redraw_pending` (the registry's resize
  skip still reads it), `GpuPassKind::FastSurfaceBlit` (part of the recording
  format), `present_framebuffer_only` (step 6).
- `Send`/`Sync` of `FramePacket`, `Scene`, `WgpuRenderer` and the pool is
  checked by a compile test.

**Step 2, atlas retirement.** An emptied page is retired at the current
epoch (`shared_runtime::upcoming_surface_id`): it keeps its index and texture
and takes no tiles. `WgpuAtlas::reclaim(epoch)`, called when a packet is
adopted, destroys pages retired at or before it, frees their indices and
reports them destroyed (the poison / re-record path is unchanged). Glyphs and
images are rasterised outside the atlas lock; the key is checked again before
allocating. `WGPUI_ATLAS_RETIRE=0` destroys an emptied page at once, as before.

**Defaults picked (open trade-offs, switchable, for the user to overturn):**

| What | Default | Why / switch |
|---|---|---|
| Inline target keeps the last drawn scene | no | Holding it would make every frame build in a pooled scene; the UI re-sends anyway. The threaded driver will keep it (`keeping_last`, tests) |
| Packet with no swapchain image (minimized, occluded) | dropped with its captures, as before | Keeping it would delay capture failures instead of reporting them; the threaded driver keeps it pending |
| Emptied atlas page | retired until a newer frame is adopted | Same pixels for every frame drawn; a page may outlive its last tile until the next UI draw. `WGPUI_ATLAS_RETIRE=0` |
| Present timing | off | `WGPUI_PRESENT_TIMING=1` |

**Verified:** `cargo test --lib` 423 passed, with `flamegraph,inspector` 448
passed (438 before; new: present timing, stall parsing, three pool / packet
tests, four compositor tests including the step-2 exit test and a random
atlas churn against a compositor redrawing its held frame, and the oracle's
random stress with the compositor holding its last frame). Stress shell
worktree variant, seed 1, 66 steps: live 0 failures, repeat 0 failures.

**Not verified:** a real-window run of resize, minimize, device loss and
popouts through the core (only the gate example ran on screen); macOS, Linux,
web; the stress shell's `screen` pass (needs an idle desktop).

**What step 3 needed** (the design, before it was built in `platform/cross/compositor_thread.rs`): an inbox (`Mutex` + `Condvar`) per core with the pending slot
of `CompositorTarget::post`; `keep_last` on; the credit (`FrameTaken`) so the
UI builds at most one pending scene; surface wakes (`present_trigger`,
`refresh_buffers`) sent to the compositor, which redraws its held packet; the
feedback queue drained by an event-loop wake; renderer creation and
`update_drawable_size` moved to the compositor (`NeedSurface`, `WindowSize`,
packet `drawable`), and `acquire_surface_texture` must stop creating surfaces;
`needs_full_redraw` and `has_feedback` published instead of read; the thread
hook for `editor_task_queue`; close and shutdown with bounded waits. Then the
gate example above, rerun with `WGPUI_COMPOSITOR_THREAD=1`.

## As built: presentation without waiting (2026-12-25)

Asked for: the UI and the game each display at whatever rate they reach, and
nothing waits to acquire. This decides T1 (on by default on Windows) and D5.

What held frames back, plain Sponza in the editor on a 119 Hz laptop (DirectX 12,
ray queries on, about 49 fps with a GPU frame of 11.9 ms):

| Wait | Was | Now |
|---|---|---|
| UI thread in acquire (13.1 ms a frame) | the inline driver was the default | the compositor thread is; the UI thread never acquires, submits or presents |
| Render thread, until the window took its last frame (12.2 ms a frame) | `SurfaceTarget::ready`, at most one unconsumed frame, 100 ms at worst | gone, with the consumed waker: a frame replaces one not shown. `frames_in_flight` alone bounds the producer |
| Render thread, until the next refresh | paced at the display's rate | `viewport.max_fps`, no limit by default (`RENDER_RUNTIMES.md`, "Frame policy") |
| The swapchain, until a refresh | `Fifo` | `Mailbox` where the surface offers it, else `Fifo` |
| A second composite of the same picture | a surface frame announced while the compositor waited for an image was answered again | the frame then drawn answers it |

Mailbox or the thread alone did not raise the frame rate (one run each: 49.5 and
44.1 fps): with either, the producer still waited for the window.

All of it together, against the build before it (the same laptop, API and level,
upscaling performance to 2093x1216, two runs each; the window was covered by
other windows in every run):

| Camera still | Before | Now |
|---|---|---|
| Viewport frames a second (moving: 51.1, 94.2) | 52.7 | 105.4 |
| Frame interval, p95 | 41.7 ms | 11.9 ms |
| UI thread busy, a second | 666 ms | 26 ms |
| GPU busy | 40 % | 91 % |
| Window presents a second | 51.4 | 51.0 |
| Wait for a window image, a present | 10.2 ms on the UI thread | 14.5 ms on the compositor thread |

**Keep the wait for DXGI's frame-latency signal** (wgpu's
`Dx12UseFrameLatencyWaitableObject::Wait`, its default). Without it (`None` and
`DontWait`, one run each) nothing waits on the processor and presents are as
short, but the viewport falls to 27 and 26 frames a second with the GPU busy
21 % of the time. The likely reason, not proven: the window's drawing then waits
for its image on the GPU's queue, and the viewport's work behind it on the same
queue waits too. On the compositor thread the signal costs the viewport nothing.

How often a window in front shows a new picture is **not measured yet**: about 50 a
second, with waits of up to 42 ms (five refreshes), is a covered window's.

Not verified: resize, popouts, device loss, and minimize hands-on with the thread
(steps 4 and 5); Linux and macOS keep the inline driver (step 6), where presenting
is still on the UI thread, with `Mailbox` where offered.

## 2. Ownership today

| Thing | Owner today | Where |
|---|---|---|
| winit window | `CrossWindowInner.winit_window` (`OnceCell<Arc<Window>>`) | `platform/cross/window.rs:19-36` |
| Surface (swapchain), renderer | `CrossWindowInner.renderer: RefCell<Option<WgpuRenderer>>`; the renderer holds `Surface<'static>` and `Arc<Window>` | `platform/cross/window.rs:28`, `renderer.rs:2355` |
| Persistent framebuffer, slab registry and buffers, layer textures, export copies, captures | `WgpuRenderer` | `platform/cross/renderer.rs:2355-2450` |
| Sprite/glyph atlas | one `Arc<WgpuAtlas>` per window, internally a `Mutex`; used by the UI (insert, remove) and the renderer | `platform/cross/window.rs:34`, `atlas.rs:13` |
| Device, queue, flat primitive buffers, `uploaded_scene`, `SurfaceRegistry`, `gpu_submit_lock`, loss flag | `Arc<WgpuContext>`, shared by all windows | `platform/cross/render_context.rs:92-148` |
| Scene | `Window.rendered_frame.scene` / `next_frame.scene` | `window.rs:3674-3689` |

Everything above runs on the winit (UI) thread except: Helio's scheduler
thread ("Helio Runtimes",
`crates/core/engine_backend/src/services/render_runtimes/scheduler.rs:80`),
the surface resize threads (`elements/wgpu_surface.rs:437`) and worker pools.

## 3. From scene finish to present, today

On `RedrawRequested` (`platform/cross/platform.rs:1824`):

1. Optional direct blit, only with `WGPUI_FAST_SURFACE_BLIT=1` (section 4.3).
2. `on_request_frame` (`window.rs:2140`): next-frame callbacks; route renderer
   requests; then one of:
   - display-only re-present (`window.rs:3894`),
   - `draw` + `present` + arena clear,
   - `present` of a scene drawn but not yet presented, or
     `present_framebuffer_only` (a no-op, `renderer.rs:5523`),
   - then `complete_frame` (IME).
3. In `draw`, after layout/prepaint/paint: layout `end_frame`, text
   `finish_frame`, `next_frame.finish` (which runs `Scene::finish`, the sort),
   optional UI-tree capture, the frame swap, focus events, mouse and cursor
   bookkeeping.
4. `Window::present` (`window.rs:3931`): hand texture exports to the renderer,
   then `WgpuRenderer::draw` (`renderer.rs:3558`):
   harvest captures, sync present mode, **acquire the swapchain image (blocks
   under `Fifo`)**, atlas flush, drain destroyed pages and poison slabs, slab
   budgets and compaction, layer texture GC, upload globals and the flat arrays
   (skipped when `Scene::generation` is unchanged), slab sync
   (`renderer.rs:3150`), encode all passes (the `Surfaces` batch swaps
   `ready -> display` and creates a uniform buffer and bind group per surface
   per frame, around `renderer.rs:4830`), record export copies, copy
   persistent framebuffer to swapchain, `submit`, publish exports, map capture
   buffers, `present`.
5. Back in the window: ask for another redraw if the renderer has pending
   requests (`platform/cross/window.rs:637-650`), count the frame, close the
   profiler frame.

While a window wants a frame, `about_to_wait` asks for the redraw again every
4 ms; when none does, the event loop sleeps (WGPUI #304).

## 4. How a Helio frame reaches the screen today

### 4.1 The triple buffer

`SurfaceRegistry` (`platform/cross/surface_registry.rs`): per surface three
textures with roles rendering / ready / display packed in an `AtomicU8`, behind
one `Mutex<HashMap>`.

- Producer draws into `rendering` and swaps with `ready`
  (`swap_rendering_ready`, `:174`), bumping `frame_generation`.
- Compositor swaps `ready -> display` only if the generation moved
  (`swap_ready_display_if_new`, `:458`), then calls the producer's
  **consumed waker** (`:98`).
- `has_unconsumed_frame` (`:509`) is the producer's backpressure.
- `resize` (`:324`) replaces all three under the lock.

It is already safe for a compositor on another thread: the producer only writes
`rendering`, the roles move atomically, and queue order covers the GPU side.
**No change to the triple buffer is needed.**

### 4.2 The chain (the part that fails when the UI stalls)

1. `SurfaceTarget::draw` (`crates/editor/ui_helio_viewport/src/surface_target.rs:131`):
   takes `submit_guard`, renders into the back view, `present_synced_silent`,
   bumps `frames_published`, `request_frame()`.
2. `request_frame` sends `CrossEvent::SurfacePresent`
   (`platform/cross/window.rs:730`) -> UI thread `request_redraw`
   (`platform.rs:1319`).
3. The viewport's frame pump
   (`crates/editor/ui_level_editor/src/ui/viewport/helio_viewport/frame_pump.rs`)
   sees `frames_published` move and calls `window.refresh_buffers()` (or
   `cx.notify()` every 2.5 s / on resize).
4. Display-only re-present: the whole scene is re-encoded; the `Surfaces` batch
   consumes the frame; the consumed waker wakes the scheduler
   (`scheduler.rs:305`: `if !output.ready()`).

So while the UI thread is busy, nothing consumes; the producer waits and falls
back to `FRAME_CONSUMER_WAIT_TIMEOUT` = 100 ms (`surface_target.rs:14`).

The Helio side needs **no change** for P1. It is host presentation code, not a
Helio pass, contract or WGSL; `render_runtimes` stays the only owner of
drawing renderers.

### 4.3 The direct blit path

`blit_surfaces_direct` (`renderer.rs:5296`) copies the persistent framebuffer
to the swapchain and draws surfaces over it. Off by default because it paints
over UI that sits on top of a surface (`platform.rs:1845-1858`). The
compositor makes it pointless: **delete it** (with `surface_bounds_cache`,
`layout_version`, `redraw_pending` consumers that only served it).

## 5. Threaded design

### 5.1 Who owns what

| Thread | Owns / does |
|---|---|
| UI (winit main) | windows, **surface creation**, elements, layout, paint, `Scene::finish`, atlas **insert/remove**, `WgpuSurfaceHandle` creation, device-loss recovery |
| Compositor | `Surface<'static>` + `WgpuRenderer` per window (configure, acquire, encode, upload, submit, present), atlas reads and page destruction, export copies, capture readback, present tally, profiler GPU queries |
| Helio scheduler | unchanged |
| `SurfaceRegistry`, device, queue | shared, as today |

The renderer keeps its `Arc<Window>` only to keep the window alive. It must
**not** create a surface itself any more: `acquire_surface_texture` does so
when `surface` is `None` (`renderer.rs:2965-2978`), which is illegal off the
main thread on macOS. It sends `NeedSurface` instead.

### 5.2 Messages

```rust
struct FramePacket {
    window: WindowKey,
    device_generation: u64,        // stale-device packets are dropped
    epoch: u64,                    // atlas retirement (5.4)
    scene: Arc<Scene>,
    drawable: Size<DevicePixels>,  // size the scene was laid out for
    exports: Vec<(TextureExport, Region)>,  // region snapshotted now
    captures: Vec<FrameCaptureRequest>,
    profiler_frame: Option<u64>,
    input_at: Option<Instant>,     // latency measurement
}

enum ToCompositor {
    AddWindow { key, surface, config, window, atlas, context, device_generation },
    ReplaceSurface { key, surface },
    Frame(Box<FramePacket>),          // one slot per window, not a queue
    WindowSize { key, size },         // newest window size, may precede its packet
    SurfaceFrame(SurfaceId),          // producer published (coalesced)
    KeepPresenting { key, until },    // today's 1 s after input
    Snapshot { key, reply },          // tests and debugging only
    RemoveWindow { key, done },
    ReleaseDevice { device_generation },
    Shutdown,
}

enum FromCompositor {
    FrameTaken { key, epoch },        // UI may build the next one
    Retired(Arc<Scene>),
    Rerecord { key, layers, dead_pages },
    Presented { key, at, input_at },
    NeedSurface { key },
    WindowReleased { key, window: Arc<winit::window::Window> }, // dropped on main
    DeviceReleased { device_generation },
}
```

To the compositor: a `Mutex<Inbox>` + `Condvar`; dirty flags and latest-wins
fields coalesce. From it: a queue plus one `CrossEvent::Compositor` when the
queue goes from empty to non-empty.

Loop: sleep until a window is dirty (new packet, surface frame, keepalive,
pending capture) -> acquire that window's image -> **then** take its packet ->
reconfigure if needed -> swap surfaces, encode, submit, present -> send
feedback. A minimized or occluded window (`Timeout`/`Occluded`,
`renderer.rs:3024`) is parked until a wake or a timeout, never spun on. While
captures or GPU queries are pending, wake periodically and poll, because no
frame may follow.

`WgpuRenderer::draw` must be split into `acquire()` and `render(acquired,
packet)` for the late latch.

### 5.3 Scenes without copying

`Window` still needs the previous scene to replay ranges (`window.rs:4584`),
so ownership is shared, not moved.

- `Frame.scene` becomes a builder `Scene` that is sealed into `Arc<Scene>`
  after `finish`. The packet clones the `Arc`.
- A small pool: a retired `Arc` that passes `Arc::try_unwrap` is cleared and
  reused, keeping its allocations; otherwise a new `Scene` is allocated.
- At most three are alive: held by the UI and the compositor, one pending, one
  being built.
- `Scene` and `WgpuRenderer` must be `Send` (scene: `Arc<Scene>` also needs
  `Sync`). **(unverified: not compiled)**

Cost per frame: one `Arc` clone and one channel message.

### 5.4 Atlas uploads and eviction safety

Today `remove` destroys an emptied page at once and recycles its index
(`atlas.rs:195-235`). With a second thread that is a use of a destroyed texture
in a submit (which panics, see `watch_device_loss`,
`render_context.rs:550`), or a new page sampled under an old id.

- Uploads stay on the UI thread: `queue.write_texture` (`atlas.rs:404`). The
  write is made before the packet that uses it is sent, and lands no later than
  the next submit. A region is never reused within a live page
  (`atlas.rs:216-224`), so a concurrent write cannot change pixels an older
  frame samples.
- `remove` of the last tile moves the page to `retired: Vec<(epoch, texture)>`.
  It does not go on the free list and is not reported destroyed yet.
- When the compositor adopts a packet with epoch `E`, it will never draw an
  older scene again; it calls `atlas.reclaim(E)`: push to `destroyed_pages` and
  the free list, then destroy. The existing poison / re-record path
  (`renderer.rs:3651-3660`) then works unchanged.
- Glyph rasterisation currently runs under the atlas lock
  (`atlas.rs:158-192`), which would stall the compositor's lookups. Build
  outside the lock, then lock to allocate (re-checking the key).
- `write_texture` racing `Surface::configure`'s idle wait: the existing lock
  comment (`render_context.rs:124-145`) speaks of submissions only.
  **(unverified)** whether pending writes can also trip `GpuWaitTimeout`.

### 5.5 What "latest wins" must not lose

A packet can be replaced before it is drawn (forced draws, resize). Today the
same happens when key dispatch forces a draw and another follows before
present.

| Content of a scene | Safe to skip? |
|---|---|
| Primitives, slab spans (carry their full packed data) | yes |
| Export list | yes (newest wins) |
| Capture requests | **merge** into the replacing packet |
| Layer-texture bake spans (emitted only on the record frame, `window.rs:6105-6130`) | **no**: the renderer checks only the texture's size (`renderer.rs:4169`) and samples whatever exists (`:5016`), so a skipped bake can leave stale pixels indefinitely |

Fix (pre-existing latent bug, fix in step 1): `SurfaceContent::Layer` carries
the expected `content_token`; a mismatch with `LayerTextureEntry.content_token`
(`renderer.rs:2318`) requests a re-record. One stale or blank frame at most.
**Done** (2026-12-19, ahead of step 1): the mismatch is treated like a missing
texture (blank for that frame, re-record requested); pinned by
`window::oracle::a_dropped_texture_bake_is_baked_again`.

### 5.6 Pacing

Today `acquire` under `Fifo` throttles the UI thread by accident. Without it,
animation frames driven by the 4 ms idle redraw would build scenes at up to
250 Hz. So:

- The UI draws only if it holds a credit (no untaken packet); otherwise the
  window stays dirty. `FrameTaken` returns the credit and requests a redraw.
- `on_next_frame` / `request_animation_frame` follow the same credit.
- Forced synchronous draws (key dispatch) may replace the pending packet.
- `refresh_buffers` no longer dirties the window in threaded mode; it sends
  `SurfaceFrame`. The frame pump keeps working unchanged and a viewport-only
  frame costs the UI thread its 4 ms-tick bookkeeping, no draw.
- The surface `present_trigger` (`platform/cross/window.rs:730`) sends
  `SurfaceFrame` to the compositor instead of an event to the UI.
- The producer runs at its own rate ("As built: presentation without waiting").

### 5.7 Feedback that is synchronous today

| Call | Becomes |
|---|---|
| `take_slab_rerecord_requests`, `take_dead_atlas_page_requests`, `has_pending_requests` (`platform/cross/window.rs:637-678`) | `Rerecord` queued, drained by `route_renderer_requests` (`window.rs:3794`) |
| `gpu_device_and_queue` | from the context |
| `gpu_memory_snapshot`, frame size | a status struct the compositor publishes |
| `snapshot_frame` | `Snapshot` with a reply (tests; blocking allowed there) |
| `current_gpu_correlation_frame_index` ("last opened", `flamegraph.rs:761`) | `profiler_frame` from the packet |
| `present()`'s `profiling::finish_frame!`, present tally | compositor |

### 5.8 Thread registration and crashes

AGENTS.md requires every thread to be listed with heartbeats. wgpui does not
know the editor's task system, so it gets a hook, installed like
`ui_work::install` (`crates/core/engine/src/main.rs:247`): the host is told
when the compositor thread starts, and gets a beat per loop. Pulsar registers
it with `editor_task_queue::threads::register_current_thread`. The thread also
names itself for the profiler. (The raw-thread ratchet does not scan
`crates/ui`.)

A panic on the compositor would leave a frozen window while the app runs on.
What to do is trade-off T5.

## 6. Resize, windows, exports, tests, loss

### 6.1 Window resize

Today `Resized` reconfigures on the UI thread and then lays out
(`platform.rs:1715-1760`). New:

1. UI sends `WindowSize`, lays out at the new size, sends the packet.
2. The compositor configures the swapchain to the **packet's** size when it
   adopts it, so scene and swapchain change together.
3. If the UI is late and acquire returns `Outdated` (expected on Vulkan, the
   default backend, `crates/core/engine_state/src/settings.rs:234`), it
   configures to the newest window size and draws the old scene at 1:1,
   clearing the uncovered part (T4). DX12 stretching behaviour **(unverified)**.

`reconfigure_surface` takes the `gpu_submit_lock` write side
(`renderer.rs:2945`), so it waits for a Helio encode in progress, now on the
compositor instead of the UI. The compositor takes the read side around submit
and present as today (`renderer.rs:5240`).
Screenshots and thumbnails (`helio_viewport/thumbnail.rs`) take the read side
per submit too; any new code that submits on this queue must.

DXGI hazard: `ResizeBuffers` and fullscreen changes can send messages to the
window's thread. The UI thread must therefore never wait unbounded on the
compositor. **(unverified on Vulkan)**

Viewport resize is unchanged (`request_resize`); during a UI stall the old
size is shown stretched in the old rectangle.

### 6.2 Multiple windows and popouts

One compositor thread serves all windows; each has its own surface, renderer
and atlas. This keeps the shared flat buffers (`WgpuContext`) single-threaded
as now. Cost: under `Fifo`, one window's blocking acquire delays the others,
which matters with monitors of different refresh rates (T2).

Open: create the surface on the main thread, send `AddWindow`. Close: send
`RemoveWindow`, the compositor drops renderer and surface and returns the
`Arc<Window>` in `WindowReleased` so the window is destroyed on the main
thread. The UI removes it from its maps at once and does not wait. App
shutdown waits for the thread with a timeout.

### 6.3 Texture exports (VR panels)

The copy stays in the compositor's encode, published after submit
(`texture_export.rs:599-640`), already thread-safe. One change: `on_frame`
writes the region into shared state while painting (`texture_export.rs:545-556`),
so the compositor could copy a **new** region out of an **old** scene. The
region is therefore snapshotted into the packet. Consumers that watch
`version` (`crates/editor/ui_vr`) are unchanged, and panels keep updating
while the UI is stalled only insofar as their contents composite from surfaces.

### 6.4 VR headset

The OpenXR-made device (`gpu_factory`) is used as any other. The headset's
exclusive queue use goes through `submit_lock` write
(`surface_target.rs:48-60`); the compositor's read lock respects it exactly as
today.

### 6.5 Headless and test renderers

`TestPlatform` draws nothing; `HeadlessWindow` (`headless.rs`) renders through
`test_frame_sink` (`window.rs:3691`). Both run the core **inline**, so tests
stay deterministic and exercise the same code. Threaded tests use the core with
a headless target (`new_headless`) and no window.

### 6.6 Device loss

Recovery stays UI-driven (`platform.rs:1171`, `platform/cross/window.rs:234`):

1. Flag seen -> UI sends `ReleaseDevice`; the compositor also stops drawing on
   its own when it sees the flag.
2. Compositor drops every renderer and surface, sends `DeviceReleased`.
3. UI then makes the context, `atlas.reset`, creates surfaces, sends
   `AddWindow` with a new `device_generation`, and refreshes.

The order matters: `atlas.reset` and "a window holds one swapchain at a time"
both require the old renderer to be gone first. `ensure_layer_texture` and
friends already tolerate missing textures through re-records.

### 6.7 Platforms

| Platform | Rule | Verified |
|---|---|---|
| Windows | surface created on the window thread, used from the compositor | only platform testable here; nothing run yet |
| macOS | `create_surface` **must** be on the main thread; configure/acquire/present from another is normal for `CAMetalLayer`. Live-resize may need `presentsWithTransaction` | **unverified** |
| Linux Vulkan (X11, Wayland) | same scheme; Wayland resize/commit ordering and `pre_present_notify` (not called anywhere in `platform/cross` today) need checking | **unverified** |
| Web | no threads: inline driver, compiled in (`cfg(target_family = "wasm")`) | **unverified** |

## 7. Input latency

| | Today | Threaded |
|---|---|---|
| Path | event -> draw -> acquire wait -> encode -> present, one thread | event -> draw -> wake -> acquire wait (maybe already under way) -> encode -> present |
| Added | - | one thread wake; if the compositor already holds an image, the late latch still takes the new scene |
| UI thread blocked in acquire | up to a refresh, so the next event waits too | never |
| Hit testing | against the last drawn scene, which is normally on screen | against a scene that may be up to one frame ahead of the screen |

Expected: not worse, and better when the UI is busy. **(unverified: no
measurement.)** `desired_maximum_frame_latency` (2 by default,
`render_context.rs:63`) stays. `input_at` -> `Presented` measures it.

Limits to what P1 can do:

- The GPU queue is still shared: a heavy Helio submit ahead of the composite
  delays it. P1 removes CPU coupling only.
- **(unverified)** whether wgpu-core holds a lock across a blocking `present`
  or acquire that would delay Helio's `submit` on the other thread. Step 0
  checks; if it does, it changes the pacing design.
- A UI stall **while holding** a renderer or engine-state lock the scheduler
  needs still stalls the viewport (`scheduler.rs:54-70`). The gate's injected
  stall holds none.
- Camera input still goes through the UI thread: during a stall frames keep
  coming, the camera does not move from new input.

## 8. Switching it off

`WGPUI_COMPOSITOR_THREAD=0|1` picks the driver at startup (also a
`WgpuOptions` field, so a host setting can drive it). Inline is the same core
on the calling thread, so there is one rendering path, not two. Web is always
inline. The default is T1.

## 9. Steps

Each builds, passes tests and can ship alone.

| # | Step | Tests / exit |
|---|---|---|
| 0 | Measure. Present-timestamp counter, `WGPUI_DEBUG_UI_STALL_MS` injector (stalls the UI thread periodically), baseline recording; read/measure wgpu-core's locking around present and submit | baseline numbers; locking answered |
| 1 | Inline core: renderer ownership moves from `CrossWindowInner` into the core; `Arc<Scene>` + pool; `FramePacket`; feedback queue instead of `take_*`; acquire/render split; region snapshot; layer-texture token; delete the direct blit | frame-equivalence oracle and headless pixel tests identical; new test: skipped bake is re-recorded |
| 2 | Atlas retirement by epoch, rasterise outside the lock | remove a page with an older packet outstanding: no destroyed-texture error, no wrong pixels |
| 3 | Threaded driver, Windows, off by default: inbox, credit pacing, surface wakes go to the compositor, thread hook, close and shutdown | gate test (10.1); oracle run through the threaded core |
| 4 | Resize, popouts, device-loss protocol, captures, snapshot, VR export | tests 10.2; hands-on checklist |
| 5 | Meet the P1 gate in the editor, then flip the default on Windows | recording with the stall injector |
| 6 | Linux and macOS, hands-on; then delete `present_previous_scene_if_display_only`, the UI-side keepalive present and `present_framebuffer_only` | per-platform checklist |

## 10. Tests

### 10.1 Gate: UI stalled 50 ms, viewport spacing unchanged

- **CI form (counts, no timing):** headless threaded core with a surface; the
  "UI" thread sends one packet and then blocks on a barrier. The test publishes
  N surface frames, each after the previous was consumed. All N must be
  presented and consumed while the UI thread is still blocked. Fails today by
  construction.
- **Editor form (timing, manual):** profiler recording with and without a
  periodic 50 ms stall; compare viewport present intervals (p50, p95, max) and
  the producer's frame intervals. Pass: no interval near 50 ms or 100 ms and
  p95 within the run-to-run noise of the unstalled run.

### 10.2 Others

- Inline vs threaded pixels equal for seeded scene sequences.
- Pool: no more than three scenes alive; capacity reused.
- Pacing: with the compositor paused, the UI builds at most one pending scene.
- Replaced packet keeps captures; skipped bake re-records (5.5).
- Atlas retirement under random insert/remove against a delayed compositor.
- Exports: region matches the scene it is copied from.
- Resize: random sizes, packet lagging the window size; no validation errors.
- Loss: the existing `lose_test_gpu_device` / `replace_test_gpu_device` test
  (`elements/wgpu_surface.rs`) through the threaded protocol.
- Open/close windows in a loop while a producer runs.
- Stress with the debug validation layer on.

Hands-on: IME, drag between windows, live resize, minimize, monitor move,
fullscreen, VR panels, the game viewport and the profiler timeline surface
(both also use wgpu surfaces).

## 11. Presenting the viewport as its own OS surface

**Possible with our wgpu on DX12 only; not on the default Vulkan backend. Not
recommended for P1.**

Evidence (wgpu fork 30.0.1, checkout `146057f`):

- `Dx12SwapchainKind::DxgiFromVisual` (`wgpu-types/src/backend.rs`) and
  `SurfaceTargetUnsafe::CompositionVisual`
  (`wgpu/src/api/surface.rs:444`).
- The DX12 HAL binds a swapchain to a visual (`wgpu-hal/src/dx12/mod.rs:628`,
  `:1620`); its automatic mode makes one composition target per window
  (`wgpu-hal/src/dx12/dcomp.rs:99`).
- The editor's `Auto` backend picks Vulkan whenever an adapter has it
  (`settings.rs:234-260`). A Vulkan surface cannot target a composition
  visual; it would need Vulkan-to-D3D shared textures, which we do not have, or
  a child window, which sits above the parent and hides UI drawn over the
  viewport (**unverified**).

What a DX12 version would take: our own composition device and visual tree (UI
visual above with a transparent hole, viewport visual below, both passed as
`CompositionVisual`); Helio or the compositor presenting to the second
swapchain; keeping the two in step on resize and scroll. What it breaks:
backdrop blur over the viewport, texture exports, element captures and
screenshots that include the viewport, and clipping or rounded corners over it.
macOS (`CoreAnimationLayer` targets) and Wayland subsurfaces have analogues
**(unverified)**.

The compositor core does not block this later: it would be another kind of
output of the same thread.

## 12. Trade-offs that need confirmation (one at a time)

| # | Question | Options | Lean |
|---|---|---|---|
| T1 | When is it on by default, and where? | Windows after the gate, others after hands-on / all at once / opt-in only | **Decided 2026-12-25: Windows** |
| T2 | One compositor thread or one per window? | one: simple, windows share vsync waits / per window: independent, needs per-window flat buffers (about 56 MB each at today's 7 x 8 MB) and more locking | one |
| T3 | UI pacing | one pending scene (bounded, a change can wait one refresh) / free-running latest-wins (freshest, wasted CPU) | one pending |
| T4 | Live window resize when the UI is late | show old layout with uncovered edges, never wait / UI waits a bounded time for the compositor (smoother edges, can block, DXGI deadlock care) | never wait |
| T5 | Compositor panic | end the process (as a UI-thread panic does today) / rebuild renderers or fall back to inline (keeps unsaved work, may hide bugs) | needs your call |
| T6 | Accept hit testing up to one frame ahead of the screen (D1's stated cost), with `desired_maximum_frame_latency` left at 2 | accept / set latency 1 (less lag, less headroom) | accept, measure |
| T7 | Each viewport frame still re-encodes the whole UI scene, now on the compositor | accept until D2/P4 / pull D2 forward | accept |
| T8 | The window's presented-frame tally (UI FPS overlay) would count compositor presents, not UI draws | change meaning / report both | report both |
| T9 | OS composition surface (section 11) | defer / pursue with DX12 | defer |

D5 (mailbox) stays open; re-measure after step 5.

## 13. Biggest risks

1. wgpu-internal locking between present on one thread and submit on another
   could keep the coupling (step 0 answers this first).
2. Use-after-destroy and stale-content races: atlas pages, layer-texture bakes.
3. Hidden dependencies on synchronous rendering (tests, captures, profiler,
   anything that expects pixels right after `present`).
4. Resize and close ordering across threads, especially DXGI and macOS.
5. The viewport may still stutter from causes P1 does not touch: GPU queue
   depth, locks the UI holds.
6. Only Windows can be tested here.

## 14. Report (helio-architecture section)

- **Design:** presentation moves to a wgpui compositor core; owner is wgpui's
  platform layer. No Helio, plugin, contract or WGSL change;
  `render_runtimes` remains the only driver of renderers.
- **AAA comparison:** browsers (Chromium's compositor thread, WebRender's
  render thread), Android's RenderThread, Core Animation's render server and
  game engines' render threads all separate UI building from presentation and
  hand over immutable or double-buffered state; they differ in also retaining
  layers so a composite is cheap, which here is D2/P4. Scales with: compositor
  cost with window count and scene size per present; UI cost with changes only.
  (Stated from general knowledge, not re-checked.)
- **Deleted (planned):** direct blit path and its bounds cache, UI-side
  display-only re-present, `present_framebuffer_only`.
- **Verified:** code reading only. No build, test, run or measurement.

## Locking: what a compositor present can and cannot stall

Read from the wgpu fork (`helio/v30.0.1`, commit `146057f`), 2026-12-19. Not
measured. This corrects any pacing claim above that treats present as free.

- A blocked **acquire** holds only per-surface locks: it cannot stall Helio's
  submit.
- **Present** holds the device-wide submission lock (`command_indices`) across
  the driver's present call (`wgpu-core` `present.rs:355`), so Helio's submit
  can wait one present. In the other direction, present's snatch write waits for
  Helio's longest `finish()` or `submit`, and while it waits, fairness blocks
  new readers on every thread (including UI buffer and texture writes).
- This coupling exists today (the UI thread presents); the compositor moves it.
- **Reconfigure** costs one Helio frame plus a GPU drain, for all windows.

Rules the compositor follows:

1. Acquire is the throttling point. Acquire and reconfigure stay outside every
   `gpu_submit_lock` section; never take its write lock while holding a read or
   the `SurfaceRegistry` lock.
2. No `PollType::Wait` on the shared device in steady state (captures use it).
3. Always present an acquired texture (dropping it takes snatch write); keep
   resource destruction away from present.
4. Every submitter goes through the submit gate, or reconfigure can fail.
5. A freed atlas tile is not reused until the frames that used it are consumed:
   `write_texture` goes out with whichever thread submits next.
6. If the present wait on Helio is too long, Helio splits its frame into
   shorter encoders.

Step 0 measures it: a `profile-tracy` build (its own target slot), checking
whether Helio's submit overlaps the present call and whether present overlaps
Helio's `finish()`.
