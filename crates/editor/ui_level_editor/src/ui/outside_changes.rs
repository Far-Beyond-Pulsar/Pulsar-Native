//! Hears of changes that other programs make to the files of the open level,
//! has them followed (`state::outside`), and lists what needs somebody's choice
//! in the Problems panel.

use rust_i18n::t;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use engine_fs::watchers::{watch_folder, FileWatch, Touched};
use pulsar_findings::{Action, Callback, Category, Finding, Severity};

use crate::scene_edit::outside::{Choice, Conflict, Report};
use crate::scene_edit::{one_file, split_files};
use crate::state::outside::look;
use crate::LevelEditorState;

type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;
/// What changed since the last look; `None`: nothing.
type Heard = Arc<Mutex<Option<Touched>>>;

/// The shortest time between two looks at the files. A file that is replaced is
/// missing for less, so one missing at two looks is deleted. A guess.
const PAUSE: Duration = Duration::from_millis(500);
/// The pause doubles with each look in vain, up to this. While somebody drags an
/// object that is to be followed, all are. A guess at what is still soon enough.
const LONGEST_PAUSE: Duration = Duration::from_secs(10);
/// Entries of one sort listed one by one; the rest are summed up.
const LISTED: usize = 20;

/// Saves that found files changed by another program.
static REFUSED: AtomicU64 = AtomicU64::new(0);
/// What a finding's button chose, and for which level.
static CHOSEN: Mutex<Vec<(PathBuf, Choice)>> = Mutex::new(Vec::new());

/// A save of a level failed, perhaps because of a change no watcher reported.
pub(crate) fn save_failed() {
    REFUSED.fetch_add(1, Ordering::Relaxed);
}

/// What one level editor hears of its level; dropping it takes its findings
/// down.
#[derive(Default)]
pub(crate) struct OutsideChanges {
    /// The file and the epoch of the level that is watched.
    level: Option<(PathBuf, u64)>,
    watches: Vec<FileWatch>,
    heard: Heard,
    /// [`REFUSED`] at the last look.
    refused: u64,
    /// Looks in vain since the last one that ended.
    vain: Arc<AtomicU32>,
    looking: Arc<AtomicBool>,
    last: Option<Instant>,
    /// Another number for each level: a look that ends late says nothing.
    current: Arc<AtomicU64>,
}

fn hear(heard: &Heard, touched: Touched) {
    let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
    heard.get_or_insert_default().add(touched);
}

/// Says that a look ended, in whatever way.
struct Looking(Arc<AtomicBool>);

impl Drop for Looking {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl OutsideChanges {
    /// Watch the open level, and look at its files when they changed and
    /// nothing else goes on with it. No file access here.
    pub(crate) fn follow(&mut self, state: &StateArc) {
        let (level, busy) = {
            let state = state.read();
            let scene = &state.scene;
            let path = scene.current_scene.clone();
            let level = path.map(|path| (path, scene.level_epoch));
            (level, scene.cannot_follow())
        };
        if level != self.level {
            self.watch(level);
        }
        let Some((path, _)) = &self.level else {
            return;
        };
        let refused = REFUSED.load(Ordering::Relaxed);
        let chosen = {
            let all = CHOSEN.lock().unwrap_or_else(PoisonError::into_inner);
            all.iter().any(|(level, _)| level == path)
        };
        let heard = {
            let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
            heard.is_some()
        };
        // Six doublings are more than the longest pause.
        let vain = self.vain.load(Ordering::Relaxed).min(6);
        let pause = PAUSE.saturating_mul(1 << vain).min(LONGEST_PAUSE);
        let too_soon = self.last.is_some_and(|last| last.elapsed() < pause);
        let asked = heard || chosen || refused != self.refused;
        if busy || too_soon || !asked {
            return;
        }
        if self.looking.swap(true, Ordering::AcqRel) {
            return;
        }
        let looking = Looking(self.looking.clone());
        let heard = {
            let mut heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
            heard.take()
        };
        let mut touched = heard.unwrap_or_default();
        if refused != self.refused {
            // No watcher told of what the save found.
            touched = Touched::All;
        }
        self.refused = refused;
        self.last = Some(Instant::now());
        let is_there = {
            let state = state.read();
            let world = state.scene.world();
            split_files::files_of(&world).is_some()
                || one_file::known(&one_file::of(&world), path).is_some()
        };
        if !is_there {
            // It is not in the world yet, or was never saved.
            self.vain.fetch_add(1, Ordering::Relaxed);
            hear(&self.heard, touched);
            return;
        }
        self.look(state, path.clone(), touched, looking);
    }

