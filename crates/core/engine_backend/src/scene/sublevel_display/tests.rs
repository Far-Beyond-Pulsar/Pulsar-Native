use super::*;
use pulsar_scene_model::level_instances::{is_member, members_of};
use pulsar_scene_model::world_ext::SpawnObject;
use pulsar_scene_model::{Transform, TransformValue};

fn display_on(world: &mut World, name: &str, level: &str, at: [f64; 3]) -> Entity {
    let object = world
        .spawn_object(SpawnObject::new(name).with_transform(TransformValue {
            position: at,
            ..TransformValue::default()
        }))
        .unwrap();
    pulsar_world_registry::attach_value(
        world,
        object,
        SubLevelDisplayComponent {
            level: level.into(),
            ..SubLevelDisplayComponent::default()
        },
    )
    .unwrap();
    object
}

/// A level file with a root object, a child of it and a loose object.
fn write_level(dir: &Path, name: &str, extra: &str) -> String {
    write_level_with(dir, name, extra, "")
}

/// [`write_level`] with the entries of its `components` section.
fn write_level_with(dir: &Path, name: &str, extra: &str, components: &str) -> String {
    let json = format!(
        r#"{{
        "version": "2.2",
        "objects": [
            {{"id": "hall", "name": "Hall", "object_type": "Folder",
              "transform": {{"position": [5.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]}},
              "parent": null, "visible": true, "locked": false, "props": {{}}}},
            {{"id": "lamp", "name": "Lamp", "object_type": "Empty",
              "transform": {{"position": [1.0, 2.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]}},
              "parent": "hall", "visible": true, "locked": false, "props": {{}}}}
            {extra}
        ],
        "components": {{{components}}}, "metadata": {{}}
    }}"#
    );
    let file = dir.join(name);
    std::fs::write(&file, json).unwrap();
    file.to_string_lossy().into_owned()
}

/// A component as a level the editor saved has it: with an instance id.
const SAVED_LIGHT: &str = r#""lamp": [{"class_name": "LightComponent", "enabled": true,
    "data": {"__instance_id": "0123456789abcdef0123456789abcdef"}}]"#;

/// A level that two displays show: each copy has its component, under an id of
/// its own that the next load gives it again.
#[test]
fn a_level_with_saved_component_ids_can_be_shown_twice() {
    let dir = tempfile::tempdir().unwrap();
    let level = write_level_with(dir.path(), "lit.level", "", SAVED_LIGHT);
    let mut world = World::new();
    let first = display_on(&mut world, "door a", &level, [100.0, 0.0, 0.0]);
    let second = display_on(&mut world, "door b", &level, [200.0, 0.0, 0.0]);
    sync_level_instances(&mut world);

    let ids = |world: &World| -> Vec<_> {
        [first, second]
            .map(|display| {
                assert_eq!(members_of(world, display).len(), 2);
                let owner = world.stable_id_of(display).unwrap();
                let lamp = world.entity_for(&format!("{owner}/lamp")).unwrap();
                let instances = pulsar_scene_model::attachments::instances(world, lamp);
                assert_eq!(instances.len(), 1);
                pulsar_scene_model::attachments::meta(world, instances[0])
                    .unwrap()
                    .id
            })
            .to_vec()
    };
    let before = ids(&world);
    assert_ne!(before[0], before[1]);

    for display in [first, second] {
        clear_members(&mut world, display);
        world.remove::<LevelInstanceState>(display);
    }
    sync_level_instances(&mut world);
    assert_eq!(ids(&world), before);
}

