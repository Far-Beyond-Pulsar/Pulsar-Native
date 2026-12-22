# Project-wide editing sessions: plan

Status: design (2026-12-17); only what section 7 marks "built" exists. Follows `MULTIUSER_EDITING_PLAN.md`.

## 1. Goal

Joining a session is enough, like a live code share. There is no "share this level" step and no sharing panel in the
level editor: every participant can open any file of the project in any editor, sees who is working on what, and
missing or different files arrive by themselves.

## 2. What exists

| Piece | State |
|---|---|
| Level editor session: authority, optimistic replica, undo, presence, cameras, poses | works, level editor only |
| Collaborative text (`collab`, Loro), input binding, `ui::input::CaretHub` | built; carets wired to one field |
| Encrypted transport and relay frames | editor session uses them (being moved to `pulsar_net`, see `MULTIPLAYER_GAME_PLAN.md` M1) |
| `ui_multiplayer` file sync: hash manifest, request files | manual approval, one JSON blob of all files, no resume, no progress per file |
| `P2pFsProvider` | every read goes over the network; no cache |
| Per-file status | none |

## 3. File status (`engine_fs::sync_status`)

One store the whole engine reads. A path has no entry outside a session.

| State | Meaning |
|---|---|
| `Authority` | this machine holds the authoritative copy (the host) |
| `Cached` | a local copy matching the authority's |
| `RemoteOnly` | listed by the authority, not downloaded |
| `Syncing` | transfer in flight, either direction, with progress |
| `Modified` | the local copy is ahead; not yet accepted by the authority |
| `Conflict` | both changed; needs a person |

Each entry also lists who is working on the file. Folders summarise their contents. A generation counter lets a UI
ask "did anything change" for the price of one atomic read.

## 4. Sync

- The authority sends a manifest (path, size, content hash), then only changes.
- Content addressed, chunked (64 KiB), resumable, several files at once; what an editor is opening goes first.
- A `SessionFsProvider` over `virtual_fs`: reads of cached files are local; a read of a remote-only file fetches it
  as an editor task (never blocking a UI thread); writes go local, then to the authority.
- Ignore rules come from one place (build output, `.git`, caches, secrets).
- The cache is the guest’s own project folder; a guest without one starts with an empty folder.
- Anything sync keeps aside has a declared disk limit (`DISK_USAGE.md`).

### 4.1 Joining with differences

`engine_fs::sync_plan` (built) compares three sorted manifests: the last synced state, the authority and the local
copy.

| Situation | Done |
|---|---|
| Changed on one side only | that side wins, deletions included |
| Text changed on both | line merge; a conflict only where the changes overlap |
| Binary changed on both, or changed on one and deleted on the other | conflict |
| First join, file only on the authority | downloaded |
| First join, file only here | kept, not sent |
| First join, differs, version control shows one side is older | the newer wins |
| First join, differs, no history | conflict |

The join screen lists conflicts first, each with a diff and both modification times, and suggests taking the newer
file. A conflict is settled by taking the newer or the older, or a named side, file by file or for all of them at once
("all mine", "all theirs", "all newer"). A summary shows how many are newer on each side and each side's latest change.
A deletion has no time, so those are always picked by side. "Show everything" lists every step. Nothing is changed until
it is accepted; with no conflicts it still shows the totals. Files that are overwritten or deleted here are kept in
`.pulsar/trash/` within a declared limit. Guest times are corrected by the clock offset measured at the handshake.

Speed at large sizes: content hashes cached by size and modification time, hashed in parallel; folder digests so
only differing subtrees are exchanged; a virtualised list; large files transferred by changed chunk.

### 4.2 No editing until the copy is safe

