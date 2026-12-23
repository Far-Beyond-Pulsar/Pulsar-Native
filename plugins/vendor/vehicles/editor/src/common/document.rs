//! The document behind an editor: one file, its edit history and whether it is
//! saved.
//!
//! The value is the file as written, with what this build does not know. It is
//! never repaired behind the author's back: `vehicles_assets` says what cannot
//! be used ([`Asset::findings`]), the editor shows it at the value, and only
//! what is simulated is repaired.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{Context, Task};
use plugin_editor_api::undo::lock;
use plugin_editor_api::{DocumentId, SharedHistory, UndoEntry, UndoService};
use rust_i18n::t;
use ui::collab::Change;
use ui_common::in_task::InTask as _;
use vehicles_assets::{Finding, LoadError};

/// One of the plugin's files, as an editor sees it.
pub trait Asset: vehicles_assets::Document + Clone + PartialEq + Default + 'static {
    /// The file's own id. A new file gets one when it is first saved.
    fn id(&mut self) -> &mut String;
    /// What is wrong with the file alone.
    fn findings(&self) -> Vec<Finding>;
}

impl Asset for vehicles_assets::WheelFile {
    fn id(&mut self) -> &mut String {
        &mut self.id
    }

    fn findings(&self) -> Vec<Finding> {
        self.validate()
    }
}

impl Asset for vehicles_assets::EngineFile {
    fn id(&mut self) -> &mut String {
        &mut self.id
    }

    fn findings(&self) -> Vec<Finding> {
        self.validate()
    }
}

/// Edits of one field closer together than this are one gesture.
const GESTURE: Duration = Duration::from_millis(900);
/// A burst of file events (a save, a checkout) is one change.
const SETTLE: Duration = Duration::from_millis(150);

/// One undoable change: only the fields it changed.
pub struct Edit {
    change: Change,
    /// A locale key.
    label: &'static str,
    field: String,
    at: Instant,
}

impl UndoEntry for Edit {
    fn label(&self) -> String {
        t!(self.label).to_string()
    }

    fn merge(&mut self, next: &Self) -> bool {
        let same = !self.field.is_empty()
            && self.field == next.field
            && next.at.saturating_duration_since(self.at) < GESTURE;
        if same {
            self.at = next.at;
            self.change.merge(&next.change);
        }
        same
    }
}

/// Where the file stands.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Loading,
    Open,
    /// It could not be read; it is shown as it is and never written over.
    Unreadable(String),
    /// Written by a newer version: the same, and the plugin has to be updated.
    Newer(String),
}

pub struct Document<A> {
    path: PathBuf,
    value: A,
    state: State,
    history: SharedHistory<Edit>,
    /// The text of the file as last read or written here.
    on_disk: String,
    /// Someone else wrote this while there were unsaved changes.
    theirs: Option<String>,
    save_error: Option<String>,
    loads: usize,
    _reading: Option<Task<()>>,
    _writing: Option<Task<()>>,
    _watching: Option<Task<()>>,
}

fn json<A: Asset>(value: &A) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

impl<A: Asset> Document<A> {
    /// Reads the file in an editor task and follows it on disk.
    pub fn open(path: PathBuf, undo: Option<&UndoService>, cx: &mut Context<Self>) -> Self {
        let history = SharedHistory::default();
        if let Some(undo) = undo {
            undo.adopt(&DocumentId::for_path(&path), &history);
        }
        let mut this = Self {
            path,
            value: A::default(),
            state: State::Loading,
            history,
            on_disk: String::new(),
            theirs: None,
            save_error: None,
            loads: 0,
            _reading: None,
            _writing: None,
            _watching: None,
        };
        this.read(cx, |this, text, cx| this.take(text, cx));
        this.watch(cx);
        this
    }