/// A split level (one file for each object) is shown like one in a single file:
/// whole, wherever its objects are, any number of times, and inside another
/// split level.
#[test]
fn a_split_level_can_be_shown() {
    let dir = tempfile::tempdir().unwrap();
    let split = |level: &str| {
        let ids = level_files::split_into_regions(Path::new(level), level, |_| Default::default());
        assert!(level_files::objects_beside(Path::new(level)).is_some());
        ids.unwrap().ids
    };
    let far = r#", {"id": "far", "name": "Far", "object_type": "Empty",
        "transform": {"position": [9000.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "parent": null, "visible": true, "locked": false, "props": {}}"#;
    let room = write_level_with(dir.path(), "room.level", far, SAVED_LIGHT);
    let in_room = split(&room);
    let shows_room = format!(
        r#""lamp": [{{"class_name": "SubLevelDisplayComponent", "enabled": true,
            "data": {{"enabled": true, "level": "{}"}}}}]"#,
        room.replace('\\', "/")
    );
    let house = write_level_with(dir.path(), "house.level", "", &shows_room);
    let in_house = split(&house);

    let mut world = World::new();
    let door = display_on(&mut world, "door", &room, [100.0, 0.0, 0.0]);
    let street = display_on(&mut world, "street", &house, [200.0, 0.0, 0.0]);
    sync_level_instances(&mut world);

    let id = |entity| world.stable_id_of(entity).unwrap().to_owned();
    let member = |owner, id_in_file: &String| {
        world
            .entity_for(&format!("{}{id_in_file}", member_prefix(&id(owner))))
            .expect("the level is shown")
    };
    let nested = member(street, &in_house["lamp"]);
    for display in [door, nested] {
        assert!(world.get::<LevelInstanceState>(display).unwrap().loaded);
        assert_eq!(members_of(&world, display).len(), 3);
        let (hall, lamp) = (
            member(display, &in_room["hall"]),
            member(display, &in_room["lamp"]),
        );
        assert_eq!(world.parent_of(hall), Some(display));
        assert_eq!(world.parent_of(lamp), Some(hall));
        let far = member(display, &in_room["far"]);
        assert_eq!(
            world.get::<Transform>(far).unwrap().load().position,
            [9000.0, 0.0, 0.0]
        );
        let lights = pulsar_scene_model::attachments::instances(&world, lamp);
        assert_eq!(lights.len(), 1);
    }
}

/// A level whose components do not load leaves none of its objects behind.
#[test]
fn a_level_that_fails_to_hydrate_leaves_nothing_in_the_world() {
    let dir = tempfile::tempdir().unwrap();
    // Two components under one id: refused once the objects are in the world.
    let one = r#"{"class_name": "LightComponent",
        "data": {"__instance_id": "0123456789abcdef0123456789abcdef"}}"#;
    let broken = format!(r#""lamp": [{one}, {one}]"#);
    let level = write_level_with(dir.path(), "broken.level", "", &broken);
    let mut world = World::new();
    let shown = display_on(&mut world, "door", &level, [0.0; 3]);
    sync_level_instances(&mut world);

    assert!(!world.get::<LevelInstanceState>(shown).unwrap().loaded);
    let owner = world.stable_id_of(shown).unwrap().to_string();
    assert!(world.entity_for(&format!("{owner}/hall")).is_none());
    assert!(world.entity_for(&format!("{owner}/lamp")).is_none());
}

#[test]
fn a_display_shows_its_level_at_the_objects_origin_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let level = write_level(dir.path(), "room.level", "");
    let mut world = World::new();
    let shown = display_on(&mut world, "door", &level, [100.0, 0.0, 0.0]);
    let other = display_on(&mut world, "window", &level, [-50.0, 0.0, 0.0]);

    assert!(needs_level_instance_sync(&world));
    assert!(sync_level_instances(&mut world));
    assert!(!needs_level_instance_sync(&world));

    // Each display got its own copy of the level's two objects.
    assert_eq!(members_of(&world, shown).len(), 2);
    assert_eq!(members_of(&world, other).len(), 2);
    let door_id = world.stable_id_of(shown).unwrap().to_string();
    let hall = world
        .entity_for(&format!("{door_id}/hall"))
        .expect("ids are prefixed by the display's id");
    assert!(is_member(&world, hall));
    assert_eq!(
        world.parent_of(hall),
        Some(shown),
        "the level's origin is the object's origin"
    );
    // The level's own transforms are kept, relative to that origin.
    assert_eq!(
        world.get::<Transform>(hall).unwrap().load().position,
        [5.0, 0.0, 0.0]
    );
    let lamp = world.entity_for(&format!("{door_id}/lamp")).unwrap();
    assert_eq!(world.parent_of(lamp), Some(hall));
    // Placed by one matrix: the display object is a space.
    assert!(world.get::<pulsar_scene_model::SpaceSlot>(shown).is_some());

    // Disabling the display removes its contents.
    let attached = pulsar_scene_model::attachments::instances(&world, shown)[0];
    world
        .get_mut::<SubLevelDisplayComponent>(attached)
        .unwrap()
        .enabled = false;
    assert!(sync_level_instances(&mut world));
    assert!(members_of(&world, shown).is_empty());
    assert_eq!(
        members_of(&world, other).len(),
        2,
        "the other display is untouched"
    );
    assert!(world.entity_for(&format!("{door_id}/hall")).is_none());
}