A participant cannot change anything in the session until their copy is synced: the join plan accepted, every
download it needs verified by hash, and everything it replaces kept in the trash. Until then they may look (the join
screen, the file list, others' presence) and nothing they do is written or replicated. The rule is enforced below
the UI, in one place, so no editor can forget it: the session filesystem and the replication session both refuse
while `SyncStatusStore::may_edit()` is false. A failed or interrupted sync leaves them not able to edit, and a
reconnect syncs again first. The authority can always edit.

### 4.3 Saving once synced

A participant who has completed the sync saves every file to **both** their local copy and the authority. The local
write is atomic and immediate; the upload follows, and the file shows `Modified`, then `Syncing`, then `Cached` once
the authority confirms it. A save that cannot reach the authority stays `Modified` and is retried, never dropped. The
authority sends every accepted change to the other participants, so their local copies stay current.

### 4.4 Routing: through the authority, or peer to peer

A session setting, asked for 2026-12-17. Speed and accuracy come first. The authority essentially never rejects an
edit, so nothing waits for its answer in either mode: edits apply locally at once.

| Mode | A change travels | Order and convergence | Cost |
|---|---|---|---|
| Through the authority (default) | to the authority, which forwards it | the authority's order | guest to guest is two hops; the session depends on the authority |
| Peer to peer | from its author to every participant | a CRDT: every replica converges whatever order changes arrive in | each peer needs a connection to each other (relay when NAT blocks it) and uploads to all |

Recommended for peer to peer: CRDTs from an existing library (`loro`, already used for text: maps, lists, a movable
tree for the hierarchy, text) and version vectors for files, **not** a voting consensus such as Raft or Paxos, which
waits for a majority to answer before an edit counts and so adds a round trip to every change. High-rate values
(transforms while dragging, cameras, carets) stay latest-wins on the unreliable lane in both modes. Decided 2026-12-17 (the user left the choice to the implementation): CRDTs.

### 4.5 Trust

Participants in an editing session are trusted: there is no reason to cheat, so no edit is checked for permission or
plausibility and none is rejected for one (decided 2026-12-17). This is editing only; game multiplayer still validates.
What stays is protection against outsiders and faults: the join credential and encryption, bounds on every decoded
length, no path outside the project, secrets and ignored files never sent, and detection of concurrent writes so no
work is lost.

### 4.6 Sync mode (decided 2026-12-17)

Each participant picks a sync mode the first time they connect to a host; it can be changed later in Project Settings
under **Multi user**. It is kept with their copy of the project, not shared.

| Mode | On every connection | Offline |
|---|---|---|
| **Authority is law** (default) | every local file that differs is replaced by the authority's, with no conflict screen; local files the authority does not have are removed | the project cannot be edited |
| Merge | the join plan of 4.1: resolve what can be, ask about conflicts | to be confirmed; until then, also not editable |

While connected too, the authority's word is law (decided 2026-12-17): when two people save one file and the changes do
not merge, a participant in authority-is-law mode gets the authority's version at once, theirs is kept in the trash and
they are told (`SyncStatusStore::take_notices`). In merge mode the file stays in `Conflict`.

In both modes ignored files and secrets are left alone, and whatever is replaced or removed is kept in
`.pulsar/trash/` within its limit. In "authority is law" the project is marked as a multi-user project, so opening it
while not connected opens it read-only, and losing the connection makes it read-only at once. Saves made while connected
but not yet confirmed are sent first on reconnect, before anything is overwritten.

### 4.7 Two "Multi user" settings pages (2026-12-17)

| Page | Holds | Stored |
|---|---|---|
| Project Settings, Multi user | what is about this project: sync mode (chosen on first connect), routing (authority or peer to peer), requiring the authority to edit, extra ignore rules, trash limit | with the project; the sync mode per participant, never synced |
| Editor Settings, Multi user | what is about the person, in every project: display name, colour, whether to show others' cursors, names and cameras | with the editor |

A setting appears once what it controls exists.

## 5. Documents and UI replication

- Every open file is a document with an id derived from its project path. Editors register how their document is
  replicated (`CollabDocument`); text files use Loro; structured assets use operations; an editor with no
  registration shows who else has the file open and syncs it on save.
- The level editor becomes one such registration.
- Only fields that opt in replicate (the `collab` per-field policy). Layout, scroll, selection filters and settings
  of one's own window never do.

## 6. Seeing each other

- File Explorer: a badge per file and folder for its state, transfer progress, and the colours of who has it open.
- Text fields that replicate show each participant's caret and selection, with their name, without per-field code:
  an input bound to a replicated field takes part by being bound.
- Other controls show a coloured ring for whoever has focus on them.

## 7. Phases

Work is split by ownership so that agents do not edit the same files: sync engine (`engine_fs`), sync UI
(`ui_file_manager`, `ui_multiplayer`), then session integration (`ui_level_editor`, `ui` inputs) once the transport
move of the multiplayer plan's M1 has merged.

| Phase | Work | Gate | State |
|---|---|---|---|
| S1 | `engine_fs::sync_status` | unit tests | built |
| S2 | File Explorer badges from the status store | screenshot with a fake session | built |
| S2b | `engine_fs::sync_plan`, three-way planner | unit tests | built |
| S3 | Manifest and chunked transfer protocol, host and guest | two processes: join with a missing and a changed file, both arrive | engine built and tested in one process, loopback socket included (7.2); not yet run as two editors |
| S4 | `SessionFsProvider`, session lifecycle without a level | open a remote-only asset | |
| S5 | Session is project wide; level editor joins by itself; sharing panel removed | edit two levels in one session | |
| S6 | `CollabDocument` registration; text editors; presence per file | two people in one script file | |
| S7 | Automatic carets and focus rings on replicated fields | every replicated input shows a remote caret | |
| S8 | Other editors, one by one | per editor | |

### 7.1 Sync UI as built

- Badges: `ui_file_manager` (`utils::sync_badge`, `components::sync_badge`), in the drawer (grid, list, folder tree) and
  in the left sidebar's content tree. A view looks up only the rows it draws and repaints only when one of them (or
  `may_edit`) changes; the watch is a `store.subscribe` listener (looks at most every 100 ms), unsubscribed with the
  view. Files and folders show participant colours (folders: `FolderStatus::colors`, then `+n`).
