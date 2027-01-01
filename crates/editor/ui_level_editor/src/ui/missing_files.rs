//! Problems panel findings for the assets that objects of the open level name
//! and that cannot be loaded: a mesh, a material or a texture that was deleted,
//! moved outside the editor or is damaged. The world says which failed
//! (`World::failed_assets`); this adds the objects that use each.
//!
//! Only what is in the world is known: an object of a streaming level that is
//! out, or of a closed region, is listed once it is in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{asset_users, Name, SceneWorldExt};
use pulsar_findings::{Category, Finding, Location, Severity};
use pulsar_scenedb::{AssetId, FailedAsset, World};

use super::streaming_findings::select_objects;
use crate::LevelEditorState;

type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;

/// Between two looks at what failed. Finding the objects waits for a change.
const PAUSE: Duration = Duration::from_secs(1);
/// Between two searches for the objects while the same files are missing: others
/// may use them now, or have another name. A guess at what is soon enough.
const SEARCH_AGAIN: Duration = Duration::from_secs(10);
/// Files listed one by one; the rest are summed up.
const LISTED: usize = 50;
/// Objects named in a finding.
const NAMED: usize = 5;

/// What the objects have to be found for again when it changes: the level and,
/// of each asset that failed, its reason and how many references it has.
type Seen = (Option<PathBuf>, Vec<(FailedAsset, i64)>);

/// One level editor's findings; dropping it takes them down.
#[derive(Default)]
pub(crate) struct MissingFiles {
    seen: Seen,
    last: Option<Instant>,
    /// When the objects were last searched for, and the world's revision then.
    searched: Option<(Instant, u64)>,
    looking: Arc<AtomicBool>,
    /// Another number for each look: one that ends late says nothing.
    latest: Arc<AtomicU64>,
}

impl MissingFiles {
    /// Look at what the open level could not load. While the game plays, the
    /// list stays as it was.
    pub(crate) fn follow(&mut self, state: &StateArc) {
        let too_soon = self.last.is_some_and(|last| last.elapsed() < PAUSE);
        if too_soon || self.looking.load(Ordering::Acquire) {
            return;
        }
        self.last = Some(Instant::now());
        let (now, revision): (Seen, u64) = {
            let state = state.read();
            if state.scene.has_play_snapshot() {
                return;
            }
            let world = state.scene.world();
            let failed = world.failed_assets().into_iter();
            let failed = failed.map(|asset| {
                let references = world.asset_ref_count(asset.id);
                (asset, references)
            });
            let seen = (state.scene.current_scene.clone(), failed.collect());
            (seen, world.revision())
        };
        let is_old = self.searched.is_some_and(|(at, then)| {
            !now.1.is_empty() && then != revision && at.elapsed() >= SEARCH_AGAIN
        });
        if now == self.seen && !is_old {
            return;
        }
        if now.0 != self.seen.0 {
            take_down(self.seen.0.as_deref());
        }
        self.seen = now;
        self.searched = Some((Instant::now(), revision));
        let asked = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        let (level, failed) = self.seen.clone();
        if failed.is_empty() {
            take_down(level.as_deref());
            return;
        }
        self.looking.store(true, Ordering::Release);
        let looking = Looking(self.looking.clone());
        let (state, latest) = (state.clone(), self.latest.clone());
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Find objects with missing files",
                "Level",
                editor_task_queue::TaskDuration::Short,
            ),
            move |_| {
                let _looking = looking;
                let failed: Vec<FailedAsset> = failed.into_iter().map(|(asset, _)| asset).collect();
                let findings = findings(level.as_deref(), &state.read().scene.world(), &failed);
                if latest.load(Ordering::Relaxed) == asked {
                    pulsar_findings::publish(&source(level.as_deref()), findings);
                }
                Ok(())
            },
        );
    }
}

impl Drop for MissingFiles {
    fn drop(&mut self) {
        self.latest.fetch_add(1, Ordering::Relaxed);
        take_down(self.seen.0.as_deref());
    }
}

/// Says that a look ended, in whatever way.
struct Looking(Arc<AtomicBool>);

