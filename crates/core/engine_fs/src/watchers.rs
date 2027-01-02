//! The local project watcher: keeps the persistent file index current when
//! files change outside the engine (version control, another program) and
//! publishes the asset updates plugins ask for ([`AssetChangeKind`]).

mod files;
pub use files::{
    watch_file, watch_file_boxed, watch_folder, watch_folder_boxed, FileWatch, Touched, WatchFile,
    WatchFolder,
};

use anyhow::Result;
use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::file_index::ProjectFileIndex;

/// How long a removal, or the old name of a rename, waits for what completes it:
/// the new name (a later burst on Windows, and in another folder a plain
/// `Create`), or the move the engine itself
/// records after its rename has returned.
const REMOVAL_GRACE: Duration = Duration::from_millis(500);

/// With more paths than this held, a move that also renamed is not looked for:
/// that is a bulk change (a checkout), where every creation would be compared
/// with every removal.
const MAX_GUESSED: usize = 32;

/// The roots that a watcher serves.
type Roots = parking_lot::Mutex<HashSet<PathBuf>>;

static FILE_INDEX_WATCHERS: OnceLock<Roots> = OnceLock::new();

fn watched_roots() -> &'static Roots {
    FILE_INDEX_WATCHERS.get_or_init(Default::default)
}

/// Whether the watcher of `root` tells a subscriber of changes to `path`:
/// [`wanted`] drops the rest.
fn serves(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && (is_watched_output(root, path)
            || !crate::file_index::is_unindexed_path(root, path) && !is_engine_output(root, path))
}

/// Start the one local watcher of `project_root`, keeping its file index
/// current (the index opens it, once per project).
pub fn start_file_index_watcher(
    project_root: PathBuf,
    file_index: Arc<ProjectFileIndex>,
) -> Result<()> {
    let watched = watched_roots();
    {
        let mut watched = watched.lock();
        if watched.contains(&project_root) {
            return Ok(());
        }
        watched.insert(project_root.clone());
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let filter_root = project_root.clone();
    let mut watcher = match notify::recommended_watcher(move |res: Result<Event, _>| {
        if let Some(event) = res.ok().and_then(|event| wanted(&filter_root, event)) {
            let _ = tx.send(event);
        }
    }) {
        Ok(watcher) => watcher,
        Err(error) => {
            watched.lock().remove(&project_root);
            return Err(error.into());
        }
    };
    if let Err(error) = watcher.watch(&project_root, RecursiveMode::Recursive) {
        watched.lock().remove(&project_root);
        return Err(error.into());
    }

    let file_index_root = project_root.clone();
    let thread = editor_task_queue::spawn_service(
        editor_task_queue::ServiceDescription::new(
            format!("Project file index watcher: {}", project_root.display()),
            "fs",
            "Project File Index Watcher",
            editor_task_queue::ThreadRole::Service,
        )
        .owner("engine_fs")
        .no_heartbeat(),
        move |ctx| {
            let _watcher = watcher;
            let mut changes = files::Pending::default();
            let mut removals = Removals::default();
            loop {
                ctx.set_idle(true);
                let Some(events) = changes.receive(&rx, removals.due()) else {
                    return;
                };
                ctx.set_idle(false);
                changes.note(&events);
                ctx.set_phase("Reloading watched files");
                changes.flush();
                // Watched output is for its subscribers, not for the index.
                let events = without_watched_output(&file_index_root, events);
                let now = Instant::now();
                let mut ops = coalesce(removals.join(events, now, |from, to| {
                    file_index.holds_same_content(from, to)
                }));
                ops.extend(removals.expired(now));
                if !ops.is_empty() {
                    ctx.set_phase("Applying file changes");
                    apply_events(&file_index, ops);
                    // A change made outside the editor is on the event bus
                    // for nobody; what is derived from the project reads this.
                    crate::events::note_disk_change();
                }
                ctx.heartbeat();
            }
        },
    );
    if let Err(error) = thread {
        watched.lock().remove(&project_root);
        return Err(error.into());
    }
    Ok(())
}

/// The event as the watcher takes it: without the paths the index does not hold, and `None` when it
/// tells of no change.
fn wanted(project_root: &Path, mut event: Event) -> Option<Event> {
    // Linux also reports a file that is opened, read or closed. The watcher reads each file it
    // refreshes, so it would answer its own reads, and one after a save in the same burst would
    // take the save's place in `coalesce`.
    if matches!(event.kind, EventKind::Access(_)) {
        return None;
    }
    // A build writes tens of thousands of files under `target/`; none of
    // them is indexed, so drop them here rather than queue them.
    event.paths.retain(|path| {
        is_watched_output(project_root, path)
            || !crate::file_index::is_unindexed_path(project_root, path)
                && !is_engine_output(project_root, path)
    });
    (!event.paths.is_empty()).then_some(event)
}

/// Build output a reader subscribes to ([`watch_file`]) though the index
/// does not hold it: the compiled class modules (`pulsar_class::modules`),
/// which another program may rewrite. A few small files, unlike the rest of
/// `target/`.
const WATCHED_OUTPUT: &[&str] = &["target", "pulsar", "scripts"];

fn is_watched_output(project_root: &Path, path: &Path) -> bool {
    path.strip_prefix(project_root).is_ok_and(|relative| {
        let mut parts = relative.components().map(|part| part.as_os_str());
        WATCHED_OUTPUT
            .iter()
            .all(|folder| parts.next().is_some_and(|part| part == *folder))
    })
}

/// Folders below `.pulsar/` the engine rewrites as it runs. None holds anything
/// changed by another program, and the index's own database is in `cache`: a
/// watcher that wakes on them reacts to its own writes.
const ENGINE_OUTPUT: &[&str] = &["backups", "cache", "thumbnails", "profiling"];

fn is_engine_output(project_root: &Path, path: &Path) -> bool {
    path.strip_prefix(project_root).is_ok_and(|relative| {
        let mut parts = relative.components().map(|part| part.as_os_str());
        parts.next().is_some_and(|first| first == ".pulsar")
            && parts
                .next()
                .is_some_and(|second| ENGINE_OUTPUT.iter().any(|folder| second == *folder))
    })
}

fn without_watched_output(project_root: &Path, mut events: Vec<Event>) -> Vec<Event> {
    events.retain_mut(|event| {
        event
            .paths
            .retain(|path| !is_watched_output(project_root, path));
        !event.paths.is_empty()
    });
    events
}

/// One change the watcher applies to the index.
#[derive(Debug, PartialEq, Eq)]
enum IndexOp {
    Move(PathBuf, PathBuf),
    Remove(PathBuf),
    /// Created or modified: refresh, and publish the asset update.
    Changed(PathBuf),
    /// Anything else notify reports: refresh only.
    Refresh(PathBuf),
}

impl IndexOp {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Move(..) => None,
            Self::Remove(path) | Self::Changed(path) | Self::Refresh(path) => Some(path),
        }
    }
}