/// The frame-thread sync never waits for the file: the first call only asks a
/// worker, nothing is shown yet, and the display shows its level once a
/// later call finds the file ready.
#[test]
fn a_deferred_sync_asks_a_worker_and_applies_the_level_when_it_is_ready() {
    let dir = tempfile::tempdir().unwrap();
    let level = write_level(dir.path(), "deferred.level", "");
    let mut world = World::new();
    let shown = display_on(&mut world, "door", &level, [0.0; 3]);

    assert!(
        !sync_level_instances_deferred(&mut world),
        "the file is not there on the first call"
    );
    assert!(members_of(&world, shown).is_empty());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while members_of(&world, shown).is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the worker never delivered the level"
        );
        if needs_level_instance_sync(&world) {
            sync_level_instances_deferred(&mut world);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(members_of(&world, shown).len(), 2);
    assert!(!needs_level_instance_sync(&world));
}

/// A display that goes before its file arrives takes the file with it: nobody
/// would ever apply it, and it holds a whole level.
#[test]
fn a_level_nobody_waits_for_any_more_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let level = write_level(dir.path(), "unwanted.level", "");
    let mut world = World::new();
    let shown = display_on(&mut world, "door", &level, [0.0; 3]);
    let on_the_way = world.extension::<OnTheWay>();

    sync_level_instances_deferred(&mut world);
    assert_eq!(on_the_way.slots().len(), 1);
    let asked: Request = on_the_way.slots().keys().next().unwrap().clone();
    world.despawn(shown);
    assert!(needs_level_instance_sync(&world));
    sync_level_instances_deferred(&mut world);
    assert!(on_the_way.slots().is_empty());
    assert!(!needs_level_instance_sync(&world));

    // The worker that still had the file brings it to nobody.
    on_the_way.arrived(&asked, Slot::Failed("late".into()));
    assert!(on_the_way.slots().is_empty());
}

/// While a game says when, a renderer that draws its world leaves the
/// displays alone.
#[test]
fn a_renderer_leaves_the_displays_of_a_game_to_it() {
    let mut world = World::new();
    assert!(!renderer_must_sync(&world), "nothing to show");
    display_on(&mut world, "door", "no/such.level", [0.0; 3]);
    assert!(renderer_must_sync(&world));
    set_game_paced(&world, true);
    assert!(!renderer_must_sync(&world));
    assert!(needs_level_instance_sync(&world), "the game sees it");
    set_game_paced(&world, false);
    assert!(renderer_must_sync(&world));
}

#[test]
fn what_a_file_brings_back_is_told_from_what_was_made_in_memory() {
    use pulsar_scene_model::level_instances::{create_level_instance, spawn_in_level_instance};
    let dir = tempfile::tempdir().unwrap();
    let level = write_level(dir.path(), "room.level", "");
    let mut world = World::new();
    let door = display_on(&mut world, "door", &level, [0.0; 3]);
    let memory = create_level_instance(&mut world, "temporary").unwrap();
    // A display in an instance made in memory: nothing brings the display
    // back, nor what it shows.
    let inner = spawn_in_level_instance(&mut world, memory, SpawnObject::new("inner")).unwrap();
    pulsar_world_registry::attach_value(
        &mut world,
        inner,
        SubLevelDisplayComponent {
            level: level.as_str().into(),
            ..SubLevelDisplayComponent::default()
        },
    )
    .unwrap();
    sync_level_instances(&mut world);

    let id = |entity| world.stable_id_of(entity).unwrap().to_owned();
    let member = |owner: Entity| {
        world
            .entity_for(&format!("{}lamp", member_prefix(&id(owner))))
            .expect("the level is shown")
    };
    assert!(is_from_file(&world, member(door)));
    assert!(!is_from_file(&world, door), "it is of the outer level");
    assert!(!is_from_file(&world, inner));
    assert!(!is_from_file(&world, member(inner)));
    assert_eq!(shown(&world), [(id(door), level.clone())]);
}

