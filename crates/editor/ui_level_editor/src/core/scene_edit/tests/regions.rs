//! Regions of a split level that open and close in the editor.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use engine_backend::scene::level_streaming::layers::LAYER_PROP;
use engine_backend::scene::{new_scene, SceneWorldExt as _};
use level_files::{ClosedRegions, Region, RegionSize};
use parking_lot::RwLock;
use pulsar_class::ClassRegistry;
use std::sync::Arc;

use crate::core::commands::{execute_command, SceneCommand};
use crate::extend::ExtensionUndo;
use crate::scene_edit::level_io::{
    hydrate, load_from_file, prepare_level_in_part, prepare_regions, save_to_file, write_level,
    PreparedLevel,
};
use crate::scene_edit::objects::{add_object, get_all_objects, get_object};
use crate::scene_edit::{split_files, ObjectType, SceneObjectData, Transform};
use crate::state::regions::{
    bring_closed_regions, open_in_steps, open_prepared, RegionsBusy, AFTER_SLICE, SLICE,
};
use crate::state::LevelEditorState;
use crate::state::SceneDomain;
use crate::ui::hierarchy::rows::listed;
use crate::ui::save::{save_now, snapshot, SaveKind};

pub(super) fn object(name: &str, x: f64) -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: name.to_owned(),
        object_type: ObjectType::Empty,
        transform: Transform {
            position: [x, 0.0, 10.0],
            ..Transform::default()
        },
        visible: true,
        locked: false,
        parent: None,
        children: vec![],
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    }
}

/// Open what was read of `files`, with the state free after every step. No region
/// was closed since it was read.
fn open_read(state: &RwLock<LevelEditorState>, files: &split_files::Handle, read: PreparedLevel) {
    let slice = std::time::Duration::ZERO;
    let closings = split_files::closings(files);
    let opened = smol::block_on(open_prepared(state, files, read, closings, slice));
    assert!(opened.unwrap());
}

/// An editor with a split level open.
pub(super) struct Editor {
    pub state: Arc<RwLock<LevelEditorState>>,
    pub level: PathBuf,
    /// Its regions are opened and closed.
    in_parts: bool,
}

impl Editor {
    pub fn new(folder: &Path, in_parts: bool) -> Self {
        let level = folder.join("town.level");
        let mut state = LevelEditorState::new();
        {
            let mut world = state.scene.world_mut();
            for number in 0..9 {
                let parent = (number % 3 == 2).then(|| format!("start-{}", number - 1));
                let x = if parent.is_some() {
                    1.0
                } else {
                    f64::from(number) * 200.0
                };
                let mut data = object(&format!("start-{number}"), x);
                data.id.clone_from(&data.name);
                add_object(&mut world, data, parent);
            }
            crate::scene_edit::level_io::save_to_file(&world, &level).unwrap();
            level_files::split_into_regions(&level, "town.level", |_| {
                level_files::Heads::default()
            })
            .unwrap();
            load_from_file(&mut world, &level).unwrap();
        }
        state.scene.set_current_scene(Some(level.clone()), false);
        let state = Arc::new(RwLock::new(state));
        let editor = Self {
            state,
            level,
            in_parts,
        };
        editor.save();
        editor
    }

    pub fn save(&self) {
        save_now(&self.state, &self.level, None).unwrap();
    }

    pub fn id(&self, name: &str) -> Option<String> {
        let state = self.state.read();
        let all = get_all_objects(&state.scene.world());
        all.into_iter().find(|it| it.name == name).map(|it| it.id)
    }

    pub fn open(&self, regions: &BTreeSet<Region>) {
        let files = split_files::files_of(&self.state.read().scene.world()).unwrap();
        let read = prepare_regions(&files, regions, &ClassRegistry::default()).unwrap();
        open_read(&self.state, &files, read);
    }

    fn regions(&self) -> Vec<split_files::RegionInfo> {
        self.state.read().scene.regions()
    }

    /// The object, for an edit: a person opens where it is.
    fn find(&self, name: &str) -> String {
        for info in self.regions() {
            if let Some(id) = self.id(name) {
                return id;
            }
            if !info.is_open {
                self.open(&BTreeSet::from([info.region]));
            }
        }
        self.id(name)
            .unwrap_or_else(|| panic!("{name} is in the level"))
    }

    pub fn run(&self, command: SceneCommand) {
        execute_command(&mut self.state.write(), command);
        self.state.write().scene.has_unsaved_changes = true;
    }

