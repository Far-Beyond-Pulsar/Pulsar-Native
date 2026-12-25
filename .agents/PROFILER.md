# The profiler

One profiler for every kind of profiling: editor, game, VR. It records with
`profiling` (Pulsar-Profiling, `crates/external/pulsar-profiling`), stores in
`profiling_store` (same submodule) and is viewed in `ui_flamegraph`. The
design it implements is the approved mockup ("combined profiler": frame strip,
lanes, memory counters, sync arrows, Frame/Span/Memory details, analysis
tabs).

## Budgets

Set before the multi-GB runs. They are measured on the development machine
(32 threads, 62 GiB RAM, NVMe, RTX 4090); `profiling_store`'s `bench` example
reproduces them (see "Benchmark").

| What | Budget |
|---|---|
| Writer throughput (one core) | at least 2 M events/s |
| Memory of the recorder, any length | at most 200 MiB |
| Cost of one scope on the instrumented thread | no worse than before; off at most 5 ns |
| File size | at most 32 bytes per event |
| Open a recording of 5 GiB or more (to first picture) | at most 500 ms, nothing read on the UI thread |
| Pan or zoom: data work per frame, from memory | p95 at most 4 ms |
| A view that needs new data: complete | p95 at most 100 ms, a coarser picture meanwhile |
| Viewer private memory, any file size | at most 600 MiB (cache budget 256 MiB) |
| Aggregate the whole recording (Functions tab) | at most 2 s per 100 M events, cancel within 50 ms |
| Drawn primitives | bounded by pixels, never by the number of events |
| Lost data | counted and drawn; never a gap or "no change" |

## Baseline: the previous profiler

Measured on 2026-11-30 with a temporary harness that compiled the old
`ui_flamegraph` data modules unchanged (`TraceData`, `SpanCache`, `LODTree`)
and used the old capture and SQLite paths, on synthetic events from the same
generator (since deleted).

| What | Old profiler, 2.9 M events |
|---|---|
| In-editor capture | **1,000,000 of 2,949,409 events survive** (the retention cap); the dropped counter reads 0 |
| Live publication per 100 ms collector tick (copies the whole history) | worst 315 ms |
| Memory while recording | 0.78 GiB over the events themselves |
| Save at stop (SQLite, everything from memory) | 6.0 s, 0.49 M events/s, 0.33 GiB, 118 bytes/event |
| Open (load all, convert, span cache and 11-level LOD), on the UI thread | **11.2 s** |
| Memory after open | **4.25 GiB** (about 1.5 KB per event: ~425 GiB at 300 M) |
| LOD rebuild on zoom or vertical scroll | up to 61 ms (1.0 M spans uploaded) |

At multi-GB sizes it cannot open at all.

## Results

Measured on 2026-11-30 on a 300 M event, 5.24 GiB recording (OS file cache
warm; cold disk not measured):

| What | Budget | Measured |
|---|---|---|
| Writer throughput | 2 M events/s | 4.80 M/s, generator included |
| Writer private memory | 200 MiB | 49 MiB peak |
| File size | 32 B/event | 18.8 B/event |
| Open to first picture | 500 ms | 40 ms + 13 ms overview |
| Pan or zoom from memory, p95 | 4 ms | at most 2.0 ms (max 2.5) |
| New view complete, p95 | 100 ms | at most 15 ms |
| Viewer private memory | 600 MiB | 190 MiB peak |
| Aggregate everything | 6 s at this size | 0.50 to 0.53 s; cancel 0.1 ms |
| Live recording, 10 s, 4 threads | | 2.57 M scopes/s, 0 dropped, 29 MiB, 12.5 B/event, 49% of a core |
| Scope cost | no worse than before | 5.2 ns off, 206 ns recording |

The bench measures the data work per frame, not GPUI's painting.

## Benchmark and running the window alone

