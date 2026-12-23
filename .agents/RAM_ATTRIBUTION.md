# RAM attribution: where the editor's memory is on the big forest levels

Question: the forest levels drive the editor to 14.5-25.8 GB of working set while video memory use is
a fraction of that, and the SceneDB Inspector shows nothing near that size. This file attributes the
process's memory to owners with measured numbers, records the tools that do it, and the fixes.

**Answer in one line:** most of the excess is the graphics driver's command memory, held because wgpu
keeps every command encoder it ever made, and a screenshot or high-res capture puts about a thousand
encoders in flight at once (90 temporal settling frames submitted back to back). It is neither ECS
data nor VRAM, so neither the SceneDB Inspector nor the VRAM Map could show it.

## Reading Windows' numbers

- Windows counts write-combined private memory in a process's private bytes. When it is *resident* it
  is system RAM handed out by the graphics driver (Task Manager's "shared GPU memory"); when it is not,
  it is a CPU window onto VRAM (on a resizable-BAR GPU every D3D12 heap is mapped like that) and costs
  no RAM. Private bytes therefore over-state RAM by the size of the VRAM windows; the working set does
  not.
- The driver also keeps CPU objects in the process's default heap (the one Rust's allocator uses), so
  "heap" is not only Rust data.

## How to measure (tools)