impl Drop for Looking {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn source(level: Option<&Path>) -> String {
    let level = level.map_or_else(|| "new level".into(), |level| level.to_string_lossy());
    format!("Missing files#{level}")
}

fn take_down(level: Option<&Path>) {
    pulsar_findings::publish(&source(level), Vec::new());
}

/// The objects that use each of `failed`, by id, with their names.
fn objects_using(world: &World, failed: &[FailedAsset]) -> Vec<BTreeMap<String, String>> {
    let ids: Vec<AssetId> = failed.iter().map(|asset| asset.id).collect();
    let objects = asset_users::objects_using(world, &ids).into_iter();
    let objects = objects.map(|objects| {
        let named = objects.into_iter().filter_map(|object| {
            let id = world.stable_id_of(object)?.to_string();
            let name = world.get::<Name>(object).map(|name| name.0.clone());
            Some((id.clone(), name.unwrap_or(id)))
        });
        named.collect()
    });
    objects.collect()
}

/// One finding for each file that objects of `world` miss.
fn findings(level: Option<&Path>, world: &World, failed: &[FailedAsset]) -> Vec<Finding> {
    let objects = objects_using(world, failed);
    let mut files: Vec<_> = failed.iter().zip(objects).collect();
    // One that no object uses is not of the level: a preview's, say.
    files.retain(|(_, objects)| !objects.is_empty());
    let more = files.len().saturating_sub(LISTED);
    files.truncate(LISTED);
    let mut findings: Vec<Finding> = files
        .into_iter()
        .map(|(asset, objects)| of_file(level, asset, &objects))
        .collect();
    if more > 0 {
        findings.push(
            Finding::new(
                "more",
                Category::Project,
                Severity::Error,
                format!("{more} more files that objects use cannot be loaded"),
            )
            .detail("Repair those that are listed first.")
            .subject("Missing files"),
        );
    }
    findings
}

fn of_file(
    level: Option<&Path>,
    asset: &FailedAsset,
    objects: &BTreeMap<String, String>,
) -> Finding {
    let source = plain(&asset.source);
    let file = Path::new(&source);
    let name = file.file_name().unwrap_or(file.as_os_str());
    let name = name.to_string_lossy().into_owned();
    let used = match objects.len() {
        1 => "1 object uses it".to_owned(),
        many => format!("{many} objects use it"),
    };
    let mut names: Vec<&str> = objects.values().map(String::as_str).take(NAMED).collect();
    let rest = match objects.len() - names.len() {
        0 => String::new(),
        rest => format!(" and {rest} more"),
    };
    names.sort_unstable();
    let key = format!("{}|{}", asset.kind, asset.source);
    let finding = Finding::new(
        key.clone(),
        Category::Project,
        Severity::Error,
        format!("{name} cannot be loaded: {used}"),
    )
    .detail(format!(
        "Used by {}{rest}. Put the file back at {}, or choose another one for these objects. {}.",
        names.join(", "),
        source,
        plain(asset.reason.trim_end_matches('.')),
    ))
    .subject(name)
    .location(Location::Asset(file.to_path_buf()));
    // A button reaches a level by its file.
    let Some(level) = level else { return finding };
    let ids = objects.keys().cloned().collect();
    finding.action("Select these objects", select_objects(level, &key, ids))
}

/// `text` with the paths in it as people write them, without the `\\?\` that
/// Windows puts before a full one.
fn plain(text: &str) -> String {
    text.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::SpawnObject;
    use pulsar_findings::Action;
    use pulsar_scenedb::{register_loader, SceneStore};

    #[derive(Clone, Copy, SceneStore)]
    struct Shows {
        asset: AssetId,
    }

    const KIND: &str = "missing-files-test";

    fn place(world: &mut World, id: &str, name: &str, file: &str) {
        let object = SpawnObject::new(name).with_id(id);
        let object = world.spawn_object(object).unwrap();
        let asset = AssetId::declare(KIND, file);
        world.insert(object, Shows { asset });
    }

    fn listed(level: &Path) -> Vec<Finding> {
        let published = pulsar_findings::snapshot();
        let source = source(Some(level));
        let mut of_level = published.iter().filter(|(name, _)| **name == source);
        of_level
            .next()
            .map_or_else(Vec::new, |(_, found)| found.to_vec())
    }

    /// The whole way: from objects in an editor's world to the panel and back
    /// to a selection.
    #[test]
    fn a_file_that_is_not_there_is_listed_with_its_objects_until_it_is_back() {
        let there = Arc::new(AtomicBool::new(false));
        let is_there = there.clone();
        register_loader(KIND, move |file| {
            match file.contains("rock") && !is_there.load(Ordering::Relaxed) {
                true => Err("No such file".into()),
                false => Ok(Arc::new(())),
            }
        });
        let level = PathBuf::from("missing-files-test/town.level");
        let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::default()));
        let settle = |state: &StateArc| {
            let state = state.read();
            let mut world = state.scene.world_mut();
            assert!(world.resolve_assets_blocking(Duration::from_secs(10)));
        };
        state.write().scene.current_scene = Some(level.clone());
        {
            let state = state.read();
            let mut world = state.scene.world_mut();
            place(&mut world, "a", "Cliff", "assets/rock.thing");
            place(&mut world, "b", "Arch", "assets/rock.thing");
            place(&mut world, "c", "Tree", "assets/tree.thing");
        }
        settle(&state);

