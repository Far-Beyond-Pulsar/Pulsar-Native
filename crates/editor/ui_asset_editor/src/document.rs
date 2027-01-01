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
//! What differs between editors is in [`Kind`], which a plugin implements on a
//! marker type of its own, once for all its asset types.

use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{
    DocumentId, OpenContents, OpenContentsState, SharedHistory, UndoEntry, UndoService,
};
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
    key: Option<&'static str>,
    /// How close together same-key edits must be to fold into this entry.
    window: Duration,
    /// When the latest edit folded into this entry happened.
    at: Instant,
}

/// Edits closer together than this, with the same key, are one gesture.
const MERGE_WINDOW: Duration = Duration::from_millis(900);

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
    /// This document as tools reach it, once handed over ([`Self::adopt_undo`]).
    open: Option<Arc<dyn OpenContents>>,
    /// This document's own entity, for the hand-over.
    this: WeakEntity<Self>,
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
            status: None,
            loading: None,
            unread: false,
            merge_window: MERGE_WINDOW,
            share: None,
            remote_revision: 0,
            remote_dirty: false,
            open: None,
            this: cx.weak_entity(),
        };
        if doc.path.is_some() {
            doc.unread = true;
            doc.load(false, cx);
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
        self.loading = Some(document_io::read(
            cx,
            &path,
            read_file::<K, A>,
            move |doc, read, cx| doc.loaded(read, reverting, cx),
        ));
        cx.notify();
    }

    fn loaded(&mut self, read: FileRead<A>, reverting: bool, cx: &mut Context<Self>) {
        self.loading = None;
        self.unread = false;
        // Reverting drops unsaved work only for what the file gave: a file that
        // is gone or can't be read leaves it, still unsaved.
        let reverted = reverting && matches!(read, FileRead::Asset(..));
        match read {
            FileRead::Asset(asset, notes) => {
                self.asset = asset;
                self.load_notes = notes;
                self.unreadable = None;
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

    /// Share this file's history with every other view of it, and hand the
    /// document to tools ([`UndoService::register_contents`]).
    pub fn adopt_undo(&mut self, service: &UndoService) {
        if let Some(path) = &self.path {
            let document = DocumentId::for_path(path);
            service.adopt(&document, &self.history);
            let open = self.open.get_or_insert_with(|| {
                Arc::new(Handle {
                    document: self.this.clone(),
                })
            });
            service.register_contents(&document, open);
        }
    }

    /// The text [`Self::save`] would write. `Err` while there is nothing to
    /// tell: the file is being read, or could not be.
    fn contents(&self) -> Result<String, String> {
        if self.loading.is_some() || self.unread {
            return Err("the editor is still reading the file; try again".to_owned());
        }
        if let Some(error) = &self.unreadable {
            return Err(format!("the editor could not read the file: {error}"));
        }
        Ok(K::to_text(&self.asset))
    }

    /// Put `contents` in place of the asset as one undo step, if the document
    /// still holds `expected`.
    fn replace_contents(
        &mut self,
        expected: &str,
        contents: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.contents()? != expected {
            return Err("the file has changed in its editor since it was read".to_owned());
        }
        let (asset, _) = K::parse(contents)?;
        // A step of its own: nothing folds into it, and it folds into nothing.
        lock(&self.history).seal();
        self.edit(REPLACE_LABEL, None, cx, |current| *current = asset);
        lock(&self.history).seal();
        // The text boxes show what was put in, as they do others' edits.
        self.remote_revision += 1;
        cx.notify();
        Ok(())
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
        if self.loading.is_some() {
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
        if self.loading.is_some() {
            return;
        }
        change(&mut self.asset);
        self.revision += 1;
        cx.notify();
    }

    /// Record the change since `before` as one undo step.
    pub fn commit_gesture(&mut self, before: A, label: &'static str, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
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
        if self.loading.is_some() {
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
    /// the file has it, and when the write fails.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone().filter(|_| self.can_save()) else {
            return;
        };
        let written = self.asset.clone();
        let text = K::to_text(&written);
        // What is edited from here on is a step of its own, so that undoing
        // it leads back to what is being written.
        lock(&self.history).seal();
        document_io::write(
            cx,
            path,
            move |path| {
                check_not_newer(path, K::format())?;
                engine_fs::virtual_fs::save_file(path, text.as_bytes())
                    .map_err(|error| error.to_string())
            },
            move |doc, result, cx| doc.saved(&written, result, cx),
        );
    }

    /// The write of `written` ended.
    fn saved(&mut self, written: &A, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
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

/// The name of the undo step that a tool's replacement makes.
pub const REPLACE_LABEL: &str = "Replace contents";

/// A document handed to tools.
struct Handle<K, A> {
    document: WeakEntity<Document<K, A>>,
}

impl<K: Kind<A>, A: Clone + PartialEq + Send + 'static> OpenContents for Handle<K, A> {
    fn state(&self, cx: &mut App) -> Result<OpenContentsState, String> {
        let document = self.document.upgrade().ok_or("the editor has closed")?;
        let document = document.read(cx);
        Ok(OpenContentsState {
            text: document.contents()?,
            unsaved: document.is_dirty(),
            cannot_undo: false,
        })
    }

    fn replace(&self, expected: &str, contents: &str, cx: &mut App) -> Result<(), String> {
        let document = self.document.upgrade().ok_or("the editor has closed")?;
        document.update(cx, |document, cx| {
            document.replace_contents(expected, contents, cx)
        })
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

/// Read and parse the file at `path`. Blocks: not for the UI thread.
fn read_file<K: Kind<A>, A>(path: &Path) -> FileRead<A> {
    match engine_fs::virtual_fs::read_to_string(path) {
        Ok(text) => match K::parse(&text) {
            Ok((asset, notes)) => {
                let mut asset = asset;
                // A file that had no id has been given one; it has to be on
                // disk before anything can refer to it.
                if K::stamp(&mut asset) && check_not_newer(path, K::format()).is_ok() {
                    if let Err(error) =
                        engine_fs::virtual_fs::save_file(path, K::to_text(&asset).as_bytes())
                    {
                        tracing::error!(
                            "couldn't write the new id into {}: {error}",
                            path.display()
                        );
                    }
                }
                FileRead::Asset(asset, notes)
            }
            Err(error) => FileRead::Unreadable(error),
        },
        Err(_) if !engine_fs::virtual_fs::exists(path).unwrap_or(true) => FileRead::Missing,
        Err(error) => FileRead::Unreadable(error.to_string()),
    }
}

#[cfg(test)]
mod tests;