/// How a held path left, which says what can complete it.
#[derive(Clone, Copy)]
enum Left {
    /// A removal: a creation in another folder can be its new place.
    Removed,
    /// The old name of a rename, with the number Linux gives both ends.
    Renamed(Option<usize>),
    /// One end of a macOS rename, which says nothing of the other.
    Unpaired,
}

/// Removals and old names of renames held back for [`REMOVAL_GRACE`]. Removing
/// a path drops its stable asset id for good, and Windows reports a rename as two
/// events (`From`, then `To`) that only together say where the id goes, and a
/// move to another folder as a removal and a creation (Pulsar-Native#2674).
#[derive(Default)]
struct Removals {
    /// The path, how it left, and when it is due.
    held: Vec<(PathBuf, Left, Instant)>,
    /// The rename joined last, which Linux then reports once more as `Both`.
    joined: Option<(PathBuf, PathBuf)>,
}

impl Removals {
    /// The events to apply now: removals are held, a `To` joins the `From` of
    /// its folder into one `Both`, and so does a creation
    /// that [`Self::moved_from`] pairs with a removal.
    fn join(
        &mut self,
        events: Vec<Event>,
        now: Instant,
        moved: impl Fn(&Path, &Path) -> bool,
    ) -> Vec<Event> {
        let mut out = Vec::with_capacity(events.len());
        // What this burst takes away, wherever in it that is said.
        let leaving: Vec<PathBuf> = events
            .iter()
            .filter(|event| {
                matches!(
                    event.kind,
                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                )
            })
            .filter_map(|event| event.paths.first().cloned())
            .collect();
        for mut event in events {
            match event.kind {
                EventKind::Remove(_) => self.hold(event.paths, Left::Removed, now),
                EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                    let tracker = event.tracker();
                    self.hold(event.paths, Left::Renamed(tracker), now);
                }
                // macOS names either end of a rename this way.
                EventKind::Modify(ModifyKind::Name(RenameMode::Any))
                    if !event
                        .paths
                        .iter()
                        .any(|path| crate::virtual_fs::exists(path).unwrap_or(false)) =>
                {
                    self.hold(event.paths, Left::Unpaired, now);
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                    // Linux's numbers tell a rename from a file moved out
                    // of the project and another moved in.
                    let tracker = event.tracker();
                    let from = event.paths.first().and_then(|to| {
                        self.held.iter().rposition(|(path, left, _)| {
                            matches!(left, Left::Renamed(number) if *number == tracker)
                                && path.parent() == to.parent()
                        })
                    });
                    if let Some(at) = from {
                        let (from, ..) = self.held.remove(at);
                        self.joined = Some((from.clone(), event.paths[0].clone()));
                        event.kind = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
                        event.paths.insert(0, from);
                    }
                    out.push(event);
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if event.paths.len() >= 2 => {
                    let pair = (event.paths[0].clone(), event.paths[1].clone());
                    self.held.retain(|(path, ..)| *path != pair.0);
                    if self.joined.take() != Some(pair) {
                        out.push(event);
                    }
                }
                EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::Any)) => {
                    let from = event
                        .paths
                        .first()
                        .and_then(|to| self.moved_from(to, &moved));
                    if let Some(at) = from {
                        let (from, ..) = self.held.remove(at);
                        event.kind = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
                        event.paths.insert(0, from);
                    }
                    out.push(event);
                }
                // Windows reports the folder a file left as modified, and
                // refreshing that folder now would drop the held file's ids.
                EventKind::Modify(_) => {
                    event.paths.retain(|folder| {
                        !self
                            .held
                            .iter()
                            .map(|(path, ..)| path)
                            .chain(&leaving)
                            .any(|path| path != folder && path.starts_with(folder))
                    });
                    if !event.paths.is_empty() {
                        out.push(event);
                    }
                }
                _ => out.push(event),
            }
        }
        out
    }

    /// The held path that the creation of `to` completes: a removal in another
    /// folder (or an end of a macOS rename) whose content `moved` finds at
    /// `to`, of the same file name, or, for a move that also renamed, of the
    /// same extension. Two such are not told apart, so neither is taken.
    fn moved_from(&self, to: &Path, moved: &impl Fn(&Path, &Path) -> bool) -> Option<usize> {
        let may = |path: &Path, left: Left| match left {
            Left::Removed => path.parent() != to.parent(),
            Left::Unpaired => path != to,
            Left::Renamed(_) => false,
        };
        self.only(|path, left| {
            may(path, left) && path.file_name() == to.file_name() && moved(path, to)
        })
        .or_else(|| {
            if self.held.len() > MAX_GUESSED {
                return None;
            }
            self.only(|path, left| {
                may(path, left) && path.extension() == to.extension() && moved(path, to)
            })
        })
    }

    /// Where the one held path that `is` what is asked for stands.
    fn only(&self, mut is: impl FnMut(&Path, Left) -> bool) -> Option<usize> {
        let mut found = self
            .held
            .iter()
            .enumerate()
            .filter(|(_, (path, left, _))| is(path, *left));
        let (at, _) = found.next()?;
        found.next().is_none().then_some(at)
    }

    fn hold(&mut self, paths: Vec<PathBuf>, left: Left, now: Instant) {
        let due = now + REMOVAL_GRACE;
        self.held
            .extend(paths.into_iter().map(|path| (path, left, due)));
    }

    fn due(&self) -> Option<Instant> {
        self.held.iter().map(|(.., due)| *due).min()
    }

    /// What waited long enough. Refreshed rather than removed: a path that has a
    /// file again (a save that replaced it) keeps its ids.
    fn expired(&mut self, now: Instant) -> Vec<IndexOp> {
        let mut ops = Vec::new();
        self.held.retain(|(path, _, due)| {
            if *due > now {
                return true;
            }
            ops.push(IndexOp::Refresh(path.clone()));
            false
        });
        ops
    }
}