- Join screen: `ui_session_sync` (`JoinScreen`, `open_join_window`), opened by `ui_multiplayer::session::open_sync_review`.
  Call order, through `JoinBackend`: connect the replica first; the screen reads `mode()`. With none stored the engine
  holds the join, and the screen calls `plan()` for its preview (counts, sizes, overwritten and removed files), then
  `set_mode()`: authority is law applies the plan shown, merge waits for the engine's new plan and reviews it. With a
  mode stored, merge reviews and authority is law syncs without asking (conflicts are still asked about).
  `StoreBackend::new(store, SessionIdentity, project root, leave)` returns to review whenever `SyncProgress::review`
  moves, and is tested against host and guest `Replica`s. Nothing is edited until the engine says `may_edit`.
- Settings (4.7): Project Settings, Multi user holds the sync mode and, for a participant's copy, "Edit without the
  host" (`forget_participation`). Editor Settings, Multi user holds the display name among the personal settings.
- Read-only: `engine_state::set_project_path` calls `engine_fs::sync::open_project`; `ReadOnlyBanner` shows over the
  editor while `may_edit()` is false. When the project was opened without its host it offers "Edit without the host",
  confirmed in a dialog.
- Overruled saves: the banner is the editor-wide owner of `store.take_notices()`. `SyncNotice::Overruled` becomes a
  notification that stays until dismissed, with "Show kept copy" (the newest `.pulsar/trash/sync/<run>/<path>`,
  revealed in the file manager); more than three at once become one.
- Screenshots: `PULSAR_SYNC_SHOTS=<folder>` with the `*screenshots` tests of `ui_session_sync`, `ui_file_manager` and
  `ui_settings`, at two window sizes, with the app's icons (`TestAppContext::with_assets`, added in our WGPUI fork).

### 7.2 Engine API (built in `engine_fs::sync`)

**The editor's side is the status store only** (`engine_fs::sync_status::store()`); no handle to the engine is needed.

| Call | Meaning |
|---|---|
| `progress() -> SyncProgress` | `phase` (`Idle`, `Connecting`, `Scanning`, `Comparing`, `AwaitingAccept`, `Transferring`, `Ready`, `Disconnected`, `Failed`), join `files_*`/`bytes_*`, `current` (a file being downloaded), `review`, `conflicts`, `pending_uploads`, `failures` |
| `generation()` | changes with any status, progress or plan change |
| `subscribe(callback) -> id`, `unsubscribe(id)` | instead of polling: called after each change, on the thread that made it; it must be quick and not block |
| `plan() -> Option<Arc<SyncPlan>>` | at `AwaitingAccept`: the join plan, choices applied. At `Ready`: the conflicts that arose since (same type, only `Conflict` steps) |
| `send(SyncCommand::Choose { path, choice })` | settle one conflict, or all (`path: None`), in either plan |
| `send(SyncCommand::Accept)` | carry out the join plan; ignored while it has conflicts. A plan with nothing to do, and a rejoin without conflicts in the same run, are accepted by the engine |
| `read_theirs(path, timeout)` | the authority's copy of a planned or conflicting file, for the diff; `Ok(None)`: it deleted it. Blocks, so never on the UI thread or the task driving the replica (`Preview` and `theirs_copy` are the non-blocking form) |
| `send(SyncCommand::Stop)` | stop an accepted join: files in place stay, partial downloads are resumed later, and a new plan comes up for review (`Scanning`, `Comparing`, `AwaitingAccept`). Nothing is auto-accepted after it. Ignored otherwise |
| `send(SyncCommand::Prioritize(path))` | an editor is opening it |
| `send(SyncCommand::Rescan)` | files changed outside the engine; also done every 30 s |
| `may_edit()` | false for a participant until `Ready` |
| `file(path)`, `folder(path)` | badges; a folder gives `participants` and up to four `colors()` of those working below it |

