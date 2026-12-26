# Render runtimes

The engine owns every Helio renderer it runs. Helio is a library: it builds a
renderer, runs a pipeline and draws a frame into a view, and knows no thread,
task or plugin. `engine_backend::services::render_runtimes` (GPUI-free, the
`render` feature, so a game build has it too) owns the renderers and draws them.

## Asking for a runtime

```rust
use engine_backend::services::render_runtimes::{self, RuntimeDescription, UpdateMode};

let runtime = render_runtimes::global().create(
    RuntimeDescription {
        label: "Render graph preview".into(),
        origin: pulsar_plugins::origin!(),   // the plugin (or engine crate) that owns it
        scene_label: "preview test scene".into(),
        priority: 0,                        // higher draws first in a pass
        mode: UpdateMode::WhenVisible,
    },
    renderer,                               // Arc<Mutex<GpuRenderer>>: scene, camera, mailbox
);
runtime.set_output(Arc::new(ui_helio_viewport::SurfaceTarget::new(surface, frames, refresh)));
```

The handle (`RuntimeHandle`, cheap to clone) is the owner's control:

| Call | Effect |
|---|---|
| `set_output(target)` | Draw into `target` from now on (a new surface, a lost device's replacement) |
| `pause()` | Stop drawing; the renderer and its GPU resources stay |
| `stop()` | Stop drawing and free the renderer's GPU resources; the description stays |
| `resume()` | Draw again (after a stop the renderer builds again, as a task) |
| `set_mode(mode)` | `Always`, `WhenVisible`, `OnDemand(n)`, `Disabled` (Godot's viewport update modes) |
| `request_frames(n)` | `n` more frames for an on-demand runtime |
| `want_frame()` | Owe one frame, however often it is asked before that frame is drawn |
| `set_visible(bool)` | Whether its output is shown (a tab in front); `WhenVisible` draws only then |
| `set_before_frame(f)` | Called right before each frame on the scheduler's thread (late input sampling) |
| `reset_history()` | The next frame starts its temporal history over |
| `renderer()` | The `GpuRenderer`, for what the owner drives (camera, selection, mailbox) |

Dropping the last handle destroys the runtime (its renderer is freed once a
frame in flight finished). A runtime whose origin's plugin is no longer enabled
is destroyed when the plugin set changes. `RenderRuntimes::shutdown` stops the
scheduler and joins it.

## States

`Starting` (no output yet, or its renderer is being built), `Running`, `Paused`
(GPU resources kept), `Stopped` (GPU resources freed, description kept), `Lost`
(its output's device was lost; it builds again on the next output from
`set_output`) and `Failed(reason)`.

## Outputs (`FrameTarget`)

| Output | Where | What |
|---|---|---|
| `ui_helio_viewport::SurfaceTarget` | editor | wgpui's triple buffer (`WgpuSurfaceHandle`): draws under its submit permission, publishes silently, bumps the view's `frames_published` so its frame pump repaints only that view. Not ready while the compositor has not taken the last frame (bounded by `FRAME_CONSUMER_WAIT_TIMEOUT`, the fast-blit path never advances it); paced at the display refresh |
| `render_runtimes::OffscreenTarget` | engine | a texture on the engine's device with an async readback (`take_image`), for thumbnails and captures; never blocks |

A new kind of output implements `FrameTarget` (device, queue, format, size,
`is_lost`, `ready`, `frame_interval`, `draw`, and `set_ready_waker` when it
can say the moment it becomes ready again: `SurfaceTarget` wakes the
scheduler when the compositor takes its frame, through wgpui's
`set_consumed_waker`, so the next frame starts then rather than a poll later).

## The scheduler

A runtime starts a frame only while the GPU still has fewer than two of its
frames (`render_runtimes/in_flight.rs`). A texture output has no swapchain to
push back, and frames queued beyond that hold upload staging, command memory,
replaced bind groups and buffers: a heavy level ran the process out of memory
and DX12 out of descriptors while it loaded.

Video memory (`render_runtimes/memory.rs`): a destroyed runtime's renderer has
its GPU resources freed by the scheduler even while something else still holds
the renderer, and a runtime whose output's device is lost frees its renderer
and drops that output at once, hidden or not. Every 30 s, and after freeing,
`engine.log` gets a `GPU memory:` line: allocated and reserved on the live
devices, how many renderers exist, the runtimes and the largest owners. A lost
device is not in it; compare with the process's total (Task Manager).

While a headset draws (`claim_for_headset`, `render_runtimes/headset.rs`), the
viewport it was entered from shows a copy of one eye at about 30 a second and
every other runtime waits, building nothing (`.agents/VR_EDITOR.md`).

A panic while drawing or building one runtime does not stop the others: the
scheduler catches it, clears the renderer's poisoned lock, frees its GPU
resources and leaves the runtime failed until it gets a new output. Before
this, one "Out of Memory" from a dying GPU ended every viewport for good.

One persistent task, **Helio runtimes** (role Render), draws every runtime:
each pass it takes the runtimes in priority order and draws each that is
running, wants frames (its mode and visibility), is due at its output's pace and
whose output is ready; then it sleeps until the next one is due or something
wakes it (a new output, a mode change, a frame request, an output's consumer
taking a frame). It never waits for a consumer: an output that still holds its
last frame is skipped this pass. While it runs it holds the system timer at
1 ms (`timeBeginPeriod` on Windows): its sleeps otherwise wake on the 15.6 ms
tick, which capped every viewport at 64 Hz. Each frame it hands the renderer
its output's interval as the frame budget (`GpuRenderer::set_frame_budget`,
Helio's `PassContext::frame_budget_ms`), so passes that stream work in keep
the display's pace. A
renderer's first build (seconds: pipelines compile) runs as a pooled task,
**one build at a time** (a split layout's viewports would otherwise contend in
the driver), so other runtimes keep drawing. A pipeline swap rebuilds at the
runtime's next frame boundary. A graph-affecting settings change keeps the
renderer (its host parts, derivations and loaded content) and rebuilds only the
graph (`SceneRenderer::apply_graph_settings`, `helio::Renderer::reconfigure`) off
the frame, while the old graph keeps drawing. It used to drop the renderer, so
the viewport showed no scene until a new one was built and warmed up.

A renderer another thread holds is **not** an idle runtime: the scheduler looks
again after `LOCKED_CHECK` (1 ms), except during that runtime's own build, which
wakes it when done. It used to treat a locked renderer as idle and sleep
`IDLE_WAIT` (250 ms): in a shared editing session the UI thread locks the
renderer every window frame (camera, remote selections), so viewports froze for
about a quarter of a second every few seconds (39 gaps over 100 ms in a 75 s
idle recording). In a recording the scheduler's sleep is the scope
`render scheduler: idle wait`, a skipped turn `render scheduler: renderer locked
elsewhere`.

Unreal draws every viewport from its one render thread; Godot's
`RenderingServer` draws all viewports in order each frame. Per-viewport loops on
one device contend for the same queue and submit lock with no parallelism to
gain, so Pulsar has none (`architecture/raw-threads-allowed.txt` lists no render
loop).

## The engine's device

`RenderRuntimes::offer_device` (the first `SurfaceTarget` offers the window's
device) and `RenderRuntimes::device` (the offered one, else one made for the
process, headless) are the one device for GPU work with no output of its own:
thumbnails and tools. Nothing else creates a device.

Every device is made by `render_runtimes::request_engine_device`, which takes a
`engine_state::settings::DevicePolicy` (graphics backend, adapter preference,
hardware ray queries, static BLAS build, frame latency) rather than reading one:
the editor passes `DevicePolicy::editor()` (`editor.renderer`, this machine) and
a game `DevicePolicy::project()` (`project.renderer_device`, shipped with its
content and loaded before the device). `engine_device_descriptor` is the same
for a host that makes its device another way (OpenXR), and `SETTINGS.md`
("In a built game") explains the two mounts.

## Visible in the Tasks window

Each runtime is a threadless persistent task (`editor_task_queue::PersistentTask`,
category `render.runtime`): its log is what its renderer logs while it draws
(the scheduler enters its span), its phase is its state, its heartbeat is one
per frame drawn (idle while it draws nothing on purpose) and its details
(`TaskContext::set_details`: owner, scene, size, mode, state, visible, frame
time, frames) are what the Tasks window's **Renderers** view lists.

## What a runtime draws (`RuntimeRenderer`)

The scheduler draws anything that implements `RuntimeRenderer`: `GpuRenderer` (the editor-style one: scene,
camera, mailbox) and Play-in-Editor's `pulsar_game::game_view::GameView`.

## Play in Editor

An in-editor game (scripts only) ticks on the UI thread and is drawn on the scheduler's thread, straight into the
Game tab's surface. Each tick leaves `FrameOrders` (game time passed, the view target, eject, a level's pipeline
change) and calls `want_frame()` (one frame owed at most: the game ticks faster than it is drawn); the runtime is `OnDemand`. Orders nobody has drawn yet accumulate, so a
slow renderer draws the newest state once and never holds up the tick or the editor's UI. The next tick runs
while a frame is still being drawn: the frame holds its turn with the scene while it prepares and uploads
(`SceneLockExt::turn`). Ending the game waits out the frame in flight before the world is restored.

A game library (native gameplay) has its own copy of the engine, so it draws inline in its tick with a
`DrivenRuntime` and the editor copies its texture.

## Host-driven runtimes (`DrivenRuntime`)

A game draws its frame as the last step of its tick (simulate, then draw what was
simulated), on the window's event loop (standalone) or a game library's PIE tick. Its
renderer is a `DrivenRuntime`: the service lists it (a persistent task in the
Renderers view, a heartbeat and the CPU time per frame, its size), and the
controls reach it: `begin_frame()` returns `None` while it is paused, and the
host draws nothing.

**Pacing in Play-in-Editor.** The Game tab (`ui_level_editor` `game_viewport`) ticks the game once per window
frame from `Window::on_next_frame` (`game_viewport/pump.rs`), on the UI thread. The pump renders no view: it calls
`Window::refresh_buffers` when a frame was published (cached views replay) and notifies only when something the tab
shows as elements changed (running or not, the events overlay, the window's size, and every 2.5 s so the surface
element sees a new size). It never uses `request_animation_frame`, which notified the tab and so re-rendered every
view above it on every frame. While the tab is hidden (the dock's `set_active` for it and for the level editor's
tab) the pump stops, and after 50 ms a timer on the same UI thread calls the game about 60 times a second
(`drive_unpainted`), so every call keeps the one-thread contract of `pie_host.rs`. A minimized window runs no frame
callbacks, so the timer takes over there too. How often the host calls does not set the game's speed:
`PieSession::tick_due` runs the fixed steps the wall clock owes (`pulsar_game::host_pacing`: none, one or several a
call, at most 250 ms made up after a stall, no catching up when a step takes longer than the time it simulates).
An unseen game does not draw: the host sends `control::SET_DRAWING` 0. The exception is the 90 or so ticks a
requested screenshot takes (`viewport_screenshot` with `camera` `play`, `game_viewport/screenshot.rs`): an in-editor
game draws those into its own picture on the UI thread (`InEditorGame::draw_offscreen`), since nobody composites the
surface.

## Who uses it

| Owner | Runtime |
|---|---|
| `ui_level_editor` `HelioViewport` | "Level viewport" (priority 10) and each "Split viewport" (5), `WhenVisible`; visibility from the level editor's tab and the view's dock tab |
| `render_bps` `PipelinePreview` | "Render graph preview", `WhenVisible` on its panel |
| `pulsar_game` `EmbeddedGame` (PIE) | "Play in Editor": in-editor games on the scheduler, game libraries driven by the PIE tick |
| `pulsar_game` windowed app | "Game window N", driven by the window's event loop |

A level editor tab has one "Level viewport", so there are as many as there are level tabs: the editor starts with
one tab (the project's default level), and opening another level adds a tab. Opening a level that has a tab activates
it, also while it still loads (`SceneDomain::tab_file` names the level from the request on; `current_scene` only once
it is loaded). "Render graph preview" comes with a render graph's editor tab, not with a level.
A layout restore gives the startup level's live editor to the saved tab that names its level (`may_claim`), also
when another level tab is saved ahead of it; the other level tabs sleep, with no runtime, until shown.

Not runtimes, by design: `helio-snapshot`'s `render_snapshot`/`SnapshotBatch` are
standalone tools (examples) that own their device as any host does; the editor's
asset thumbnails use its CPU `render_preview`. The materials graph editor's
preview, the SKM editor's viewport and Matter's canvas draw with their own wgpu
code on the window's device. The first two draw editor-only content (a graph's preview program
over a backdrop; bones, onion skins, gizmos); to be runtimes they need those overlays as Helio
content and a transient material from an unsaved graph. Matter's canvas is a 2D painting surface,
not a scene, and stays its own.

## Camera captures (`live:` textures)

A `CameraCaptureComponent` on a camera object (plugin `pulsar.post`) draws what
that camera sees into a texture, in the game's own renderer: no second runtime
and no second frame. As built (#2465):

- **Names.** A widget image or a material graph's texture read names the picture
  `live:<texture_name>`. `helio_component::live_textures` reserves one slot of
  the scene's texture store for the name; a producer puts its texture under the
  same handle. It knows no object kind, so any producer can use it.
- **Component.** Size (16 to 2048, default 256), update mode (every frame, every
  N frames, on demand with the script method `capture`), exposure in stops. The
  lens and rig come from the object's camera component; turn that component's
  `enabled` off when the camera must not become the game's view.
- **Rendering.** The plugin's render-host part publishes the captures as a scene
  payload; `CameraCapturePass` (display slot, once per frame) renders each due
  one as a capture view (`helio_core::view`) and resolves it into the picture.
  A capture shares the frame's shadows, object batches and probes, and owns an
  HDR colour and a depth target of its own size. View passes' own resources are
  allocated at that size.
- **Cost.** Nothing without a consumer. While texture demand feedback arrives, a
  picture the frame has not sampled for 2 s is not drawn and frees its targets
  (the view graph stays). The view budget (16 views a frame) is shared with
  reflections.
- **Not built.** Choosing which objects a capture draws, a transparent
  background, a reduced pipeline of its own, the frame's exposure and tone curve
  (a fixed filmic curve is used), `live:` names in
  the editor's texture pickers and material preview, and sharp shadows for a
  camera far from the view (the cascades fit the view).

## Editor selection guides

The lights plugin registers a persistent `EditorLinesRegistration` layer in
editor builds. It reads SceneDB's full selection, resolves the selected
lights' world poses, and supplies the existing Helio debug pass with range
spheres, spot cones, direction markers, and authored source dimensions.
Property, transform, and selection edits refresh the layer when its geometry
changes. Clearing selection removes the layer.

## Frame policy: who draws how often

One module decides it for every runtime (`render_runtimes/pacing.rs`, `PacingPolicy::pace`), so no
viewport carries a timer or a rate of its own. An `UpdateMode::WhenVisible` runtime's pace is a function
of three facts: whether its output is shown (`RuntimeHandle::set_visible`: the tab in front), where its
window stands (`RuntimeHandle::set_presence(Presence { focused, minimized })`) and what its last frame
was for (`GpuRenderer::frame_kind`, `FrameKind`).

| State | Draws |
|---|---|
| hidden tab, panel collapsed | nothing: the runtime is quiet, its task idle, no timer. With `editor.viewport.hidden_release_seconds` above 0 (default 0: off) a tab hidden that long also frees its renderer's GPU resources (state Stopped, `scheduler::hidden_step`), and a tab that starts hidden builds only when shown; showing it builds the renderer again |
| window minimized | nothing (the same) |
| window not focused | at `editor.viewport.unfocused_fps` (default 8; 0 pauses) |
| focused, `Interactive` (the camera moved, the scene's revision changed, an editor command is pending, content is streaming in, the temporal resolve is settling, a resize) | at the output's pace |
| focused, `Ambient` (only content that moves on its own: wind, water, particles) | at `editor.viewport.ambient_fps` (default 15; 0: the output's pace, free-run) |
| focused, `Idle` (the renderer found nothing to draw and skipped the frame) | a 60 Hz poll for the next change; no GPU work, no published frame |

Who tells a runtime its tab is hidden: the dock. `TabPanel` (`wgpui-component`) tells every panel whether it is the
displayed tab, one reconcile per frame, from what it last told each panel (`schedule_active_sync`,
`reconcile_active`); a panel never told anything is told its first state, true or false. A layout restore adds
every tab and then sets the active index directly: before the reconcile the last tab of a group, not being the one
switched to or from, never heard it was hidden, and a level viewport believes it is shown until told otherwise
(`HelioViewport::editor_tab_active` starts true), so it drew at the unfocused rate behind another tab.

One thread draws every runtime, so a frame longer than `pacing::HEAVY_FRAME` (30 ms, measured by the
scheduler) of a viewport that is not being used (`Runtime::is_interactive`: shown, window focused, last frame
interactive) stands aside while another runtime is being used (`pacing::heavy_turn`): a 70 ms forest frame under
wind no longer delays a 4 ms preview that is being dragged. Once it has stood aside for
`BACKGROUND_STARVE_LIMIT` (1 s) it is overdue: a pass draws at most one overdue frame, the longest waiting, after
every other frame of the pass (`pacing::Overdue`). So with `n` heavy background viewports each draws within 1 s
plus `n` passes, and between two frames of the interactive one there is at most one of theirs. Captures
(`OnDemand`, `Always`), a headset's mirror and Play (a driven runtime) never stand aside, and with nothing in use
nothing does. A renderer its owner holds at the moment of drawing keeps its turn.

The trade-off of the 1 s floor: a heavy background view updates about once a second while another is in use, and
each such update holds the interactive one up for that one frame (a visible hitch of the heavy frame's length,
once a second for each heavy view). A longer limit hitches less and looks more frozen.

For measuring GPU time at the display's pace without touching the shared setting, start the editor with
`PULSAR_VIEWPORT_AMBIENT_FPS=0` (any rate; read once at startup, this process only, never persisted;
`pacing::ambient_fps_override`).

The renderer already knew whether it had anything new to draw (`detect_activity`: the SceneDB
`World::revision`, the camera's velocity, the pending editor commands, the temporal resolve's budget,
the registered animated content); it now says which kind of frame it drew, and the scheduler reads it
after each draw. Owners tell the service about the window with `ui_helio_viewport::follow_window` (the
level viewport, the render graph preview): it sets the presence now and on every activation change,
and a change wakes the scheduler, so a window that is focused again draws on the next pass with its
renderer and pipelines exactly as they were (nothing rebuilds, no first-frame hitch). Modes other than
`WhenVisible` (`Always`, `OnDemand`) and the driven game runtimes are the owner's pace, not the policy's.
`PacingPolicy` is a pure function with tests (`pacing::tests`); the settings are in `.agents/SETTINGS.md`.

## Known issues

- **A setting change can leave the viewport on "Building the render pipeline" until a debug view changes**
  (found 2026-12-10, not fixed).
  - Repro: release linked editor, bench forest project, the `forest_showcase.level` viewport, started with
    `PULSAR_VIEWPORT_AMBIENT_FPS=0` and `HELIO_SHADER_HOT_RELOAD=0`, the window not focused (driven over MCP).
    Set `ambient_occlusion.intensity` to `0.0` with `level_editor_set_session_setting`, then take
    `viewport_screenshot` captures for a minute or more: every capture shows the loading card ("Building the
    render pipeline", `Deferred.rendergraph`).
  - Not cleared by: setting the value back, `ambient_occlusion.quality` off then medium,
    `rendering.motion_blur_quality`, `rendering.tsr_quality`, `ray_tracing.canopy_return_model` (that change
    starts the same stall from a good state).
  - Cleared by: `level_editor_set_debug_view` to any mode and back to 0; the next capture is the lit view.
  - Not yet known: whether a user-driven, focused editor (default pacing) shows it, why the build took over a
    minute, and why a debug view change seemed to end it.
  - From reading the code since (the repro was not run again): a graph-affecting setting then dropped the whole
    renderer, and its replacement drew the card until its first build ended; every further change started that
    over. Now the renderer stays and rebuilds only the graph (see "The scheduler"), and the card is drawn only
    while a renderer with no working pipeline builds one, so a setting change on a lit viewport should not bring
    it up. A build that never ends would now show as a setting that never lands.
  - Not a finished build left unapplied: a capture always draws, and every drawn frame first installs a build that
    ended (`helio::Renderer::advance_pipeline`). A superseded build does start again (`supersede_build`).
  - If it comes back, the `helio::pipeline` log lines tell: `built in N ms` (slow), `its configuration changed`
    over and over (superseded each time), or neither (never ran or never ended).
  - One source of superseded rebuilds is gone: under "Automatic" TSR a capture tile chose the preset from its own
    size, so each capture asked for a rebuild and the viewport's next frame asked for one back. "Automatic" is one
    preset now, on any scene and at any size (`helio::TsrQuality::of`). Whether the 2026-12-10 forest run hit this is
    not known.
  - Tests: `a_graph_setting_applies_to_a_viewport_at_rest` (the renderer) and
    `a_graph_setting_applies_to_an_unfocused_runtime_at_rest` (through the scheduler, window not focused),
    both in `plugins/installed/tests/render_acceptance.rs`.
  - Images: `bench/results/showcase/vnan2/` (fab-forest bench, outside the repository).

## After a device loss

A lost device says nothing about which pass it was running (a frame's passes are
one submission, and its GPU timestamps never arrive). The editor viewport's
renderer built to replace one on a lost device therefore draws its first 120
frames with GPU pass stepping, whatever `gpu_pass_stepping` says
(`SceneRenderer::step_after_device_loss`): each pass is submitted and waited for,
those frames are slow, and a pass that hangs is named in the log
(`GPU pass stepping: still running after 500 ms: ...`). A hang that needs two
passes in flight together does not show this way.

## Very heavy frames (the system's GPU timeout)

`split_gpu_submissions` (Renderer, Advanced, default off; live) sends each
pass's command buffers in a submission of its own, without waiting
(`RenderGraph::set_split_submissions`; a fused chain stays whole, and views
follow their graph). The image and the GPU time are the same; no single piece of
work is as long, at the cost of a submit a pass on the CPU. It does not split
one pass: a G-buffer pass over thousands of separate objects is still one piece.
Already bounded elsewhere: shadow redraws (`updates_per_frame`,
`update_texels_per_frame`, `static_triangles_per_frame`), BLAS builds (a
triangle budget a frame), texture uploads (`streaming.texture_upload_budget_*`)
and the impostor bake (`impostors.bake_batches_per_submission`). Whether
splitting avoids the resets of #2142 and #2233 has not been measured.
