//! The document behind an editor: one asset file, its edit history and its
//! saved/unsaved state.
//!
//! Every view of the file (the panels of one editor, a second editor window)
//! shares one `Entity<Document<K, A>>`. It notifies only when the asset
//! changes, so panels can read it in `render` without rebuilding on unrelated
//! events.
//!
//! Editing is snapshot based: an edit records the fields it changed, and undo
//! and redo put them back. Consecutive edits that share a merge key (a slider
//! drag, typing in a field) collapse into one undo step.
//!
//! A file can also change under the editor (another program, a checkout, a
//! second editor). A document with nothing unsaved then reads it again. One
//! with unsaved changes is not written over: [`Document::save`] compares the
//! file with what was last read or written here, and when they differ it writes
//! nothing and asks ([`Document::changed_on_disk`]) until the person answers
//! with [`Document::keep_mine`], [`Document::load_theirs`] or
//! [`Document::cancel_save`]. It asks as soon as it sees the change, without
//! waiting for a save.
//!
//! A file that could not be read is read-only until [`Document::start_fresh`],
//! and one of a newer format ([`Kind::format`]) stays read-only.
//!
//! What differs between editors is in [`Kind`], which a plugin implements on a
//! marker type of its own, once for all its asset types.

use std::borrow::Cow;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui::*;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{DocumentId, SharedHistory, UndoEntry, UndoService};
use ui::collab::{share_model, Change, ModelShare, SharedModel};
use ui::confirm::{ConfirmHost, Confirmation};
use ui::input::InputState;
use ui_common::document_io;

