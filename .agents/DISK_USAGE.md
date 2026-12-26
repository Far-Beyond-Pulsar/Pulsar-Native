# Disk usage

**The rule: everything the engine generates has a declared limit.** One
project once held a 27 GB texture cache, 7.8 GB of profiler recordings and a
4.3 GB write-ahead log beside a 47 MB database, with 1.2 GB of engine logs from
389 runs. Nothing had decided that any of it should be that large.

Code: `crates/core/engine_fs/src/disk_budget*`.

## Adding something that writes to disk

| You are adding | Do this |
|---|---|
| A folder or file under `.pulsar/` or the app data | Declare it in `disk_budget/locations.rs` with a `Policy` |
| A log or other stream that grows while the engine runs | Write it through `disk_budget::CappedLog` |
| A SQLite database in WAL mode | Set `journal_size_limit` beside `journal_mode` |
| A write-then-rename | Name the staging file `*.tmp`; the sweep removes stale ones under `.pulsar/cache/` |
| A rescan that updates a database | One transaction, and write only rows that changed |

| `Policy` | For | Enforced by |
|---|---|---|
| `Capped(Budget)` | caches and disposable output | the sweep deletes the oldest entries |
| `LimitedByOwner(why)` | a writer with its own limit | that writer |
| `UserData { warn_bytes }` | what the user made or may want back | never deleted; the sweep warns |
| `DoesNotAccumulate(why)` | settings and records rewritten in place | nothing to enforce |

Never choose `Capped` for something a user would miss. `sweep_user` runs at
editor start (`engine/src/logging.rs`); `sweep_project` runs when a project's
first scene is made (`engine_backend/src/scene/helio_bridge.rs`). Both run off
the UI thread. A budget never removes its `keep_newest` entries or anything
written within `min_idle`, so another running editor keeps its files.

Not declared, because it is where the person running a dedicated server says: the
world file of `--world` (`pulsar_world_store`). It holds the world as it is and
no history, so it grows with the world and with how many players ever came, and
its log is capped at 64 MB. The store of a zone (`--zone`) also has what is on its
way to other zones, which is dropped when it is there, and one short entry for
each player who went on elsewhere and each of the level's objects that is gone.

## The gate

`crates/core/engine_fs/tests/disk_budget_gate.rs` (part of the workspace tests
CI runs) fails on:

- a folder named under `.pulsar/` or `appdata_dir()` that `locations.rs` does
  not declare;
- a WAL database without `journal_size_limit`;
- a new file that opens with `.append(true)`
  (`architecture/unbounded-appends-allowed.txt`, shrink-only).

It reads source text. It does not see a folder name held in a constant, a path
built another way, a file written outside these two roots, or a file that is
rewritten ever larger. Review has to catch those.

## Session sync

`engine_fs::sync` declares `.pulsar/sync/` (agreed versions, rewritten in place; merge bases trimmed to 512 MiB),
`.pulsar/cache/sync/` (hash cache; partial transfers removed after a week unused) and `.pulsar/trash/sync/` (what a
sync replaced or deleted: `sync::TRASH_BUDGET`, 4 GiB or 32 runs, the newest run and anything under an hour old
always kept). The rest of `.pulsar/trash/` is the user's and is never trimmed: the sources a convert-in-place import
replaced, and what was deleted in the file manager (`ui_file_manager::utils::trash`), each in a folder named after
the moment. Deleting something inside the trash removes it for good.

## Logs

A run's log is at most three 24 MB segments: `engine.log` (newest),
`engine.start.log` (how the run started) and `engine.previous.log`. Old runs
are trimmed to 30 folders and 256 MB.

Every panic of the editor and of the libraries that share its `std`, caught or
not, is in `engine.log` under the target `panic`: message, place, thread, and a backtrace the first time that
place panics with that message (4 per place and 64 per run at most). `engine/src/panic_log.rs` writes it before the panic
unwinds, so it is there even when the process ends at once.

A size cap bounds a flood but does not fix it, and a flood pushes the useful
lines out. Do not log per file, per frame or per loop pass at `info`. In one
84 MB log, 78 MB was a file watcher setting the same task phase each pass;
`TaskContext::set_phase` now logs only a change.

A watcher must not wake on what the engine writes
(`watchers.rs`, `ENGINE_OUTPUT`).

## The derived-data cache

`<project>/.pulsar/cache/derived` holds cooked textures, converted mesh geometry and fallback cuts.
Its limit (`streaming.derived_cache_mb`, default 32768) holds when a project opens and while it is
open: a write that passes it prunes the least recently used files to 1/16 below it, on the thread
that wrote. Files that are mapped stay until they are let go, so the folder can be over the limit
meanwhile. A write that would leave less than 2 GiB free on the disk is not made; the data stays in
memory and the log says so once. What an interrupted write leaves (`.*.tmp`) goes at the next prune, an
hour after it was written.

## Open

- `.pulsar/profiling/` is only warned about: recordings are the user's. Older
  SQLite recordings (`.db`) are far larger than `.pprec`.
- Build output (`target/`) is covered separately: `AGENTS.md`, "Disk and target
  directories".

## Driver pipeline cache

