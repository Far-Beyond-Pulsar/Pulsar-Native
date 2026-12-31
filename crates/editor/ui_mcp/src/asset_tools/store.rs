//! What a file holds now, and replacing it: through its editor when it is open,
//! on disk when it is not.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use editor_task_queue::writes;
use engine_fs::virtual_fs;
use futures::channel::oneshot;
use plugin_editor_api::live_call::{self, NoReply};
use plugin_editor_api::{
    AssetCompanions, AssetEditor, AssetFile, AssetFormat, CompanionFile, OpenAssetState,
};
use serde_json::Value;

use super::{NOTHING_WRITTEN, fields, target};

/// How long a call waits for the UI thread.
const UI_WAIT: Duration = Duration::from_secs(10);
/// How long it waits for an editor to save, and how often it looks.
const SAVE_WAIT: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_millis(50);
/// How long it waits for the disk: one that does not answer must not hold the
/// call's thread for good, as there are only a few.
const DISK_WAIT: Duration = Duration::from_secs(30);

pub(super) const UNSAVED: &str =
    "It is open in an editor with changes that are not saved. Save or undo them first.";
pub(super) const CHANGED: &str =
    "The file has changed since that revision. Read it again with asset_read.";
const BUSY: &str = "Files are still being written, for longer than usual. Try again later.";
/// Its editor was not told, and would write over what the file holds.
const DIFFERS: &str = "The file on disk is not what its editor holds: another program has changed \
                       it since the editor read or saved it. Close the editor's tab and open the \
                       file again to take what is on disk, or save it there to keep what the \
                       editor holds. Then read it again.";
const READING: &str = "Its editor is still opening it. Try again.";

/// Names what a file holds: the same for two texts that say the same.
pub(super) fn revision(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    match serde_json::from_str::<Value>(text) {
        Ok(value) => value.to_string().hash(&mut hasher),
        Err(_) => text.hash(&mut hasher),
    }
    format!("{:016x}", hasher.finish())
}

pub(super) struct Held {
    pub text: String,
    /// It is open, and `text` is what its editor has.
    pub open: bool,
    pub saved: bool,
    /// The [`revision`] of the file on disk, which another program can change.
    /// `None` when its editor has changes that are not saved.
    on_disk: Option<String>,
}

/// What `file` holds now.
pub(super) fn current(format: &AssetFormat, file: &AssetFile) -> Result<Held, String> {
    // What the editor held when the disk held something else.
    let mut differed = None;
    while let Some(AssetEditor { look, .. }) = format.editor {
        let path = file.path.clone();
        match ui_common::ui_call::call(UI_WAIT, move |cx| look(&path, cx))? {
            Some(OpenAssetState::Ready {
                text, saved: false, ..
            }) => {
                return Ok(Held {
                    text,
                    open: true,
                    saved: false,
                    on_disk: None,
                });
            }
            Some(OpenAssetState::Ready { text, .. }) => {
                wait_for_writes(file)?;
                let on_disk = virtual_fs::read_to_string(&file.path)
                    .map_err(|error| format!("Its editor holds it, but the file: {error}."))?;
                if says_the_same(format, file, &text, &on_disk) {
                    return Ok(Held {
                        text,
                        open: true,
                        saved: true,
                        on_disk: Some(revision(&on_disk)),
                    });
                }
                // Unless it was changed and saved in between, which a second look tells.
                if differed.as_ref() == Some(&text) {
                    return Err(DIFFERS.to_owned());
                }
                differed = Some(text);
            }
            Some(OpenAssetState::Reading) => return Err(READING.to_owned()),
            Some(OpenAssetState::Unreadable(why)) => return Err(unreadable(&why)),
            None => break,
        }
    }
    wait_for_writes(file)?;
    if !virtual_fs::exists(&file.path).map_err(|error| format!("{error}."))? {
        return Err(format!(
            "There is no file {}. Make one with create_file_of_type, then read it.",
            file.relative
        ));
    }
    let text = virtual_fs::read_to_string(&file.path).map_err(|error| format!("{error}."))?;
    Ok(Held {
        on_disk: Some(revision(&text)),
        text,
        open: false,
        saved: true,
    })
}

fn wait_for_writes(file: &AssetFile) -> Result<(), String> {
    match writes::wait_for_timeout(&file.path, DISK_WAIT) {
        true => Ok(()),
        false => Err(BUSY.to_owned()),
    }
}

/// What this build makes of a file that holds `text`.
fn as_saved(format: &AssetFormat, file: &AssetFile, text: &str) -> Option<Value> {
    serde_json::from_str(&(format.check)(file, text).ok()?.text).ok()
}