/// A string an editor's document or toolbar shows, in the plugin's own words.
#[derive(Clone, Copy, Debug)]
pub enum Text<'a> {
    /// The name of a document that has no file.
    NewDocument,
    /// The name of an undo step, from the label handed to [`Document::edit`].
    Edit(&'static str),
    Save,
    SaveTip,
    RevertTip,
    Undo,
    UndoNamed(&'a str),
    Redo,
    RedoNamed(&'a str),
    StatusUnreadable,
    StatusSaveFailed,
    StatusUnsaved,
    StatusNotOnDisk,
    StatusReloaded,
    StatusSaved,
    BannerUnreadable(&'a str),
    StartOver,
    BannerSaveFailed(&'a str),
    /// The repairs made while loading.
    BannerRepaired(&'a str),
    Dismiss,
    /// A save found that the file no longer holds what was read or written
    /// here; also the reason such a save gives for writing nothing.
    BannerChangedOnDisk,
    /// Write this document over the other version.
    KeepMine,
    /// Take the other version, dropping the unsaved changes.
    LoadTheirs,
    /// Write nothing for now.
    CancelSave,
}

/// What an editor knows about its asset type `A`.
///
/// It is implemented on a marker type of the plugin, not on `A`, because `A`'s
/// own trait belongs to the plugin's runtime, which knows nothing of editors.
pub trait Kind<A>: 'static {
    /// What the log calls the editor.
    const LOG_NAME: &'static str;
    /// The label of the undo step that [`Document::start_fresh`] records.
    const START_OVER: &'static str;

    /// The fields of the file that replicate between people editing it.
    fn shared_fields() -> &'static [&'static str];
    /// A fresh asset, as the "new file" template creates one.
    fn new_default() -> A;
    /// Parse the file's text, with notes about anything repaired on the way.
    fn parse(text: &str) -> Result<(A, Vec<String>), String>;
    /// The file's text.
    fn to_text(asset: &A) -> String;
    fn text(text: Text<'_>) -> String;

    /// The asset as shared editing and the undo history see it.
    fn shared_value(asset: &A) -> Option<serde_json::Value> {
        serde_json::from_str(&Self::to_text(asset)).ok()
    }

    /// `current` with the changes that `value` describes.
    fn from_shared(_current: &A, value: serde_json::Value) -> Result<A, String> {
        Self::parse(&value.to_string()).map(|(asset, _)| asset)
    }

    /// Called after loading. `true` when it made a change that belongs on disk
    /// straight away (an id for a file that had none).
    fn stamp(_asset: &mut A) -> bool {
        false
    }

    /// The key of the file's format number and the format this build writes.
    /// A file of a newer format is never written over. `None` for a file that
    /// carries no format number.
    fn format() -> Option<(&'static str, u32)> {
        None
    }

    /// What the banner says of a file that a newer version wrote; `error` is
    /// why [`Self::parse`] refused it.
    fn newer_text(error: &str) -> String {
        Self::text(Text::BannerUnreadable(error))
    }

    /// A save of this editor's file reached the disk.
    fn saved(_cx: &mut App) {}
}

/// What `before` to `after` changed, as saved.
pub fn record<K: Kind<A>, A>(before: &A, after: &A) -> Change {
    let value = |asset: &A| -> serde_json::Value { K::shared_value(asset).unwrap_or_default() };
    Change::between(&value(before), &value(after))
}

/// Undo or redo `change` on the asset as it is now: fields others changed
/// since keep their values. `false` when the result isn't a usable asset; the
/// asset is then unchanged.
pub fn replay<K: Kind<A>, A>(asset: &mut A, change: &Change, back: bool) -> bool {
    let now: serde_json::Value = K::shared_value(asset).unwrap_or_default();
    let next = if back {
        change.revert(&now)
    } else {
        change.redo(&now)
    };
    match K::from_shared(asset, next) {
        Ok(replayed) => {
            *asset = replayed;
            true
        }
        Err(error) => {
            tracing::warn!("{}: couldn't undo or redo: {error}", K::LOG_NAME);
            false
        }
    }
}

/// One undoable change: the fields this person changed.
pub struct AssetEdit<K, A> {
    change: Change,
    kind: PhantomData<fn() -> (K, A)>,
    label: &'static str,
    key: Option<Cow<'static, str>>,
    /// How close together same-key edits must be to fold into this entry.
    window: Duration,
    /// When the latest edit folded into this entry happened.
    at: Instant,
}

/// Edits closer together than this, with the same key, are one gesture.
const MERGE_WINDOW: Duration = Duration::from_millis(900);
/// A burst of file events (a save, a checkout) is one change.
const SETTLE: Duration = Duration::from_millis(150);

/// The bytes of a file as last read or written here; `None`: there was none.
/// Shared with the writes, which run one after another off the UI thread.
type OnDisk = Arc<Mutex<Option<Vec<u8>>>>;

impl<K: Kind<A>, A: 'static> UndoEntry for AssetEdit<K, A> {
    fn label(&self) -> String {
        K::text(Text::Edit(self.label))
    }

    /// Edits with the same key in quick succession fold into the earliest,
    /// which then undoes the whole run.
    fn merge(&mut self, next: &Self) -> bool {
        let same_gesture = self.key.is_some()
            && self.key == next.key
            && next.at.saturating_duration_since(self.at) < self.window;
        if same_gesture {
            self.at = next.at;
            self.change.merge(&next.change);
        }
        same_gesture
    }
}

/// How the last file operation went, for the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Saved,
    Reverted,
    SaveFailed(String),
}

/// Tells every open editor of one plugin that some file was saved, so the ones
/// showing other files that refer to it can look again.
pub struct SaveBus<K> {
    pub revision: u64,
    kind: PhantomData<fn() -> K>,
}

struct GlobalSaveBus<K>(Entity<SaveBus<K>>);

impl<K: 'static> Global for GlobalSaveBus<K> {}

impl<K: 'static> SaveBus<K> {
    /// The shared bus, made on first use.
    pub fn get(cx: &mut App) -> Entity<SaveBus<K>> {
        if let Some(bus) = cx.try_global::<GlobalSaveBus<K>>() {
            return bus.0.clone();
        }
        let bus = cx.new(|_| SaveBus {
            revision: 0,
            kind: PhantomData,
        });
        cx.set_global(GlobalSaveBus(bus.clone()));
        bus
    }

    pub fn announce(cx: &mut App) {
        let bus = Self::get(cx);
        bus.update(cx, |bus, cx| {
            bus.revision += 1;
            cx.notify();
        });
    }
}

/// What a view needs to take part in shared editing of a document.
#[derive(Clone, Default)]
pub struct Link {
    share: Option<Rc<ModelShare>>,
    /// Changes whenever others' edits were taken into the document.
    pub revision: u64,
}

impl Link {
    /// Show others' carets in `input`, which edits the field called `name`.
    pub fn caret<T: 'static>(
        &self,
        input: &Entity<InputState>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        if let Some(share) = &self.share {
            share.caret(input, name, window, cx);
        }
    }
}