**After `Accept`** the engine goes to `Transferring`, then `Ready` (or `Failed`). It goes back to `AwaitingAccept` only
when there is something new to review: files here changed before the accept was carried out, or after `Stop`. That can
happen without any other phase being visible to a poller, so compare `progress().review` with its value before
`Accept`; do not wait to see another phase first. An `Accept` sent while the plan has conflicts is ignored and leaves
`review` as it was.

**Sync mode (4.6)** is kept in the copy, not shared. `engine_fs::sync::mode(root)` is `None` until someone chose;
`set_mode(root, SyncMode::AuthorityLaw | SyncMode::Merge)` applies from the next connection, so call it before joining.
**With no mode stored a join changes nothing**: it stops at `AwaitingAccept` with the plan `AuthorityLaw` would carry
out (`engine_fs::sync::Preview::of(&plan)` lists `replaced`, `removed`, `added`, `sent`), ignores `Accept`, and does
not mark the copy. Once a mode is stored it goes on by itself: `AuthorityLaw` carries that plan out; `Merge` puts up a
merge plan (with a new `review`). A stored `AuthorityLaw` has no `AwaitingAccept` and no conflicts.
Unconfirmed saves are resent first; if the authority's file changed meanwhile and the two do not merge, the authority's
takes its place and ours goes to the trash; the same happens to two concurrent saves while connected. Each such case is a
`SyncNotice::Overruled { path }`: the UI drains `take_notices()` when the store changes and tells the person. In `Merge`
mode both show `Conflict`. A file or a folder renamed only by letter case is carried across.

**Ignored files.** The central list (`sync/rules.rs`) plus every `.gitignore` in the project, read as git reads them
(the deepest file that speaks of a path wins; nothing below an ignored folder comes back). In `AuthorityLaw` the
authority's `.gitignore` files are fetched before the plan is shown, so a file the authority ignores is not removed.
The edit gate consults the central list only.

**Offline.** The first accepted join marks the copy as a participant's (`is_participant_copy(root)`). `engine_state::set_project_path`
calls `sync::open_project(root)`, which locks a marked copy (`may_edit()` false, phase `Disconnected`); disconnecting or
`Replica::close` leaves it locked. Both modes lock. `forget_participation(root)` is the deliberate way out (for Project
Settings); hosting the copy removes the mark too.

**Writes need no sync code.** Save through `virtual_fs` as usual. Before the copy is synced a participant's writes fail
(`engine_fs::sync::is_edit_locked(&error)`); after, each save is atomic, applies at once and is sent. Code that writes a
project file some other way (a native library, another program) is picked up by the rescan, or at once with
`store().note_write(relative_path)`; it is not held back by the gate.

**The session's side** (whoever owns the transport: one task, never a UI thread):

```rust
let store = engine_fs::sync_status::store_handle();
store.set_waker(move || wake_the_task());            // saves leave at once
let mut replica = Replica::open(root, is_host, store, Options::default(), now_ms)?; // scans and hashes
replica.connect(participant_id, peer_is_host, now_ms);      // transport up
replica.receive(participant_id, &bytes, now_ms)?;           // one call per message; Err: drop the peer
for (participant_id, bytes) in replica.poll(now_ms) { .. }  // after receives, on wake, and every ~20-200 ms
replica.disconnect(participant_id);                         // transport down
replica.close();                                            // leave: saves state, clears the store
```