    fn read(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<String, String>, &mut Context<Self>) + 'static,
    ) {
        let path = self.path.clone();
        let name = self.file_name();
        self._reading = Some(cx.in_task(
            TaskDescription::new(
                t!("Vehicles.Task.Read", name = name).to_string(),
                "vehicles.editor",
                TaskDuration::Short,
            ),
            move |_| engine_fs::virtual_fs::read_to_string(&path).map_err(|e| e.to_string()),
            move |this, text, cx| {
                then(this, text, cx);
                cx.notify();
            },
        ));
    }

    /// Makes `text` the document, without history.
    fn take(&mut self, text: Result<String, String>, _cx: &mut Context<Self>) {
        self.theirs = None;
        self.save_error = None;
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                self.state = State::Unreadable(error);
                return;
            }
        };
        self.state = match A::load(&text) {
            Ok(mut value) => {
                // The next save writes it: not an edit of the author's.
                if value.id().is_empty() {
                    *value.id() = uuid::Uuid::new_v4().to_string();
                }
                self.value = value;
                self.loads += 1;
                State::Open
            }
            Err(error @ LoadError::Newer(..)) => State::Newer(error.to_string()),
            Err(error) => State::Unreadable(error.to_string()),
        };
        self.on_disk = text;
        lock(&self.history).clear();
        lock(&self.history).mark_saved();
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        let mut events = engine_fs::subscribe();
        self._watching = Some(cx.spawn(async move |this, cx| {
            loop {
                let mut paths = match events.recv().await {
                    Ok(event) => vec![event.path],
                    // Too many at once to have kept them: look.
                    Err(error) if !error.to_string().contains("closed") => Vec::new(),
                    Err(_) => break,
                };
                cx.background_executor().timer(SETTLE).await;
                let missed = paths.is_empty();
                while let Ok(event) = events.try_recv() {
                    paths.push(event.path);
                }
                let looked = this.update(cx, |this, cx| {
                    if missed || paths.contains(&this.path) {
                        this.look_again(cx);
                    }
                });
                if looked.is_err() {
                    break;
                }
            }
        }));
    }

    /// Reads the file again: a change made elsewhere is taken, or asked about
    /// when it would cost unsaved work.
    pub fn look_again(&mut self, cx: &mut Context<Self>) {
        self.read(cx, |this, text, cx| {
            // A file that is gone is written again by the next save.
            let Ok(text) = text else { return };
            if text == this.on_disk {
                this.theirs = None;
            } else if this.is_dirty() {
                this.theirs = Some(text);
            } else {
                this.take(Ok(text), cx);
            }
        });
    }

    /// The change made elsewhere replaces the unsaved ones.
    pub fn load_theirs(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.theirs.take() {
            self.take(Ok(text), cx);
            cx.notify();
        }
    }

    /// Keeps the unsaved changes; the next save replaces the other version.
    pub fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.theirs.take() {
            self.on_disk = text;
            cx.notify();
        }
    }

    pub fn value(&self) -> &A {
        &self.value
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// How often the file was read into the document: a change of it is no edit.
    pub fn loads(&self) -> usize {
        self.loads
    }

    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    /// Whether the file was changed elsewhere over unsaved work.
    pub fn conflict(&self) -> bool {
        self.theirs.is_some()
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        lock(&self.history).is_dirty()
    }

    /// What undo and redo would take back or do again; `None`: nothing.
    pub fn steps(&self) -> (Option<String>, Option<String>) {
        let history = lock(&self.history);
        let of = |can: bool, label: Option<String>| can.then(|| label.unwrap_or_default());
        (
            of(history.can_undo(), history.undo_label()),
            of(history.can_redo(), history.redo_label()),
        )
    }

    /// Changes the value. `label` is a locale key; quick changes of the same
    /// `field` are one undo step (`""`: a step of its own).
    pub fn edit(
        &mut self,
        label: &'static str,
        field: impl Into<String>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut A),
    ) {
        if !self.is_open() {
            return;
        }
        let before = self.value.clone();
        change(&mut self.value);
        if self.value == before {
            return;
        }
        lock(&self.history).push(Edit {
            change: Change::between(&json(&before), &json(&self.value)),
            label,
            field: field.into(),
            at: Instant::now(),
        });
        self.save_error = None;
        cx.notify();
    }

    /// A drag ended: the next change is an undo step of its own.
    pub fn end_gesture(&mut self) {
        lock(&self.history).seal();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let history = self.history.clone();
        let value = &mut self.value;
        let apply = |edit: &mut Edit| {
            let now = json(value);
            let next = if forward {
                edit.change.redo(&now)
            } else {
                edit.change.revert(&now)
            };
            match serde_json::from_value(next) {
                Ok(next) => {
                    *value = next;
                    true
                }
                Err(error) => {
                    tracing::warn!("vehicles: a step of the history does not apply: {error}");
                    false
                }
            }
        };
        let done = if forward {
            lock(&history).redo(apply)
        } else {
            lock(&history).undo(apply)
        };
        if done.is_some() {
            cx.notify();
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if !self.is_open() || self.conflict() {
            return;
        }
        let text = self.value.save();
        // Before the write, so its own file event finds nothing new.
        self.on_disk = text.clone();
        lock(&self.history).seal();
        let revision = lock(&self.history).revision();
        let path = self.path.clone();
        let name = self.file_name();
        self._writing = Some(cx.in_task(
            TaskDescription::new(
                t!("Vehicles.Task.Save", name = name).to_string(),
                "vehicles.editor",
                TaskDuration::Short,
            ),
            move |_| {
                engine_fs::virtual_fs::write_file_atomically(&path, text.as_bytes())
                    .map_err(|e| e.to_string())
            },
            move |this, written, cx| {
                match written {
                    Ok(()) => {
                        this.save_error = None;
                        // Edited meanwhile: those changes are not saved.
                        if lock(&this.history).revision() == revision {
                            lock(&this.history).mark_saved();
                        }
                    }
                    Err(error) => {
                        tracing::error!("vehicles: {} is not saved: {error}", this.path.display());
                        this.save_error = Some(error);
                    }
                }
                cx.notify();
            },
        ));
    }

    /// Throws the unsaved changes away and reads the file again.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.read(cx, |this, text, cx| this.take(text, cx));
    }
}