impl<K: Kind<A>, A: Clone + PartialEq + Send + 'static> SharedModel for Document<K, A> {
    fn shared_file(&self, _cx: &App) -> Option<PathBuf> {
        self.path
            .clone()
            .filter(|_| self.unreadable.is_none() && !self.unread)
    }

    fn shared_snapshot(&self, _cx: &App) -> Option<serde_json::Value> {
        if self.unreadable.is_some() || self.unread {
            return None;
        }
        K::shared_value(&self.asset)
    }

    fn shared_apply(
        &mut self,
        model: serde_json::Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.unreadable.is_some() || self.unread {
            return;
        }
        match K::from_shared(&self.asset, model) {
            Ok(asset) => {
                if asset == self.asset {
                    return;
                }
                self.asset = asset;
                self.revision += 1;
                self.remote_revision += 1;
                self.remote_dirty = true;
                self.status = None;
                cx.notify();
            }
            Err(error) => tracing::warn!("{}: couldn't take a shared change: {error}", K::LOG_NAME),
        }
    }
}

pub struct Document<K, A> {
    kind: PhantomData<fn() -> K>,
    path: Option<PathBuf>,
    asset: A,
    history: SharedHistory<AssetEdit<K, A>>,
    /// Counts every change to the asset, so caches can tell when to rebuild.
    revision: u64,
    /// Things repaired while loading, shown once.
    load_notes: Vec<String>,
    /// Set when the file existed but couldn't be read as this asset. The file
    /// is left alone until the user chooses to start over.
    unreadable: Option<String>,
    /// The unreadable file is of a newer format than this build writes.
    newer: bool,
    /// How often an asset was read from the file.
    loads: u64,
    status: Option<Status>,
    /// The running read of the file; dropping it skips it. While there is
    /// one, nothing edits or saves the document.
    loading: Option<Task<()>>,
    /// The file has not been read yet, so the document does not hold it.
    unread: bool,
    /// See [`AssetEdit::window`].
    merge_window: Duration,
    share: Option<Rc<ModelShare>>,
    /// Counts the times others' edits replaced the asset.
    remote_revision: u64,
    /// Others' edits are not in the undo history, but are not saved either.
    remote_dirty: bool,
    on_disk: OnDisk,
    /// What a save found in the file instead, until the person answers.
    theirs: Option<Vec<u8>>,
    /// The version the person chose not to answer about; only a save asks of
    /// it again.
    dismissed: Option<Vec<u8>>,
    /// Writes that have not ended.
    writing: usize,
    /// [`Self::live`] changed the asset and no gesture has ended since.
    in_gesture: bool,
    /// The running look at a file that may have changed.
    looking: Option<Task<()>>,
    _watching: Vec<Task<()>>,
}

