# Preparing assets (as built, 2026-12-07)

Some assets need data made from them before they are used at full quality (impostor atlases, virtual geometry).
Making it is called **preparing** the asset. Only the editor and packaging prepare; a game prepares nothing and
links no preparer.

## The pieces

| Piece | What |
|---|---|
| `crates/core/asset_preparation` | The `AssetPreparer` registration, `Job`, the preparation threads and their queue. Names no kind |
| `AssetPreparer::jobs(task, project, asset)` | A plugin declares what an asset still needs. No jobs: nothing is done, no task appears |
| `AssetPreparer::derived` | The extensions of the files a preparer writes beside an asset that nobody opens (`.impostor`, `.cladevg`, `.cladereport`). The file drawer lists them only with "Show hidden files" (`asset_preparation::derived_files`); on disk, in the index and in packages nothing changes. The `.clade` is not one: it is the asset |
| `prepare_asset` / `prepare_all` | Ask every enabled preparer about an asset, and run what they declare |
| `request(job)` | A host asks for one job directly (a level's mesh found nothing stored). Same key: one run, shared result, whether it is queued, running or declared by a check that has not got to it |
| `Ticket::asked()` | A person asked and waits: queued work of this request goes first |
| `editor_task_queue::blocking_scope` | Each job is its own task (category `asset.preparation`) with phases, progress and log |

`job_state(key)` says where a job stands (queued, running with the progress its task reported, failed with why), for
a view that asked for it: cheap enough to poll.

A failed job is not run again under the same key until `retry_failed` (packaging calls it), so a host cannot repeat a
failing job every frame. Keys include what the result depends on.

## What is prepared

The meshes register both under the `prepare` feature of `meshes_plugin` / `meshes_component` (`editor` enables it).

| | Preparer | In the editor | At packaging | In a game |
|---|---|---|---|---|
| Impostor atlas | `impostor_prepare::jobs`: `.mesh` assets whose settings ask for one | `ImpostorHost` loads the stored atlas; none current: requests the job, then loads | Prepared before the mesh is cooked | Loads what shipped, else draws triangles and reports it |
| Virtual geometry | `virtual_geometry_host::jobs`: `.mesh` assets whose settings ask for it | `VirtualGeometryHost` the same way | the same | the same |

`pulsar_package` prepares each reachable asset before its cook handler runs, and packaging fails, with the reason, on
one that cannot be prepared.

An impostor is baked in a scene of its own holding the one mesh (its materials and streamed textures loaded as a
level's are) on the engine's device, a submission of `impostors.bake_batches_per_submission` batches at a time. No
renderer's graph bakes: the `ImpostorBake` node and its frame pacing are gone. Interrupted bakes carry on
(`impostor_progress`).

## Stored atlases on a device without BC

A stored atlas is kept block compressed (BC7 and BC5) when the project compresses atlases. A host whose device
cannot sample BC (`ImpostorHost` sees no `TEXTURE_COMPRESSION_BC`) decodes it to RGBA8 when it loads
(`impostor_host::decoded_texels`, logged once per atlas with the time and both sizes): about four times the
compressed size in video memory, but the stored atlas is drawn. Before 2026-12-11 such a host could not read the
compressed file, asked for a bake, saved the compressed form again and then drew no atlas at all.

## Material fingerprints are stable (2026-12-11)

An atlas is current for the fingerprint of its materials, which includes each graph's generated WGSL. Graphy
ordered independent nodes by the order of a hash map with a random seed, so the same graph compiled to different
source from one load to the next (measured: 1 to 8 of 8 recompiles of the forest's leaf graphs differed), and
atlases kept turning stale. Graphy now breaks ties by node id, and chained reroutes resolve to their real source.
**The change of order changes every graph's source once: every stored atlas made before it is stale once and is
baked again once** (editor and packaging; a shipped game checks the shape only and is not affected).

## Why it is faster

Measured 2026-12-07 on an RTX 4090, two grass meshes of the user's forest (8,090 and 13,140 triangles), the baker
driven back to back: about 1.2 s a mesh. The same meshes took 18 to 85 s while batches advanced with the viewport's
frames. The end-to-end test (`plugins/vendor/meshes/tests/impostor_prepare.rs`: an imported torus, 28.9 million
texels, 993 batches) prepares it in 4.6 s, 1.3 s of that GPU and read back, and asking again takes 0.3 s and creates
no task. **Not measured: the user's forest through this path, and the editor's frame times while a bake runs.**

## Placed components

Impostors and virtual geometry can be turned on for one instance, and an
instance can assign materials over the asset's (its own atlas). A preparer
says what such a component needs with `AssetPreparer::placed`, given the class
name and the saved data (`asset_preparation::Placed`, record metadata
removed). Packaging asks, through `prepare_placed`, about every component of
every level it ships and of every class prefab (a class can be spawned),
placed classes included with their instance overrides, before it gathers the
asset files. Equal components are asked about once.

Levels shown by a packaged level or class (`SubLevelDisplayComponent`), at any
depth, are cooked and shipped too. Their world settings (render pipeline, input
mapping) do not apply and are not followed.

## Cancelling

`Ticket::cancel` gives up one request (`wait_unless` does it when the build is
cancelled). Work nobody else waits for stops: queued, it never runs; running,
its task is cancelled. A job another request shares, the editor's included,
goes on. A job stopped by cancelling is not kept as failed. Jobs check
`TaskContext::is_cancelled` between their steps; a virtual geometry cluster
build, once started, runs to its end.

## Lanes and order (2026-12-22)

Two threads take work (Tasks window, Threads view: "Asset preparation" and "Asset preparation 2").

**Small work** is a job that says it reads less than `QUICK_INPUT` (8 MiB, `Job::input_bytes`), and asking a preparer
about a file it does not have to load (`AssetPreparer::loads_to_ask`; the meshes load `.mesh` files to answer). With
the setting at one job, the second thread does only small work, only while the first is on something that is not
small, and only with `SECOND_JOB_FREE_MEMORY` free. So a small cook no longer waits behind an atlas bake, running or
queued. Impostor bakes never say what they read, so they are never small; a job that uses the device must not.

**Order:** what a person asked for (`Ticket::asked`: packaging, "cook again" in the Clade editor), then the smallest
`input_bytes` (a job that says none counts as the largest), then arrival. An item overtaken `MAX_PASSES` (8) times
goes next, so nothing waits for ever.

A check is given up or put back between two steps; what it declared and someone else also wants stays queued.

## Two jobs at once

Editor setting **Advanced > Asset Preparation Jobs** (`editor/advanced/asset_preparation_jobs`, 1 or 2, default 1;
at 1 the only second job is small work, above). With 2, the second thread ("Asset preparation 2") takes any
item while the first is busy, **only while 12 GiB of physical memory are free** (`SECOND_JOB_FREE_MEMORY`; read with
`sysinfo` as it decides, and unreadable means one). The engine has no memory watchdog of its own: the limit is set
from the external one used around heavy loads, which steps in under 5 GiB free, plus what one large job can take. A
running job is never stopped for memory. `pulsar package` reads no editor settings, so it runs one.

Never at the same time, whatever the memory:

- two jobs of one key (a check that declares a running job waits for its result);
- jobs sharing a group (`Job::exclusive`): `touches(file)`, jobs of files with one name (a mesh's impostor and its
  virtual geometry, which rewrites the `.mesh`); `input_bytes`, two jobs of 64 MiB of input or more; impostor bakes
  and checks use the device one at a time.

Each job is its own task with its own log and cancellation, on whichever thread runs it. Messages from `rayon`
workers are not in the task's log (as before). Packaging asks for the assets it knows up front when two jobs are
allowed, so it can overlap them; assets the walk finds later are asked for one at a time.

## Open

- With the setting at 1, jobs that are not small run one at a time, virtual geometry builds included (they used to run
  side by side on the task pool).
- A small cook still waits when less than 12 GiB are free. The sizes `QUICK_INPUT` and `MAX_PASSES` are not measured:
  input bytes only stand in for time.
- Two jobs at once: no before and after measurement on the six reference species; video memory is not read; each thread that bakes compiles its own material programs.
- A bake holds its own copy of the mesh's textures and geometry in video memory while it runs.
- Asking a preparer what something needs (loading the mesh to see) is not interrupted by cancelling; it ends, and
  nothing further is run.
- Checking that a stored impostor is current loads the mesh and hashes its textures (0.3 s for the test mesh).
- A game still compiles `helio-vg-build` (for `is_current_cook`) and the baker's code, which nothing there calls.
- A plugin built as its own DLL has its own copy of the preparation queue.
- Material programs compile once a session before the first bake (about 20 s in the user's forest).

## Virtual geometry: how long a build takes, and building from the command line

Nearly all of a build's time (97% on a terrain tile) is one stage: measuring each simplified group against the original
surface (`vg/build/src/deviation.rs`). What it does not work out, without changing the stored error:

- Nearest triangles come from a hierarchy of boxes (`nearest.rs`), which prunes only what cannot be nearest. Ties keep the
  rule cooks have used since revision 13.
- A group's error is the largest of its children's error, a floor, the position bound and the shading term. A term that is
  shown to stay under another one is not computed further.
- A loose bound is tightened by cutting the triangle along every triangle of the other surface it lies over, at once
  (cook revision 18, `cover`). Where that shows nothing (a hole, a fold) the triangle is halved, as before.

**Which imports ask for it.** A first import turns the asset's virtual geometry on when the mesh has at least one full
simplification group of triangles (4,096) and no blended slot (`MeshAssetSettings::for_import`). A reimport keeps the
asset's own setting.

Measured before revision 18, which `plugins/vendor/meshes/examples/VG_STRESS.md` compares with 17. The bytes are the
same as before for every mesh compared (below, and one tile cooked by the editor), with 1, 7 and 20 threads. One mesh at
a time, 20 threads, other builds running beside, so the seconds are rough:

| Mesh | Triangles | Before | Now | Processor time before, now | Peak memory before, now |
|---|---|---|---|---|---|
| Terrain tile, rough | 516,128 | 30.8 s | 3.8 s | 268 s, 50 s | 355 MiB, 332 MiB |
| Terrain tile, flat | 516,128 | 24.4 s | 5.9 s | 373 s, 83 s | 309 MiB, 349 MiB |
| Elderberry | 285,672 | 132.7 s | 2.2 s | 298 s, 30 s | 141 MiB, 133 MiB |
| Hornbeam | 681,636 | 317.8 s | 5.4 s | 873 s, not taken | 309 MiB, 288 MiB |
| Sticks and twigs | 106,224 | 10.6 s | 1.0 s | 67 s, 11 s | 92 MiB, 118 MiB |

**Command line.** `cargo run --release -p helio-vg-build --example cook_meshes -- <files or folders>` prepares `.mesh` files
as the editor does (the options are at the top of the example). It builds several at once, the largest that fits first,
within a memory budget (`helio_vg_build::batch`): `--memory-gib`, or half of the free memory. The budget is spent on an
estimate for each mesh (`build_memory`), so it is not a hard cap; seven meshes under 8 GiB peaked at 1.1 GiB. Files whose
cluster data is current are skipped, so a stopped run goes on where it was. It reads `.mesh` version 5 only
(`vg/build/examples/support/mesh_file.rs`), while the engine writes version 6: meshes imported today are prepared by the
editor, not by this command, until its reader is updated.