    /// Every object file, with names in place of ids.
    fn files(&self) -> Vec<String> {
        let read = level_files::read(&self.level).unwrap();
        let objects = read.level["objects"].as_array().unwrap();
        let names: HashMap<&str, &str> = objects
            .iter()
            .map(|it| (it["id"].as_str().unwrap(), it["name"].as_str().unwrap()))
            .collect();
        let mut files = Vec::new();
        for part in std::fs::read_dir(level_files::objects_folder(&self.level)).unwrap() {
            for file in std::fs::read_dir(part.unwrap().path()).unwrap() {
                let mut text = std::fs::read_to_string(file.unwrap().path()).unwrap();
                for (id, name) in &names {
                    text = text.replace(id, name);
                }
                files.push(text);
            }
        }
        files.sort();
        files
    }
}

/// The names of what the level `path` has, sorted.
fn names_in(path: &Path) -> Vec<String> {
    let level = level_files::read(path).unwrap().level;
    let objects = level["objects"].as_array().unwrap().iter();
    let mut names: Vec<String> = objects
        .map(|it| it["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

/// Another level beside the first: one object, `Sea`, at `x`.
pub(super) fn sea(folder: &Path, x: f64, split: bool) -> PathBuf {
    let path = folder.join("sea.level");
    let mut scene = new_scene();
    let mut data = object("Sea", x);
    data.id = "sea".into();
    add_object(&mut scene.world, data, None);
    save_to_file(&scene.world, &path).unwrap();
    if split {
        level_files::split_into_regions(&path, "sea.level", |_| level_files::Heads::default())
            .unwrap();
    }
    path
}

/// Another level is open before a save has written its files.
#[test]
fn a_save_writes_the_files_of_its_own_level() {
    for split in [true, false] {
        let folder = tempfile::tempdir().unwrap();
        let editor = Editor::new(folder.path(), true);
        let mut expected = names_in(&editor.level);
        let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
        editor.state.write().scene.close_regions(&middle).unwrap();
        editor.run(SceneCommand::SetName {
            id: editor.id("start-0").unwrap(),
            name: "Mill".into(),
        });
        let save = snapshot(&editor.state, &editor.level, None, SaveKind::Level).unwrap();
        let other = sea(folder.path(), 1.0, split);
        load_from_file(&mut editor.state.write().scene.world_mut(), &other).unwrap();
        write_level(save, &editor.level).unwrap();

        expected[0] = "Mill".into();
        assert_eq!(names_in(&editor.level), expected);
        assert_eq!(names_in(&other), ["Sea"]);
    }
}

/// Regions are read while another level opens, which has the same region closed.
#[test]
fn a_region_that_arrives_late_stays_out_of_another_level() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    let files = split_files::files_of(&editor.state.read().scene.world()).unwrap();
    let read = prepare_regions(&files, &middle, &ClassRegistry::default()).unwrap();

    let other = sea(folder.path(), 600.0, true);
    load_from_file(&mut editor.state.write().scene.world_mut(), &other).unwrap();
    editor.state.write().scene.close_regions(&middle).unwrap();
    open_read(&editor.state, &files, read);
    assert!(get_all_objects(&editor.state.read().scene.world()).is_empty());
    assert!(editor.regions().iter().all(|it| !it.is_open));
    editor.open(&middle);
    assert!(editor.id("Sea").is_some());
}

/// Two reads have the same region, and its object is deleted between them.
#[test]
fn a_region_that_arrives_twice_does_not_bring_a_deleted_object_back() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&all).unwrap();
    let files = split_files::files_of(&editor.state.read().scene.world()).unwrap();
    let read = |regions| prepare_regions(&files, regions, &ClassRegistry::default()).unwrap();
    let (every_one, one) = (read(&all), read(&middle));

    let open = |read| open_read(&editor.state, &files, read);
    open(one);
    let id = editor.id("start-3").unwrap();
    editor.run(SceneCommand::RemoveObject { id });
    open(every_one);
    assert_eq!(editor.id("start-3"), None);
    assert!(editor.id("start-0").is_some());
}

