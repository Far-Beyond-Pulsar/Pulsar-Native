//! Problems panel findings for what a streaming level keeps loaded
//! (`engine_backend::scene::level_streaming`). The level as last saved is
//! read on a worker when it is opened and after each save.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine_backend::scene::level_streaming::{KeptGroup, KeptReason, StreamingReport};
use engine_backend::scene::{PreparedLevelFile, RuntimeLevel};
use pulsar_findings::{Action, Callback, Category, Finding, Severity};

use super::level_file_findings;
use crate::state::picked_sizes::PickedSizes;
use crate::LevelEditorState;

type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;

/// A level is worth reporting when at least this many of its objects stay,
const KEPT_MANY: usize = 500;
/// or this share of them.
const KEPT_SHARE: f64 = 0.2;
/// The causes listed one by one; the rest are summed up.
const LISTED: usize = 10;

/// Levels saved since the editor started: a change asks for a new report.
static SAVES: AtomicU64 = AtomicU64::new(0);
/// Objects a finding's button asked to select, and their level.
static ASKED: Mutex<Option<(PathBuf, Vec<String>)>> = Mutex::new(None);

pub(crate) fn level_saved() {
    SAVES.fetch_add(1, Ordering::Relaxed);
}

/// One level editor's findings; dropping it takes them down.
#[derive(Default)]
pub(crate) struct StreamingFindings {
    seen: Option<(PathBuf, u64)>,
    /// The newest report asked for: an older one that ends late says nothing.
    latest: Arc<AtomicU64>,
}

impl StreamingFindings {
    /// Ask for a new report when the level changed or was saved, and give the
    /// objects a finding asked to select. No file access here.
    pub(crate) fn follow(&mut self, state: &StateArc) -> Option<Vec<String>> {
        let path = state.read().scene.current_scene.clone();
        let now = path.map(|path| (path, SAVES.load(Ordering::Relaxed)));
        if now != self.seen {
            let asked = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some((old, _)) = &self.seen {
                if now.as_ref().map(|(path, _)| path) != Some(old) {
                    take_down(old);
                }
            }
            if let Some((path, _)) = &now {
                report(state, path.clone(), asked, self.latest.clone());
            }
            self.seen = now;
        }

        let (path, _) = self.seen.as_ref()?;
        let mut asked = ASKED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if asked.as_ref().is_some_and(|(level, _)| level == path) {
            return asked.take().map(|(_, ids)| ids);
        }
        None
    }
}

impl Drop for StreamingFindings {
    fn drop(&mut self) {
        self.latest.fetch_add(1, Ordering::Relaxed);
        if let Some((path, _)) = &self.seen {
            take_down(path);
        }
    }
}

fn source(level: &Path) -> String {
    format!("Level streaming#{}", level.display())
}

/// The level is closed: nothing is said of it any more.
fn take_down(level: &Path) {
    pulsar_findings::publish(&source(level), Vec::new());
    pulsar_findings::publish(&level_file_findings::source(level), Vec::new());
}

fn report(state: &StateArc, path: PathBuf, asked: u64, latest: Arc<AtomicU64>) {
    let state = state.clone();
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Check level streaming",
            "Level",
            editor_task_queue::TaskDuration::Short,
        ),
        move |task| {
            task.set_phase("Reading the level");
            let findings = match RuntimeLevel::prepare_for_project(&path) {
                Ok(level) => {
                    let report = level.streaming_report();
                    if latest.load(Ordering::Relaxed) == asked {
                        let sizes = report.as_ref().map(|report| report.sizes);
                        state.write().scene.picked_sizes = sizes.map(|sizes| {
                            PickedSizes::new(path.clone(), level.world_settings(), sizes)
                        });
                    }
                    report.map_or_else(Vec::new, |report| findings(&path, &level, &report))
                }
                Err(error) => {
                    tracing::warn!("Level streaming was not checked: {error}");
                    if latest.load(Ordering::Relaxed) == asked {
                        state.write().scene.picked_sizes = None;
                    }
                    Vec::new()
                }
            };
            if latest.load(Ordering::Relaxed) == asked {
                pulsar_findings::publish(&source(&path), findings);
            }
            let of_files = level_file_findings::findings(&path);
            if latest.load(Ordering::Relaxed) == asked {
                pulsar_findings::publish(&level_file_findings::source(&path), of_files);
            }
            Ok(())
        },
    );
}