Helio keeps what the driver compiled in the file `PULSAR_PIPELINE_CACHE` names, one per graphics API
(`pipeline_cache.dx12.bin`, `.vulkan.bin`): the editor's in `<target>/pulsar/` or the user cache folder, a game run
from its project in `.pulsar/cache/`, a packaged game in the player's cache folder. Each file is rewritten in place
(a `*.tmp` and a rename) after a build that changed it, and is never larger than 384 MiB
(`helio_core` `MAX_CACHE_FILE_BYTES`): a larger one is removed and the cache starts again. Staging files a killed
process left are removed at the next save once an hour old. The editor's two folders are outside the two roots the
gate reads.

## Level copies

`<level>.bak`, beside the level: the level as it was before the first editor save that put a class older editors
cannot read into it (`pulsar_class::records::NewerFormatClassRegistration`). At most one per level file, the size of
that file, never rewritten (`DoesNotAccumulate` in kind; the gate does not see project files). It is the user's: nothing
deletes it.

## Generated files beside assets

Impostor atlases (`meshes_component::impostor_store`) are written beside the `.mesh` they belong to: one file a mesh and a
set of materials (`tree.mesh.impostor`, `tree.mesh.<variant>.impostor`). They ship with the mesh. Each is rewritten in place
when the mesh, its materials or the bake settings change, so they never accumulate (`DoesNotAccumulate` in kind; the gate does
not see `assets/`). One file's size is bounded by the bake settings: the 12x12 views at most `bake_max_resolution` (448)
texels a side. With the texel-size default (`bake_texel_cm` 5.5) a 20 m tree's file is about 440 MB raw, about 2.2 times a
fixed 256 frame. A mesh whose folder cannot be written keeps its atlas in `.pulsar/cache/impostor/` instead, capped by
`impostor_store::CACHE` (16 GB, 1 024 files, enforced after each save).
Cook reports (`.cladereport`, `helio_clade_build::report`, written by `clade_prepare` through `Store::report` beside the
`.clade`) are rewritten in place with the cook, so they never accumulate; each is bounded by
`report::MAX_REPORT_BYTES` (16 MiB: `encode` truncates past it and sets the truncated flag). A report whose folder cannot be
written goes to `.pulsar/cache/clade/` under the same `clade_store::CACHE`. A stored plant that loads keeps the report
it already has. The plant's edit layer (`.plantedit`, `helio_clade_build::layer`) is written by the Clade editor beside
the source, rewritten in place (`*.tmp`, then a rename), and refused above `layer::MAX_EDIT_BYTES` (16 MiB) on read and write.

Instanced plant sources (`.plantsrc`, `helio_clade_format::source`: a plant's pieces and the transforms that place
them, the Clade cook's input) are the user's assets, written beside the model they come from or by the species
generator, through `*.tmp` and a rename. They are never deleted by a budget; each file is bounded by
`helio_clade_format::source::MAX_SOURCE_BYTES` (512 MiB): encoding and decoding refuse a larger one. A composed
52 M-triangle beech is 6.3 MB.

Cooked Clade (`.clade`, `helio_clade_format::cooked`, written by the meshes' `clade_prepare` through
`meshes_component::clade_store`) are written beside their source (`beech_B.plantsrc` -> `beech_B.clade`) and ship
with it. Each is rewritten in place when the source, the cook revision or the cook options change, so they never
accumulate (`DoesNotAccumulate` in kind); each file is bounded by `helio_clade_format::cooked::MAX_ASSET_BYTES`
(256 MiB), refused on encode and decode (beech_B: 9.2 MB). A source whose folder cannot be written keeps its cooked
file in `.pulsar/cache/clade/`, capped by `clade_store::CACHE` (8 GiB, 1 024 files, enforced after each save).
A mesh with no plant source beside it gets one derived from the mesh (`clade_store::source_for`, `derive`;
`.agents/CLADE_PERF_PLAN.md`, "As built, P6"). Everything derived is in the same `.pulsar/cache/clade/`, under the
same cap, since it can be made again from the mesh: at most five files a mesh under one name (the hash of the mesh's
path in the project): the source (`.plantsrc`, bounded by `MAX_SOURCE_BYTES`), its stamp (`.cladederived`, a few lines
of text, at most 16 KiB), the cooked plant, the composed plant and the cook report, each rewritten in place. A
derived cook that fails the fidelity gate leaves only its stamp (the reason). `Store::save` enforces the cap for any
file it writes into that folder.
The Clade editor's viewport writes two files of a few KB a half in `.pulsar/cache/clade_preview/` (a one-plant layer and
the level that names it), named by the plant, rewritten in place and held to 4 MiB and 64 files (`preview::CACHE`)
after each write. Its layout is one file under 200 bytes, `configs/clade_editor_view.json`, rewritten in place.
The Clade editor's pictures of whole trees (`clade_editor::pictures`: the plant at a distance, its original mesh, their
difference) are files of `.pulsar/thumbnails/` (`clade-<hash>.png`, a few hundred KB each at most), under that folder's
own budget (256 MB, 20 000 entries): at most 38 pictures a plant and size, named by a hash of the plant's bytes, its
textures and its original, so a changed plant writes new ones and the sweep takes the old. Pictures of parts are drawn
faster than a file is read and are never written. The drawer's own thumbnail of a `.clade` or `.plantsrc`
(`clade_editor::thumbnail`, 128 px) is one more file of the shared thumbnail service there, under the same budget.