/// "Open all" reads for long. The person opens one region meanwhile, edits it,
/// saves and closes it.
#[test]
fn what_was_read_before_an_edit_does_not_come_in() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&all).unwrap();
    let files = split_files::files_of(&editor.state.read().scene.world()).unwrap();
    let closings = split_files::closings(&files);
    let old = prepare_regions(&files, &all, &ClassRegistry::default()).unwrap();

    editor.open(&middle);
    editor.run(SceneCommand::SetName {
        id: editor.id("start-3").unwrap(),
        name: "Mill".into(),
    });
    editor.save();
    editor.state.write().scene.close_regions(&middle).unwrap();
    let saved = editor.files();

    let slice = std::time::Duration::ZERO;
    let opened = open_prepared(&editor.state, &files, old, closings, slice);
    assert!(!smol::block_on(opened).unwrap(), "it has to be read again");
    assert!(get_all_objects(&editor.state.read().scene.world()).is_empty());
    smol::block_on(open_in_steps(&editor.state, &files, &all)).unwrap();
    assert!(editor.id("Mill").is_some() && editor.id("start-3").is_none());
    editor.save();
    assert_eq!(editor.files(), saved);
}

#[test]
fn the_editor_does_not_wait_for_files_that_are_written() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let here = BTreeSet::from([Region { x: 0, z: 0 }]);
    editor.state.write().scene.close_regions(&here).unwrap();
    let files = split_files::files_of(&editor.state.read().scene.world()).unwrap();
    let (say, said) = std::sync::mpsc::channel();
    let state = Arc::clone(&editor.state);
    split_files::while_it_is_written(&files, || {
        std::thread::spawn(move || {
            let state = state.read();
            let world = state.scene.world();
            let _ = split_files::regions_revision(&world);
            let closed = split_files::closed_objects(&world).len();
            let open = split_files::regions(&world)
                .iter()
                .filter(|it| it.is_open)
                .count();
            say.send((closed, open)).unwrap();
        });
        let said = said.recv_timeout(std::time::Duration::from_secs(20));
        let (closed, open) = said.expect("it does not wait for the save");
        assert!(closed > 0 && open > 0);
    });
}

#[test]
fn a_region_closes_when_saved_and_an_undo_opens_it() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let before = editor.files();
    let id = editor.id("start-0").unwrap();
    let here = BTreeSet::from([Region { x: 0, z: 0 }]);
    editor.run(SceneCommand::SetName {
        id: id.clone(),
        name: "Mill".into(),
    });
    let close = || editor.state.write().scene.close_regions(&here);
    assert_eq!(close(), Err(RegionsBusy::Unsaved));
    editor.save();
    {
        let _saving = Arc::clone(&editor.state.read().scene.saving);
        assert_eq!(close(), Err(RegionsBusy::Saving));
    }
    assert_eq!(close(), Ok(()));
    assert_eq!(editor.id("Mill"), None);
    let info = editor.regions();
    assert!(info
        .iter()
        .any(|it| it.region == here.first().copied().unwrap() && !it.is_open));

    // A save keeps what is closed.
    let saved = editor.files();
    editor.save();
    assert_eq!(editor.files(), saved);

    assert!(editor.state.write().scene.undo());
    assert_eq!(editor.id("start-0"), Some(id));
    assert!(editor.regions().iter().all(|it| it.is_open));
    editor.save();
    assert_eq!(editor.files(), before);
}

/// Another level opens, or the game stops, while a region is half in the world.
#[test]
fn a_region_that_is_interrupted_goes_out_again() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let before = editor.files();
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    editor.state.write().scene.close_regions(&all).unwrap();
    let files = split_files::files_of(&editor.state.read().scene.world()).unwrap();
    let count = |state: &RwLock<LevelEditorState>| {
        let state = state.read();
        let count = get_all_objects(&state.scene.world()).len();
        count
    };
    let slice = std::time::Duration::ZERO;
    for plays in [false, true] {
        let (here, is_done) = (Arc::clone(&editor.state), Arc::new(AtomicBool::new(false)));
        let done = Arc::clone(&is_done);
        AFTER_SLICE.set(Some(Box::new(move || {
            assert_eq!(count(&here), 1, "one at a time");
            let mut state = here.write();
            if plays {
                state.scene.exit_play_mode();
            } else {
                state.scene.begin_opening(None);
            }
            done.store(true, Ordering::Relaxed);
        })));
        if plays {
            editor.state.write().scene.enter_play_mode();
            smol::block_on(bring_closed_regions(&editor.state, slice)).unwrap();
        } else {
            let read = prepare_regions(&files, &all, &ClassRegistry::default()).unwrap();
            open_read(&editor.state, &files, read);
            // That level cannot be loaded.
            editor.state.write().scene.finish_opening(None);
        }
        assert!(is_done.load(Ordering::Relaxed));
        assert_eq!(count(&editor.state), 0);
        assert!(editor.regions().iter().all(|it| !it.is_open));
        assert!(!editor.state.read().scene.is_held());
    }
    editor.save();
    assert_eq!(editor.files(), before);
    editor.open(&all);
    assert_eq!(count(&editor.state), 9);
}