/// The burst's events as index operations, each path once: its last
/// operation wins. A move is a barrier (operations are not merged across
/// it), so a rename between two writes keeps its order.
fn coalesce(events: Vec<Event>) -> Vec<IndexOp> {
    let mut ops = Vec::new();
    for event in events {
        if matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Name(RenameMode::Both))
        ) && event.paths.len() >= 2
        {
            let mut paths = event.paths.into_iter();
            if let (Some(from), Some(to)) = (paths.next(), paths.next()) {
                ops.push(IndexOp::Move(from, to));
            }
            continue;
        }
        for path in event.paths {
            ops.push(match event.kind {
                EventKind::Remove(_) => IndexOp::Remove(path),
                EventKind::Create(_) | EventKind::Modify(_) => IndexOp::Changed(path),
                _ => IndexOp::Refresh(path),
            });
        }
    }
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut kept = Vec::with_capacity(ops.len());
    for op in ops.into_iter().rev() {
        match op.path() {
            None => seen.clear(),
            Some(path) if !seen.insert(path.to_path_buf()) => continue,
            Some(_) => {}
        }
        kept.push(op);
    }
    kept.reverse();
    kept
}

fn apply_events(file_index: &ProjectFileIndex, ops: Vec<IndexOp>) {
    for op in ops {
        match op {
            IndexOp::Move(from, to) => apply_move(file_index, &from, &to),
            IndexOp::Remove(path) => {
                if let Err(error) = file_index.remove_path(&path) {
                    tracing::warn!(%error, path = %path.display(), "Could not update project file index from filesystem event");
                }
            }
            IndexOp::Changed(path) => {
                // Written and then renamed or removed within the burst: the
                // event that says so decides what happens to its ids.
                if !crate::virtual_fs::exists(&path).unwrap_or(true) {
                    continue;
                }
                if let Err(error) = file_index.refresh_if_there(&path) {
                    tracing::warn!(%error, path = %path.display(), "Could not update project file index from filesystem event");
                }
                publish_asset_update(&path);
            }
            IndexOp::Refresh(path) => {
                if let Err(error) = file_index.refresh_path(&path) {
                    tracing::warn!(%error, path = %path.display(), "Could not update project file index from filesystem event");
                }
            }
        }
    }
}

