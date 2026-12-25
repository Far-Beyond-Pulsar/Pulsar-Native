# Filesystem

Every file the engine, the editor and the plugins read or write goes through
`engine_fs::virtual_fs`. It routes to the active `FsProvider` (local disk, a
remote `pulsar-studio` project, a peer-to-peer session) and composes the
read-only **mounts** over it. `std::fs`, and the `Path` methods that ask the
disk, are disallowed methods across the workspace (see "The rule" below).

## The provider trait

```rust
pub trait FsProvider: Send + Sync + 'static {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>>;
    fn read_file_prefix(&self, path: &Path, len: usize) -> Result<Vec<u8>>;
    fn write_file(&self, path: &Path, content: &[u8]) -> Result<()>;
    fn write_file_atomically(&self, path: &Path, content: &[u8]) -> Result<()>;
    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()>;
    fn create_executable_file(&self, path: &Path, content: &[u8]) -> Result<()>;
    fn append_file(&self, path: &Path, content: &[u8]) -> Result<()>;
    fn copy(&self, from: &Path, to: &Path) -> Result<()>;
    fn open_read(&self, path: &Path) -> Result<Box<dyn ReadSeek>>;
    fn open_write_stream(&self, path: &Path) -> Result<Option<Box<dyn Write + Send>>>;
    fn delete_path(&self, path: &Path) -> Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> Result<()>;
    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>>;
    fn create_dir_all(&self, path: &Path) -> Result<()>;
    fn exists(&self, path: &Path) -> Result<bool>;
    fn metadata(&self, path: &Path) -> Result<FsMetadata>;
    fn canonicalize(&self, path: &Path) -> Result<PathBuf>;
    fn is_symlink(&self, path: &Path) -> Result<bool>;
    fn manifest(&self, path: &Path) -> Result<Vec<ManifestEntry>>;
    fn is_remote(&self) -> bool { false }
    fn label(&self) -> &str { "Local" }
}
```

The newer operations have fallbacks over the core ones (`append_file` reads and
rewrites, `open_read` reads into memory, `open_write_stream` is `None` and
`virtual_fs::open_write` buffers and writes at `finish`); the local provider
does each in place.

| Provider | Source | Use case |
|---|---|---|
| `LocalFsProvider` | `engine_fs::providers::local` | Local disk, optional sandbox root |
| `RemoteFsProvider` | `engine_fs::providers::remote` | `pulsar-studio` HTTP API |
| `P2pFsProvider` | `engine_fs::providers::p2p` | P2P multiplayer sessions |

`LocalFsProvider::with_root(path)` canonicalizes every path and rejects path
traversal.

## The free functions

```rust
engine_fs::virtual_fs::set_provider(provider);   // swap the backend; mounts stay
engine_fs::virtual_fs::read_file(path) / read_to_string(path) / read_file_prefix(path, n)
engine_fs::virtual_fs::write_file(path, bytes) / write_file_atomically / create_file / append_file
engine_fs::virtual_fs::open_read(path)            // Box<dyn Read + Seek>
engine_fs::virtual_fs::open_write(path)           // FsWriter: write, then finish()
engine_fs::virtual_fs::copy(from, to) / rename(from, to) / delete_path(path)
engine_fs::virtual_fs::list_dir(path) / create_dir_all(path) / manifest(path)
engine_fs::virtual_fs::exists(path) / metadata(path) / is_file / is_dir / canonicalize / is_symlink
engine_fs::virtual_fs::find_by_extension(root, ext)
engine_fs::virtual_fs::provider()                 // the active provider, mounts composed
```

The free functions clone the active layer out of its lock before calling it, so
a provider whose events call back into the VFS (the file index refreshing a
path) cannot deadlock.

## File status in a shared session

`engine_fs::sync_status::store()` says, per project file, whether this machine is the authority for it, has a
matching copy, lacks it, is transferring it, is ahead or in conflict, and who is working on it. Empty outside a
session. `ui_file_manager` shows it; `engine_fs::sync` feeds it from the session's `Replica`
(`crates/editor/project_session/src/sync.rs`).