/// Undo opens the region first, without stopping the editor, and then steps.
#[test]
fn what_an_undo_needs_opens_in_steps_before_it() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    let name = "Mill".into();
    editor.run(SceneCommand::SetName { id, name });
    editor.save();
    editor.state.write().scene.close_regions(&all).unwrap();
    let needed = editor.state.read().scene.regions_of_next_step(false);
    assert_eq!(needed, BTreeSet::from([Region { x: 0, z: 0 }]));
    let files = split_files::files_of(&editor.state.read().scene.world()).unwrap();
    smol::block_on(open_in_steps(&editor.state, &files, &needed)).unwrap();
    let mut state = editor.state.write();
    assert!(!state.scene.is_held(), "the edit may go on");
    assert!(state.scene.regions_of_next_step(false).is_empty());
    assert!(state.scene.undo());
    drop(state);
    assert!(editor.id("start-0").is_some());
}

#[test]
fn a_game_has_closed_regions_and_stop_closes_them() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    editor.state.write().scene.close_regions(&all).unwrap();
    let count = || get_all_objects(&editor.state.read().scene.world()).len();
    assert_eq!(count(), 0);
    editor.state.write().scene.enter_play_mode();
    // A second time, as when Play is pressed again, nothing comes twice.
    for _ in 0..2 {
        smol::block_on(bring_closed_regions(&editor.state, SLICE)).unwrap();
        assert_eq!(count(), 9);
    }
    editor.state.write().scene.exit_play_mode();
    assert_eq!(count(), 0);
    // Play was stopped before they were read.
    smol::block_on(bring_closed_regions(&editor.state, SLICE)).unwrap();
    assert_eq!(count(), 0);
    let before = editor.files();
    editor.save();
    assert_eq!(editor.files(), before);
}

/// Another program has the file for a moment, or a merge left a conflict in it.
#[test]
fn an_undo_stays_when_its_region_cannot_be_read() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    editor.run(SceneCommand::SetName {
        id: id.clone(),
        name: "Mill".into(),
    });
    editor.save();
    let name = format!("{id}.object");
    let mut parts = std::fs::read_dir(level_files::objects_folder(&editor.level)).unwrap();
    let file =
        parts.find_map(|part| Some(part.unwrap().path().join(&name)).filter(|it| it.exists()));
    let file = file.unwrap();
    let text = std::fs::read(&file).unwrap();

    let here = BTreeSet::from([Region { x: 0, z: 0 }]);
    for (redo, name) in [(false, "start-0"), (true, "Mill")] {
        let step = || {
            let mut state = editor.state.write();
            if redo {
                state.scene.redo()
            } else {
                state.scene.undo()
            }
        };
        editor.save();
        editor.state.write().scene.close_regions(&here).unwrap();
        let saved = std::fs::read(&file).unwrap();
        std::fs::write(&file, "<<<<<<<").unwrap();
        assert!(!step(), "it cannot be read");
        std::fs::write(&file, saved).unwrap();
        assert!(step(), "it is still there");
        assert_eq!(editor.id(name), Some(id.clone()));
        editor.state.write().scene.has_unsaved_changes = true;
    }
    editor.save();
    assert_eq!(std::fs::read(&file).unwrap(), text);
}

/// What a plugin's tool did to an object.
#[derive(Debug)]
struct ToolEdit(String);

impl ExtensionUndo for ToolEdit {
    fn label(&self) -> String {
        "Tool".into()
    }

    fn undo(&mut self, scene: &mut SceneDomain) -> bool {
        scene.world().entity_for(&self.0).is_some()
    }

    fn redo(&mut self, scene: &mut SceneDomain) -> bool {
        self.undo(scene)
    }
}

#[test]
fn an_undo_of_a_plugins_edit_finds_its_object() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    let edit = Box::new(ToolEdit(editor.id("start-4").unwrap()));
    let mut state = editor.state.write();
    state.scene.commit_extension_edit(edit);
    // Regions close only in a saved level.
    state.scene.has_unsaved_changes = false;
    state.scene.close_regions(&all).unwrap();
    assert!(state.scene.undo());
    state.scene.close_regions(&all).unwrap();
    assert!(state.scene.redo());
}

