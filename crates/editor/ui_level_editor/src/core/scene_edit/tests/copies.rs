//! A copied group stays together: what names an object in it names the copy.

use engine_backend::scene::{attachments, SceneWorldExt};
use installed_plugins::physics2d_plugin::Joint2DComponent;
use pulsar_scenedb::World;

use super::super::clipboard::{self, Clipboard};
use super::super::{objects, ObjectId, ObjectType, SceneObjectData, Transform};
use crate::commands::{execute_command, SceneCommand};
use crate::LevelEditorState;

/// What a new empty object is made from.
pub(super) fn empty(name: &str) -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: name.into(),
        object_type: ObjectType::Empty,
        transform: Transform::default(),
        visible: true,
        locked: false,
        parent: None,
        children: vec![],
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    }
}

fn add(state: &mut LevelEditorState, name: &str, parent: Option<&ObjectId>) -> ObjectId {
    let command = SceneCommand::AddObject {
        data: empty(name),
        parent_id: parent.cloned(),
    };
    execute_command(state, command).affected_ids[0].clone()
}

fn join(state: &mut LevelEditorState, id: &str, to: &str) {
    let mut world = state.scene.world_mut();
    let object = world.entity_for(id).unwrap();
    let mut joint = Joint2DComponent::default();
    joint.connected_object = to.into();
    pulsar_world_registry::instances::attach_value(&mut world, object, joint).unwrap();
}

/// What the joint of the object `id` holds on to.
fn joined_to(world: &World, id: &str) -> String {
    let object = world.entity_for(id).unwrap();
    attachments::enabled_components_of::<Joint2DComponent>(world, object)[0]
        .1
        .connected_object
        .clone()
}

/// The object `name` inside `parent`.
fn inside(world: &World, parent: &str, name: &str) -> ObjectId {
    objects::get_children(world, parent)
        .into_iter()
        .find(|id| objects::get_object(world, id).unwrap().name == name)
        .unwrap()
}

/// A door hung on its frame and on the wall outside the folder both are in.
fn door(state: &mut LevelEditorState) -> ObjectId {
    let wall = add(state, "Wall", None);
    let doorway = add(state, "Doorway", None);
    add(state, "Frame", Some(&doorway));
    for (name, to) in [
        ("Leaf", "Frame"),
        ("Bolt", "Wall"),
        ("Hook", wall.as_str()),
        ("Latch", "Doorway"),
        ("Free", ""),
    ] {
        let part = add(state, name, Some(&doorway));
        join(state, &part, to);
    }
    doorway
}

fn check(world: &World, copy: &str) {
    let to = |name: &str| joined_to(world, &inside(world, copy, name));
    assert_eq!(to("Leaf"), inside(world, copy, "Frame"));
    assert_eq!(to("Latch"), copy, "the copy of what the parts are in");
    assert_eq!(to("Bolt"), "Wall", "it was not copied");
    let wall = world.entity_for(&to("Hook")).unwrap();
    assert_eq!(
        world.get::<engine_backend::scene::Name>(wall).unwrap().0,
        "Wall"
    );
    assert_eq!(to("Free"), "");
}

#[test]
fn a_duplicated_door_hangs_on_its_own_frame() {
    let mut state = LevelEditorState::new();
    let doorway = door(&mut state);
    let duplicate = |state: &mut LevelEditorState, id: &ObjectId| {
        let command = SceneCommand::DuplicateObject {
            source_id: id.clone(),
            count: 1,
            position_offset: None,
        };
        execute_command(state, command).affected_ids[0].clone()
    };
    let copy = duplicate(&mut state, &doorway);
    // The copy of a copy names its own too, where the text is an id.
    let again = duplicate(&mut state, &copy);
    let world = state.scene.world();
    check(&world, &copy);
    check(&world, &again);
    let leaf = inside(&world, &doorway, "Leaf");
    assert_eq!(
        joined_to(&world, &leaf),
        "Frame",
        "the original is as it was"
    );
}

