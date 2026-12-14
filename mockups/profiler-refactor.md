# Combined profiler: should we refactor, and what it takes

Design mockup: `profiler.html` (generated sample data; three sample recordings:
editor, game, VR). Nothing here is built.

## Verdict

Yes: rebuild the profiler's **session screen** and **widen its data model**. Do
not rewrite the profiler. The new layout is mostly a UI change; memory, true
sync arrows and true GPU placement are new data the profiler does not record
today.

**Keep:** the recorder, the in-process collector, cross-process capture over
shared memory, the SQLite recordings, the MCP `profile_*` tools, the start
screen, the WGPU span renderer and LOD tree, self-time and function
statistics, CSV and Chrome trace export (Open and Export are not drawn in the
mockup; they stay).

**Replace:** the session layout and toolbar (`window/session.rs`), the frame
rate graph, the flat thread label column, the hover popup. The callstack,
statistics and scripts panels become the Span tab and the bottom tabs.

## The design

| Area | What it does |
|---|---|
| Frame strip | Frame time against a chosen budget, with video and process memory underneath, one point per frame. Click a frame, drag a range. |
| Frame stream and budget | "Frames of" picks what a frame is (headset, viewport, editor UI, game); the budget follows the target (30 fps to 144 Hz). |
| Lanes | Built from what the recording contains, grouped by process or domain, foldable, with nested scopes. Nothing is VR-specific: VR lanes appear because a VR recording has those tracks. |
| Memory counters | Video and process memory on the same time axis as the spans, with large allocations and frees marked. |
| Sync arrows | Solid: recorded by the producer. Dashed: inferred from timing. |
| Details | Frame (time, busy time by lane, memory change, longest self time), Span (call stack, waits, this scope over the recording), Memory (owners, change against the previous frame or the range start, map). |
| Analysis | Functions, Call tree, Sync waits, Scripts, Memory changes. All follow the selected frame or range. |

## What the data cannot do today

Checked in the source on 2026-11-30.

1. **Only finished scopes are recorded** (`ProfileEvent`). There are no
   counters and no links between scopes.
2. **The viewer drops fields.** `TraceSpan` keeps name, start, duration, depth,
   thread and colour; scope id, parent id, metadata, location and track name
   are lost in conversion (`ui_flamegraph/src/profiler.rs`).
3. **Frames are not told apart.** Both the editor's renderer and the game call
   `record_frame_time`; a marker does not say which stream it belongs to.
4. **GPU placement is estimated.** `gpu_trace.rs` places pass durations back
   from when the readback arrived and says it cannot show CPU/GPU overlap.
   Submit arrows and "GPU started late" need calibrated GPU timestamps and a
   submission id. Whether our wgpu fork exposes calibration is **not checked**.
5. **Today's arrows are guesses**, made from spans on other threads that end at
   about the same time.
6. **The VR runtime records no scopes** (`pulsar_vr_runtime` has none), so the
   headset thread would be missing apart from the renderer's own scopes.
7. **Compositor and headset link:** no source today. What Meta's runtime
   reports is **not checked**. Show these lanes only when a recording has real
   or clearly estimated data for them.

## Memory per frame

A full video memory snapshot (`services::vram::snapshot`) walks every
allocator report. It is made for tools that ask now and then, not for every
frame. Proposed:

- **At record start:** one full snapshot (the baseline).
- **On each allocation and free:** a record with frame, owner, label, size and
  an allocation id.
- **Each frame:** a small sample of running totals: video allocated, driver
  reserved, per-owner totals, process memory.
- **For any frame:** baseline plus events gives the full list of allocations,
  so the VRAM Map's detail is available per frame without storing a snapshot
  per frame. Periodic snapshots keep that fast on long recordings.

Where it would come from: allocations are already stamped with an owner in our
wgpu fork; a matching hook on free is **not checked**. The editor already
installs a counting global allocator (`TrackingAllocator`), a likely source
for process heap totals; a game process needs its own source. Heap totals are
not the same as the process's committed memory, so label which one is shown.

The per-frame cost has **not been measured**. Measure it before turning it on
by default, make memory capture a recording option, and count dropped records
so a gap is never drawn as "no change".

## Order of work

| Phase | Work | Needs new data |
|---|---|---|
| 1 | Keep every event field in the viewer; give frame markers a stream; add scopes to the VR runtime | Stream id on markers |
| 2 | New session screen on existing data: strip, grouped lanes, details, analysis tabs, range selection | No |
| 3 | Memory: counter and allocation records, SQLite tables, shared-memory ring record types, memory UI, MCP queries | Yes |
| 4 | Recorded links (submit, signal/wait ids) and calibrated GPU timestamps | Yes |
| 5 | Headset data: predicted display times, missed refreshes, whatever the runtime reports | Yes |

Phases 1 and 3 to 5 change `Pulsar-Profiling` (a submodule): merge it first,
then re-pin. Older recordings must still open, with the new lanes absent.
`ui_flamegraph` should keep one session screen: delete the old one in phase 2
instead of keeping both.