    fn watch(&mut self, level: Option<(PathBuf, u64)>) {
        self.stop();
        self.level = level;
        let Some((path, _)) = &self.level else {
            return;
        };
        let told = || {
            let heard = self.heard.clone();
            move |touched: &Touched| hear(&heard, touched.clone())
        };
        // The level's own file as a folder too: a checkout replaces it first,
        // and the look should come after the objects.
        self.watches = vec![
            watch_folder(path.clone(), told()),
            watch_folder(level_files::objects_folder(path), told()),
        ];
        self.refused = REFUSED.load(Ordering::Relaxed);
        self.vain.store(0, Ordering::Relaxed);
        // What changed while the level was read, nobody told.
        hear(&self.heard, Touched::All);
    }

    fn stop(&mut self) {
        self.watches.clear();
        self.current.fetch_add(1, Ordering::AcqRel);
        self.heard = Heard::default();
        if let Some((path, _)) = &self.level {
            pulsar_findings::publish(&source(path), Vec::new());
            drop(take_chosen(path));
        }
    }

    fn look(&self, state: &StateArc, path: PathBuf, touched: Touched, looking: Looking) {
        let state = state.clone();
        let (heard, vain) = (self.heard.clone(), self.vain.clone());
        let current = self.current.clone();
        let asked = current.load(Ordering::Acquire);
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Follow changed level files",
                "Level",
                editor_task_queue::TaskDuration::Short,
            ),
            move |task| {
                let _looking = looking;
                task.set_phase("Comparing the level with its files");
                let chosen = take_chosen(&path);
                let looked = look(&state, &path, &touched, &chosen);
                if current.load(Ordering::Acquire) != asked {
                    return looked.map(|_| ());
                }
                if let Ok(Some(report)) = &looked {
                    pulsar_findings::publish(&source(&path), findings(&path, report));
                    vain.store(0, Ordering::Relaxed);
                    if report.look_again {
                        hear(&heard, Touched::default());
                    }
                    return Ok(());
                }
                if let Err(error) = &looked {
                    let failed = vec![of_failure(error).subject(subject(&path))];
                    pulsar_findings::publish(&source(&path), failed);
                }
                // Nothing of it is lost: the next look has it.
                vain.fetch_add(1, Ordering::Relaxed);
                hear(&heard, touched);
                let again = chosen.into_iter().map(|it| (path.clone(), it));
                let mut all = CHOSEN.lock().unwrap_or_else(PoisonError::into_inner);
                all.extend(again);
                looked.map(|_| ())
            },
        );
    }
}

impl Drop for OutsideChanges {
    fn drop(&mut self) {
        self.stop();
    }
}

fn take_chosen(level: &Path) -> Vec<Choice> {
    let mut all = CHOSEN.lock().unwrap_or_else(PoisonError::into_inner);
    let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *all)
        .into_iter()
        .partition(|(path, _)| path == level);
    *all = others;
    mine.into_iter().map(|(_, choice)| choice).collect()
}

fn source(level: &Path) -> String {
    format!("Level changed outside#{}", level.display())
}

/// The button that makes `choice` for `level`.
fn choose(level: &Path, choice: Choice) -> Action {
    let path = level.to_path_buf();
    // The id says what it chooses, so another choice replaces it.
    let mut hasher = DefaultHasher::new();
    format!("{choice:?}").hash(&mut hasher);
    let id = format!("level-outside|{}|{}", level.display(), hasher.finish());
    Action::Run(Callback::new(id, move || {
        let mut all = CHOSEN.lock().unwrap_or_else(PoisonError::into_inner);
        all.push((path.clone(), choice.clone()));
    }))
}

fn findings(level: &Path, report: &Report) -> Vec<Finding> {
    let mut findings = of_level(level, report);
    findings.extend(of_conflicts(level, &report.conflicts));
    findings.extend(of_unreadable(&report.unreadable));
    let subject = subject(level);
    let all = findings.into_iter();
    all.map(|finding| finding.subject(subject.clone()))
        .collect()
}

fn subject(level: &Path) -> String {
    let name = level.file_stem().unwrap_or_default().to_string_lossy();
    format!("Level files: {name}")
}

fn finding(key: impl Into<String>, severity: Severity, title: String, detail: &str) -> Finding {
    Finding::new(key, Category::Project, severity, title).detail(detail)
}

/// A look that ended with `error`.
fn of_failure(error: &str) -> Finding {
    finding(
        "failed",
        Severity::Warning,
        "The files of the open level could not be compared with it".into(),
        &format!(
            "{error}. What another program changed is not shown for now. The editor tries \
             again by itself. A save still writes over no change it finds."
        ),
    )
}