/// A rename on disk, which the engine may have recorded already (its own
/// renames call `move_path`), or which may be one step of a save.
fn apply_move(file_index: &ProjectFileIndex, from: &Path, to: &Path) {
    let case_only = from
        .to_string_lossy()
        .eq_ignore_ascii_case(&to.to_string_lossy());
    // A file at the old name again (the original renamed to a backup, then
    // written anew): the ids stay where they are.
    if !case_only && crate::virtual_fs::exists(from).unwrap_or(false) {
        if let Err(error) = file_index.refresh_if_there(from) {
            tracing::warn!(%error, path = %from.display(), "Could not update project file index from filesystem event");
        }
    } else {
        // It can be moved back at any time until the index is locked.
        let moved = if case_only {
            file_index.move_path(from, to)
        } else {
            file_index.follow_move(from, to)
        };
        if let Err(error) = moved {
            tracing::warn!(%error, from = %from.display(), to = %to.display(), "Could not preserve file-index IDs across external rename");
        }
    }
    // Refreshing a path with nothing at it drops its ids. A file renamed again
    // within the burst takes them on with the next move; one removed again is
    // held like any removal.
    if crate::virtual_fs::exists(to).unwrap_or(false) {
        if let Err(error) = file_index.refresh_if_there(to) {
            tracing::warn!(%error, path = %to.display(), "Could not update project file index from filesystem event");
        }
    }
    publish_asset_update(to);
}

/// What kind of asset update a changed file is, for the plugins whose files
/// reload when they change on disk (an image, a material, an animation): the
/// file index watcher publishes an `AssetUpdated` (`pulsar_events`)
/// of the first kind a registration names. A kind that publishes its own
/// updates when it writes (a re-imported mesh, a saved class) registers none,
/// so nothing reloads twice.
pub struct AssetChangeKind {
    pub origin: &'static str,
    /// Stable within its plugin (`"animation.files"`).
    pub id: &'static str,
    pub kind_of: fn(&Path) -> Option<ui_types_common::AssetKind>,
}

impl pulsar_plugins::Contribution for AssetChangeKind {
    const CATEGORY: &'static str = "fs.asset_changes";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_owned()
    }
}

pulsar_plugins::registration!(AssetChangeKind);

/// Publish the asset update a file changed on disk is, if a plugin names one.
fn publish_asset_update(path: &Path) {
    if let Some(kind) = registered_kind(path) {
        publish(kind, path);
    }
}

fn registered_kind(path: &Path) -> Option<ui_types_common::AssetKind> {
    pulsar_plugins::registered::<AssetChangeKind>().find_map(|change| (change.kind_of)(path))
}

fn publish(kind: ui_types_common::AssetKind, path: &Path) {
    if crate::virtual_fs::is_file(path) {
        for publisher in ui_types_common::inventory::iter::<ui_types_common::AssetPublisher> {
            (publisher.0)(kind.clone(), path);
        }
    }
}