#[test]
fn a_closed_object_is_listed_where_it_was() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let rows = || {
        let state = editor.state.read();
        let world = state.scene.world();
        listed(&world)
    };
    let all_open = rows();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    assert_eq!(editor.id("start-3"), None);
    assert_eq!(rows(), all_open);
}

#[test]
fn a_level_opens_with_its_closed_regions_unread() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    let id = editor.id("start-3").unwrap();
    let mut lamp = get_object(&editor.state.read().scene.world(), &id).unwrap();
    lamp.props.insert(LAYER_PROP.to_owned(), "Night".into());
    editor.run(SceneCommand::UpdateObject { data: lamp });
    editor.save();
    let closed = ClosedRegions {
        size: RegionSize::DEFAULT,
        regions: middle,
    };
    let cache = folder.path().join("heads.json");
    let listed = |mut prepared: PreparedLevel| {
        let state = LevelEditorState::new();
        let mut world = state.scene.world_mut();
        let ids: Vec<_> = prepared.objects.iter().map(|it| it.id.clone()).collect();
        hydrate(
            &mut world,
            &mut prepared,
            &ClassRegistry::default(),
            &mut |_| {},
        );
        let (roots, rows) = listed(&world);
        let regions = split_files::regions(&world);
        let closed = split_files::closed_objects(&world).len();
        assert!(split_files::layers_of(&world).contains("Night"));
        (ids, roots, rows, regions, closed)
    };
    let mut whole = prepare_level_in_part(&editor.level, None, None).unwrap();
    whole.close(&closed);
    let part = || prepare_level_in_part(&editor.level, Some(&closed), Some(&cache)).unwrap();
    let whole = listed(whole);
    assert_eq!(listed(part()), whole);
    assert!(whole.4 > 0, "something is closed");

    // The rest of a closed object's file is not looked at.
    let name = format!("{}.object", id);
    let mut parts = std::fs::read_dir(level_files::objects_folder(&editor.level)).unwrap();
    let file =
        parts.find_map(|part| Some(part.unwrap().path().join(&name)).filter(|it| it.exists()));
    let file = file.unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let end = text.find("\n  }").unwrap() + 4;
    std::fs::write(&file, format!("{}, <<<<<<<", &text[..end])).unwrap();
    assert_eq!(listed(part()), whole);
}

/// The setting counts from the next time the level is opened.
#[test]
fn an_open_level_keeps_its_region_size() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let (before, regions) = (editor.files(), editor.regions());
    let size = Some(serde_json::json!(100.0));
    let mut state = editor.state.write();
    state.scene.world_settings.set_value(RegionSize::KEY, size);
    drop(state);
    editor.save();
    let now = RegionSize::of(&level_files::read(&editor.level).unwrap().level);
    assert_eq!(now.metres(), 100.0);
    assert_eq!(editor.files(), before);
    assert_eq!(editor.regions(), regions);

    // It moves from the second region of 512 m into the first, with its child.
    editor.run(SceneCommand::SetTransform {
        id: editor.id("start-4").unwrap(),
        position: Some([300.0, 0.0, 10.0]),
        rotation: None,
        scale: None,
    });
    editor.save();
    let first = BTreeSet::from([Region { x: 0, z: 0 }]);
    editor.state.write().scene.close_regions(&first).unwrap();
    let is_here = |name: &str| editor.id(name).is_some();
    assert_eq!(
        ["start-1", "start-4", "start-3"].map(is_here),
        [false, false, true]
    );
    let closed = split_files::closed_with_size(&editor.state.read().scene.world()).unwrap();
    assert_eq!(closed.size, RegionSize::DEFAULT);

    // Opened again, what was closed is of another size.
    let opened = |closed: &ClosedRegions| {
        let prepared = prepare_level_in_part(&editor.level, Some(closed), None);
        prepared.unwrap().objects.len()
    };
    assert_eq!(opened(&closed), 9);
    let regions = BTreeSet::from([Region { x: 3, z: 0 }]);
    assert_eq!(opened(&ClosedRegions { size: now, regions }), 7);

    assert!(editor.state.write().scene.undo());
    editor.save();
    assert_eq!(editor.files(), before);
}