`profiling_store`'s `bench` example: `generate <file> <millions>`,
`view <file>`, `record <file> <seconds>`, `import <old.db>`.
`ui_flamegraph`'s `profiler_window` example opens the real window without the
editor; `PROFILER_SCRIPT` drives it and saves pictures (see its docs). The
example and bench load `profiling_impl`'s library, which must be built with
the same package and feature selection. Do not give `ui_flamegraph` a
`gpui-ce/test-support` dev-dependency: it makes every input event draw the
window at once, so the standalone window then shows a lag the editor does not
have.

The numbers above are the data work only. They did not show what made the
timeline slow on screen: the cost of painting it through UI elements (see "How
the timeline is drawn").

## Unverified

- The GPU-drawn timeline: compiled only. Its shader test and the others added
  with it have not been run, and it has not been seen on screen or timed.
- Frame bounds with GPU parts, per-frame GPU labels and ownership dimming on
  screen (unit-tested; no recording made with them has been viewed).
- GPU clock calibration on a device made through OpenXR.
- The profiler inside the running editor (checked in the standalone window).
- Recording a separate game process from the window.
- Real headset data (frames, eye lanes, refresh lane, `XrTime` conversion) and
  video memory capture in a real editor session.
- Cold-disk open times, Linux and macOS.

## As built

```text
producers ──► profiling queue (bounded, drops counted) ──┐
  scopes (ProfileEvent), records (profiling::records)    │ in-process, or
                                                         ▼ shared-memory ring v2
                               ui_flamegraph::collector (4 ms)
                                                         │ streams
                                                         ▼
                               profiling_store::Writer ──► .pprec
                                                         ▼
                     profiling_store::Recording (index + budgeted chunk cache)
                       │                    │                     │
             view (timeline, strip,   view::queries        sql (virtual table)
             panels, tables)          (background jobs)    ──► MCP profile_* tools
```

### Data (Pulsar-Profiling)

- **Scopes** are unchanged `ProfileEvent`s.
- **Records** (`profiling_api::records`) are everything else: `FrameMark` (a
  named stream; `record_frame(stream, ms)`, and `record_frame_time` marks the
  stream "Frame"), `MemorySample` (video allocated and reserved, process
  private bytes, per-owner totals; unread fields are `None`, never 0),
  `AllocRecord` (baseline, allocation, free, with id, owner, label),
  `LinkRecord` (`record_link(from, to, label)`), `HeadsetFrame`,
  `CounterRecord`, `GapRecord`, `ProcessRecord`, and `FrameGpuWork` (the GPU
  interval of one frame's work; see "Frame boundaries").
- `record_frame` also samples the process's private committed bytes
  (`GetProcessMemoryInfo` / `RssAnon`; not on macOS). This is not the heap.
- The producer queue holds at most 2^20 events (about 300 MB); past that,
  events are refused and **counted**. The ring (version 2) carries events and
  records, told apart by a tag byte; its drops are counted. Both become gap
  records.
- New viewer option: memory capture (`CONTROL_MEMORY` for remote targets).

### The format (`profiling_store`, `.pprec`)

Chosen by measurement over SQLite as the primary store (baseline above:
118 bytes/event, 0.49 M events/s, everything loaded to view). `.pprec` is
18.7 bytes/event and writes at about 3 M events/s.

- Append-only blocks, each with kind, track, time range and length; an index
  block and a trailer are written at the end. A file without them (a crash)
  is re-indexed by walking the blocks; what was flushed (at most 2 s old) is
  kept, and the viewer says the recording was not finished.
- A **track** is one lane (process, thread, logical track) at one depth.
  Spans of a track follow each other, so chunks (2048 rows, delta and varint
  columns) cover tight time ranges. Every `ProfileEvent` field is kept
  (metadata strings stay per chunk). Self time is computed while writing.
- Each chunk has an **aggregate block** (per name: calls, total, self, min,
  max and where the longest call is), so aggregating a range reads totals for
  whole chunks and rows only at its edges.
- **Levels of detail** per track: 8 us, 64 us, 0.5 ms, 4 ms, 33 ms, 0.26 s,
  2 s, 17 s. A block merges neighbouring spans up to the level's width and
  keeps their count, busy time and longest member. A level that keeps more
  than 55% of a track's spans is not stored (the finer data is nearly as
  small there).
- Frame marks, memory samples, allocation records (with a checkpoint of the
  live set every 32 k records), links, gaps, headset frames, counters and
  per-(lane, name) duration histograms (quarter-octave buckets).
- The writer's memory is bounded by one partial chunk per track plus the
  string table and the live allocation set.

Earlier `.db` recordings open: `import` streams them (sorted by end time,
SQLite spills to disk) into a cached `.pprec` in a `.cache` folder beside
them. Their `__FRAME_MARKER__` rows become one stream per marking thread;
without markers, a frame-like scope (`Game::Frame`, ...) makes the stream.
They hold no memory, links or headset data, so those lanes are absent.

`sql::open` presents a `.pprec` as the old `profile_events` table (plus
`self_ns`; frame marks as `__FRAME_MARKER__` rows; `start_ns`, `name` and
`thread_id` constraints skip chunks), so the MCP tools' SQL and
`profile_query_sql` run unchanged.

### The viewer (`ui_flamegraph::view`)

- Opening reads the index, strings, frames, memory totals and gaps, and
  keeps the coarsest levels pinned. Scope data is read per visible range into
  a cache with a 256 MiB budget (least recently used, evicted in batches).
- A paint never reads the file: what is missing is drawn from a coarser level
  (or as a loading line) and requested; one loader task at a time reads
  batches off the UI thread.
- Draw cost follows the screen: visible rows only, level chosen for ~1.5 px
  blocks, neighbouring sub-2.5 px items merged before drawing. A merged item
  says how many spans it stands for; clicking it zooms in.
- Details, analysis tables, sync links and memory at a frame are
  cancellable tasks (`view::jobs`), one per panel; tables are virtualized.
- The frame strip uses a max pyramid, so a column of many frames shows its
  worst one and clicking it selects that frame; wheel zooms the strip.
- Nothing scans all spans per draw.

### How the timeline is drawn (`view::gpu`, `view::timeline_surface`)

The lanes, ruler, frame row, memory curves and arrows are one instanced draw
into a `WgpuSurfaceHandle` the window composites. `view::timeline` draws into a
`DrawList` (boxes, text, clips, segments, triangles); `graph.wgsl` draws them
all. Glyphs are the UI's own coverage masks (`TextSystem::glyph_coverage`) with
its own correction (`TEXT_COVERAGE_WGSL`, `text_coverage_correction`; public
in our wgpui fork), so text matches the rest of the window.

Pan and wheel redraw only that surface and call `refresh_buffers`: the window
presents its last UI again with no layout or element paint. The rest of the
view (status bar, tooltip) is redrawn when the gesture ends. Hover, selection
and loading still redraw the whole window.

Why: through UI elements a full window frame took about 22 ms during a drag,
and overlapping primitives are layered one above the other, so two memory
curves of two 1 px rectangles per column alone cost 14 ms. The frame strip is
still UI-painted; its curves are two paths each (`style::step_curve`), never a
rectangle per column.

### Frame boundaries

A frame has a **CPU part**, exactly what its producer marked (`start` to
`start + duration`), and, when a renderer reports it, a **GPU part**. Its
**bounds** run from the CPU start to whichever part ends last. Nothing
stretches a frame to the next one's start. A pipelined GPU runs a frame while
the CPU records later ones, so neighbouring frames' bounds overlap.

- The renderer sends `FrameGpuWork { stream, submitted_ns, start_ns, end_ns }`
  when a frame's timestamps are read back. The reader joins it to the frame of
  that stream running at `submitted_ns`; several views (two eyes) join into one
  GPU part (`Frame::{gpu, bounds_end_ns, cost_ns}`). Only calibrated times are
  sent: an estimated position bounds nothing.
- Every GPU frame is published. Helio keeps the last few completed frames
  (`GpuProfiler::completed_frames`), because one poll can finish several. It
  used to keep only the newest, which lost 133 of 920 viewport GPU frames in
  one editor recording.
- The **budget** is held against `cost_ns`, the longer of the two parts. The
  start-to-finish time is latency and is shown beside it, not judged: a healthy
  pipeline's exceeds the budget.
- The frame row draws each frame over its bounds on two alternating tracks,
  with the CPU part filled and the GPU part a strip along the foot. GPU frame
  bars on the lanes are labelled `Frame N`.
- Analysis of a selection measures CPU lanes over the CPU window and GPU lanes
  over the frames' GPU window (`queries::FrameWindows`). Highlighting on a GPU
  lane follows ownership, never overlap in time with the CPU part.
- A stream without GPU parts (older recordings, uncalibrated devices, "Editor
  UI") behaves as CPU only.

A "Viewport" frame's CPU part is the CPU's render of the viewport. A "VR
headset" frame's runs from the return of `xrWaitFrame` to `xrEndFrame`; the
wait is idle time, and counting it would make every frame a display period
long. "Game" frames are the interval between redraws. Video memory changes
between two frames count toward the later one.

### The look

The screen follows the approved draft's own measurements and colours
(`view::style`). Surfaces, borders, the active row and the budget colours are
theme tokens: the theme's base `green`, `yellow` and `red`, not
`success`/`warning`/`danger`, which are dark background tints in the default
dark theme. The span kinds and memory curves use the draft's series palette as
named constants (the theme has no tokens for them). Compared with the draft at
1600 x 980 on the draft's own sample data converted into a recording. Known
differences: Record, Open and Export replace the sample picker; nothing marks
which spans are inferred, beyond a GPU lane of unknown position (dashed);
lanes show three nesting rows until opened; the headset refresh lane
says "predicted" or "missed" (what the records hold).

### Data sources and what has none

| Shown | Source | Without it |
|---|---|---|
| Lanes | threads and logical tracks of the recorded events, grouped by process and domain | |
| Frame streams | `record_frame`: "Viewport" (per renderer), "Editor UI" (each window draw, via the engine's GPUI scope hook), "Game", any producer's | the strip says the recording has no frames |
| GPU placement | calibrated: `services::gpu_clock` pairs the GPU and CPU clocks (DX12 `GetClockCalibration`; Vulkan `VK_EXT_calibrated_timestamps` on engine devices) and Helio keeps raw ticks | only durations are real: the passes are drawn hollow and dashed under "positions unknown, durations only", and no link is guessed from them |
| Submit arrows | `record_link` from the submitting CPU scope to the GPU frame | link recorded either way |
| Spawn arrows | a scope whose recorded parent is on another lane | |
| Inferred arrows (dashed) | a wait that ends as another lane's scope does | |
| Video memory | memory capture: `services::vram_capture` diffs wgpu's allocator report when its counters move (see below) | memory lane absent; the panel says how to capture it |
| Process memory | private committed bytes at each frame mark | absent on macOS |
| Display refresh | `HeadsetFrame` records (predicted display times from `xrWaitFrame`); a skipped prediction is drawn as missed | lane absent |
| Compositor, headset link (encode, network, decode) | **no source** (see "Headset") | no lanes |
| Scene lock waits and holds | `engine_backend::scene::lock` (see below) | only the traced call sites |
| GPU mirror flush size | counters from `SceneRenderer::upload` | |

### Scene lock

The shared scene is a plain `parking_lot::RwLock<SceneDb>`; engine and editor
code takes it with `SceneLockExt` (`read_traced`, `write_traced`, ...), which
records the caller's `file:line`.

| Shown | What |
|---|---|
| `scene read wait at <site> (writer <site>)`, category lock wait | on the waiting thread, only when the lock was not free; `queued writer` for a reader held back by one, `last reader` for a writer |
| "Scene lock" lane of a thread | `scene write held at <site>` and `scene read held at <site>` spans |
| Counters "Scene lock reads / writes / waits / wait / exclusive hold" | since the previous upload of any renderer (one renderer: per frame), all scenes |
| Counters "GPU mirror flush ranges" and "GPU mirror flush" (KiB) | per upload |
| `SceneDB change tracker lock wait`, `SceneDB change journal lock wait` | SceneDB's two internal mutexes, contended only |
| MCP `show_performance`: `scene_lock`, `scene_lock_sites` | totals over the window and the ten costliest sites with `blocked_by`; counted whether or not a profiler records |

**Turns.** Whoever needs the scene for long takes a turn with it before
its lock (`SceneLockExt::turn`, `write_in_turn`): a frame from
`SceneRenderer::prepare_frame` until its upload is done (`PreparedFrame::turn`),
a game's tick for each phase that runs over a whole kind (animation, physics,
components, notifies). The frame locks the scene a dozen times in that stretch;
without the turn the tick, on its own thread, got in between them and the frame
waited for it several times. A wait for a turn is reported as a wait for the
lock at the same site. Take a turn before the lock, never while holding it.

Not recording, an uncontended read costs a `try_read` and two relaxed atomic
writes; a write also reads the clock twice and takes the site table's mutex
on release. A plain `read()`/`write()` is not traced: plugins (outside this
repository's crates) still use them, so a wait they cause names the last traced
holder or none. A plugin adopts it with `use
engine_backend::scene::lock::SceneLockExt` and the `_traced` methods.

### Video memory capture

The wgpu fork reports no allocation or free events. It does expose per-device
byte and object counters (wgpu feature `counters`). `vram_capture::sample_frame`
runs on the frame thread and only reads those counters. When they moved, it
asks the "profiler video memory" thread, which reads the allocator report,
diffs it against the previous one without allocating, and submits allocation
and free records with their owners (the fork's allocation owners). Requests
are at least 8 ms apart. The first report is the baseline. Not seen: an
allocation made and freed between two reports; a swap that leaves every
counter unchanged is caught at the next resync (every 240 frame samples). An
event can be dated up to one report later than it happened. `vram::snapshot`
is never run per frame. An exact per-event hook would need a change to the
fork (`Far-Beyond-Pulsar/wgpu`); the record format would not change.

Measured cost at 1,000 / 5,000 / 20,000 live allocations:

| Where | 1 k | 5 k | 20 k |
|---|---|---|---|
| Frame thread, per frame | 0.1 us | 0.4 us | 2.5 us |
| Sampler thread: allocator report | 0.02 ms | 0.18 ms | 1.71 ms |
| Sampler thread: compare | 0.04 ms | 0.29 ms | 1.48 ms |

The report takes the allocator's lock, so at 20 k allocations a thread that
allocates during it can wait up to 1.7 ms. Not measured in a real editor
session.

### GPU clock calibration

Checked on an RTX 4090 through both backends (`gpu_clock`'s ignored tests): a
timestamp written on the GPU lands between the CPU's submit and completion
readings. The uncertainty bound was 2.5 to 4 us on DX12 and about 1.7 us on
Vulkan; Vulkan drift between readings 250 ms apart was about 12 ppm. Metal, and
Vulkan devices the engine does not open, have no calibration.

Before DX12 was calibrated the editor (which runs on DX12) used the estimate,
which ends a GPU frame when its results are read back. In a 12 s recording all
602 GPU frames were drawn ending in the viewport frame after the one that
submitted them. Such recordings keep those positions.

### How scopes are read (generic; VR is no special case)

`view::interpret` is the one place the viewer guesses from names. A
producer's declaration always wins, and anything guessed says "from the
name" (or "from scopes" for a stream):

- **What a scope is:** `profiling::declare(Declaration::Scope { name,
  category })` with work, idle wait, lock wait, runtime, rendering or
  interface; else guessed from words in the name.
- **Frames:** `record_frame(stream, ms)`; or `Declaration::FrameScope`; else,
  for a thread that marks none, the writer makes a stream from the known
  frame loops (`profiling_store::interpret`: `Game::Frame`, `VR::frame`,
  `TickLoop::tick`, `PIE::pie_tick`), marked inferred.
- **Budgets:** `Declaration::Stream { stream, budget_ns }`; else a headset
  stream takes the runtime's predicted period or its own median; else 60 fps.
- **Views:** `SceneRenderer::set_profiler_view(label)` gives a renderer's GPU
  passes their own lane (`GPU · Left eye`, `GPU · Viewport 2`).
- **Arrows:** recorded links, cross-lane parents (solid), and inferred
  wake-ups (dashed).

Declarations are kept for the life of the process and written into each
recording; they cost nothing per frame.

### Headset

`pulsar_vr_runtime` (`session/report.rs`) declares its `VR::*` scopes'
categories, marks the "VR headset" frames with the runtime's display period as
their budget, samples video memory per frame, and, while recording, sends a
`HeadsetFrame` for each `xrWaitFrame` (its predicted display time converted
through `XR_KHR_win32_convert_performance_counter_time`; Windows only, and no
refresh lane where the runtime lacks it). Each eye's renderer is a part of
those frames (`HelioRenderer::set_profiler_part`): its GPU lane is
`GPU · Left eye` or `GPU · Right eye`, and it marks no frames of its own.

The GPU made through OpenXR is calibrated too: `gpu_clock::vulkan_extensions`
are enabled by `helio_xr::create_wgpu_device_for` where the GPU has them, and
`gpu_clock::adopt` registers the device.

The compositor and headset link have no source. Runtime numbers
(`XR_META_performance_metrics`, **not checked**) would be `Record::Counter`s,
one lane per name.

## GPU timeouts (driver resets)

Timestamps of a frame that hung never come back, so the profiler cannot name
the pass. Turn on **Project Settings > Rendering > Advanced > GPU Pass Stepping
(Slow Diagnostic)** (`rendering.gpu_pass_stepping`, live, off by default). The
graph then submits each pass on its own, in the usual order, and waits for it
(`helio-core` `graph/stepping.rs`). `engine.log` gets lines starting with
`GPU pass stepping:`:

- `still running after 500 ms: <pass>`: written while the GPU is still busy;
  before a device loss, this is the pass to look at.
- `<n> ms: <pass>`: work of 200 ms or more.
- `frame <n> ms; slowest: ...`: at most every 2 s, for frames over 100 ms.

`work submitted outside this graph` is whatever the queue already held:
uploads, scene copies, acceleration structure builds, other renderers. The
mode stalls every frame, so its times are not frame-rate measurements, and a
hang that needs two passes in flight together may not show.

While it is on, the Problems panel lists a Performance finding ("GPU pass
stepping is on", `engine_backend` `services/renderer_findings.rs`) and the
viewport's performance overlay badges its Rendering card **Pass stepping on**.
Both read `RendererDetails::pass_stepping`, the value the frame applied
(`SceneRenderer::pass_stepping`).

## Tracy, and the UI's own counters

Besides the profiler above, the engine can send its scopes to [Tracy](https://github.com/wolfpld/tracy):

```
cargo build --release -p pulsar_engine --features profile-tracy
```

The feature is off by default and costs nothing then. It also turns on the UI framework's `wgpui: ...` scopes. Use a
Tracy client that speaks the 0.11 protocol; it connects to `127.0.0.1:8086`, whichever of the two starts first.

`WGPUI_RENDER_STATS=1` prints the UI's timings once a second, under names that match those scopes (`frame: layout` is
`wgpui: layout`). If the two disagree, look for extra frames between the prints first.

The Inspector's Profiler tab is separate: it records the UI's frames, with the editor's `pulsar: HelioRenderer::*` scopes
on the same timeline and a Diagnostics tab for resizes and invalidations.
