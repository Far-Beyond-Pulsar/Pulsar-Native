# Preparing assets (as built, 2026-12-07)

Some assets need data made from them before they are used at full quality (impostor atlases, virtual geometry).
Making it is called **preparing** the asset. Only the editor and packaging prepare; a game prepares nothing and
links no preparer.

## The pieces

| Piece | What |
|---|---|
| `crates/core/asset_preparation` | The `AssetPreparer` registration, `Job`, the one preparation thread. Names no kind |
| `AssetPreparer::jobs(task, project, asset)` | A plugin declares what an asset still needs. No jobs: nothing is done, no task appears |
| `prepare_asset` / `prepare_all` | Ask every enabled preparer about an asset, and run what they declare |
| `request(job)` | A host asks for one job directly (a level's mesh found nothing stored). Same key: one run, shared result |
| `editor_task_queue::blocking_scope` | Each job is its own task (category `asset.preparation`) with phases, progress and log |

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

## Why it is faster

Measured 2026-12-07 on an RTX 4090, two grass meshes of the user's forest (8,090 and 13,140 triangles), the baker
driven back to back: about 1.2 s a mesh. The same meshes took 18 to 85 s while batches advanced with the viewport's
frames. The end-to-end test (`plugins/vendor/meshes/tests/impostor_prepare.rs`: an imported torus, 28.9 million
texels, 993 batches) prepares it in 4.6 s, 1.3 s of that GPU and read back, and asking again takes 0.3 s and creates
no task. **Not measured: the user's forest through this path, and the editor's frame times while a bake runs.**

## Open

- Packaging prepares what an asset's own settings ask for. An impostor or virtual geometry turned on only on a level
  instance, or an impostor of an instance's material override, is made when the level is opened in the editor, and
  packaging does not catch one that never was (the cook warns as before). Closing it needs levels to be asked what
  their instances need.
- Jobs run one at a time, virtual geometry builds included (they used to run side by side on the task pool).
- A bake holds its own copy of the mesh's textures and geometry in video memory while it runs.
- Packaging waits for a job without watching its cancel button.
- Checking that a stored impostor is current loads the mesh and hashes its textures (0.3 s for the test mesh).
- A game still compiles `helio-vg-build` (for `is_current_cook`) and the baker's code, which nothing there calls.
- A plugin built as its own DLL has its own copy of the preparation queue.
- Material programs compile once a session before the first bake (about 20 s in the user's forest).