/// Whether a file that holds `text` says no more than one that holds `empty`. An id
/// that it has is more, also when the check would make up another.
pub(super) fn says_no_more(
    format: &AssetFormat,
    file: &AssetFile,
    text: &str,
    empty: &str,
) -> bool {
    let held = serde_json::from_str(text).ok();
    let kept = as_saved(format, file, text);
    let now = as_saved(format, file, empty);
    says_the_same(format, file, text, empty)
        && held
            .zip(kept.zip(now))
            .is_some_and(|(held, (kept, now))| fields::keeps_what_was_there(&held, &kept, &now))
}

/// Whether an editor that holds `text` has read or saved `on_disk`. It holds a file
/// as this build saves it, with an id if it had none, so the two can differ in that.
fn says_the_same(format: &AssetFormat, file: &AssetFile, text: &str, on_disk: &str) -> bool {
    if revision(text) == revision(on_disk) {
        return true;
    }
    let as_saved = |text| as_saved(format, file, text);
    let (Some(held), Some(now), Some(again)) =
        (as_saved(text), as_saved(on_disk), as_saved(on_disk))
    else {
        return false;
    };
    fields::is_same_but_made_up(&held, &now, &again)
}

fn unreadable(why: &str) -> String {
    format!("Its editor could not read it ({why}). Close the editor's tab first.")
}

#[derive(Debug)]
pub(super) struct Stored {
    pub text: String,
    pub open: bool,
    /// The files written beside it.
    pub beside: Vec<String>,
}

/// What makes the files that go with one of `format`, if it has any.
fn companions(format: &AssetFormat) -> Option<&'static AssetCompanions> {
    pulsar_plugins::registered::<AssetCompanions>().find(|companions| {
        companions.origin == format.origin && companions.extension == format.extension
    })
}