/// Files a session's sync put in place under `project_root`: what names them
/// may have been applied before they arrived, and have remembered that they
/// were missing. An open index lists them and their ids now, and each asset
/// is published as updated, so that it is loaded (again).
///
/// Unlike [`publish_asset_update`] this covers the kinds whose writer publishes
/// for itself (an imported mesh): here that was on another machine.
pub(crate) fn adopt_synced_files(project_root: &Path, files: &[PathBuf]) {
    use ui_types_common::AssetKind;
    if files.is_empty() {
        return;
    }
    // Before the updates: whoever hears one resolves ids.
    if let Some(index) = crate::project_file_index_for_path(project_root) {
        index.adopt_synced(files);
    }
    for path in files {
        let by_extension = || {
            let extension = path.extension()?.to_str()?;
            let kind = AssetKind::from_extension(extension);
            // Data says nothing of what reads it, and a class update names
            // the class's folder, not a file.
            (!matches!(
                kind,
                AssetKind::Unknown | AssetKind::Data | AssetKind::Blueprint
            ))
            .then_some(kind)
        };
        if let Some(kind) = registered_kind(path).or_else(by_extension) {
            publish(kind, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind};

    fn event(kind: EventKind, paths: &[&str]) -> Event {
        let mut event = Event::new(kind);
        event.paths = paths.iter().map(PathBuf::from).collect();
        event
    }

    #[test]
    fn build_output_is_never_indexed() {
        let root = Path::new("/project");
        for path in [
            "/project/target/debug/deps/libfoo.rlib",
            "/project/target",
            "/project/scripts/target/debug/x",
            "/project/.git/index",
            "/project/node_modules/a/b.js",
        ] {
            assert!(
                crate::file_index::is_unindexed_path(root, Path::new(path)),
                "{path}"
            );
        }
        for path in [
            "/project/src/main.rs",
            "/project/Content/targets.png",
            "/elsewhere/target/x",
        ] {
            assert!(
                !crate::file_index::is_unindexed_path(root, Path::new(path)),
                "{path}"
            );
        }
    }

    #[test]
    fn the_watcher_ignores_what_the_engine_itself_writes() {
        let root = Path::new("/project");
        for path in [
            "/project/.pulsar/cache",
            "/project/.pulsar/cache/files.db-wal",
            "/project/.pulsar/thumbnails/a.png",
            "/project/.pulsar/profiling/flamegraph/a.pprec",
        ] {
            assert!(is_engine_output(root, Path::new(path)), "{path}");
        }
        for path in [
            "/project/.pulsar/keybindings.json",
            "/project/.pulsar/project/streaming.toml",
            "/project/assets/cache/a.png",
        ] {
            assert!(!is_engine_output(root, Path::new(path)), "{path}");
        }
    }

    #[test]
    fn compiled_modules_reach_their_subscribers_and_not_the_index() {
        let root = Path::new("/project");
        let module = "/project/target/pulsar/scripts/a/module.json";
        let modified = EventKind::Modify(ModifyKind::Any);
        let taken = wanted(root, event(modified, &[module])).expect("watched");
        assert!(without_watched_output(root, vec![taken]).is_empty());
        let other = "/project/target/pulsar/other";
        assert!(wanted(root, event(modified, &[other])).is_none());
    }

    #[test]
    fn a_read_after_a_save_does_not_hide_the_save() {
        let root = Path::new("/p");
        let burst = [
            EventKind::Modify(ModifyKind::Any),
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            EventKind::Access(AccessKind::Open(AccessMode::Any)),
        ];
        let taken = burst
            .into_iter()
            .filter_map(|kind| wanted(root, event(kind, &["/p/a"])))
            .collect();
        assert_eq!(
            coalesce(taken),
            vec![IndexOp::Changed(PathBuf::from("/p/a"))]
        );
    }

    #[test]
    fn a_burst_applies_each_path_once_with_its_last_change() {
        let ops = coalesce(vec![
            event(EventKind::Create(CreateKind::File), &["/p/a"]),
            event(EventKind::Modify(ModifyKind::Any), &["/p/a"]),
            event(EventKind::Modify(ModifyKind::Any), &["/p/b"]),
            event(EventKind::Remove(RemoveKind::File), &["/p/a"]),
            event(EventKind::Modify(ModifyKind::Any), &["/p/b"]),
        ]);
        assert_eq!(
            ops,
            vec![
                IndexOp::Remove(PathBuf::from("/p/a")),
                IndexOp::Changed(PathBuf::from("/p/b")),
            ]
        );
    }

    fn rename(mode: RenameMode, paths: &[&str]) -> Event {
        event(EventKind::Modify(ModifyKind::Name(mode)), paths)
    }

    #[test]
    fn the_two_ends_of_a_rename_are_one_move_even_in_separate_bursts() {
        let mut removals = Removals::default();
        let now = Instant::now();
        assert!(removals
            .join(vec![rename(RenameMode::From, &["/p/a"])], now, |_, _| false)
            .is_empty());
        assert!(removals.expired(now).is_empty());
        let joined = removals.join(vec![rename(RenameMode::To, &["/p/b"])], now, |_, _| false);
        assert_eq!(
            coalesce(joined),
            vec![IndexOp::Move(PathBuf::from("/p/a"), PathBuf::from("/p/b"))]
        );
        // Linux's third event for the same rename.
        assert!(removals
            .join(
                vec![rename(RenameMode::Both, &["/p/a", "/p/b"])],
                now,
                |_, _| false
            )
            .is_empty());
        assert_eq!(removals.due(), None);
    }

    #[test]
    fn a_removal_without_a_new_name_applies_after_the_grace() {
        let mut removals = Removals::default();
        let now = Instant::now();
        let burst = vec![
            rename(RenameMode::From, &["/p/a"]),
            event(EventKind::Remove(RemoveKind::File), &["/p/b"]),
            // Another folder: not the new name of `a`.
            rename(RenameMode::To, &["/p/sub/c"]),
        ];
        assert_eq!(
            coalesce(removals.join(burst, now, |_, _| false)),
            vec![IndexOp::Changed(PathBuf::from("/p/sub/c"))]
        );
        assert_eq!(removals.due(), Some(now + REMOVAL_GRACE));
        assert_eq!(
            removals.expired(now + REMOVAL_GRACE),
            vec![
                IndexOp::Refresh(PathBuf::from("/p/a")),
                IndexOp::Refresh(PathBuf::from("/p/b")),
            ]
        );
        assert_eq!(removals.due(), None);
    }

    #[test]
    fn a_removal_and_a_creation_of_the_same_file_elsewhere_are_one_move() {
        let mut removals = Removals::default();
        let now = Instant::now();
        let burst = vec![
            event(EventKind::Remove(RemoveKind::Any), &["/p/a/x"]),
            event(EventKind::Modify(ModifyKind::Any), &["/p/a"]),
            event(EventKind::Create(CreateKind::Any), &["/p/b/x"]),
        ];
        assert_eq!(
            coalesce(removals.join(burst, now, |_, _| true)),
            vec![IndexOp::Move(
                PathBuf::from("/p/a/x"),
                PathBuf::from("/p/b/x")
            )]
        );
        assert_eq!(removals.due(), None);
    }

    #[test]
    fn a_move_to_another_folder_that_also_renames_is_one_move() {
        let mut removals = Removals::default();
        let burst = vec![
            event(EventKind::Remove(RemoveKind::Any), &["/p/a/x.ext"]),
            event(EventKind::Create(CreateKind::Any), &["/p/b/y.ext"]),
        ];
        assert_eq!(
            coalesce(removals.join(burst, Instant::now(), |_, _| true)),
            vec![IndexOp::Move(
                PathBuf::from("/p/a/x.ext"),
                PathBuf::from("/p/b/y.ext")
            )]
        );
        assert_eq!(removals.due(), None);
    }

    #[test]
    fn a_renamed_move_that_two_removals_could_be_is_not_guessed() {
        let mut removals = Removals::default();
        let burst = vec![
            event(EventKind::Remove(RemoveKind::Any), &["/p/a/x.ext"]),
            event(EventKind::Remove(RemoveKind::Any), &["/p/a/z.ext"]),
            event(EventKind::Create(CreateKind::Any), &["/p/b/y.ext"]),
        ];
        assert_eq!(
            coalesce(removals.join(burst, Instant::now(), |_, _| true)),
            vec![IndexOp::Changed(PathBuf::from("/p/b/y.ext"))]
        );
        assert_eq!(removals.held.len(), 2);
    }

    #[test]
    fn linux_ends_of_different_renames_are_not_joined() {
        let mut removals = Removals::default();
        let out = removals.join(
            vec![
                rename(RenameMode::From, &["/p/a"]).set_tracker(1),
                // Another file, moved in from outside the project.
                rename(RenameMode::To, &["/p/b"]).set_tracker(2),
            ],
            Instant::now(),
            |_, _| false,
        );
        assert_eq!(coalesce(out), vec![IndexOp::Changed(PathBuf::from("/p/b"))]);
        assert_eq!(removals.held.len(), 1);
    }

    #[test]
    fn two_removals_of_the_same_name_are_not_guessed_between() {
        let mut removals = Removals::default();
        let burst = vec![
            event(EventKind::Remove(RemoveKind::Any), &["/p/a/x"]),
            event(EventKind::Remove(RemoveKind::Any), &["/p/c/x"]),
            event(EventKind::Create(CreateKind::Any), &["/p/b/x"]),
        ];
        assert_eq!(
            coalesce(removals.join(burst, Instant::now(), |_, _| true)),
            vec![IndexOp::Changed(PathBuf::from("/p/b/x"))]
        );
        assert_eq!(removals.held.len(), 2);
    }

    #[test]
    fn a_folder_change_before_a_rename_in_it_is_not_refreshed() {
        let mut removals = Removals::default();
        let burst = vec![
            event(EventKind::Modify(ModifyKind::Any), &["/p/d"]),
            rename(RenameMode::From, &["/p/d/a"]),
            rename(RenameMode::To, &["/p/d/b"]),
        ];
        assert_eq!(
            coalesce(removals.join(burst, Instant::now(), |_, _| false)),
            vec![IndexOp::Move(
                PathBuf::from("/p/d/a"),
                PathBuf::from("/p/d/b")
            )]
        );
    }

    /// macOS reports a rename as the same event for both names.
    #[test]
    fn a_rename_with_unnamed_ends_is_one_move() {
        let directory = tempfile::tempdir().unwrap();
        let (from, to) = (directory.path().join("a"), directory.path().join("b"));
        std::fs::write(&to, b"asset").unwrap();
        let end = |path: &Path| {
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any)))
                .add_path(path.to_path_buf())
        };
        let mut removals = Removals::default();
        let out = removals.join(vec![end(&from), end(&to)], Instant::now(), |_, _| true);
        assert_eq!(coalesce(out), vec![IndexOp::Move(from, to)]);
        assert_eq!(removals.due(), None);
    }

    #[test]
    fn a_write_before_a_rename_keeps_the_asset_id() {
        renamed_on_disk_keeps_its_asset_id("b.ext", |from, to| {
            vec![IndexOp::Changed(from.clone()), IndexOp::Move(from, to)]
        });
    }

    #[test]
    fn a_rename_of_only_the_case_keeps_the_asset_id() {
        renamed_on_disk_keeps_its_asset_id("A.ext", |from, to| vec![IndexOp::Move(from, to)]);
    }

    fn renamed_on_disk_keeps_its_asset_id(
        new_name: &str,
        ops: impl FnOnce(PathBuf, PathBuf) -> Vec<IndexOp>,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let root = crate::file_index::normalize_absolute_path(
            crate::virtual_fs::canonicalize(directory.path()).unwrap(),
        );
        let (from, to) = (root.join("a.ext"), root.join(new_name));
        std::fs::write(&from, b"asset").unwrap();
        let index = ProjectFileIndex::open(root).unwrap();
        let id = index.ensure_typed_asset_id("test", &from).unwrap();
        std::fs::rename(&from, &to).unwrap();

        apply_events(&index, ops(from, to.clone()));

        let paths = index.paths_for_asset_id(&id).unwrap();
        assert_eq!(paths, vec![to.clone()]);
        assert_eq!(index.ensure_typed_asset_id("test", &to).unwrap(), id);
    }

    /// The events this system's watcher sends for a rename of a real file keep
    /// its id, whether the engine records the same rename (`move_path`) after
    /// the watcher has applied it or before.
    #[test]
    fn a_renamed_file_keeps_its_asset_id() {
        keeps_its_asset_id("b.ext", false);
        keeps_its_asset_id("b.ext", true);
    }

    #[test]
    fn a_file_moved_to_another_folder_keeps_its_asset_id() {
        keeps_its_asset_id("sub/a.ext", false);
        keeps_its_asset_id("sub/a.ext", true);
    }

    #[test]
    fn a_file_moved_to_another_folder_and_renamed_keeps_its_asset_id() {
        keeps_its_asset_id("sub/b.ext", false);
        keeps_its_asset_id("sub/b.ext", true);
    }

    fn keeps_its_asset_id(new_name: &str, engine_first: bool) {
        let directory = tempfile::tempdir().unwrap();
        let root = crate::file_index::normalize_absolute_path(
            crate::virtual_fs::canonicalize(directory.path()).unwrap(),
        );
        let (from, to) = (root.join("a.ext"), root.join(new_name));
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&from, b"asset").unwrap();
        let index = ProjectFileIndex::open(root.clone()).unwrap();
        let id = index.ensure_typed_asset_id("test", &from).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let filter_root = root.clone();
        let mut watcher = notify::recommended_watcher(move |res: Result<Event, _>| {
            if let Some(event) = res.ok().and_then(|event| wanted(&filter_root, event)) {
                let _ = tx.send(event);
            }
        })
        .unwrap();
        watcher.watch(&root, RecursiveMode::Recursive).unwrap();
        std::fs::rename(&from, &to).unwrap();
        if engine_first {
            index.move_path(&from, &to).unwrap();
        }

        let mut removals = Removals::default();
        while let Ok(first) = rx.recv_timeout(Duration::from_secs(1)) {
            let events = std::iter::once(first).chain(rx.try_iter()).collect();
            let joined = removals.join(events, Instant::now(), |from, to| {
                index.holds_same_content(from, to)
            });
            apply_events(&index, coalesce(joined));
        }
        apply_events(&index, removals.expired(Instant::now() + REMOVAL_GRACE));
        if !engine_first {
            index.move_path(&from, &to).unwrap();
        }

        assert_eq!(index.paths_for_asset_id(&id).unwrap(), vec![to.clone()]);
        // And in the manifest, which a new index reads the ids from.
        assert_eq!(index.ensure_typed_asset_id("test", &to).unwrap(), id);
    }

    /// The whole watcher, on what the system reports: it differs on each one.
    #[test]
    fn changes_made_outside_the_editor_reach_the_index() {
        let directory = tempfile::tempdir().unwrap();
        let root = crate::file_index::normalize_absolute_path(
            crate::virtual_fs::canonicalize(directory.path()).unwrap(),
        );
        let [kept, renamed, deleted, made] =
            ["kept.ext", "renamed.ext", "deleted.ext", "made.ext"].map(|name| root.join(name));
        std::fs::write(&kept, b"first").unwrap();
        std::fs::write(&deleted, b"other").unwrap();
        let index = Arc::new(ProjectFileIndex::open(root.clone()).unwrap());
        let id = index.ensure_typed_asset_id("test", &kept).unwrap();
        let gone = index.ensure_typed_asset_id("test", &deleted).unwrap();
        start_file_index_watcher(root, Arc::clone(&index)).unwrap();
        let until = |what: &str, done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < end, "the watcher never saw {what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let is_at = |id: &str, path: &Path| index.paths_for_asset_id(id).unwrap() == [path];

        let (told, saves) = std::sync::mpsc::channel();
        let _watch = watch_file(kept.clone(), move || {
            let _ = told.send(());
        });
        std::fs::write(&kept, b"second").unwrap();
        saves
            .recv_timeout(Duration::from_secs(20))
            .expect("the watcher never saw a save");
        assert!(is_at(&id, &kept));

        std::fs::rename(&kept, &renamed).unwrap();
        until("a rename", &|| is_at(&id, &renamed));

        std::fs::remove_file(&deleted).unwrap();
        until("a deletion", &|| {
            index.paths_for_asset_id(&gone).unwrap().is_empty()
        });

        std::fs::write(&made, b"new").unwrap();
        let listed = || {
            let files = index.query(&crate::file_index::FileIndexQuery::default());
            files.unwrap().iter().any(|file| file.path == "made.ext")
        };
        until("a new file", &listed);
        assert!(is_at(&id, &renamed), "the rename lasts");
    }

    #[test]
    fn empty_files_are_not_taken_for_one_another() {
        let directory = tempfile::tempdir().unwrap();
        let root = crate::file_index::normalize_absolute_path(
            crate::virtual_fs::canonicalize(directory.path()).unwrap(),
        );
        let (old, new) = (root.join("a.ext"), root.join("b.ext"));
        std::fs::write(&old, b"").unwrap();
        let index = ProjectFileIndex::open(root).unwrap();
        index.ensure_typed_asset_id("test", &old).unwrap();
        std::fs::rename(&old, &new).unwrap();
        assert!(!index.holds_same_content(&old, &new));
    }

    /// Both renames are on disk before the first is applied.
    #[test]
    fn a_file_renamed_twice_in_one_burst_keeps_its_asset_id() {
        let directory = tempfile::tempdir().unwrap();
        let root = crate::file_index::normalize_absolute_path(
            crate::virtual_fs::canonicalize(directory.path()).unwrap(),
        );
        let [a, b, c] = ["a.ext", "b.ext", "c.ext"].map(|name| root.join(name));
        std::fs::write(&a, b"asset").unwrap();
        let index = ProjectFileIndex::open(root).unwrap();
        let id = index.ensure_typed_asset_id("test", &a).unwrap();
        std::fs::rename(&a, &c).unwrap();

        apply_events(
            &index,
            vec![IndexOp::Move(a, b.clone()), IndexOp::Move(b, c.clone())],
        );

        assert_eq!(index.paths_for_asset_id(&id).unwrap(), vec![c]);
    }

    #[test]
    fn a_rename_keeps_its_place_in_the_burst() {
        let ops = coalesce(vec![
            event(EventKind::Modify(ModifyKind::Any), &["/p/a"]),
            event(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &["/p/a", "/p/b"],
            ),
            event(EventKind::Modify(ModifyKind::Any), &["/p/a"]),
        ]);
        assert_eq!(
            ops,
            vec![
                IndexOp::Changed(PathBuf::from("/p/a")),
                IndexOp::Move(PathBuf::from("/p/a"), PathBuf::from("/p/b")),
                IndexOp::Changed(PathBuf::from("/p/a")),
            ]
        );
    }
}