#[test]
fn a_pasted_door_hangs_on_its_own_frame() {
    let mut state = LevelEditorState::new();
    let doorway = door(&mut state);
    let origin = state.scene.clipboard_origin();
    let copied =
        Clipboard::copy(&state.scene.world(), std::slice::from_ref(&doorway), origin).unwrap();
    let paste = |state: &mut LevelEditorState| {
        let clipboard = Box::new(copied.clone());
        execute_command(state, SceneCommand::PasteObjects { clipboard }).affected_ids[0].clone()
    };
    let copy = paste(&mut state);
    check(&state.scene.world(), &copy);

    // Cut and pasted: the originals are gone.
    execute_command(&mut state, SceneCommand::RemoveObject { id: doorway });
    let moved = paste(&mut state);
    check(&state.scene.world(), &moved);
    assert!(
        !clipboard::has_content(),
        "nothing here used the shared one"
    );
}

#[test]
fn objects_duplicated_together_name_each_other_and_are_one_undo_step() {
    let mut state = LevelEditorState::new();
    let post = add(&mut state, "Post", None);
    let gate = add(&mut state, "Gate", None);
    join(&mut state, &gate, "Post");
    state.scene.select_objects(&[gate.clone(), post.clone()]);

    let copies = crate::ui::hierarchy::duplicate_selection(&mut state);
    assert_eq!(copies.len(), 2);
    let named = |name: &str| {
        let world = state.scene.world();
        let is = |id: &&ObjectId| objects::get_object(&world, id).unwrap().name == name;
        copies.iter().find(is).unwrap().clone()
    };
    let (gate_copy, post_copy) = (named("Gate (Copy)"), named("Post (Copy)"));
    assert_eq!(joined_to(&state.scene.world(), &gate_copy), post_copy);
    assert_eq!(joined_to(&state.scene.world(), &gate), "Post");

    assert!(state.scene.undo());
    let world = state.scene.world();
    assert!(copies.iter().all(|id| world.entity_for(id).is_none()));
}

#[test]
fn a_renamed_object_is_still_named_by_what_named_it() {
    let mut state = LevelEditorState::new();
    let post = add(&mut state, "Post", None);
    let gate = add(&mut state, "Gate", None);
    join(&mut state, &gate, "Post");
    let rename = |state: &mut LevelEditorState, id: &str, name: &str| {
        let command = SceneCommand::SetName {
            id: id.to_owned(),
            name: name.to_owned(),
        };
        assert!(execute_command(state, command).changed);
    };

    rename(&mut state, &post, "Pillar");
    assert_eq!(joined_to(&state.scene.world(), &gate), "Pillar");
    // One undo step puts the name and the field back.
    assert!(state.scene.undo());
    assert_eq!(joined_to(&state.scene.world(), &gate), "Post");
    assert!(state.scene.redo());
    assert_eq!(joined_to(&state.scene.world(), &gate), "Pillar");

    // A name that something else has would not lead here: the id does.
    add(&mut state, "Lamp", None);
    rename(&mut state, &post, "Lamp");
    assert_eq!(joined_to(&state.scene.world(), &gate), post);
}

#[test]
fn a_component_says_what_it_refers_to_and_does_not_have() {
    use super::super::components::link_problems;

    let mut state = LevelEditorState::new();
    add(&mut state, "Post", None);
    let gate = add(&mut state, "Gate", None);
    join(&mut state, &gate, "Post");
    let joint = |state: &LevelEditorState| {
        let world = state.scene.world();
        let object = world.entity_for(&gate).unwrap();
        let index = attachments::instances(&world, object)
            .into_iter()
            .position(|instance| {
                attachments::meta(&world, instance)
                    .is_some_and(|meta| meta.class_name == "Joint2DComponent")
            })
            .unwrap();
        link_problems(&world, &gate, "Joint2DComponent", index)
    };
    // The joint was attached alone, without the body it needs.
    assert_eq!(
        joint(&state),
        ["Needs a RigidBody2DComponent on this object."]
    );
    {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&gate).unwrap();
        let body = installed_plugins::physics2d_plugin::RigidBody2DComponent::default();
        pulsar_world_registry::instances::attach_value(&mut world, object, body).unwrap();
    }
    assert_eq!(joint(&state), Vec::<String>::new());

    join(&mut state, &gate, "Nothing");
    let world = state.scene.world();
    let object = world.entity_for(&gate).unwrap();
    let last = attachments::instances(&world, object).len() - 1;
    assert!(link_problems(&world, &gate, "Joint2DComponent", last)
        .contains(&"No object is named \"Nothing\".".to_string()));
}