Messages are at most `engine_fs::sync::MAX_MESSAGE` (256 KiB). On a stream transport use `engine_fs::sync::frame` and
`FrameReader`. The transport may lose, repeat or reorder; encryption and the join credential are its job. Run the
replica as an editor task (`EDITOR_TASKS.md`); `open` and a join can take seconds on a large project.

**Empty folders** travel as a virtual zero-byte entry (`disk::EMPTY_FOLDER` inside the folder) that exists only while
the folder is empty and is never written to disk, so joins, versions and removal work as for files.

**Routing and versions.** A host and a participant are the same `Replica`. Each file version carries a version vector,
so concurrent saves are detected without a central order; who is told of a change is the `Routing` trait
(`ThroughAuthority` is the only one built). Text merges by line when the hunks do not overlap; otherwise the version
the authority received first stays and the other person keeps theirs, in `Conflict`, until they choose.

**Measured** (release, one desktop, one NVMe-class local disk, both sides in one process over the simulated pipe, so
no network delay):

| | 20,000 files + 512 MiB, before | after | 50,000 files + 1 GiB, after |
|---|---|---|---|
| open and hash | 1.3 s | 1.3 s | 3.3 s |
| reopen, hashes cached | 45 ms | 57 ms | 176 ms |
| first join, to the plan | 3.6 s | 0.8 s | 0.8 s |
| download everything | 65 s | 29 s | 55 s |
| rejoin an identical copy | 1.2 s | 1.3 s | 3.5 s |
| 5,000 saves reaching the authority | 50 s | 14 s | 14 s |

A later pass on uploads (5,000 saves into 100 folders, on a tree of 100 files): 13.9 s before, 6.6 s after. Saved
files are read and hashed in parallel on both sides, arriving ones are installed in the same folder-grouped batches
as a join, and merge bases are spread over 16 folders. The load from other builds on the machine moves these by a
few seconds.

Small files travel many to a message and are written, flushed and renamed in parallel batches; flushing a batch after
writing it, partial files spread over 256 folders and renames grouped by target folder are what made the difference.
Reproduce (sizes by `SYNC_FILES`, `SYNC_MIB`, `SYNC_UPLOADS`):
`cargo test -p engine_fs --release --test integration sync_session::measure -- --ignored --nocapture`.

**Not built or not verified** (in the engine; 7.3 has the session that runs it): two processes on two machines;
remote-only files are fetched before `Ready`, never lazily; the mesh routing; Linux and macOS (which would also need
a folder flush after renames); empty folders are not synced; a change made by another program to a text file is merged only if its earlier version was already
kept (otherwise it is a conflict).

**On disk:** `.pulsar/sync/` (versions last agreed, per project; merge bases, 512 MiB), `.pulsar/cache/sync/`
(hashes, partial transfers), `.pulsar/trash/sync/<time>/` (everything replaced or deleted, 4 GiB or 32 runs, the
newest run and anything under an hour old always kept).

### 7.3 The session as built (`project_session`, `ui_core`, the editors)

**One session per process** (`crates/editor/project_session`). `Session::host`/`join` run a net thread and, as the
"Project file sync" service, the `engine_fs` replica. The transport is `pulsar_net` end to end, directly over TCP or
inside the relay's `CollabFrame`s, so both are encrypted and the join password is checked by the host. Channels: control
(people, levels), file sync, shared fields, level. A participant's replica connects on welcome; with no sync mode stored
the engine holds at the preview. Direct connections reconnect by themselves; the relay window rejoins its relay session
with backoff and both ends shake hands anew. MCP: `session_status`, `session_host`, `session_join`, `session_leave`,
`session_sync_mode`, `session_resolve`.

**What the editor shows (#233).** The session writes its status into `EngineContext::multiuser` whenever it changes (`Session::publish_to`, on the
thread that changed it). Every window's status bar indicator, the Multiplayer window and the developer popover read that one value; views follow it with
`ui_multiuser_status::watch_session`, not by polling. A relay connection only adds its server, session id and latency (`set_relay_info`, `set_latency_ms`)
and, for a kicked participant, the reason. Account name and picture travel with each person in a relay session; a direct session shares none.

**Entry points.** The Multiplayer window (`ui_multiplayer`). Joining is all there is to do.