        let mut missing = MissingFiles::default();
        let mut look = |until: usize| {
            let start = Instant::now();
            while listed(&level).len() != until {
                assert!(start.elapsed() < Duration::from_secs(20), "{until}");
                missing.last = None;
                missing.follow(&state);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        look(1);
        let found = listed(&level).remove(0);
        assert_eq!(found.title, "rock.thing cannot be loaded: 2 objects use it");
        assert!(
            found.detail.starts_with("Used by Arch, Cliff. "),
            "{}",
            found.detail
        );
        assert!(
            found.detail.contains("assets/rock.thing"),
            "{}",
            found.detail
        );
        assert!(found.detail.ends_with("No such file."), "{}", found.detail);
        let Action::Run(select) = &found.actions[0].action else {
            panic!("the button selects");
        };
        select.run();
        let mut streaming = crate::ui::streaming_findings::StreamingFindings::default();
        let asked = streaming.follow(&state).expect("objects to select");
        assert_eq!(asked, ["a", "b"]);

        there.store(true, Ordering::Relaxed);
        {
            let state = state.read();
            let mut world = state.scene.world_mut();
            assert_eq!(world.asset_source_changed("assets/rock.thing"), 1);
        }
        settle(&state);
        look(0);
    }

    #[test]
    fn a_full_path_of_windows_is_shown_as_people_write_it() {
        let asset = FailedAsset {
            id: AssetId::declare(KIND, "gone"),
            kind: "mesh",
            source: r"\\?\C:\game\meshes\gone.fbx".into(),
            reason: r"could not load '\\?\C:\game\meshes\gone.fbx'".into(),
        };
        let objects = BTreeMap::from([("a".to_owned(), "Cliff".to_owned())]);
        let detail = of_file(None, &asset, &objects).detail;
        assert!(
            detail.contains(r"back at C:\game\meshes\gone.fbx,"),
            "{detail}"
        );
        assert!(detail.ends_with(r"'C:\game\meshes\gone.fbx'."), "{detail}");
        assert_eq!(plain(r"\\?\UNC\nas\game\a.fbx"), r"\\nas\game\a.fbx");
    }

    #[test]
    fn a_closed_level_and_a_long_list_say_no_more_than_they_should() {
        let mut world = World::new();
        register_loader("missing-files-many", |_| Err("No such file".into()));
        for number in 0..LISTED + 7 {
            let object = SpawnObject::new("Wall").with_id(format!("wall-{number}"));
            let object = world.spawn_object(object).unwrap();
            let asset = AssetId::declare("missing-files-many", &format!("wall-{number}.thing"));
            world.insert(object, Shows { asset });
        }
        assert!(world.resolve_assets_blocking(Duration::from_secs(10)));
        let found = findings(None, &world, &world.failed_assets());
        assert_eq!(found.len(), LISTED + 1);
        assert!(
            found[0].actions.is_empty(),
            "no file, so no button reaches it"
        );
        assert!(
            found[LISTED].title.starts_with("7 more files"),
            "{}",
            found[LISTED].title
        );
    }
}