#[test]
fn a_missing_level_is_remembered_not_retried_until_the_path_changes() {
    let mut world = World::new();
    let object = display_on(&mut world, "door", "no/such.level", [0.0; 3]);
    assert!(sync_level_instances(&mut world));
    assert_eq!(
        world.get::<LevelInstanceState>(object),
        Some(&LevelInstanceState {
            level: "no/such.level".into(),
            loaded: false
        })
    );
    assert!(
        !needs_level_instance_sync(&world),
        "not retried every frame"
    );
}

#[test]
fn a_level_that_shows_itself_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.level");
    // The level's own object holds a display of the very same file.
    let level = path.to_string_lossy().replace('\\', "/");
    let json = format!(
        r#"{{"version": "2.2", "objects": [
            {{"id": "self", "name": "Self", "object_type": "Empty",
              "transform": {{"position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]}},
              "parent": null, "visible": true, "locked": false, "props": {{}}}}],
           "components": {{"self": [{{"class_name": "SubLevelDisplayComponent", "enabled": true,
              "data": {{"enabled": true, "level": "{level}"}}}}]}}, "metadata": {{}}}}"#
    );
    std::fs::write(&path, json).unwrap();

    let mut world = World::new();
    let door = display_on(&mut world, "door", &path.to_string_lossy(), [0.0; 3]);
    sync_level_instances(&mut world);
    // One level of contents, and the nested display refused rather than endless.
    let door_id = world.stable_id_of(door).unwrap().to_string();
    let inner = world
        .entity_for(&format!("{door_id}/self"))
        .expect("the first level loaded");
    assert!(is_member(&world, inner));
    assert!(
        members_of(&world, inner).is_empty(),
        "the nested display did not expand"
    );
    assert_eq!(members_of(&world, door).len(), 1);
}

/// A display that something generated, outside a shown level, has a map too; one
/// inside a shown level has none.
#[test]
fn a_generated_display_is_listed() {
    let dir = tempfile::tempdir().unwrap();
    let level = write_level_with(dir.path(), "isle.level", "", SAVED_LIGHT);
    level_files::split_into_regions(Path::new(&level), &level, |_| Default::default()).unwrap();
    let mut world = World::new();
    let maker = world.spawn_object(SpawnObject::new("maker")).unwrap();
    let made = display_on(&mut world, "made", &level, [0.0; 3]);
    pulsar_scene_model::level_instances::mark_member(&mut world, maker, made);
    sync_level_instances(&mut world);
    let listed = displays_in_regions(&world);
    assert_eq!(listed.len(), 1);
    assert_eq!(Some(listed[0].owner.as_str()), world.stable_id_of(made));
}