/// What is said of the level as a whole.
fn of_level(level: &Path, report: &Report) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let Some(why) = &report.not_split {
        findings.push(finding(
            "not-split",
            Severity::Error,
            "The open level cannot be compared with its files".into(),
            &format!(
                "{why}. The editor shows the level as it was, and does not save over the files. \
                 Repair the level's file, or open the level again. Save As keeps what is open \
                 under another name."
            ),
        ));
    }
    if report.header {
        let kept = finding(
            "settings",
            Severity::Warning,
            "The level's settings changed outside the editor".into(),
            "World Settings, or what plugins keep in the level, changed in another program. The \
             editor shows what it had, and does not save its own over it. Open the level again \
             to have the settings of the file.",
        );
        findings.push(kept.action("Keep the editor's", choose(level, Choice::KeepHeader)));
    }
    if report.file_changed {
        let changed = finding(
            "file",
            Severity::Error,
            t!("LevelEditor.FileChanged.Title").to_string(),
            "Another program or window wrote it, a git pull for example. A save does not write \
             over it until you choose. Keep the editor's to have the next save replace the file, \
             or open the file's and lose what is not saved here. Save As under another name \
             keeps both.",
        );
        findings.push(
            changed
                .action("Keep the editor's", choose(level, Choice::KeepFile))
                .action("Open the file's", choose(level, Choice::TakeFile)),
        );
    }
    if report.waiting > 0 {
        findings.push(finding(
            "waiting",
            Severity::Warning,
            format!("Changed outside and not shown: {} objects", report.waiting),
            "There are too many to follow at once, or they need a closed region or an object \
             that is moved or deleted here. Their files stay as they are when the level is \
             saved, and what you edited in the same objects is not saved. Open the level again \
             to see them. Save As keeps what is open under another name.",
        ));
    }
    findings
}

fn of_conflicts(level: &Path, conflicts: &[Conflict]) -> Vec<Finding> {
    let mut findings = Vec::new();
    if conflicts.len() > 1 {
        let ids = || conflicts.iter().map(|it| it.id.clone()).collect();
        let all = finding(
            "conflicts",
            Severity::Error,
            format!("{} objects changed here and outside", conflicts.len()),
            "The first of them are listed one by one. These buttons choose for all.",
        );
        findings.push(
            all.action(
                "Keep all of the editor's",
                choose(level, Choice::Keep(ids())),
            )
            .action(
                "Take all from the files",
                choose(level, Choice::Take(ids())),
            ),
        );
    }
    for conflict in conflicts.iter().take(LISTED) {
        let there = if conflict.deleted_there {
            "deleted"
        } else {
            "changed"
        };
        let name = &conflict.name;
        let ids = vec![conflict.id.clone()];
        let conflict = finding(
            format!("conflict|{}", conflict.id),
            Severity::Error,
            format!("{name} has unsaved changes here and was {there} outside"),
            "Neither is lost until you choose: a save leaves its file as it is. Keep the \
             editor's to have the next save replace the file, or take the file's and lose the \
             unsaved changes of this object.",
        );
        findings.push(
            conflict
                .action(
                    "Keep the editor's",
                    choose(level, Choice::Keep(ids.clone())),
                )
                .action("Take the file's", choose(level, Choice::Take(ids))),
        );
    }
    findings
}

fn of_unreadable(files: &[(PathBuf, String)]) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (file, error) in files.iter().take(LISTED) {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let unreadable = finding(
            format!("unreadable|{}", file.display()),
            Severity::Error,
            format!("{name} changed outside and cannot be read"),
            &format!(
                "{error}. It may be half written, or hold the marks of a merge. The open level \
                 stays as it was, and a save leaves the file as it is, also when you edited the \
                 object here. Repair the file, or delete it: the change is followed then, or \
                 you can choose between the two."
            ),
        );
        let open = Action::OpenFile {
            path: file.clone(),
            line: 1,
            column: 1,
        };
        findings.push(unreadable.action("Open the file", open));
    }
    if files.len() > LISTED {
        findings.push(finding(
            "more-unreadable",
            Severity::Error,
            format!("{} more files cannot be read", files.len() - LISTED),
            "Repair those that are listed first.",
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The buttons reach the level they are about, and no other.
    #[test]
    fn a_conflict_offers_both_sides() {
        let level = Path::new("outside-test/town.level");
        let conflict = |number: usize| Conflict {
            id: format!("id-{number}"),
            name: format!("House {number}"),
            deleted_there: false,
        };
        let report = Report {
            conflicts: (0..LISTED + 5).map(conflict).collect(),
            ..Report::default()
        };
        let found = findings(level, &report);
        assert_eq!(found.len(), 1 + LISTED);
        let [keep, take] = found[1].actions.as_slice() else {
            panic!("two buttons");
        };
        for button in [keep, take] {
            let Action::Run(run) = &button.action else {
                panic!("the button acts");
            };
            run.run();
        }
        assert!(take_chosen(Path::new("outside-test/city.level")).is_empty());
        let chosen = take_chosen(level);
        assert!(matches!(&chosen[0], Choice::Keep(ids) if *ids == ["id-0"]));
        assert!(matches!(&chosen[1], Choice::Take(ids) if *ids == ["id-0"]));
        assert!(take_chosen(level).is_empty());
        assert!(findings(level, &Report::default()).is_empty());
    }
}