impl<K: Kind<A>, A: Clone + PartialEq + Send + 'static> Document<K, A> {
    /// Take part in shared editing of this file.
    pub fn share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.share = Some(Rc::new(share_model(K::shared_fields(), window, cx)));
    }

    pub fn link(&self) -> Link {
        Link {
            share: self.share.clone(),
            revision: self.remote_revision,
        }
    }

    /// A document for the file at `path`. A file that can't be read doesn't
    /// stop the editor opening: it shows the problem and refuses to save
    /// over it until [`Self::start_fresh`].
    ///
    /// The file is read off the UI thread: until then the document is loading
    /// ([`Self::is_loading`]).
    pub fn open(path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut doc = Self {
            kind: PhantomData,
            path,
            asset: K::new_default(),
            history: Default::default(),
            revision: 0,
            load_notes: Vec::new(),
            unreadable: None,
            newer: false,
            loads: 0,
            status: None,
            loading: None,
            unread: false,
            merge_window: MERGE_WINDOW,
            share: None,
            remote_revision: 0,
            remote_dirty: false,
            on_disk: Default::default(),
            theirs: None,
            dismissed: None,
            writing: 0,
            in_gesture: false,
            looking: None,
            _watching: Vec::new(),
        };
        if doc.path.is_some() {
            doc.unread = true;
            doc.load(false, cx);
            doc.watch(cx);
        }
        doc
    }

    /// Read the file, off the UI thread, and take what it holds; `reverting`
    /// also drops the history. A later read replaces one still running.
    fn load(&mut self, reverting: bool, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            self.loaded(FileRead::Missing, reverting, cx);
            return;
        };
        self.looking = None;
        self.loading = Some(document_io::read(
            cx,
            &path,
            |path| read_file::<K, A>(path, true),
            move |doc, found, cx| {
                *lock_disk(&doc.on_disk) = found.bytes;
                doc.newer = found.newer;
                doc.loaded(found.read, reverting, cx);
            },
        ));
        cx.notify();
    }

    /// Follow the file: the editor's own writes name it, and the project's
    /// watcher only says that something changed.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let mut written = engine_fs::subscribe();
        let written = cx.spawn(async move |this, cx| loop {
            let mut paths = match written.recv().await {
                Ok(event) => vec![event.path],
                // Too many at once to have kept them: look.
                Err(error) if !error.to_string().contains("closed") => Vec::new(),
                Err(_) => break,
            };
            cx.background_executor().timer(SETTLE).await;
            let missed = paths.is_empty();
            while let Ok(event) = written.try_recv() {
                paths.push(event.path);
            }
            let looked = this.update(cx, |this, cx| {
                if missed || this.path.as_ref().is_some_and(|path| paths.contains(path)) {
                    this.look_again(cx);
                }
            });
            if looked.is_err() {
                break;
            }
        });
        let mut outside = engine_fs::events::subscribe_disk_changes();
        let outside = cx.spawn(async move |this, cx| loop {
            if matches!(outside.recv().await, Err(error) if error.to_string().contains("closed")) {
                break;
            }
            cx.background_executor().timer(SETTLE).await;
            while outside.try_recv().is_ok() {}
            if this.update(cx, |this, cx| this.look_again(cx)).is_err() {
                break;
            }
        });
        self._watching = vec![written, outside];
    }

    /// Nothing here would be lost by taking what the file holds now.
    fn can_follow(&self) -> bool {
        !self.in_gesture && !self.is_dirty()
    }

    /// Read the file again if it may have changed elsewhere. A document with
    /// unsaved changes stays as it is and asks ([`Self::changed_on_disk`]).
    pub fn look_again(&mut self, cx: &mut Context<Self>) {
        // A running read or write brings the document up to date itself.
        let Some(path) = self
            .path
            .clone()
            .filter(|_| self.loading.is_none() && self.writing == 0)
        else {
            return;
        };
        self.looking = Some(document_io::read(
            cx,
            &path,
            |path| read_file::<K, A>(path, false),
            |doc, found, cx| doc.follow(found, cx),
        ));
    }

    fn follow(&mut self, found: Found<A>, cx: &mut Context<Self>) {
        if self.loading.is_some() || self.writing != 0 {
            return;
        }
        if *lock_disk(&self.on_disk) == found.bytes {
            // Put back as it was: nothing left to ask.
            if self.theirs.take().is_some() {
                cx.notify();
            }
            return;
        }
        // A file that is gone, or caught half written, leaves what is shown;
        // a save still compares with what was read.
        let FileRead::Asset(asset, notes) = found.read else {
            return;
        };
        if !self.can_follow() {
            if found.bytes != self.dismissed && found.bytes != self.theirs {
                self.theirs = found.bytes;
                self.status = None;
                cx.notify();
            }
            return;
        }
        *lock_disk(&self.on_disk) = found.bytes;
        self.theirs = None;
        if asset == self.asset && self.unreadable.is_none() {
            return;
        }
        lock(&self.history).clear();
        lock(&self.history).mark_saved();
        self.status = None;
        self.newer = false;
        // A new id is not written without being asked for: the file has none.
        self.remote_dirty = found.stamped;
        self.loaded(FileRead::Asset(asset, notes), false, cx);
    }

    fn loaded(&mut self, read: FileRead<A>, reverting: bool, cx: &mut Context<Self>) {
        self.loading = None;
        self.unread = false;
        self.theirs = None;
        self.dismissed = None;
        self.in_gesture = false;
        // Reverting drops unsaved work only for what the file gave: a file that
        // is gone or can't be read leaves it, still unsaved.
        let reverted = reverting && matches!(read, FileRead::Asset(..));
        match read {
            FileRead::Asset(asset, notes) => {
                self.asset = asset;
                self.load_notes = notes;
                self.unreadable = None;
                self.loads += 1;
            }
            FileRead::Missing => {}
            FileRead::Unreadable(error) => self.unreadable = Some(error),
        }
        if reverted {
            lock(&self.history).clear();
            self.remote_dirty = false;
            self.status = Some(Status::Reverted);
        }
        // Text boxes show what was read, as they do others' edits.
        self.remote_revision += 1;
        self.revision += 1;
        cx.notify();
    }

    /// Whether the file is being read.
    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    /// Whether the file has been read and may be edited.
    pub fn is_open(&self) -> bool {
        self.loading.is_none() && self.unreadable.is_none()
    }

    /// How often an asset was read from the file: a change of it is no edit.
    pub fn loads(&self) -> u64 {
        self.loads
    }

    /// Whether the file is unreadable because a newer version wrote it.
    pub fn is_newer(&self) -> bool {
        self.newer
    }

    /// For tests: make same-key edits fold together however far apart they are,
    /// since the window is measured in real time.
    #[doc(hidden)]
    pub fn merge_all_same_key_edits(&mut self) {
        self.merge_window = Duration::MAX;
    }

    // ── Reading ────────────────────────────────────────────────────────────

    pub fn asset(&self) -> &A {
        &self.asset
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn file_name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_stem()).map_or_else(
            || K::text(Text::NewDocument),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    pub fn load_notes(&self) -> &[String] {
        &self.load_notes
    }

    pub fn dismiss_load_notes(&mut self, cx: &mut Context<Self>) {
        self.load_notes.clear();
        cx.notify();
    }

    pub fn unreadable(&self) -> Option<&str> {
        self.unreadable.as_deref()
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref()
    }

    pub fn is_dirty(&self) -> bool {
        self.remote_dirty || lock(&self.history).is_dirty()
    }

    pub fn can_undo(&self) -> bool {
        lock(&self.history).can_undo()
    }

    pub fn can_redo(&self) -> bool {
        lock(&self.history).can_redo()
    }

    pub fn undo_label(&self) -> Option<String> {
        lock(&self.history).undo_label()
    }

    pub fn redo_label(&self) -> Option<String> {
        lock(&self.history).redo_label()
    }

    pub fn can_save(&self) -> bool {
        self.path.is_some() && self.unreadable.is_none() && self.loading.is_none()
    }

    /// Share this file's history with every other view of it.
    pub fn adopt_undo(&mut self, service: &UndoService) {
        if let Some(path) = &self.path {
            service.adopt(&DocumentId::for_path(path), &self.history);
        }
    }

    // ── Editing ────────────────────────────────────────────────────────────

    /// Change the asset with `change`. Does nothing, and records nothing,
    /// when the asset comes out the same.
    pub fn edit(
        &mut self,
        label: &'static str,
        merge_key: Option<&'static str>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut A),
    ) {
        self.push_edit(label, merge_key.map(Cow::Borrowed), cx, change);
    }

    /// [`Self::edit`] with a merge key made at run time, such as the path of
    /// one value in a list. An empty `key` is a step of its own.
    pub fn edit_field(
        &mut self,
        label: &'static str,
        key: impl Into<Cow<'static, str>>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut A),
    ) {
        let key = Some(key.into()).filter(|key| !key.is_empty());
        self.push_edit(label, key, cx, change);
    }

    fn push_edit(
        &mut self,
        label: &'static str,
        merge_key: Option<Cow<'static, str>>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut A),
    ) {
        if !self.is_open() {
            return;
        }
        let before = self.asset.clone();
        change(&mut self.asset);
        if self.asset == before {
            return;
        }
        self.status = None;
        self.revision += 1;
        lock(&self.history).push(AssetEdit {
            change: record::<K, A>(&before, &self.asset),
            kind: Default::default(),
            label,
            key: merge_key,
            window: self.merge_window,
            at: Instant::now(),
        });
        cx.notify();
    }

    /// The next edit is an undo step of its own, whatever its key: a drag
    /// made of [`Self::edit`]s ended.
    pub fn end_gesture(&mut self) {
        lock(&self.history).seal();
    }

    // ── Gestures ───────────────────────────────────────────────────────────
    //
    // A drag changes the asset many times but should undo as one step. The
    // gesture takes a snapshot first, changes the asset live without
    // recording anything, and records one undo step at the end (or puts the
    // snapshot back if cancelled).

    /// The asset as it is now, to hand to [`Self::commit_gesture`] or
    /// [`Self::cancel_gesture`].
    pub fn snapshot(&self) -> A {
        self.asset.clone()
    }

    /// Change the asset without recording history.
    pub fn live(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut A)) {
        if !self.is_open() {
            return;
        }
        change(&mut self.asset);
        self.in_gesture = true;
        self.revision += 1;
        cx.notify();
    }

    /// Record the change since `before` as one undo step.
    pub fn commit_gesture(&mut self, before: A, label: &'static str, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        self.in_gesture = false;
        if self.asset == before {
            return;
        }
        self.status = None;
        lock(&self.history).push(AssetEdit {
            change: record::<K, A>(&before, &self.asset),
            kind: Default::default(),
            label,
            key: None,
            window: self.merge_window,
            at: Instant::now(),
        });
        cx.notify();
    }

    /// Put the asset back as it was at the start of the gesture.
    pub fn cancel_gesture(&mut self, before: A, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        self.asset = before;
        self.in_gesture = false;
        self.revision += 1;
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        let history = self.history.clone();
        let mut history = lock(&history);
        let asset = &mut self.asset;
        // A step that does not apply is dropped by the history, which then
        // counts the document as unsaved.
        let apply = |edit: &mut AssetEdit<K, A>| replay::<K, A>(asset, &edit.change, back);
        let (possible, done) = if back {
            (history.can_undo(), history.undo(apply).is_some())
        } else {
            (history.can_redo(), history.redo(apply).is_some())
        };
        drop(history);
        if !possible {
            return;
        }
        if done {
            self.status = None;
            self.revision += 1;
        }
        cx.notify();
    }

    /// Replace the unreadable file's contents with a fresh asset (the user
    /// chose to give up on what was there).
    pub fn start_fresh(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() || self.newer {
            return;
        }
        self.unreadable = None;
        self.remote_dirty = false;
        self.asset = K::new_default();
        self.revision += 1;
        lock(&self.history).clear();
        // Differs from the (unreadable) file on disk, so it's unsaved.
        lock(&self.history).push(AssetEdit {
            change: Change::default(),
            kind: Default::default(),
            label: K::START_OVER,
            key: None,
            window: self.merge_window,
            at: Instant::now(),
        });
        cx.notify();
    }

    // ── Files ──────────────────────────────────────────────────────────────

    /// Write the file, off the UI thread. The document stays unsaved until
    /// the file has it, and when the write fails. A file that changed on disk
    /// is not written: see [`Self::changed_on_disk`].
    pub fn save(&mut self, cx: &mut Context<Self>) {
        // How it went is in the status and the banners.
        drop(self.save_then(cx));
    }

    /// [`Self::save`], for a caller that waits to hear whether the file has
    /// the document. Dropping the task does not stop the write.
    pub fn save_then(&mut self, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let Some(path) = self.path.clone().filter(|_| self.can_save()) else {
            let why = self.unreadable.clone();
            return Task::ready(Err(why.unwrap_or_else(|| K::text(Text::StatusSaveFailed))));
        };
        if self.theirs.is_some() {
            return Task::ready(Err(K::text(Text::BannerChangedOnDisk)));
        }
        let written = self.asset.clone();
        let text = K::to_text(&written);
        let changed = K::text(Text::BannerChangedOnDisk);
        let on_disk = self.on_disk.clone();
        let theirs = Arc::new(Mutex::new(None));
        let found = theirs.clone();
        let (answer, answered) = oneshot::channel();
        self.writing += 1;
        self.looking = None;
        // What is edited from here on is a step of its own, so that undoing
        // it leads back to what is being written.
        lock(&self.history).seal();
        document_io::write(
            cx,
            path,
            move |path| {
                check_not_newer(path, K::format())?;
                let current = match engine_fs::virtual_fs::read_file(path) {
                    Ok(bytes) => Some(bytes),
                    Err(_) if !engine_fs::virtual_fs::exists(path).unwrap_or(true) => None,
                    Err(error) => return Err(error.to_string()),
                };
                let mut expected = lock_disk(&on_disk);
                if let Some(current) = current {
                    if current != text.as_bytes() && expected.as_ref() != Some(&current) {
                        *lock_disk(&found) = Some(current);
                        return Err(changed);
                    }
                }
                engine_fs::virtual_fs::save_file(path, text.as_bytes())
                    .map_err(|error| error.to_string())?;
                *expected = Some(text.into_bytes());
                Ok(())
            },
            move |doc, result, cx| {
                let theirs = lock_disk(&theirs).take();
                doc.saved(&written, theirs, result.clone(), cx);
                let _ = answer.send(result);
            },
        );
        cx.foreground_executor().spawn(async move {
            answered
                .await
                .unwrap_or_else(|_| Err("the save did not finish".to_owned()))
        })
    }

    /// The write of `written` ended; `theirs` is what it found in the way.
    fn saved(
        &mut self,
        written: &A,
        theirs: Option<Vec<u8>>,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        self.writing -= 1;
        match result {
            _ if theirs.is_some() => {
                self.dismissed = None;
                self.theirs = theirs;
                self.status = None;
            }
            Ok(()) => {
                if self.asset == *written {
                    lock(&self.history).mark_saved();
                    self.remote_dirty = false;
                    self.status = Some(Status::Saved);
                } else {
                    // Changed since: the file has an older state than the one
                    // shown.
                    self.remote_dirty = true;
                }
                K::saved(cx);
            }
            Err(error) => self.status = Some(Status::SaveFailed(error)),
        }
        cx.notify();
    }

    /// Whether a save is waiting for an answer, because the file changed on
    /// disk since it was read or written here.
    pub fn changed_on_disk(&self) -> bool {
        self.theirs.is_some()
    }

    /// Write this document over the other version.
    pub fn keep_mine(&mut self, cx: &mut Context<Self>) {
        let Some(theirs) = self.theirs.take() else {
            return;
        };
        // Only over the version asked about: a newer one asks again.
        *lock_disk(&self.on_disk) = Some(theirs);
        self.save(cx);
        cx.notify();
    }

    /// Take the other version and drop the unsaved changes.
    pub fn load_theirs(&mut self, cx: &mut Context<Self>) {
        if self.theirs.take().is_some() {
            self.revert(cx);
        }
    }

    /// Write nothing; the document stays unsaved, and the next save asks
    /// again.
    pub fn cancel_save(&mut self, cx: &mut Context<Self>) {
        self.dismissed = self.theirs.take();
        cx.notify();
    }

    /// [`Self::revert`], asking first when there are unsaved changes to lose.
    pub fn request_revert(
        &mut self,
        confirm: &ConfirmHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_dirty() {
            self.revert(cx);
            return;
        }
        let what = Confirmation::discard_unsaved(&[self.file_name().into()]);
        confirm.ask(what, window, cx, |doc, _, cx| doc.revert(cx));
    }

    /// Throw away unsaved changes and read the file again.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.load(true, cx);
    }
}