`engine_fs::sync` is the file sync of project-wide editing sessions (`PROJECT_SESSION_PLAN.md`, section 7.2 "Engine
API"). In a session the VFS adds two things to a write of a shared path: a participant whose copy is not synced is
refused (`sync::is_edit_locked`), and every accepted write is atomic and queued to be sent. Outside a session both cost
one atomic load. Sync itself writes through `LocalFsProvider` and keeps what it replaces in `.pulsar/trash/sync/`.

## Plugin folders

A plugin can **provide files** into every project: content packs, templates,
default items such as the engine's gameplay-role traits. One that does
registers an `engine_fs::FileProvider` from its root crate (an origin-gated
contribution, category `fs.file_providers`), and every project then shows a
folder named after it (its display name, `PluginDescriptor.name`) under a virtual `plugins/` folder at its root
(`engine_fs::virtual_fs::mounts`). It is opt-in: a plugin that registers no
provider has no folder, and a disabled or absent plugin's folder is gone. The
engine provides its own files the same way, at `plugins/Pulsar/`.

**The visible folder is the display name; the id is a legacy alias.**
`plugins/Default Pipelines/`, `plugins/Blueprints/`, `plugins/Pulsar/`: listings,
manifests, the file index, `mount_of`, file events and the package snapshot use
that name. The id (`plugins/pulsar.default_pipelines/`, `plugins/pulsar/`) still
resolves to the same folder (case-insensitively), so stored references keep
working (a level's pipeline id, a trait path in an implementer);
`virtual_fs::canonical_mount_path` rewrites either spelling to the visible one,
`mount_owner_id` maps a folder name back to the plugin id, and the trait
database canonicalizes the paths it is asked about. The owner stays its id
everywhere else (`PluginFolder::owner`, `.pulsar/plugins/<id>/`, the trait
namespace); `PluginFolder::segment` is the visible name. A name that is not a
valid path segment (separators, `: * ? " < > |`, control characters, leading or
trailing dot, Windows device names, over 80 characters), or that another
installed plugin's name or id, or the engine's, shares (any case), falls back to
the plugin's id (`virtual_fs::folder_segments`, computed over the installed set
so a folder keeps its name as plugins are enabled and disabled). Write new
paths with the visible name; ids in old data are fine.

**The plugin owns its folder and fills it from any source.** When the folder is
first mounted, the engine calls the registration's `open` with a
`PluginFolder`: the capability to change that folder, which only `engine_fs`
can make and which goes to the owner alone. `open` returns the folder's
`FolderSource`, a read-only trait the plugin implements over anything it likes
(each call names the project asking, so a source can hold one set of files
for every project or its own per project): files embedded in its library (one
option, `embedded_files!`), data it generates or downloads, its own cache. At
runtime the plugin creates, writes and deletes whatever files and folders it
wants in its folder and reports each change with `PluginFolder::changed` (or
`changed_in` for one project), which emits the file event the file drawer and
the project watcher follow. Two convenience sources:

- `MemoryFolder`: in memory, the same for every project; starts with whatever
  the plugin puts in (`MemoryFolder::with_files(folder, embedded)`), changes
  through `write`, `create_dir_all` and `delete`, reports each change itself;
  gone at exit.
- `CacheFolder`: kept per project in `<project>/.pulsar/plugins/<id>/` (derived
  data version control ignores, like the rest of `.pulsar/`), written through
  the project's own provider (so a remote project keeps it too); its writes
  take the project and report themselves. What a plugin writes at runtime and
  wants next session goes here.

**A source never blocks.** Every `FolderSource` method answers from what the
source already holds: the VFS calls it from any thread, the UI's included. A
slow fetch (a download, a generator) runs on the plugin's own task and
announces what it produced through `PluginFolder::changed`. The VFS holds none
of its locks while it calls a source (the active layer is cloned out of its
lock; the project table is released before the folders are asked).

**A plugin folder is the plugin's content, not the project's.** A user who
wants to own or change one of its files copies it into the project (copying
out of a plugin folder is reading it).

```rust
fn open(folder: engine_fs::PluginFolder) -> std::sync::Arc<dyn engine_fs::FolderSource> {
    let files = std::sync::Arc::new(engine_fs::MemoryFolder::with_files(
        folder,
        engine_fs::embedded_files!("content": "traits/light_source.trait.json"),
    ));
    FILES.set(files.clone()).ok(); // to write into it later: FILES.get().unwrap().write(..)
    files
}
inventory::submit! {
    engine_fs::FileProvider {
        origin: pulsar_plugins::origin!(),
        open,
        in_game: engine_fs::InGame::Snapshot,
    }
}
```

**Nobody else writes there.** `MountedFs` is the layer every VFS call goes
through: paths under `plugins/` are answered by the owners' sources,
everything else goes to the active provider, so the folders look the same over
a local, remote or P2P project. **Writing, creating, appending, deleting or
renaming** anything under `plugins/` through the VFS fails with
`engine_fs::ReadOnlyMount { mount, path }` inside the `anyhow::Error`
(`virtual_fs::is_read_only(&error)`), whoever calls it: the editor, another
plugin, a script. Only the owner's capability changes a folder, never a name a
caller types. A project is mounted with `virtual_fs::mount_project(root)`:
`engine_state::set_project_path` (the editor), `open_project_file_index` (the
loading screen indexes the project before the editor publishes it), and the
trait index's `load`/`rebuild`/`live` (so a game's runtime and tests get them
too). A root and its canonical form (verbatim `\\?\` on Windows) are the same
project.
`virtual_fs::mount_of(path)` names the folder a path is in (the file drawer's
read-only state).

An on-disk `plugins/` folder in a project is shadowed by the virtual one and
reported (`virtual_fs::mount_problems(root)`): logged when the project is
mounted, and shown as a banner above the file drawer's files.

**Packaging.** A shipped game sees the same files without depending on where
the editor's plugin got them (a download, a generator). The packager writes a
snapshot of every plugin folder whose provider says `InGame::Snapshot` (the
default) into the package (`virtual_fs::plugin_snapshot(project)`, at
`plugins/<visible name>/...`, after activating the project's plugin list), and a packaged
game serves each such folder from it, read-only, without calling the plugin
(`virtual_fs::serve_packaged_folders(content_root)`, which `pulsar_content::ContentRoot::install`
calls). Snapshot reads use the package's Content root even when standalone
startup points the engine project path at an extracted asset cache. A package
made before the rename, holding `plugins/<id>/`, is still read. A plugin that
builds its folder in the game too says `InGame::Live`
(the engine's own folder does: its traits are embedded in every binary).

The capability prevents accidental writes; it is no sandbox: a native plugin
runs in-process.

During package cooking, registered file-type handlers return `CookOutput`:
package-ready files plus the asset paths referenced directly by that asset.
The packager follows those edges with an iterative queue until it reaches the
full reachable set. Visited asset ids deduplicate shared references and stop
cycles; there is no configured depth limit. Folder-based assets are resolved
and copied as a unit. For example, native mesh handlers expose assigned
materials and material graph handlers expose sampled textures, so those
references are cooked transitively as well.

How others do it: Unreal stacks `IPlatformFile` layers (the pak layer over the
physical one) and registers a mount point per plugin's content
(`FPackageName::RegisterMountPoint`), opt-in through the plugin's
`CanContainContent`; Unity shows packages under `Packages/<name>` and refuses
edits to immutable ones. Ours is Unreal's opt-in mount points over whichever
provider is active, with the plugin, not a directory, as the source of its
folder. Cost: a lookup over the mounted project roots per call (usually one).

## The rule: no `std::fs`

The root `clippy.toml` lists `std::fs`'s functions, `File::open`/`create`,
`OpenOptions::open`, the disk-asking `Path` methods (`exists`, `is_file`,
`is_dir`, `metadata`, `read_dir`, `canonicalize`, ...), the same functions of
`tokio::fs`, and `memmap2`'s file mappings as `disallowed-methods`. CI denies
the lint for every library and binary of the workspace, whether or not a crate
inherits `[workspace.lints]`. Tests (`#[cfg(test)]` modules included), benches and
examples may use the disk: CI lints them with that one lint allowed.

Code that must touch the real disk says `#[allow(clippy::disallowed_methods)]`
and its file is listed with the reason in `architecture/std-fs-allowed.txt`, which
only shrinks: the local provider, build scripts, and tools that work on the
real machine (the packager's output, the native-library loader, the engine's own
install). Clippy cannot see that somebody lifted the ban, so
`tools/repo_check` (`cargo repo-check fs`, run by `just arch`
and CI's "layer gate" job; Helio runs its `check_fs.py`, with the same rules) reads the sources. It fails on an attribute that lifts
it in a file not listed (`allow`, `expect` or `warn` of the lint, of `clippy::all`,
`clippy::style` or `warnings`), on a listed file that no longer does, on a
`clippy.toml` that shadows the root one outside the trees of `[fs]` in
`architecture/layers.toml`, and on a method missing from the root one. Code
that allows a whole group for another reason (generated scripts) puts the ban
back with `#[deny(clippy::disallowed_methods)]`.

Helio has the same ban, its own list and the same gate; its host gives it bytes
or readers.

### The UI framework

`crates/ui` (`wgpui`, `wgpui-base`, `wgpui-component`) is outside the rule. It is a
general UI framework in its own repositories, below the engine: it cannot depend
on `engine_fs`, and what it opens itself belongs to the machine (theme files and
state, the editor's per-user settings, a dictionary, the single-instance lock).
What matters is that a project's file never reaches it as a path, because it
would open the path on the local disk. So the root `clippy.toml` bans its
functions that take one (`gpui::Resource::Path`, `Svg::external_path`,
`CodeEditor::load_file` and `save`, `UiParser::parse_file` and `parse_document`):
read the bytes through `virtual_fs` and give it an `Image` or the text (the widget
editor's `ProjectImage` is an example). One way round is left that clippy cannot
name: `img()` also converts a `Path` or `PathBuf`. Do not pass it one.

Files that belong to the **machine**, not a project (the user's config and
credentials, the editor's logs, the Downloads folder, profiling databases,
libgit2's checkout), go through `engine_fs::LocalFsProvider` by name: the
physical layer, explicitly, so a remote or P2P project's provider never
captures them (Unreal's split between the pak-aware file API and the
platform's physical file for saved config and logs).

## Editor path picker

`ui_common::file_picker::pick(title, options, cx).await` returns the selected
paths or `None` on cancellation. Open the picker on the UI thread, then await
the returned future in the caller's UI continuation. The File Manager uses its
existing window, contents pane, sorting and view modes in a read-only picking
mode. The picker sidebar groups bookmarks, locations, volumes and recent
folders. Bookmarks are saved in File Manager preferences and the recent list
lasts for the editor session. A sandboxed picker shows the project root and
shortcuts within the sandbox. `engine_fs::picker` owns scoped listing and
selection validation.

- `Scope::Sandboxed(root)` browses the active project filesystem within the
  supplied root, including virtual mounts. Local paths are checked against
  the canonical root before navigation and again before confirmation.
- `Scope::Unsandboxed` browses the machine through `LocalFsProvider`. Use it
  for sources such as external imports and machine-local tools.
- `Selection::files(["png", "jpg"])` accepts either extension, ignoring case.
  `Selection::Files(Vec::new())` accepts all files. Use `Selection::Folders`
  for folder selection, or `Selection::FilesAndFolders` for either.
  Nonmatching entries stay visible and dimmed. Double-click a folder to
  browse into it. Set `Options::multiple` to enable Ctrl/Cmd and Shift selection.

The editor installs this window for GPUI's existing `prompt_for_paths` calls.
Use the typed entry point when the caller supplies a sandbox or file filters.

## FsEvent

File changes the editor makes are broadcast through `tokio::sync::broadcast`:

```rust
pub struct FsEvent { pub path: PathBuf, pub kind: FsChangeKind, pub source: FsEventSource }
engine_fs::subscribe() -> broadcast::Receiver<FsEvent>;
engine_fs::events::emit(path, kind) / emit_remote(path, kind) / emit_move(from, to, source)
```

## The project file index

For local projects, `engine_fs::open_project_file_index(project_root)` returns
the process-shared disposable SQLite `ProjectFileIndex` at
`.pulsar/cache/files.db`; the loading splash populates and reconciles it from
`virtual_fs::manifest` (mounts included). It stores project-relative path, name,
extension, registered file type, directory flag, size and modified time. The
file type comes from `engine_fs::FileTypeClassifier` registrations (the editor's
file-type registry submits one, `plugin_manager`; without it files are indexed
with no type). Query with `FileIndexQuery`. `record_asset_id` and
`paths_for_asset_id` store plugin-defined stable ids (`.pulsar/asset_ids.json` is
the durable manifest). Runtime component crates resolve asset GUIDs through it
(one resolver for packaged games is Pulsar-Native#1601). A manifest entry for a
file the index does not list (one under `target/`, which the manifest skips) is
not restored on open, since `asset_ids.path` references `files.path`. A failed
open is remembered for 30 s, so the callers that ask from render paths do not
each rescan the project every frame.

Opening the index starts the project's watcher (`engine_fs::watchers`), which
keeps it current when files change outside the engine and publishes an
`AssetUpdated` for each changed file a plugin names a kind for
(`engine_fs::AssetChangeKind`: the animation plugin's animation files, the
materials plugin's images and materials).

The watcher keeps asset ids across changes made outside the engine (added 2026-12-25, not yet verified by a run):

- A removal, or the old name of a rename, is held for 500 ms (`REMOVAL_GRACE`) before the ids are dropped. A new
  name in the same folder joins it into one move (Windows reports a rename as two events), and so does a creation
  in another folder whose size and time of writing match what the index recorded
  (`ProjectFileIndex::holds_same_content`; a moved folder needs every indexed file below it to match): one of the
  same file name, or, for a move that also renamed, the only held removal of the same extension that matches.
- A save that renames the original to a backup and writes it anew, or renames a temporary file over an asset,
  leaves the ids where they are.

`plugins/**/examples` is a plugin's sample tree (shown read-only below the project), not project content:
`engine_fs::is_plugin_examples_path` keeps it out of the import scan (`asset_import::scan`; also not yet verified
by a run).

## What moved out (p21)

`engine_fs`'s `editor` feature is gone, and with it every GPUI path from the
game library (`cargo tree -p pulsar_game -e normal -i gpui-ce` is empty):
`EngineFs`, `ProjectScanner`, `AssetOperations`, `templates`, `AssetIndex`,
`UserTypeRegistry` and the second watcher had no live caller and were deleted;
the thumbnail service is `ui_common::thumbnails`, the chat's file tools
`agent_chat_tools::fs_tools`. Traits, the trait index and roles are
`pulsar_traits`' ([TRAITS.md](TRAITS.md)).