/// Whether a file beside `file`, which is closed and holds `text`, is not the one
/// that goes with it.
pub(super) fn is_beside_stale(
    format: &AssetFormat,
    file: &AssetFile,
    text: &str,
) -> Result<bool, String> {
    let Some(companions) = companions(format) else {
        return Ok(false);
    };
    for CompanionFile { name, contents } in (companions.files)(file, text)? {
        let held = virtual_fs::read_file(&target::beside(file, &name)?);
        if !held.is_ok_and(|held| held == contents) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A write of a closed file under way: the files written beside it, or why it
/// was not written.
pub(super) type Writing = oneshot::Receiver<Result<Vec<String>, String>>;

/// What the UI thread did about a write.
enum Begun {
    /// The editor holds the text and is saving it.
    Saving,
    /// No editor has the file: it is being written.
    Writing(Writing),
}

/// Make `file` hold `text`, unless it holds something else than `before` by now.
/// An error says whether anything was changed.
pub(super) fn replace(
    format: &AssetFormat,
    file: &AssetFile,
    before: &Held,
    text: &str,
) -> Result<Stored, String> {
    if before.open {
        // Checking can take a while. A closed file is compared as it is written.
        let now = virtual_fs::read_to_string(&file.path)
            .map_err(|error| format!("{error}. {NOTHING_WRITTEN}"))?;
        if before.on_disk != Some(revision(&now)) {
            return Err(format!("{CHANGED} {NOTHING_WRITTEN}"));
        }
    }
    let (held, text) = (revision(&before.text), text.to_owned());
    let closed = Closed {
        file: file.clone(),
        companions: companions(format),
        held,
        text: text.clone(),
    };
    let Some(editor) = format.editor else {
        return written(closed.write(), text, DISK_WAIT);
    };
    let (request, reply) = live_call::call();
    let asked = ui_common::ui_call::call(UI_WAIT, move |cx| {
        // Nobody waits for it any more: it must not be done.
        let Some(reply) = request.take() else { return };
        reply.send(begin(editor, closed, cx));
    });
    let begun = reply
        .wait_until(Instant::now())
        .map_err(|none| match (none, asked) {
            (NoReply::Closed, Err(why)) => format!("{why}. {NOTHING_WRITTEN}"),
            (none, _) => none.explain("The editor"),
        })?
        .map_err(|why| format!("{why} {NOTHING_WRITTEN}"))?;
    match begun {
        Begun::Writing(done) => written(done, text, DISK_WAIT),
        Begun::Saving => saved(editor, &file.path, text),
    }
}

/// On the UI thread, so that no editor opens the file or changes it between the
/// look and the write.
fn begin(editor: AssetEditor, closed: Closed, cx: &mut gpui::App) -> Result<Begun, String> {
    match (editor.look)(&closed.file.path, cx) {
        // An editor that opens it from here on reads it after this write.
        None => Ok(Begun::Writing(closed.write())),
        Some(OpenAssetState::Reading) => Err(READING.to_owned()),
        Some(OpenAssetState::Unreadable(why)) => Err(unreadable(&why)),
        Some(OpenAssetState::Ready { saved: false, .. }) => Err(UNSAVED.to_owned()),
        Some(OpenAssetState::Ready { text: now, .. }) if revision(&now) != closed.held => {
            Err(CHANGED.to_owned())
        }
        Some(OpenAssetState::Ready { .. }) => {
            (editor.replace)(&closed.file.path, &closed.text, cx)
                .map_err(|why| format!("{why}."))?;
            Ok(Begun::Saving)
        }
    }
}

/// A file that no editor has, to be replaced.
struct Closed {
    file: AssetFile,
    companions: Option<&'static AssetCompanions>,
    /// The [`revision`] it has to have still.
    held: String,
    text: String,
}

impl Closed {
    /// Write it after the writes of it asked for before.
    fn write(self) -> Writing {
        let path = self.file.path.clone();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let title = format!("Write {name}");
        writes::write_to(vec![path], title, move || self.write_now())
    }

    fn write_now(self) -> Result<Vec<String>, String> {
        let beside = self
            .ready()
            .map_err(|why| format!("{why} {NOTHING_WRITTEN}"))?;
        // The file itself comes last: until then it goes with nothing new.
        let mut done = Vec::new();
        for (path, CompanionFile { name, contents }) in beside {
            virtual_fs::save_file(&path, &contents)
                .map_err(|error| self.stopped(&done, format!("{name}: {error}.")))?;
            done.push(name);
        }
        virtual_fs::save_file(&self.file.path, self.text.as_bytes())
            .map_err(|error| self.stopped(&done, format!("{error}.")))?;
        Ok(done)
    }

    /// The files to write beside it, once it is sure that it can be written.
    fn ready(&self) -> Result<Vec<(PathBuf, CompanionFile)>, String> {
        let path = &self.file.path;
        let now = virtual_fs::read_to_string(path).map_err(|error| format!("{error}."))?;
        if revision(&now) != self.held {
            return Err(CHANGED.to_owned());
        }
        let Some(companions) = self.companions else {
            return Ok(Vec::new());
        };
        let files = (companions.files)(&self.file, &self.text)
            .map_err(|why| format!("What is saved with it cannot be made: {why}."))?;
        let placed = files.into_iter().map(|file| {
            let path = target::beside(&self.file, &file.name);
            path.map(|path| (path, file))
        });
        placed.collect()
    }

    /// What to tell when a write failed after those of `done`.
    fn stopped(&self, done: &[String], why: String) -> String {
        match done {
            [] => format!("{why} {NOTHING_WRITTEN}"),
            done => format!(
                "{why} {} is as it was, but {} beside it was written already and goes with the \
                 new contents. Write the file again.",
                self.file.relative,
                done.join(", ")
            ),
        }
    }
}

/// Wait until a closed file is written, for as long as `limit`.
pub(super) fn written(mut done: Writing, text: String, limit: Duration) -> Result<Stored, String> {
    let deadline = Instant::now() + limit;
    loop {
        match done.try_recv() {
            Ok(Some(Ok(beside))) => {
                return Ok(Stored {
                    text,
                    open: false,
                    beside,
                });
            }
            Ok(Some(Err(why))) => return Err(why),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(LOOK / 10),
            Ok(None) => {
                return Err(
                    "The disk has not finished the write yet, and may still finish it. Read the \
                     file before you try again."
                        .to_owned(),
                );
            }
            Err(_) => {
                return Err(
                    "The write failed, and the engine log says why. Read the file before \
                            you try again."
                        .to_owned(),
                );
            }
        }
    }
}

/// Wait until the editor has saved `text`.
fn saved(editor: AssetEditor, path: &Path, text: String) -> Result<Stored, String> {
    let deadline = Instant::now() + SAVE_WAIT;
    loop {
        let at = path.to_path_buf();
        match ui_common::ui_call::call(UI_WAIT, move |cx| (editor.look)(&at, cx)) {
            Ok(Some(OpenAssetState::Ready {
                text, saved: true, ..
            })) => {
                return Ok(Stored {
                    text,
                    open: true,
                    beside: Vec::new(),
                });
            }
            Ok(Some(OpenAssetState::Ready {
                save_failed: Some(why),
                ..
            })) => {
                return Err(format!(
                    "The editor holds the new contents, as one step of its undo history, but \
                     could not save them: {why}. The file on disk is as it was."
                ));
            }
            // Its tab was closed meanwhile.
            Ok(None) => break,
            _ => {}
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(LOOK);
    }
    let on_disk = virtual_fs::read_to_string(path).unwrap_or_default();
    if revision(&on_disk) == revision(&text) {
        return Ok(Stored {
            text,
            open: false,
            beside: Vec::new(),
        });
    }
    Err(
        "The editor took the new contents, as one step of its undo history, but has not saved \
         them yet. Read the file before you try again."
            .to_owned(),
    )
}