fn findings(path: &Path, level: &PreparedLevelFile, report: &StreamingReport) -> Vec<Finding> {
    // A camera always stays and nobody can change that; the other was asked for.
    let mut groups: Vec<&KeptGroup> = report
        .kept
        .iter()
        .filter(|group| !matches!(group.reason, KeptReason::Camera | KeptReason::AlwaysLoaded))
        .collect();
    let kept: usize = groups.iter().map(|group| group.objects).sum();
    let all = report.streaming + report.kept_objects();
    if kept == 0 || (kept < KEPT_MANY && (kept as f64) < all as f64 * KEPT_SHARE) {
        return Vec::new();
    }
    groups.sort_by(|a, b| b.objects.cmp(&a.objects).then(a.reason.cmp(&b.reason)));
    let name = |id: &str| level.object_name(id).unwrap_or(id).to_owned();
    let subject = format!(
        "Level streaming: {}",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    let rest = groups.split_off(groups.len().min(LISTED));
    let mut findings: Vec<Finding> = groups
        .into_iter()
        .map(|group| {
            let (key, cause, advice) = describe(&group.reason, name);
            let causes = group.causes.clone();
            // The button's id says what it selects, so new causes replace it.
            let mut hasher = DefaultHasher::new();
            causes.hash(&mut hasher);
            let id = format!(
                "streaming-select|{}|{key}|{}",
                path.display(),
                hasher.finish()
            );
            let level_path = path.to_path_buf();
            let select = Callback::new(id, move || {
                *ASKED
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some((level_path.clone(), causes.clone()));
            });
            Finding::new(
                key,
                Category::Performance,
                Severity::Info,
                format!("{} stay loaded: {cause}", counted(group.objects)),
            )
            .detail(format!("{advice} Counted in the level as last saved."))
            .subject(subject.clone())
            .metric(counted(group.objects))
            .action("Select these objects", Action::Run(select))
        })
        .collect();
    if !rest.is_empty() {
        let objects = rest.iter().map(|group| group.objects).sum();
        findings.push(
            Finding::new(
                "other-causes",
                Category::Performance,
                Severity::Info,
                format!("{} stay loaded for other reasons", counted(objects)),
            )
            .detail(format!("{} smaller causes are not listed.", rest.len()))
            .subject(subject)
            .metric(counted(objects)),
        );
    }
    findings
}

fn counted(objects: usize) -> String {
    match objects {
        1 => "1 object".into(),
        many => format!("{many} objects"),
    }
}

/// A reason's stable key, what it says in a title and what to do about it.
fn describe(reason: &KeptReason, name: impl Fn(&str) -> String) -> (String, String, &'static str) {
    match reason {
        KeptReason::Camera => ("camera".into(), "cameras".into(), "Cameras always stay."),
        KeptReason::AlwaysLoaded => (
            "always".into(),
            "set to Always Loaded".into(),
            "Turn Always Loaded off in the Properties panel to let them leave.",
        ),
        KeptReason::CoordinateSpace => (
            "space".into(),
            "rigid frames or content spaces".into(),
            "What defines or belongs to a space always stays.",
        ),
        KeptReason::UndeclaredClass(class) => (
            format!("class|{class}"),
            format!("class `{class}` does not stream"),
            "Its plugin has not said that it may leave. An object with any such component stays, \
             with everything under it. Move the component elsewhere if the object should stream.",
        ),
        KeptReason::UnknownReach(class) => (
            format!("reach|{class}"),
            format!("`{class}` has no known size"),
            "A mesh must be a .mesh asset to stream. A directional light always stays.",
        ),
        KeptReason::ReferencedBy(id) => (
            format!("referenced|{id}"),
            format!("referenced by `{}`", name(id)),
            "An object named from outside its tree stays so the reference cannot break. Remove \
             the reference if it is not needed.",
        ),
        KeptReason::GroupTooLarge => (
            "group".into(),
            "too many or too far apart to stream with what names them".into(),
            "Objects that name each other stream together when they are near each other. Place \
             them closer, or remove a reference that is not needed.",
        ),
        KeptReason::BehaviourClass(class) => (
            format!("behaviour|{class}"),
            format!("`{class}` acts by itself"),
            "An object that acts while nobody is near stays, with everything under it.",
        ),
        KeptReason::ResidentClass(class) => (
            format!("resident|{class}"),
            format!("`{class}` is looked up from anywhere"),
            "Something far away may ask for it, so it stays.",
        ),
        KeptReason::NoExtent => (
            "no-extent".into(),
            "nothing says how far they matter".into(),
            "An object streams when it, or something under it, has a size: a mesh or a light.",
        ),
        KeptReason::ReferencedByLevel => (
            "referenced-by-level".into(),
            "referenced by World Settings".into(),
            "An object the level's settings name stays.",
        ),
        KeptReason::KeptBySave => (
            "save".into(),
            "a saved game mentions them".into(),
            "What a save mentions stays.",
        ),
        KeptReason::BlueprintBinding => (
            "binding".into(),
            "old Blueprint bindings".into(),
            "Open and save the level to turn the binding into a class instance.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::level_streaming::StreamingSettings;

    fn report(streaming: usize, objects: usize, reason: KeptReason) -> StreamingReport {
        StreamingReport {
            sizes: StreamingSettings::DEFAULT,
            streaming,
            kept: vec![KeptGroup {
                reason,
                causes: vec!["a".into()],
                objects,
            }],
        }
    }

    fn listed(report: &StreamingReport) -> Vec<Finding> {
        let level = PreparedLevelFile::empty(&Default::default());
        findings(Path::new("levels/town.level"), &level, report)
    }

    #[test]
    fn only_a_kept_part_that_matters_is_listed() {
        let class = || KeptReason::UndeclaredClass("Door".into());
        assert!(
            listed(&report(95, 5, class())).is_empty(),
            "5% of a small level"
        );
        assert!(listed(&report(0, 1, KeptReason::Camera)).is_empty());
        assert_eq!(listed(&report(75, 25, class())).len(), 1, "a quarter");
        let many = listed(&report(100_000, 500, class()));
        assert_eq!(
            many[0].title,
            "500 objects stay loaded: class `Door` does not stream"
        );
        assert_eq!(many[0].key, "class|Door");
    }
}