#[test]
fn a_copy_has_what_is_closed() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let all: BTreeSet<_> = editor.regions().iter().map(|it| it.region).collect();
    editor.state.write().scene.close_regions(&all).unwrap();
    let before = editor.files();
    let copy = folder.path().join("copy.level");
    save_now(&editor.state, &copy, None).unwrap();
    let read = |path: &Path| level_files::read(path).unwrap().level["objects"].clone();
    assert_eq!(read(&copy).as_array().unwrap().len(), 9);
    assert_eq!(read(&copy), read(&editor.level));
    assert_eq!(editor.files(), before);
}

#[test]
fn open_siblings_swap_around_a_closed_one() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    assert_eq!(editor.id("start-3"), None);
    editor.run(SceneCommand::SwapSiblings {
        id: editor.id("start-1").unwrap(),
        other: editor.id("start-6").unwrap(),
    });
    editor.save();
    let level = level_files::read(&editor.level).unwrap().level;
    let roots = level["objects"].as_array().unwrap().iter();
    let roots = roots.filter(|it| it["parent"].is_null());
    let roots: Vec<_> = roots.map(|it| it["name"].as_str().unwrap()).collect();
    let expected = [
        "start-0", "start-6", "start-3", "start-4", "start-1", "start-7",
    ];
    assert_eq!(roots, expected);
}

/// The level's files are written in another form: what is done or saved in the
/// meantime would not be in them, or damage them.
#[test]
fn a_level_that_is_converted_stays_as_it_is() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    let rename = |name: &str| {
        let command = SceneCommand::SetName {
            id: id.clone(),
            name: name.into(),
        };
        execute_command(&mut editor.state.write(), command).changed
    };
    let begin = || editor.state.read().scene.begin_converting(&editor.level);
    assert!(rename("Mill"));
    editor.state.write().scene.has_unsaved_changes = true;
    assert_eq!(begin().unwrap_err(), RegionsBusy::Unsaved);
    editor.save();
    {
        let _saving = Arc::clone(&editor.state.read().scene.saving);
        assert_eq!(begin().unwrap_err(), RegionsBusy::Saving);
    }

    let held = begin().unwrap();
    assert!(!rename("Inn"));
    assert!(!editor.state.write().scene.undo());
    assert!(editor.state.write().scene.pending_notice.is_some());
    assert!(save_now(&editor.state, &editor.level, None).is_err());
    let is_unsaved = editor.state.read().scene.has_unsaved_changes;
    assert!(!is_unsaved, "nothing was changed");
    assert_eq!(begin().unwrap_err(), RegionsBusy::Held);
    let here = BTreeSet::from([Region { x: 0, z: 0 }]);
    let close = editor.state.write().scene.close_regions(&here);
    assert_eq!(close, Err(RegionsBusy::Held));
    assert!(editor.id("Mill").is_some());

    // Another level that opens is not held.
    let other = sea(folder.path(), 1.0, true);
    load_from_file(&mut editor.state.write().scene.world_mut(), &other).unwrap();
    let mut state = editor.state.write();
    state.scene.set_current_scene(Some(other), false);
    assert!(!state.scene.is_held());
    drop((state, held));
}

/// The level that is loaded replaces what was edited, and the unsaved mark with it.
#[test]
fn nothing_is_edited_while_a_level_loads() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    let mut state = editor.state.write();
    let rename = |state: &mut LevelEditorState, name: &str| {
        let (id, name) = (id.clone(), name.into());
        execute_command(state, SceneCommand::SetName { id, name }).changed
    };
    assert!(rename(&mut state, "Mill"));
    let level = Some(editor.level.clone());
    state.scene.begin_opening(level.clone());
    assert!(!rename(&mut state, "Inn"));
    assert!(!state.scene.undo() && !state.scene.redo());
    assert!(state.scene.pending_notice.is_some());
    assert!(!state.scene.refuses_play(), "Play may begin");
    // It could not be loaded: the level that is open goes on.
    state.scene.finish_opening(level.as_deref());
    assert!(rename(&mut state, "Inn"));
    assert!(state.scene.undo());
}