/// What reading a document's file gave.
enum FileRead<A> {
    Asset(A, Vec<String>),
    /// A file that doesn't exist yet is a new asset.
    Missing,
    Unreadable(String),
}

/// Refuses to write over a file of a format above the one in `format`: a newer version of the plugin wrote it, and a save would lose what
/// only that version knows. A missing or unreadable file passes.
fn check_not_newer(path: &Path, format: Option<(&str, u32)>) -> Result<(), String> {
    let Some((key, supported)) = format else {
        return Ok(());
    };
    let found = engine_fs::virtual_fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|file| file.get(key)?.as_u64());
    match found {
        Some(found) if found > u64::from(supported) => Err(format!(
            "not saved: a newer version wrote this file (format {found}; this one writes {supported})"
        )),
        _ => Ok(()),
    }
}

/// What was read, with the bytes it came from.
struct Found<A> {
    read: FileRead<A>,
    bytes: Option<Vec<u8>>,
    /// Unreadable, and of a newer format than this build writes.
    newer: bool,
    /// [`Kind::stamp`] changed the asset and the file does not have that.
    stamped: bool,
}

fn lock_disk(disk: &Mutex<Option<Vec<u8>>>) -> std::sync::MutexGuard<'_, Option<Vec<u8>>> {
    disk.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Read and parse the file at `path`, writing a new id into it when