**The shell** (`ui_core::app::session`): starts `ui::collab::Shared`, announces the files of open tabs, writes the File
Explorer badges, rebuilds tabs whose file someone else saved (with a notification when the tab has unsaved changes),
and opens the sync review when a participant's copy needs one (the window has a button to open it again).

**Levels** (`ui_level_editor::core::collab::session`): an open level is shared by itself. The host keeps who holds each
level; the first to open it is its authority, and the role moves when they close it. Levels are switched within the
session. There is no sharing panel; `level_editor_collab_status` reports.

**Who takes part how.**

| Editor | Support |
|---|---|
| Level editor | structured live editing, selections, cameras, carets and control rings in properties |
| Script editor (rs, js, ts, py, lua, toml, md, ...) | live shared text, remote carets and selections |
| Documentation window | live shared text |
| Blueprint (event graph, macros, variables, events, metadata, prefab) | live fields, carets |
| Material graph, render graph (`render_bps`) | live fields, carets |
| Input action and mapping, physics material, collision layers, skeletal physics, trait, UI widget | live fields, carets |
| Animation graph, blend space, montage, notifies, bone masks, IK rig, retarget, pose database; skeleton, sequence and mesh panels | live fields, carets |
| Sprite (format crate; layers as 128 px PNG tiles) | live fields, carets |
| Plant/Clade (placements, plant and material overrides), matter layers, asset viewer (`.mesh` slots and settings) | live fields, carets where there is a text box |
| Data table | every committed cell writes the database, which file sync carries; open views refresh in place; cell carets |
| Mocap | presence only: it has no text box and saves no edits |

**Live fields** (`ui::collab::{share_model, SharedModel, ModelShare}`, `ui/src/collab/model.rs`). An editor gives its
document as JSON; it is flattened to one shared field per leaf under `model/`, lists whose items carry an `id` or `uuid`
keyed per item, deletions as tombstones, settled for 40 ms, 1 MiB per leaf. Only what the editor puts in the JSON
replicates. Carets (`share.caret`) live under `ui/` and are presence only. An editor that reads its file again on
purpose calls `share.reloaded()`. While a document is live, the shell does not rebuild its tab for a changed file.

**Writers outside the filesystem layer** (a database file) go through `engine_fs::sync::external_write`, which applies
the edit lock and reports the change; the table editor and the asset viewer's image save are covered. Plugin libraries (DLL mode) share
the host's status store (`_plugin_attach_sync_status`, emitted by `export_plugin!`), so the same holds inside them.

**Undo takes back only your own changes.** Input, physics, widget and animation documents record the fields each edit
changed (`ui::collab::Change`) and put back only the ones nobody has changed since. The skeleton hierarchy does the same
per bone and socket field, and keeps a bone others hung something on. The graph editors undo the part of a change set
that is still as it was left (`graphy::ChangeSet::still_mine`, in a session). Matter layer undo goes by layer id and
leaves later changes. Sprite, plant and level undo drop or skip steps that others' changes overtook.

**Items have ids.** Sprite layers, frames, tags and slices, and skeleton material slots, carry a saved id; files without
one get ids from their positions, the same for everyone who reads them. Two items added to a list at once both keep
their places.

**Known limits.** A value is last-writer-wins. Two concurrent additions with the same id can merge. A list without ids
is one value. A physics layer rename or widget reparent is a removal and an addition. A skeletal key drag can overwrite
others' keys, and a remote change may interrupt an animation graph node drag. On Windows a database held open in a table
editor tab may refuse to be replaced by another participant's version until the tab is closed (not verified). A
multi-cursor edit or Replace All in the script editor is sent as one splice.

## 8. Decisions to confirm

| # | Decision | Recommended | The cost |
|---|---|---|---|
| 1 | Where a guest’s files live | **decided 2026-12-17: their local copy of the project is the cache** when they are not the authority | syncing changes their own files (decision 1b) |
| 1b | A guest’s files differ on joining | **decided 2026-12-17: show a diff screen; resolve automatically all that can be; ask only about conflicts, with an option to show the whole plan** (section 4.1) | a base has to be kept per session |
| 2 | Download | everything an editor needs now, the rest in the background | the first open of a large asset waits |
| 3 | Two people change the same binary file | the first save wins; the second is told and keeps their copy | no merge |
| 4 | What never leaves the host | secrets and ignored paths, with no override | a guest cannot build what needs them |