/// Its files have the other form. The person has opened another level meanwhile,
/// which cannot be read, or the level itself cannot be read for a moment.
#[test]
fn a_converted_level_opens_again_before_it_is_changed_or_saved() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    let converting = editor.state.read().scene.begin_converting(&editor.level);
    let converting = converting.unwrap();
    assert_eq!(level_files::convert_to_one_file(&editor.level).unwrap(), []);
    let before = std::fs::read(&editor.level).unwrap();
    editor.state.write().scene.have_converted();
    drop(converting);

    let other = folder.path().join("damaged.level");
    let mut state = editor.state.write();
    state.scene.begin_opening(Some(other.clone()));
    assert_eq!(state.scene.to_open_again(Some(&other)), None, "it loads");
    state.scene.finish_opening(Some(&other));
    let again = state.scene.to_open_again(Some(&other));
    assert_eq!(again.as_ref(), Some(&editor.level));
    state.scene.pending_notice = None;
    // Not on and on.
    assert_eq!(state.scene.to_open_again(Some(&editor.level)), None);
    assert!(state.scene.pending_notice.is_some());

    let name = "Mill".into();
    let command = SceneCommand::SetName { id, name };
    assert!(!execute_command(&mut state, command).changed);
    drop(state);
    assert!(save_now(&editor.state, &editor.level, None).is_err());
    assert_eq!(std::fs::read(&editor.level).unwrap(), before);
    assert!(!level_files::objects_folder(&editor.level).exists());

    let mut state = editor.state.write();
    let level = Some(editor.level.clone());
    state.scene.set_current_scene(level, false);
    assert!(!state.scene.is_held(), "it has opened");
}

/// Save as Default while the default level is the one that is open.
#[test]
fn a_copy_over_the_level_itself_leaves_it_split() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    let before = editor.files();
    let copy = snapshot(&editor.state, &editor.level, None, SaveKind::Copy).unwrap();
    write_level(copy, &editor.level).unwrap();
    assert!(level_files::read(&editor.level).unwrap().split.is_some());
    assert_eq!(editor.files(), before);
}

/// Random numbers that are the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = self.0.wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % end
    }
}

#[test]
fn random_work_in_parts_gives_the_files_of_work_on_the_whole() {
    for seed in 0..12 {
        let (whole, parts) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let editors = [
            Editor::new(whole.path(), false),
            Editor::new(parts.path(), true),
        ];
        let mut random = Random(seed);
        for step in 0..60 {
            let names: Vec<String> = {
                let state = editors[0].state.read();
                let all = get_all_objects(&state.scene.world());
                all.into_iter().map(|it| it.name).collect()
            };
            let what = random.below(10);
            let name = (!names.is_empty()).then(|| names[random.below(names.len())].clone());
            let x = random.below(2000) as f64;
            let under = random.below(2) == 0;
            let mut undone = Vec::new();
            for editor in &editors {
                match (what, &name) {
                    (0 | 1, _) => {
                        let parent_id = name.as_ref().filter(|_| under).map(|it| editor.find(it));
                        let data = object(&format!("new-{step}"), x);
                        editor.run(SceneCommand::AddObject { data, parent_id });
                    }
                    (2, Some(name)) => {
                        let id = editor.find(name);
                        editor.run(SceneCommand::RemoveObject { id });
                    }
                    (3 | 4, Some(name)) => editor.run(SceneCommand::SetTransform {
                        id: editor.find(name),
                        position: Some([x, 1.0, 0.0]),
                        rotation: None,
                        scale: None,
                    }),
                    (5, Some(name)) => editor.run(SceneCommand::SetName {
                        id: editor.find(name),
                        name: format!("named-{step}"),
                    }),
                    (6, _) => {
                        let done = editor.state.write().scene.undo();
                        editor.state.write().scene.has_unsaved_changes |= done;
                        undone.push(done);
                    }
                    (7, _) => {
                        let done = editor.state.write().scene.redo();
                        editor.state.write().scene.has_unsaved_changes |= done;
                        undone.push(done);
                    }
                    _ => editor.save(),
                }
            }
            assert!(undone.windows(2).all(|it| it[0] == it[1]), "{seed} {step}");
            if what < 8 {
                continue;
            }
            assert_eq!(editors[0].files(), editors[1].files(), "{seed} {step}");
            for editor in editors.iter().filter(|it| it.in_parts) {
                for info in editor.regions() {
                    let region = BTreeSet::from([info.region]);
                    match (random.below(2) == 0, info.is_open) {
                        (true, true) => {
                            editor.state.write().scene.close_regions(&region).unwrap();
                        }
                        (true, false) => editor.open(&region),
                        _ => {}
                    }
                }
                let state = editor.state.read();
                let world = state.scene.world();
                for object in get_all_objects(&world) {
                    let parent = object.parent.as_deref();
                    assert!(parent.is_none_or(|it| world.entity_for(it).is_some()));
                }
            }
        }
    }
}