/// `write_stamp`. Blocks: not for the UI thread.
fn read_file<K: Kind<A>, A>(path: &Path, write_stamp: bool) -> Found<A> {
    let mut stamped = false;
    let (read, bytes) = match engine_fs::virtual_fs::read_file(path) {
        Ok(mut bytes) => {
            let parsed = std::str::from_utf8(&bytes)
                .map_err(|error| error.to_string())
                .and_then(K::parse);
            let read = match parsed {
                Ok((mut asset, notes)) => {
                    // A file that had no id has been given one; it has to be
                    // on disk before anything can refer to it.
                    if K::stamp(&mut asset) {
                        stamped = true;
                        if write_stamp && check_not_newer(path, K::format()).is_ok() {
                            let text = K::to_text(&asset).into_bytes();
                            match engine_fs::virtual_fs::save_file(path, &text) {
                                Ok(()) => (bytes, stamped) = (text, false),
                                Err(error) => tracing::error!(
                                    "couldn't write the new id into {}: {error}",
                                    path.display()
                                ),
                            }
                        }
                    }
                    FileRead::Asset(asset, notes)
                }
                Err(error) => FileRead::Unreadable(error),
            };
            (read, Some(bytes))
        }
        Err(_) if !engine_fs::virtual_fs::exists(path).unwrap_or(true) => (FileRead::Missing, None),
        Err(error) => (FileRead::Unreadable(error.to_string()), None),
    };
    let newer =
        matches!(read, FileRead::Unreadable(_)) && check_not_newer(path, K::format()).is_err();
    Found {
        newer,
        read,
        bytes,
        stamped,
    }
}

#[cfg(test)]
mod tests;