/// Two displays of a split level, one of them turned: each shows the regions
/// that are chosen for it, and opening one reads only the files of that region.
#[test]
fn a_split_sublevel_is_shown_in_regions() {
    let dir = tempfile::tempdir().unwrap();
    let far = r#", {"id": "far", "name": "Far", "object_type": "Empty",
        "transform": {"position": [9000.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "parent": null, "visible": true, "locked": false, "props": {}}"#;
    // Lamps have a place; an object without components would have none.
    let level = write_level_with(dir.path(), "isle.level", far, SAVED_LIGHT);
    let path = Path::new(&level);
    let ids = level_files::split_into_regions(path, &level, |_| Default::default())
        .unwrap()
        .ids;
    let size = level_files::region_size(path).unwrap().unwrap();
    let near = size.region_at([5.0, 0.0, 0.0]);
    let away = size.region_at([9000.0, 0.0, 0.0]);
    let close = |regions: &[level_files::Region]| {
        Some(level_files::ClosedRegions {
            size,
            regions: regions.iter().copied().collect(),
        })
    };

    let mut world = World::new();
    let first = display_on(&mut world, "first", &level, [100.0, 0.0, 0.0]);
    let second = display_on(&mut world, "second", &level, [200.0, 0.0, 0.0]);
    world
        .get_mut::<Transform>(second)
        .unwrap()
        .get_mut()
        .rotation = [0.0, 90.0, 0.0];
    let id = |world: &World, entity| world.stable_id_of(entity).unwrap().to_owned();
    let (first_id, second_id) = (id(&world, first), id(&world, second));
    choose_closed(&world, &first_id, &level, close(&[near, away]));
    choose_closed(&world, &second_id, &level, close(&[away]));
    sync_level_instances(&mut world);

    let member = |world: &World, owner: &str, name: &str| {
        world.entity_for(&format!("{}{}", member_prefix(owner), ids[name]))
    };
    assert!(member(&world, &first_id, "hall").is_none());
    assert!(member(&world, &first_id, "far").is_none());
    assert!(member(&world, &second_id, "lamp").is_some());
    assert!(member(&world, &second_id, "far").is_none());
    assert!(!needs_level_instance_sync(&world));

    // What the other region holds can be anything behind the head of its file.
    let folder = level_files::objects_folder(path);
    let damaged: Vec<_> = ["hall", "lamp"]
        .iter()
        .map(|name| {
            let name = format!("{}.object", ids[*name]);
            let file = std::fs::read_dir(&folder)
                .unwrap()
                .map(|it| it.unwrap().path().join(&name))
                .find(|it| it.is_file())
                .unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            let end = text.find("\n  }").unwrap() + 4;
            std::fs::write(&file, format!("{}, <<<<<<<", &text[..end])).unwrap();
            (file, text)
        })
        .collect();
    // The display may move and turn while a region of it is closed.
    {
        let mut moved = world.get_mut::<Transform>(first).unwrap();
        moved.get_mut().position = [-700.0, 3.0, 40.0];
        moved.get_mut().rotation = [0.0, 180.0, 0.0];
    }
    choose_closed(&world, &first_id, &level, close(&[near]));
    sync_level_instances(&mut world);
    let opened = member(&world, &first_id, "far").expect("it opened");
    assert_eq!(world.parent_of(opened), Some(first));
    let local = world.get::<Transform>(opened).unwrap().load().position;
    assert_eq!(local, [9000.0, 0.0, 0.0], "in the sublevel's own ground");
    assert!(member(&world, &first_id, "hall").is_none());
    assert!(member(&world, &second_id, "far").is_none(), "only of one");
    for (file, text) in damaged {
        std::fs::write(file, text).unwrap();
    }

    let shown = displays_in_regions(&world);
    let open: Vec<_> = shown
        .iter()
        .map(|it| {
            let open = it.regions.iter().filter(|region| region.is_open);
            (
                it.owner.as_str(),
                open.map(|region| region.region).collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        open,
        [
            (first_id.as_str(), vec![away]),
            (second_id.as_str(), vec![near])
        ]
    );

    // A region closes without the disk, and a game has every region.
    choose_closed(&world, &second_id, &level, close(&[near, away]));
    sync_level_instances(&mut world);
    assert!(member(&world, &second_id, "lamp").is_none());
    set_game_paced(&world, true);
    sync_level_instances(&mut world);
    for owner in [&first_id, &second_id] {
        for name in ["hall", "lamp", "far"] {
            assert!(member(&world, owner, name).is_some(), "{owner} {name}");
        }
    }
    set_game_paced(&world, false);
    sync_level_instances(&mut world);
    assert!(member(&world, &first_id, "far").is_some());
    assert!(member(&world, &first_id, "hall").is_none());
}