/// A level that shows a split level opens and closes its regions, without a
/// save; a game has all of them, and Stop closes them again.
#[test]
fn regions_of_a_sublevel_close_and_a_game_has_them() {
    use engine_backend::scene::sublevel_display::{self, ShownRegions};
    use helio_component::components::SubLevelDisplayComponent;

    let folder = tempfile::tempdir().unwrap();
    // A split level of nine places, shown by one object of another.
    let isle = Editor::new(folder.path(), true).level;
    let level = isle.to_string_lossy().into_owned();
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        let id = add_object(&mut world, object("isle", 50.0), None);
        let entity = world.entity_for(&id).unwrap();
        let shows = SubLevelDisplayComponent {
            level: level.into(),
            ..SubLevelDisplayComponent::default()
        };
        pulsar_world_registry::attach_value(&mut world, entity, shows).unwrap();
        sublevel_display::sync_level_instances(&mut world);
    };
    let state = RwLock::new(state);
    let count = || get_all_objects(&state.read().scene.world()).len();
    let shown = |state: &RwLock<LevelEditorState>| state.read().scene.sublevel_regions();
    let regions = shown(&state);
    assert_eq!(regions.len(), 1);
    assert_eq!(count(), 10);

    let all: BTreeSet<_> = regions[0].regions.iter().map(|it| it.region).collect();
    state
        .write()
        .scene
        .choose_sublevel_regions(&regions[0], all.clone())
        .unwrap();
    assert_eq!(count(), 1, "only the object that shows it");

    state.write().scene.enter_play_mode();
    let busy = state
        .write()
        .scene
        .choose_sublevel_regions(&regions[0], all.clone());
    assert_eq!(busy, Err(RegionsBusy::InUse));
    smol::block_on(bring_closed_regions(&state, SLICE)).unwrap();
    assert_eq!(count(), 10);
    state.write().scene.exit_play_mode();
    {
        let state = state.read();
        let mut world = state.scene.world_mut();
        sublevel_display::sync_level_instances(&mut world);
    }
    assert_eq!(count(), 1);
    let state = state.read();
    let world = state.scene.world();
    let display = world.query::<&ShownRegions>().next();
    assert_eq!(display.unwrap().1.closed, all);
}

/// Stop restores what was there at Play: the sublevel's map is still there, with
/// the region that was closed still closed. Some of the sublevel is open at Play,
/// which the snapshot sees.
#[test]
fn stop_keeps_the_map_of_a_sublevel_that_is_open_in_part() {
    use engine_backend::scene::sublevel_display;
    use helio_component::components::SubLevelDisplayComponent;

    let folder = tempfile::tempdir().unwrap();
    let isle = Editor::new(folder.path(), true).level;
    let level = isle.to_string_lossy().into_owned();
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        let id = add_object(&mut world, object("isle", 50.0), None);
        let entity = world.entity_for(&id).unwrap();
        let shows = SubLevelDisplayComponent {
            level: level.into(),
            ..SubLevelDisplayComponent::default()
        };
        pulsar_world_registry::attach_value(&mut world, entity, shows).unwrap();
        sublevel_display::sync_level_instances(&mut world);
    }
    let state = RwLock::new(state);
    let count = || get_all_objects(&state.read().scene.world()).len();
    let shown = || state.read().scene.sublevel_regions();
    let sync = || {
        let state = state.read();
        let mut world = state.scene.world_mut();
        sublevel_display::sync_level_instances(&mut world);
    };
    let first = shown()[0].regions[0].region;
    let closed = BTreeSet::from([first]);
    // Asked before the state is held for the choice.
    let display = shown().remove(0);
    state
        .write()
        .scene
        .choose_sublevel_regions(&display, closed)
        .unwrap();
    let in_part = count();
    let map = shown();
    assert!(in_part < 10);

    // Twice: what the first Stop left must do for the next Play.
    for _ in 0..2 {
        state.write().scene.enter_play_mode();
        smol::block_on(bring_closed_regions(&state, SLICE)).unwrap();
        sync();
        assert_eq!(count(), 10);
        state.write().scene.exit_play_mode();
        sync();
        assert_eq!(count(), in_part);
        assert_eq!(shown(), map);
    }
}