| Tool | What it answers | How |
|---|---|---|
| MCP `memory_process` (new: `crates/editor/ui_log_viewer/src/mcp.rs`, `utils/process_memory.rs::scan_attribution`, `utils/gpu_info.rs::query_video_memory`) | Every committed byte by what backs it and how much is **in RAM** (page by page, `QueryWorkingSetEx`): heap and private memory; GPU memory the driver put in system RAM (write-combined and resident), grouped by allocation size; windows onto video memory (no RAM); mapped files (by name); executables. Plus the OS's video memory accounting (DXGI local / non-local usage and budget) and each engine device's wgpu counters (**`command_encoders`**, buffers, textures, bind groups, allocator allocated / reserved) | `tools/call memory_process {}` over the engine MCP (`.agents/MCP.md`). Read-only; a few hundred ms on a 20 GB process; nothing runs until called |
| MCP `memory_heap` | The Rust heap by call stack (allocations made after `start`) | `start {min_kib: 1024}`, `report`, `stop`. In a release build the frames resolve to the nearest exported symbol (`git_filter_source_path` and so on): the stacks are only good for sizes, not names |
| From outside the process (no build, read-only) | The same split for any running editor, and contents | PowerShell `Add-Type` over `VirtualQueryEx`, `QueryWorkingSetEx`, `ReadProcessMemory`, `CreateToolhelp32Snapshot(TH32CS_SNAPHEAPLIST)`; `Get-Counter '\GPU Process Memory(pid_<pid>*)\*'` (Windows' dedicated and shared GPU memory per process). Scripts were kept with the measurements, not in the repository |

How the owners were identified, for next time:
- 32 MiB write-combined resident blocks: contents are NVIDIA push-buffer methods (headers such as
  `0x200206C0`: incrementing method, 3D class `0x1B00` SET_REPORT_SEMAPHORE_A), mostly zero:
  `ID3D12CommandAllocator` memory. In no wgpu allocator report.
- ~15.6 MiB heap regions: Windows heap segments (signature `0xFFEEFFEE`) of the default heap
  (`HF32_DEFAULT`), full of 608-byte objects whose only code pointer lies in `nvwgf2umx.dll` (the
  NVIDIA D3D12 driver). **They are the command allocators' CPU state**: in the A/B editor (below) an
  unthrottled capture burst took the pool to 652 encoders and these segments to 103 (1.6 GB); when the
  pool trim destroyed the unused encoders (652 -> 43) the segments fell to 10 (0.16 GB) and the heap's
  resident bytes by 0.8 GB. In 25252 (985 encoders) they were 7.2 GB. Editors with a bounded pool still
  carry some for other driver work (24884 with 67 encoders: 237-244 segments; 69840 with 57 encoders
  had 371 after the user loaded a second project's content); what those are inside the driver was not
  identified (it needs ETW heap tracing with stacks, `wpr -heaptracingconfig`, which changes every later
  start of the image on this machine, so it was not run).
- The driver keeps its 32 MiB push-buffer blocks pooled after the allocators are destroyed: after the
  trim above, 81 blocks (2.69 GB) stayed resident with 43 encoders alive. So the trim returns the heap
  part of a burst, not the push-buffer part; only not having the burst (the capture throttle) avoids
  that.

## Where the memory is

### A healthy editor (66636, `pulsar-1`, default.level + forest_ref_layout, 2 viewports, 09:56)

| What backs it | Committed | In RAM | Owner |
|---|---|---|---|
| Heap and other private memory | 4.72 GB | 4.09 GB | Rust heap (CPU copies of geometry, below) and the driver's per-encoder objects |
| GPU memory in system RAM | 2.66 GB | 2.66 GB | 67 x 32 MiB = **2.08 GB driver command memory**; 0.58 GB `gpu-allocator` host blocks (staging, `MAP_WRITE`) |
| Windows onto VRAM | 4.01 GB | 0 | `gpu-allocator` device heaps |
| Mapped files | 1.09 GB | 0.53 GB | NVIDIA shader cache (`DXCache/*.nvph`), profiler ring 32 MB, fonts |
| Executables and libraries | 0.90 GB | 0.21 GB | |
| **Sum in RAM** | | **7.49 GB** | working set 7.43 GB: 100% explained |

Heap contents by sampling (allocations of 4 MiB or more): about 0.8 GB of float vertex data (tree
meshes, positions within +-20 m; one terrain allocation with positions in the thousands) and 0.46 GB of
32-bit indices: the meshes' CPU payloads (`LoadedMesh`, held as SceneDB asset payloads while components
reference them), duplicating the 0.76 GB vertex and 0.2-0.28 GB index pools on the GPU. The level's
mesh files are 1.5 GB (trees 1.2 GB, terrain 0.3 GB). Not changed here (see "Still open").

### A bloated editor (25252, `pulsar-2`, same two levels, 16 min uptime, screenshot loops, 11:13)

| What backs it | In RAM | Owner |
|---|---|---|
| Heap | 9.30 GB | **7.2 GB in 456 heap segments of NVIDIA driver objects** (see "How the owners were identified"; partly the encoders' state, owner not fully identified); the rest as above |
| GPU memory in system RAM | 4.82 GB | **125 x 32 MiB = 3.85 GB driver command memory**; staging blocks |
| Mapped, images | 0.74 GB | |
| **Working set** | **14.7 GB** | wgpu: **`command_encoders` = 985** |

About 11 GB of the 14.7 GB is driver memory: 3.85 GB is certainly the 985 encoders' command memory;
the 7.2 GB of driver objects grew with them but also grows without them (below). VRAM used: 6.1 GB.

Independent check of the capture fix: editor 24884 (`pulsar-2` rebuilt at 11:34, after the capture
throttle landed in the tree, without the wgpu pool trim) holds **67 command encoders through 9 captures
a minute** (25252, built at 10:55 before it: 985).

## Why the encoders pile up

1. **wgpu-core never freed an encoder (before the trim under "Fixes").** `CommandAllocator::release_encoder` pushes every raw encoder
   back into a free list that never shrinks. A DX12 encoder owns one `ID3D12CommandAllocator`, whose
   memory `Reset` reuses but never returns. The pool is the largest number of encoders ever in flight at
   once, for the life of the device.
2. **A capture puts ~1000 in flight.** `capture_viewport_tile` (`ui_level_editor/.../thumbnail.rs`)
   renders `capture_settling_frames()` warm-up frames per tile (90: the temporal resolve's), back to back
   with no limit on frames in flight, then waits once at the end. A Helio frame takes ~10 encoders (the
   graphics encoder is cut into segments every 100 us of recording, plus compute, derivations, uploads),
   each held until the GPU finishes that frame. 91 frames x ~11 = ~1000. Normal viewport frames are capped
   at 2 in flight per runtime (`render_runtimes::in_flight`), which is why an editor that only renders
   stays at 20-80 encoders.
3. Other bursts (renderer rebuilds, loads with the GPU behind) reach 30-40 encoders: harmless once (1)
   is fixed.

## Fixes

| Fix | Where | Effect (measured) |
|---|---|---|
| A capture keeps at most 2 settling frames on the GPU (waits for the submission two frames back) | `crates/editor/ui_level_editor/src/ui/viewport/helio_viewport/thumbnail.rs` | A/B in one build (limit read from a scratch file for the test only, since reverted to the constant), forest_ref_layout, 2560x1440, 4 captures each, interleaved: limit 2: 1177-1414 ms, encoders after 35-46; unlimited (the old behaviour): 1196-1858 ms, encoders after 544-715; limit 4: 1209-1471 ms, 70. **Same capture time, one-fifteenth of the encoders.** Also seen independently: 24884 (built after the throttle landed) held 67 encoders through 9 captures a minute |
| The free encoder pool is trimmed by its low-water mark: every 2048 acquisitions it destroys as many free encoders as that window never needed (oldest first); steady state keeps everything it uses, nothing is re-created | wgpu fork, `wgpu-core/src/command/allocator.rs`, merged as Far-Beyond-Pulsar/wgpu#2 and pinned in `Cargo.lock`. The measurements here are of an earlier local version of the same trim | Editor 64980: encoders stay 19-40 through 9 renderer rebuilds and fall back after each burst (33 -> 25, 40 -> 19). Unit tests: `cargo test -p wgpu-core --lib command::allocator` in the fork |

How the editor was built with the fork for measurement (no manifest change): a `--config` file with
`[patch.crates-io]` and `[patch."https://github.com/Far-Beyond-Pulsar/wgpu"]` entries pointing all ten
wgpu crates at the worktree's paths (both tables are needed: the workspace hack names the git source
directly), restoring `Cargo.lock` afterwards.

## Does it hold? (trend, 2026-12-10)

Samples every 15-30 s from outside each process.

Editor 66636 (`pulsar-1`, other agents running screenshot loops and renderer rebuilds):

| time | WS GB | heap committed GB | 32 MiB driver blocks | GPU shared GB |
|---|---|---|---|---|
| 09:56 | 7.43 | 4.72 | 67 | 2.75 |
| 10:06 | 7.77 | 5.07 | 77 | 2.78 |
| 10:15 | 7.93 | 5.23 | 78 | 2.78 |
| 10:25 | 8.06 | 5.35 | 79 | 2.79 |
| 10:34 | 8.23 | 5.54 | 79 | 2.79 |
| 10:34-10:52 (idle) | 8.23 | 5.54 | 79 | 2.79 |

Editor 25252 (`pulsar-2`, started 10:57): 13.4 GB at 11:12, 14.7 GB at 11:13 after more captures;
segments of driver objects 456 -> 461 in 100 s.

Editor 64980 (`pulsar-3`, this work's build with the pool trim; window covered, so it drew only on
changes): 9 renderer rebuilds (`rendering.screen_space_reflections` toggled through
`level_editor_set_session_setting`). Working set peaks about +2 GB during a rebuild (old and new
renderer and the compiles at once) and settles; heap committed 3.92 -> 4.36 -> 4.37 -> 4.86 -> 4.99 ->
4.75 -> 4.80 -> 4.52 -> 4.53 -> 4.56 GB: a plateau (the heap keeps its high-water pages), not a
per-rebuild leak. Encoders 21 -> 33 -> 25 -> 35 -> 31 -> 40 -> 19.

Verdict: **idle editors are stable** (no slope). Growth is a ratchet tied to activity: each capture
(and to a lesser degree each burst) raises the encoder pool's high-water mark and the driver memory
that goes with it, and wgpu never gave it back before the trim. That is the "8 GB that does not hold".

## Verified

- wgpu-core unit tests `command::allocator` (3: steady state keeps and never re-creates; a burst goes and
  the steady state stays; the longest unused go first): pass (`cargo test -p wgpu-core --lib
  command::allocator` in the fork).
- Closing renderers gives back their graphics memory (lavapipe, 14 renderers one after the other: live
  buffers, views, bind groups, pipelines and allocated bytes stay the same). The process heap grew by 5.2 MB
  for the second and 1.4 MB for the last: nearly all of it is command buffers in the pooled encoders, each of
  which ends up with as many as the longest pass list it ever recorded.
- In an editor with the trim: 652 -> 43 encoders and 103 -> 10 driver heap segments after four throttled
  captures following an unthrottled burst; 9 renderer rebuilds stay at 19-40 encoders.
- Capture throttle A/B (table above): same time, ~15x fewer encoders.
- `process_memory` unit test for the attribution split; `memory_process` checked live on four editors
  (sum of resident groups = 100-101% of the working set each time).
- Not verified: the `ui_log_viewer` / `ui_level_editor` crates' own test suites and clippy were not run
  after these edits (the editor builds); visuals are unaffected by construction (the capture renders the
  same frames, only waits between them), not compared image by image.

## Settings and trade-offs

None added. The in-flight limit of a capture (2) is the same as a viewport's own frames; the trim window
(2048 acquisitions, a second or two of frames) is a constant in wgpu-core. The trim only runs when
encoders are acquired: an editor that stops drawing keeps its pool until it draws again.

## Still open

- CPU copies of mesh geometry held as SceneDB asset payloads while referenced (about 1.3 GB on this
  level, per world: two open copies of the level hold two). Dropping them after upload needs every CPU
  reader (BLAS builds, picking, impostor preparation, physics) to go through `Residency` instead; owner:
  the meshes plugin. Not changed.
- A renderer rebuild's transient +2 GB peak (two renderers and the compiles at once).
- The driver's own pool of 32 MiB push-buffer blocks keeps the peak of a burst (2.69 GB stayed after the
  trim in the A/B editor); only avoiding bursts helps. Driver heap objects not tied to encoders (hundreds
  of MB to a few GB after heavy loads) have no identified owner.
- Running several editors: each editor with the MCP server on writes its own
  `<app data>/mcp/endpoint-<pid>.json` (naming its project) and deletes it when its server stops
  (a window close does not always get there, leaving a stale file a client can ignore by pid).
  A second editor no longer hides the first one's token (#2359).
- `viewport_screenshot` cannot find a forest viewport when the same level is open in two tabs (one
  restored from the layout, one opened again); it reports "no viewport that has drawn a frame".

## Log

- 09:56 first attribution of 66636 from outside the process (100% of the working set).
- 10:00-10:40 built `pulsar-3` with `memory_process` and the fork's pool trim.
- 10:41-11:00 editor 64980: load, rebuild cycles, encoder counts.
- 11:01-11:10 baseline A/B editor (`pulsar-1`) started and closed again: it restored a layout with the
  forest open twice, so it was not comparable; it also pushed free RAM under 5 GB, and the watchdog
  suspended 64980 for a minute.
- 11:13 25252 attributed: 985 encoders, ~11 GB driver memory; capture settling loop found as the cause.
