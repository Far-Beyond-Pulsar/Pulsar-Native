#[cfg(test)]
mod undo_redo_tests {
    use super::super::*;
    use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
    use crate::state::LevelEditorState;

    fn object(name: &str) -> SceneObjectData {
        SceneObjectData {
            id: String::new(),
            name: name.to_string(),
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

    #[test]
    fn undo_reverts_an_add_object_command() {
        let mut state = LevelEditorState::new();
        assert!(!state.scene.can_undo());

        let result = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Cube"),
                parent_id: None,
            },
        );
        assert!(result.changed);
        assert!(state.scene.can_undo());
        assert_eq!(
            crate::scene_edit::objects::get_all_objects(&state.scene.world()).len(),
            1
        );

        assert!(state.scene.undo());
        assert!(crate::scene_edit::objects::get_all_objects(&state.scene.world()).is_empty());
        assert!(!state.scene.can_undo());
        assert!(state.scene.can_redo());
    }

    /// A transform cannot shear, so an object cannot keep its shape under every
    /// parent.
    #[test]
    fn a_reparent_that_changes_the_shape_says_so() {
        for (turn, says) in [(30.0, true), (90.0, false)] {
            let mut state = LevelEditorState::new();
            let mut stretched = object("Stretched");
            stretched.transform.scale = [4.0, 1.0, 1.0];
            let mut turned = object("Turned");
            turned.transform.rotation = [0.0, turn, 0.0];
            let [parent, id] = [stretched, turned].map(|data| {
                let add = SceneCommand::AddObject {
                    data,
                    parent_id: None,
                };
                execute_command(&mut state, add).affected_ids.remove(0)
            });
            let result = execute_command(
                &mut state,
                SceneCommand::ReparentObject {
                    id,
                    new_parent_id: Some(parent),
                },
            );
            assert!(result.changed);
            let notice = state.scene.pending_notice.take();
            assert_eq!(notice.is_some(), says, "turned by {turn}: {notice:?}");
        }
    }

    #[test]
    fn redo_reapplies_an_undone_command() {
        let mut state = LevelEditorState::new();
        execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Cube"),
                parent_id: None,
            },
        );
        state.scene.undo();
        assert!(crate::scene_edit::objects::get_all_objects(&state.scene.world()).is_empty());

        assert!(state.scene.redo());

        assert_eq!(
            crate::scene_edit::objects::get_all_objects(&state.scene.world()).len(),
            1
        );
        assert!(state.scene.can_undo());
        assert!(!state.scene.can_redo());
    }

    /// Hiding a parent hides what is under it, through reparenting and undo,
    /// and every object keeps its own flag.
    #[test]
    fn a_hidden_parent_hides_its_children_through_undo() {
        use engine_backend::scene::SceneWorldExt as _;

        fn add(state: &mut LevelEditorState, name: &str) -> String {
            execute_command(
                state,
                SceneCommand::AddObject {
                    data: object(name),
                    parent_id: None,
                },
            )
            .affected_ids[0]
                .clone()
        }
        fn shown(state: &LevelEditorState, id: &str) -> bool {
            let world = state.scene.world();
            let entity = world.entity_for(id).expect("object");
            world.is_shown(entity)
        }
        fn flag(state: &LevelEditorState, id: &str) -> bool {
            crate::scene_edit::objects::get_object_visibility(&state.scene.world(), id)
                .expect("object")
                .0
        }

        let mut state = LevelEditorState::new();
        let parent = add(&mut state, "Parent");
        let child = add(&mut state, "Child");
        execute_command(
            &mut state,
            SceneCommand::SetVisibility {
                id: parent.clone(),
                visible: Some(false),
                locked: None,
            },
        );
        assert!(shown(&state, &child), "not under it yet");

        execute_command(
            &mut state,
            SceneCommand::ReparentObject {
                id: child.clone(),
                new_parent_id: Some(parent.clone()),
            },
        );
        assert!(!shown(&state, &child));
        assert!(flag(&state, &child), "its own flag is kept");

        assert!(state.scene.undo());
        assert!(shown(&state, &child), "the reparent undone");
        assert!(state.scene.redo());
        assert!(!shown(&state, &child));

        // Undo the reparent and the hiding: everything is shown.
        assert!(state.scene.undo());
        assert!(state.scene.undo());
        assert!(shown(&state, &parent));
        assert!(shown(&state, &child));
        assert!(state.scene.redo());
        assert!(!shown(&state, &parent));
        assert!(state.scene.redo());
        assert!(!shown(&state, &child));
    }

    fn object_count(state: &LevelEditorState) -> usize {
        crate::scene_edit::objects::get_all_objects(&state.scene.world()).len()
    }

    /// Each history entry keeps the ids of both sides: redoing a removal
    /// removes the object again, and undoing a redone add removes it again.
    #[test]
    fn redo_and_undo_keep_working_after_a_round_trip() {
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Cube"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        execute_command(&mut state, SceneCommand::RemoveObject { id });
        assert_eq!(object_count(&state), 0);

        assert!(state.scene.undo());
        assert_eq!(object_count(&state), 1, "undo restores the removed object");
        assert!(state.scene.redo());
        assert_eq!(object_count(&state), 0, "redo removes it again");
        assert!(state.scene.undo());
        assert_eq!(object_count(&state), 1);

        assert!(state.scene.undo());
        assert_eq!(object_count(&state), 0, "undo the add");
        assert!(state.scene.redo());
        assert_eq!(object_count(&state), 1, "redo the add");
        assert!(state.scene.undo());
        assert_eq!(object_count(&state), 0, "undo a redone add");
    }

    #[test]
    fn a_new_mutating_command_clears_the_redo_stack() {
        let mut state = LevelEditorState::new();
        execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("A"),
                parent_id: None,
            },
        );
        state.scene.undo();
        assert!(state.scene.can_redo());

        execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("B"),
                parent_id: None,
            },
        );

        assert!(!state.scene.can_redo());
    }

    #[test]
    fn a_noop_command_does_not_push_an_undo_checkpoint() {
        let mut state = LevelEditorState::new();
        let result = execute_command(
            &mut state,
            SceneCommand::RemoveObject {
                id: "nope".to_string(),
            },
        );
        assert!(!result.changed);
        assert!(!state.scene.can_undo());
    }

    #[test]
    fn selecting_an_object_does_not_push_an_undo_checkpoint() {
        let mut state = LevelEditorState::new();
        let add = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Cube"),
                parent_id: None,
            },
        );
        let id = add.affected_ids[0].clone();
        assert!(state.scene.can_undo()); // the AddObject checkpoint

        execute_command(&mut state, SceneCommand::SelectObject { id: Some(id) });

        // Still exactly the one checkpoint from AddObject -- undoing once
        // now must remove the object, not merely revert the selection.
        assert!(state.scene.undo());
        assert!(crate::scene_edit::objects::get_all_objects(&state.scene.world()).is_empty());
        assert!(!state.scene.can_undo());
    }

    #[test]
    fn undo_and_redo_on_an_empty_history_are_no_ops() {
        let mut state = LevelEditorState::new();
        assert!(!state.scene.undo());
        assert!(!state.scene.redo());
    }

    // ── SetComponentProperty: end-to-end through the command layer ─────────
    //
    // Proves the whole live-edit call graph a real
    // properties-panel color/intensity edit takes -- widget produces a typed
    // `Box<dyn Any + Send>`, `SceneCommand::SetComponentProperty` carries it
    // unchanged, `execute_command` applies it -- actually reaches the live
    // `World` value and is undo-tracked, with no `serde_json::Value`
    // anywhere on this call path (unlike the tests in `scene_database.rs`,
    // which exercise the `scene_edit` functions directly, this goes through the
    // actual `SceneCommand` enum + `execute_command` UI code calls).
    #[test]
    fn set_component_property_reaches_the_live_world_value_with_no_json() {
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: "Light".to_string(),
                    object_type: crate::scene_edit::ObjectType::Empty,
                    transform: crate::scene_edit::Transform::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    scene_path: String::new(),
                    props: Default::default(),
                    component_instances: None,
                },
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();

        let default_light_json = serde_json::to_value(
            installed_plugins::lights_plugin::lights_component::LightComponent::default(),
        )
        .unwrap();
        {
            let mut world = state.scene.world_mut();
            crate::scene_edit::components::add_component(
                &mut world,
                &id,
                "LightComponent".to_string(),
                default_light_json,
            );
        }

        // The widget layer's actual contract: a boxed, already-typed value --
        // never JSON. `intensity` is a leaf of the `#[sub_props]`-nested
        // `IntensityLightProps`, so this also exercises the nested getter/
        // setter closure chain, not just a top-level field.
        let result = execute_command(
            &mut state,
            SceneCommand::SetComponentProperty {
                id: id.clone(),
                class_name: "LightComponent".to_string(),
                component_index: 0,
                prop_name: "intensity".to_string(),
                value: Box::new(4242.0_f32),
            },
        );
        assert!(
            result.changed,
            "typed live write must succeed, not fall through to the JSON path"
        );

        let live = {
            let world = state.scene.world();
            crate::scene_edit::components::read_live_component_property(
                &world,
                &id,
                "LightComponent",
                0,
                "intensity",
            )
        }
        .expect("intensity must be live-readable after the edit");
        assert_eq!(live.downcast_ref::<f32>(), Some(&4242.0));

        // Undo-tracked like every other command: restoring the pre-edit
        // snapshot must revert the live World value too, not just
        // `metadata_db`'s mirror.
        assert!(state.scene.undo());
        let reverted = {
            let world = state.scene.world();
            crate::scene_edit::components::read_live_component_property(
                &world,
                &id,
                "LightComponent",
                0,
                "intensity",
            )
        }
        .expect("intensity must still be live-readable after undo");
        assert_eq!(reverted.downcast_ref::<f32>(), Some(&1000.0)); // IntensityLightProps::default()
    }

    fn add_light_object(state: &mut LevelEditorState, name: &str, light: bool) -> String {
        let id = execute_command(
            state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: name.to_string(),
                    object_type: crate::scene_edit::ObjectType::Empty,
                    transform: crate::scene_edit::Transform::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    scene_path: String::new(),
                    props: Default::default(),
                    component_instances: None,
                },
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        if light {
            let json = serde_json::to_value(
                installed_plugins::lights_plugin::lights_component::LightComponent::default(),
            )
            .unwrap();
            crate::scene_edit::components::add_component(
                &mut state.scene.world_mut(),
                &id,
                "LightComponent".to_string(),
                json,
            );
        }
        id
    }

    fn intensity(state: &LevelEditorState, id: &str) -> f32 {
        let world = state.scene.world();
        *crate::scene_edit::components::read_live_component_property(
            &world,
            id,
            "LightComponent",
            0,
            "intensity",
        )
        .expect("live intensity")
        .downcast_ref::<f32>()
        .unwrap()
    }

    // Mass edit: one value reaches every target, each its own copy, and a
    // single undo puts them all back.
    #[test]
    fn set_component_property_on_many_edits_every_target_as_one_undo_step() {
        let mut state = LevelEditorState::new();
        let ids: Vec<String> = (0..3)
            .map(|i| add_light_object(&mut state, &format!("Lamp {i}"), true))
            .collect();
        let result = execute_command(
            &mut state,
            SceneCommand::SetComponentPropertyOnMany {
                targets: ids.iter().map(|id| (id.clone(), 0)).collect(),
                class_name: "LightComponent".to_string(),
                prop_name: "intensity".to_string(),
                value: Box::new(77.0_f32),
            },
        );
        assert!(result.changed);
        for id in &ids {
            assert_eq!(intensity(&state, id), 77.0, "{id}");
        }
        assert!(state.scene.undo());
        for id in &ids {
            assert_eq!(intensity(&state, id), 1000.0, "{id} reverted by one undo");
        }
    }

    // Previewing: a held edit writes nothing, lists what it would change, and
    // applying several is one undo step.
    #[test]
    fn held_edits_change_nothing_until_applied_and_undo_as_one_step() {
        use crate::state::batch_preview::HeldEdit;
        let mut state = LevelEditorState::new();
        let ids: Vec<String> = (0..2)
            .map(|i| add_light_object(&mut state, &format!("Lamp {i}"), true))
            .collect();
        crate::scene_edit::objects::select_objects(&mut state.scene.world_mut(), &ids);
        let selection = state.scene.selected_objects();
        let held = |prop_name: &str, value: f32| HeldEdit {
            targets: ids.iter().map(|id| (id.clone(), 0)).collect(),
            class_name: "LightComponent".to_string(),
            prop_name: prop_name.to_string(),
            display_name: prop_name.to_string(),
            value: std::sync::Arc::new(parking_lot::Mutex::new(Box::new(value))),
        };
        state.batch_preview.on = true;
        state
            .batch_preview
            .hold(selection.clone(), held("intensity", 5.0));
        state
            .batch_preview
            .hold(selection.clone(), held("intensity", 77.0));
        state
            .batch_preview
            .hold(selection.clone(), held("range", 33.0));
        assert_eq!(state.batch_preview.held(&selection).len(), 2);
        assert_eq!(intensity(&state, &ids[1]), 1000.0, "nothing is written yet");
        let lines = crate::ui::properties::batch_preview::lines(&state);
        assert!(
            lines.contains(&"  Lamp 1: 1000.0 → 77.0".to_string()),
            "{lines:?}"
        );
        assert!(state.batch_preview.held(&ids[..1]).is_empty());

        crate::ui::properties::batch_preview::apply(&mut state);
        assert!(state.batch_preview.held(&selection).is_empty());
        for id in &ids {
            assert_eq!(intensity(&state, id), 77.0, "{id}");
        }
        assert!(state.scene.undo());
        for id in &ids {
            assert_eq!(intensity(&state, id), 1000.0, "{id} back by one undo");
        }
    }

    // The revert button: every target goes back to what the component declares
    // for the property, as one undo step, and a second revert changes nothing
    // to undo.
    #[test]
    fn revert_component_property_puts_the_declared_default_back() {
        let mut state = LevelEditorState::new();
        let ids: Vec<String> = (0..2)
            .map(|i| add_light_object(&mut state, &format!("Lamp {i}"), true))
            .collect();
        let default = crate::scene_edit::classes::default_of_property(
            &state.scene.world(),
            &ids[0],
            0,
            "LightComponent",
            "intensity",
        )
        .and_then(|value| value.downcast_ref::<f32>().copied())
        .expect("intensity has a default");
        execute_command(
            &mut state,
            SceneCommand::SetComponentPropertyOnMany {
                targets: ids.iter().map(|id| (id.clone(), 0)).collect(),
                class_name: "LightComponent".to_string(),
                prop_name: "intensity".to_string(),
                value: Box::new(default + 77.0),
            },
        );

        let revert = |prop_name: &str| SceneCommand::RevertComponentProperty {
            targets: ids.iter().map(|id| (id.clone(), 0)).collect(),
            class_name: "LightComponent".to_string(),
            prop_name: prop_name.to_string(),
        };
        assert!(execute_command(&mut state, revert("intensity")).changed);
        for id in &ids {
            assert_eq!(intensity(&state, id), default, "{id}");
        }
        assert!(state.scene.undo());
        for id in &ids {
            assert_eq!(
                intensity(&state, id),
                default + 77.0,
                "{id} back by one undo"
            );
        }
        assert!(!execute_command(&mut state, revert("no_such_property")).changed);
    }

    // The properties panel mass-edits only a selection that shares one
    // archetype (object type and component classes).
    #[test]
    fn mass_edit_needs_one_archetype_across_the_selection() {
        use crate::ui::selection::{mass_edit, MassEdit};
        let mut state = LevelEditorState::new();
        let a = add_light_object(&mut state, "Lamp A", true);
        let b = add_light_object(&mut state, "Lamp B", true);
        let plain = add_light_object(&mut state, "Empty", false);

        state.scene.select_objects(std::slice::from_ref(&a));
        assert_eq!(mass_edit(&state, &a), MassEdit::Single);

        state.scene.select_objects(&[b.clone(), a.clone()]);
        assert_eq!(mass_edit(&state, &a), MassEdit::All(vec![b.clone()]));

        state
            .scene
            .select_objects(&[b.clone(), plain.clone(), a.clone()]);
        assert_eq!(mass_edit(&state, &a), MassEdit::PrimaryOnly(3));
    }

    // Bool twin of the f32 test above: proves a widget toggling a `bool`
    // property (`BoolEditor`'s Switch → `SetComponentProperty` with a
    // `Box::new(bool)`) flips the live `World` value and is undo-tracked.
    #[test]
    fn set_component_property_flips_a_live_world_bool() {
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: "Light".to_string(),
                    object_type: crate::scene_edit::ObjectType::Empty,
                    transform: crate::scene_edit::Transform::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    scene_path: String::new(),
                    props: Default::default(),
                    component_instances: None,
                },
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();

        let default_light_json = serde_json::to_value(
            installed_plugins::lights_plugin::lights_component::LightComponent::default(),
        )
        .unwrap();
        {
            let mut world = state.scene.world_mut();
            crate::scene_edit::components::add_component(
                &mut world,
                &id,
                "LightComponent".to_string(),
                default_light_json,
            );
        }

        // `enabled` defaults to `true`; a switch toggle writes `false`.
        let result = execute_command(
            &mut state,
            SceneCommand::SetComponentProperty {
                id: id.clone(),
                class_name: "LightComponent".to_string(),
                component_index: 0,
                prop_name: "enabled".to_string(),
                value: Box::new(false),
            },
        );
        assert!(
            result.changed,
            "typed live bool write must succeed, not fall through to the JSON path"
        );

        let live = {
            let world = state.scene.world();
            crate::scene_edit::components::read_live_component_property(
                &world,
                &id,
                "LightComponent",
                0,
                "enabled",
            )
        }
        .expect("enabled must be live-readable after the toggle");
        assert_eq!(live.downcast_ref::<bool>(), Some(&false));

        // Undo must revert the live bool back to `true`.
        assert!(state.scene.undo());
        let reverted = {
            let world = state.scene.world();
            crate::scene_edit::components::read_live_component_property(
                &world,
                &id,
                "LightComponent",
                0,
                "enabled",
            )
        }
        .expect("enabled must still be live-readable after undo");
        assert_eq!(reverted.downcast_ref::<bool>(), Some(&true)); // GeneralLightProps::default()
    }

    // A component property command writes the live value through the World:
    // the revision moves, and the selected object's subscription (what the
    // properties panel follows) delivers the new value.
    #[test]
    fn a_component_property_command_reaches_the_object_feed() {
        use engine_backend::scene::SceneWorldExt;
        use pulsar_world_registry::{ObjectFeed, ObjectUpdate};

        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: "Light".to_string(),
                    object_type: crate::scene_edit::ObjectType::Empty,
                    transform: crate::scene_edit::Transform::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    scene_path: String::new(),
                    props: Default::default(),
                    component_instances: None,
                },
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();

        let default_light_json = serde_json::to_value(
            installed_plugins::lights_plugin::lights_component::LightComponent::default(),
        )
        .unwrap();
        let feed = {
            let mut world = state.scene.world_mut();
            crate::scene_edit::components::add_component(
                &mut world,
                &id,
                "LightComponent".to_string(),
                default_light_json,
            );
            let entity = world.entity_for(&id).unwrap();
            ObjectFeed::subscribe(&mut world, entity, || {}).unwrap()
        };

        let revision_before = state.scene.world().revision();
        execute_command(
            &mut state,
            SceneCommand::SetComponentProperty {
                id: id.clone(),
                class_name: "LightComponent".to_string(),
                component_index: 0,
                prop_name: "enabled".to_string(),
                value: Box::new(false),
            },
        );
        assert!(
            state.scene.world().revision() > revision_before,
            "live component writes must move the World revision"
        );

        let delivered = feed.take().into_iter().find_map(|update| match update {
            ObjectUpdate::Changed(delta) => delta
                .value?
                .downcast::<installed_plugins::lights_plugin::lights_component::LightComponent>()
                .ok(),
            ObjectUpdate::Despawned => None,
        });
        assert_eq!(
            delivered.map(|light| light.general.enabled),
            Some(false),
            "the object's subscription delivers the edited value"
        );
    }

    // "Mark selection Static" sets every mesh/light on
    // every selected object in one undo step, skips objects with neither,
    // and is a no-op when everything already matches.
    #[test]
    fn set_movability_marks_the_selection_in_one_undo_step() {
        use helio_component::components::ObjectMovability;
        let mut state = LevelEditorState::new();
        let add = |state: &mut LevelEditorState, name: &str| {
            execute_command(
                state,
                SceneCommand::AddObject {
                    data: object(name),
                    parent_id: None,
                },
            )
            .affected_ids[0]
                .clone()
        };
        let lamp = add(&mut state, "Lamp");
        let empty = add(&mut state, "Empty");
        {
            let mut light =
                installed_plugins::lights_plugin::lights_component::LightComponent::default();
            light.general.movability = ObjectMovability::Movable;
            let mut world = state.scene.world_mut();
            crate::scene_edit::components::add_component(
                &mut world,
                &lamp,
                "LightComponent".to_string(),
                serde_json::to_value(light).unwrap(),
            );
        }
        let read = |state: &LevelEditorState| {
            let world = state.scene.world();
            crate::scene_edit::components::read_live_component_property(
                &world,
                &lamp,
                "LightComponent",
                0,
                "movability",
            )
            .and_then(|v| v.downcast_ref::<ObjectMovability>().copied())
        };
        assert_eq!(read(&state), Some(ObjectMovability::Movable));

        let mark_static = || SceneCommand::SetMovability {
            ids: vec![lamp.clone(), empty.clone()],
            movability: ObjectMovability::Static,
        };
        let result = execute_command(&mut state, mark_static());
        assert!(result.changed);
        assert_eq!(result.affected_ids, vec![lamp.clone()]);
        assert_eq!(read(&state), Some(ObjectMovability::Static));

        assert!(
            !execute_command(&mut state, mark_static()).changed,
            "already Static"
        );

        assert!(state.scene.undo());
        assert_eq!(read(&state), Some(ObjectMovability::Movable));
    }

    // Undo restores typed snapshots in place.
    // Surviving instances keep their entity and id (nothing is respawned or
    // decoded), a removed one comes back with its id, and an unresolved
    // payload is kept as it was.
    #[test]
    fn undo_restores_component_instances_in_place() {
        use engine_backend::scene::{attachments, SceneWorldExt};
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Lamp"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        let (light, unresolved) = {
            let mut world = state.scene.world_mut();
            let owner = world.entity_for(&id).unwrap();
            let light = pulsar_world_registry::attach_value(
                &mut world,
                owner,
                installed_plugins::lights_plugin::lights_component::LightComponent::default(),
            )
            .unwrap();
            let unresolved = pulsar_world_registry::attach_unresolved(
                &mut world,
                owner,
                attachments::NewInstance::new("NotInThisBuild"),
                serde_json::json!({ "kept": [1, 2, 3] }),
                "not registered".to_string(),
            )
            .unwrap();
            (light, unresolved)
        };
        let ids = |state: &LevelEditorState| {
            let world = state.scene.world();
            let owner = world.entity_for(&id).unwrap();
            attachments::instances(&world, owner)
                .into_iter()
                .map(|instance| (instance, attachments::meta(&world, instance).unwrap().id))
                .collect::<Vec<_>>()
        };
        let before = ids(&state);
        let intensity = |state: &LevelEditorState| {
            let world = state.scene.world();
            world
                .get::<installed_plugins::lights_plugin::lights_component::LightComponent>(light)
                .map(|light| light.intensity.intensity)
        };

        let result = execute_command(
            &mut state,
            SceneCommand::SetComponentProperty {
                id: id.clone(),
                class_name: "LightComponent".to_string(),
                component_index: 0,
                prop_name: "intensity".to_string(),
                value: Box::new(7.0_f32),
            },
        );
        assert!(result.changed);
        assert_eq!(intensity(&state), Some(7.0));
        assert!(state.scene.undo());
        assert_eq!(ids(&state), before, "same entities, ids and order");
        assert_eq!(intensity(&state), Some(1000.0), "value restored in place");
        assert!(state.scene.redo());
        assert_eq!(ids(&state), before);
        assert_eq!(intensity(&state), Some(7.0));

        let result = execute_command(
            &mut state,
            SceneCommand::RemoveComponent {
                id: id.clone(),
                component_index: 1,
            },
        );
        assert!(result.changed);
        assert_eq!(ids(&state).len(), 1);
        assert!(state.scene.undo());
        let after = ids(&state);
        assert_eq!(after[0], before[0], "the light kept its entity");
        assert_eq!(after[1].1, before[1].1, "the removed instance kept its id");
        let world = state.scene.world();
        let payload = world
            .get::<attachments::UnresolvedComponent>(after[1].0)
            .expect("still unresolved");
        assert_eq!(payload.data, serde_json::json!({ "kept": [1, 2, 3] }));
        assert_ne!(after[1].0, unresolved, "re-attached as a new entity");
    }

    // Component commands carry typed values
    // and report a change only when one happened.
    #[test]
    fn typed_component_commands_are_undoable_and_report_no_ops() {
        use engine_backend::scene::{attachments, SceneWorldExt};
        let mut state = LevelEditorState::new();
        let mut light =
            installed_plugins::lights_plugin::lights_component::LightComponent::default();
        light.intensity.intensity = 25.0;
        let added = execute_command(
            &mut state,
            SceneCommand::AddObjectWithComponents {
                data: object("Lamp"),
                parent_id: None,
                components: vec![
                    super::super::TypedComponent::new(light.clone()),
                    super::super::TypedComponent {
                        enabled: false,
                        ..super::super::TypedComponent::new(light)
                    },
                ],
            },
        );
        let id = added.affected_ids[0].clone();
        let instances = |state: &LevelEditorState| {
            let world = state.scene.world();
            let owner = world.entity_for(&id).unwrap();
            attachments::instances(&world, owner)
                .into_iter()
                .map(|instance| {
                    (
                        attachments::is_enabled(&world, instance),
                        world
                            .get::<installed_plugins::lights_plugin::lights_component::LightComponent>(instance)
                            .map(|light| light.intensity.intensity),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            instances(&state),
            vec![(true, Some(25.0)), (false, Some(25.0))],
            "attached typed, in order, enabled as asked"
        );

        // Class default when no value is given.
        assert!(
            execute_command(
                &mut state,
                SceneCommand::AddComponent {
                    id: id.clone(),
                    class_name: "LightComponent".into(),
                    value: None,
                },
            )
            .changed
        );
        assert_eq!(instances(&state)[2], (true, Some(1000.0)));

        // A whole-value replacement keeps the instance and is undoable.
        let mut brighter =
            installed_plugins::lights_plugin::lights_component::LightComponent::default();
        brighter.intensity.intensity = 50.0;
        assert!(
            execute_command(
                &mut state,
                SceneCommand::SetComponentData {
                    id: id.clone(),
                    component_index: 0,
                    data: super::super::ComponentData::Value(Box::new(brighter)),
                },
            )
            .changed
        );
        assert_eq!(instances(&state)[0], (true, Some(50.0)));
        assert!(state.scene.undo());
        assert_eq!(instances(&state)[0], (true, Some(25.0)));

        // A value of another class is refused; so is an unresolved payload
        // for a live instance.
        for data in [
            super::super::ComponentData::Value(Box::new(7_u32)),
            super::super::ComponentData::Unresolved(serde_json::json!({})),
        ] {
            assert!(
                !execute_command(
                    &mut state,
                    SceneCommand::SetComponentData {
                        id: id.clone(),
                        component_index: 0,
                        data,
                    },
                )
                .changed
            );
        }

        // No-ops push nothing.
        for no_op in [
            SceneCommand::SetComponentEnabled {
                id: id.clone(),
                component_index: 1,
                enabled: false,
            },
            SceneCommand::ReorderComponent {
                id: id.clone(),
                from_index: 1,
                to_index: 1,
            },
            SceneCommand::SetComponentParent {
                id: id.clone(),
                component_index: 1,
                parent_index: None,
            },
            SceneCommand::RemoveComponent {
                id: id.clone(),
                component_index: 9,
            },
        ] {
            assert!(!execute_command(&mut state, no_op).changed);
        }
        assert!(
            execute_command(
                &mut state,
                SceneCommand::SetComponentParent {
                    id: id.clone(),
                    component_index: 1,
                    parent_index: Some(0),
                },
            )
            .changed
        );

        // Undo the parent link and the added default, then the object with
        // both of its components in one step.
        assert!(state.scene.undo());
        assert!(state.scene.undo());
        assert_eq!(instances(&state).len(), 2);
        assert!(state.scene.undo());
        assert!(crate::scene_edit::objects::get_all_objects(&state.scene.world()).is_empty());
        assert!(!state.scene.can_undo());
    }

    /// The editor's Duplicate (toolbar, hierarchy, shortcut) leaves the copy
    /// selected. The copy starts on its source, so with the source still
    /// selected the gizmo moved the source and the copy stayed behind: the
    /// two looked tied together.
    #[test]
    fn duplicating_selects_the_copy() {
        let mut state = LevelEditorState::new();
        let source = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Cube"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        execute_command(
            &mut state,
            SceneCommand::SelectObject {
                id: Some(source.clone()),
            },
        );
        let copy = duplicate_and_select(&mut state, &source).expect("a copy");
        assert_ne!(copy, source);
        assert_eq!(state.scene.selected_object(), Some(copy));
    }

    /// A sublevel display added in the editor shows its level, and that content is
    /// generated: it is not saved with the level that shows it, a copy of the
    /// display gets its own, and undo and redo take it away and bring it back.
    #[test]
    fn a_sublevel_display_shows_its_level_through_the_editor_commands() {
        use crate::scene_edit::objects::get_all_objects;
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path().join("room.level");
        std::fs::write(
            &level,
            r#"{"version": "2.2", "objects": [
                {"id": "wall", "name": "Wall", "object_type": "Empty",
                 "transform": {"position": [3.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
                 "parent": null, "visible": true, "locked": false, "props": {}},
                {"id": "lamp", "name": "Lamp", "object_type": "Empty",
                 "transform": {"position": [0.0, 1.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
                 "parent": "wall", "visible": true, "locked": false, "props": {}}],
               "components": {}, "metadata": {}}"#,
        )
        .unwrap();

        let mut state = LevelEditorState::new();
        let display = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Door"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        let count = |state: &LevelEditorState| get_all_objects(&state.scene.world()).len();
        assert_eq!(count(&state), 1);

        assert!(
            execute_command(
                &mut state,
                SceneCommand::AddComponent {
                    id: display.clone(),
                    class_name: "SubLevelDisplayComponent".into(),
                    value: None,
                },
            )
            .changed
        );
        assert_eq!(count(&state), 1, "no level named yet: nothing shown");
        assert!(
            execute_command(
                &mut state,
                SceneCommand::SetComponentProperty {
                    id: display.clone(),
                    class_name: "SubLevelDisplayComponent".into(),
                    component_index: 0,
                    prop_name: "level".into(),
                    value: Box::new(helio_component::asset_paths::LevelPath(
                        level.to_string_lossy().into_owned(),
                    )),
                },
            )
            .changed
        );
        // The command never reads the file (the UI thread): a worker does, and
        // the frame's sync applies it.
        let settle = |state: &mut LevelEditorState, expected: usize, what: &str| {
            use engine_backend::scene::sublevel_display as display;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                {
                    let mut world = state.scene.world_mut();
                    if display::needs_level_instance_sync(&world) {
                        display::sync_level_instances_deferred(&mut world);
                    }
                }
                if count(state) == expected {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{what}: {} objects, not {expected}",
                    count(state)
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        settle(&mut state, 3, "the display and the level's two objects");

        // The level's content is read only here: no command changes it or puts
        // anything inside it, and none leaves an undo step.
        let member = |state: &LevelEditorState, name: &str| {
            get_all_objects(&state.scene.world())
                .into_iter()
                .find(|object| object.name == name)
                .expect("a member")
                .id
        };
        let wall = member(&state, "Wall");
        let lamp = member(&state, "Lamp");
        let edits_before = state.scene.edit_count;
        let refused = [
            SceneCommand::SetName {
                id: wall.clone(),
                name: "Mine".into(),
            },
            SceneCommand::SetTransform {
                id: wall.clone(),
                position: Some([9.0, 9.0, 9.0]),
                rotation: None,
                scale: None,
            },
            SceneCommand::SetVisibility {
                id: wall.clone(),
                visible: Some(false),
                locked: None,
            },
            SceneCommand::RemoveObject { id: lamp.clone() },
            SceneCommand::DuplicateObject {
                source_id: lamp.clone(),
                count: 1,
                position_offset: None,
            },
            SceneCommand::AddComponent {
                id: wall.clone(),
                class_name: "SubLevelDisplayComponent".into(),
                value: None,
            },
            SceneCommand::AddObject {
                data: object("Added"),
                parent_id: Some(wall.clone()),
            },
            SceneCommand::ReparentObject {
                id: display.clone(),
                new_parent_id: Some(lamp.clone()),
            },
        ];
        for command in refused {
            let described = format!("{command:?}");
            assert!(
                !execute_command(&mut state, command).changed,
                "{described} changed a sublevel's content"
            );
        }
        assert_eq!(count(&state), 3);
        assert_eq!(state.scene.edit_count, edits_before);
        assert_eq!(member(&state, "Wall"), wall, "not renamed");

        // The shown objects are generated content: saved levels never hold them.
        let (saved, _) = crate::scene_edit::level_io::level_contents(
            &state.scene.world(),
            &pulsar_class::ClassRegistry::default(),
        );
        assert_eq!(saved.len(), 1, "only the display object is saved");

        // A copy of the display shows its own copy of the level.
        let copy = crate::commands::duplicate_and_select(&mut state, &display).expect("copy");
        settle(&mut state, 6, "two displays and two copies of the level");
        assert_ne!(copy, display);

        // Undo takes the copy's content away with the copy; redo brings both back.
        assert!(state.scene.undo());
        settle(&mut state, 3, "undo");
        assert!(state.scene.redo());
        settle(&mut state, 6, "redo");

        // Removing the display removes what it shows.
        assert!(
            execute_command(
                &mut state,
                SceneCommand::RemoveObject {
                    id: display.clone()
                }
            )
            .changed
        );
        settle(&mut state, 3, "the copy and its level remain");
    }

    /// Duplicating a folder copies its contents, as one undo step.
    #[test]
    fn duplicating_a_folder_with_contents_undoes_and_redoes_as_one_step() {
        let mut state = LevelEditorState::new();
        let folder = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Folder"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        for name in ["a", "b"] {
            execute_command(
                &mut state,
                SceneCommand::AddObject {
                    data: object(name),
                    parent_id: Some(folder.clone()),
                },
            );
        }
        let count = |state: &LevelEditorState| {
            crate::scene_edit::objects::get_all_objects(&state.scene.world()).len()
        };
        assert_eq!(count(&state), 3);

        let copy = crate::commands::duplicate_and_select(&mut state, &folder).expect("copy");
        assert_eq!(count(&state), 6, "the folder and both objects were copied");
        let held = crate::scene_edit::objects::get_object(&state.scene.world(), &copy)
            .unwrap()
            .children
            .len();
        assert_eq!(held, 2);

        assert!(state.scene.undo());
        assert_eq!(
            count(&state),
            3,
            "one undo removes the copy and its contents"
        );
        assert!(state.scene.redo());
        assert_eq!(count(&state), 6);
    }

    /// A gizmo drag moves the object in the renderer, outside any command;
    /// the editor records it when the mouse is released.
    #[test]
    fn a_gizmo_drag_is_one_undo_step_named_move() {
        use engine_backend::scene::SceneWorldExt;
        use plugin_editor_api::undo::lock;
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Cube"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        let entity = state.scene.world().entity_for(&id).expect("the cube");
        let before = state
            .scene
            .world()
            .get::<engine_backend::scene::Transform>(entity)
            .unwrap()
            .load();
        // What the renderer does while dragging.
        state
            .scene
            .world_mut()
            .get_mut::<engine_backend::scene::Transform>(entity)
            .unwrap()
            .get_mut()
            .position = [4.0, 0.0, 0.0];
        let position = |state: &LevelEditorState| {
            state
                .scene
                .world()
                .get::<engine_backend::scene::Transform>(entity)
                .unwrap()
                .load()
                .position
        };

        state.scene.has_unsaved_changes = false;
        assert!(state.scene.record_gizmo_drag(&[(entity, before)]));
        assert!(
            state.scene.has_unsaved_changes,
            "a finished drag is to be saved"
        );
        assert_eq!(
            position(&state),
            [4.0, 0.0, 0.0],
            "recording leaves it moved"
        );
        assert_eq!(
            lock(state.scene.history()).undo_label().as_deref(),
            Some("Move")
        );
        let now = state
            .scene
            .world()
            .get::<engine_backend::scene::Transform>(entity)
            .unwrap()
            .load();
        state.scene.has_unsaved_changes = false;
        assert!(
            !state.scene.record_gizmo_drag(&[(entity, now)]),
            "a drag that ended where it started is not recorded"
        );
        assert!(!state.scene.has_unsaved_changes);

        assert!(state.scene.undo());
        assert_eq!(position(&state), before.position);
        assert_eq!(
            lock(state.scene.history()).undo_label().as_deref(),
            Some("Add")
        );
        assert!(state.scene.redo());
        assert_eq!(position(&state), [4.0, 0.0, 0.0]);
    }

    /// A test kind with one sub-object per point, which it can move.
    struct UiMovers(Vec<[f64; 3]>);

    /// What [`UiMovers`]' handles are counted over.
    struct UiNumbering(u64);

    static UI_MOVERS: engine_backend::scene::pick::SubObjectFns =
        engine_backend::scene::pick::SubObjectFns {
            noun: "movers",
            pick_ray: |_, _, _, _, _, _| {},
            resolve: |world, object, handle| {
                let position = *world.get::<UiMovers>(object)?.0.get(handle.0 as usize)?;
                Some(engine_backend::scene::pick::InstanceInfo {
                    position,
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    bounds: Default::default(),
                    label: String::new(),
                })
            },
            count: |world, object| {
                world
                    .get::<UiMovers>(object)
                    .map_or(0, |movers| movers.0.len() as u64)
            },
            numbering: Some(|world, object| world.get::<UiNumbering>(object).map_or(0, |n| n.0)),
            pick_volume: None,
            apply: Some(|world, object, edit| {
                use engine_backend::scene::pick::{EditError, InstanceEdit};
                let InstanceEdit::Transform { set, from, to } = edit else {
                    return Err(EditError::Unsupported);
                };
                let mut movers = world
                    .get_mut::<UiMovers>(object)
                    .ok_or(EditError::Unsupported)?;
                for handle in set.iter() {
                    for axis in 0..3 {
                        movers.0[handle.0 as usize][axis] +=
                            to.position[axis] - from.position[axis];
                    }
                }
                Ok(InstanceEdit::Transform {
                    set: set.clone(),
                    from: *to,
                    to: *from,
                })
            }),
        };

    inventory::submit! {
        engine_backend::scene::pick::PickRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.ui_movers",
            shape: |_, _| None,
            hit: None,
            triangles: None,
            sub_objects: Some(&UI_MOVERS),
        }
    }

    /// A drag of the selection proxy is one undo step that edits the sub-object, not an object.
    #[test]
    fn a_dragged_sub_object_is_one_undo_step_that_redoes() {
        use engine_backend::scene::pick::sync_instance_proxy;
        use engine_backend::scene::{HandleSet, InstanceHandle, InstanceSelection, SceneWorldExt};
        use plugin_editor_api::undo::lock;
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Layer"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        let layer = state.scene.world().entity_for(&id).expect("the layer");
        let (proxy, before) = {
            let mut world = state.scene.world_mut();
            world.insert(layer, UiMovers(vec![[1.0, 0.0, 0.0]]));
            world.select(Some(layer));
            engine_backend::scene::pick::select_sub_objects(
                &mut world,
                layer,
                HandleSet::single(InstanceHandle(0)),
                false,
            );
            let proxy = sync_instance_proxy(&mut world).expect("a proxy");
            let before = world
                .get::<engine_backend::scene::Transform>(proxy)
                .unwrap()
                .load();
            // What the renderer does while dragging.
            world
                .get_mut::<engine_backend::scene::Transform>(proxy)
                .unwrap()
                .get_mut()
                .position = [1.0, 5.0, 0.0];
            (proxy, before)
        };
        let point =
            |state: &LevelEditorState| state.scene.world().get::<UiMovers>(layer).unwrap().0[0];

        assert!(state.scene.record_gizmo_drag(&[(proxy, before)]));
        assert_eq!(point(&state), [1.0, 5.0, 0.0]);
        assert_eq!(
            lock(state.scene.history()).undo_label().as_deref(),
            Some("Move")
        );
        assert!(state.scene.undo());
        assert_eq!(point(&state), [1.0, 0.0, 0.0]);
        assert_eq!(
            lock(state.scene.history()).undo_label().as_deref(),
            Some("Add"),
            "the move was one step"
        );
        assert!(state.scene.redo());
        assert_eq!(point(&state), [1.0, 5.0, 0.0]);
        assert!(state.scene.undo());
        assert_eq!(point(&state), [1.0, 0.0, 0.0]);

        // Selecting something else drops the sub-object selection.
        state.scene.select_object(None);
        assert!(state.scene.sub_object_selection().is_none());
        assert!(state
            .scene
            .world()
            .get::<InstanceSelection>(layer)
            .is_none());
    }

    /// A level with one object holding movers (which cannot be deleted), one selected.
    fn layer_with_a_selected_mover() -> (LevelEditorState, String) {
        use engine_backend::scene::SceneWorldExt;
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Forest"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        state.scene.select_object(Some(id.clone()));
        {
            let mut world = state.scene.world_mut();
            let layer = world.entity_for(&id).expect("the layer");
            world.insert(layer, UiMovers(vec![[0.0; 3]]));
            select_first(&mut world, layer);
        }
        (state, id)
    }

    fn select_first(world: &mut pulsar_scenedb::World, layer: pulsar_scenedb::Entity) {
        use engine_backend::scene::{HandleSet, InstanceHandle};
        engine_backend::scene::pick::select_sub_objects(
            world,
            layer,
            HandleSet::single(InstanceHandle(0)),
            false,
        );
    }

    fn exists(state: &LevelEditorState, id: &str) -> bool {
        crate::scene_edit::objects::get_object(&state.scene.world(), id).is_some()
    }

    /// The Delete key, the Edit and viewport menus, the radial menu and the VR menu all run
    /// `delete_selection`.
    #[test]
    fn delete_with_sub_objects_selected_leaves_the_object_and_says_why() {
        let (mut state, id) = layer_with_a_selected_mover();
        assert_eq!(crate::ui::hierarchy::delete_selection(&mut state), 0);
        assert!(exists(&state, &id));
        let notice = state.scene.pending_notice.take().expect("a notice");
        assert!(
            notice.contains("movers") && notice.contains("hierarchy"),
            "{notice}"
        );
        assert!(
            state.scene.sub_object_selection().is_some(),
            "still selected"
        );
    }

    #[test]
    fn the_hierarchy_header_button_leaves_an_object_with_sub_objects_selected() {
        let (mut state, id) = layer_with_a_selected_mover();
        crate::ui::hierarchy::delete_primary(&mut state);
        assert!(exists(&state, &id));
        assert!(state.scene.pending_notice.is_some());
    }

    /// Duplicate (menus, keys, VR) would copy the whole layer.
    #[test]
    fn duplicate_with_sub_objects_selected_copies_nothing() {
        let (mut state, _) = layer_with_a_selected_mover();
        assert!(crate::ui::hierarchy::duplicate_selection(&mut state).is_empty());
        assert_eq!(object_count(&state), 1);
        assert!(state.scene.pending_notice.is_some());
    }

    #[test]
    fn a_click_on_the_row_means_the_object_and_delete_then_removes_it() {
        let (mut state, id) = layer_with_a_selected_mover();
        crate::ui::hierarchy::apply_row_selection(&mut state, &id, &Default::default(), None);
        assert!(state.scene.sub_object_selection().is_none());
        assert_eq!(crate::ui::hierarchy::delete_selection(&mut state), 1);
        assert!(!exists(&state, &id));
        assert!(state.scene.pending_notice.is_none());
    }

    /// What `level_editor_delete_objects` (MCP and AI) and a row's own Delete run: the command
    /// names the object, so it is deleted.
    #[test]
    fn a_delete_that_names_the_object_removes_it_whatever_is_selected_inside() {
        let (mut state, id) = layer_with_a_selected_mover();
        assert!(execute_command(&mut state, SceneCommand::RemoveObject { id: id.clone() }).changed);
        assert!(!exists(&state, &id));
    }

    /// A selection made before its handles were numbered anew is dropped, never acted on.
    #[test]
    fn a_selection_from_before_a_renumbering_is_dropped() {
        use engine_backend::scene::pick::sync_instance_proxy;
        use engine_backend::scene::{InstanceSelection, SceneWorldExt, Transform};
        let (mut state, id) = layer_with_a_selected_mover();
        let layer = state.scene.world().entity_for(&id).expect("the layer");
        let (proxy, before) = {
            let mut world = state.scene.world_mut();
            world.insert(layer, UiNumbering(1));
            select_first(&mut world, layer);
            let proxy = sync_instance_proxy(&mut world).expect("a proxy");
            let before = world.get::<Transform>(proxy).unwrap().load();
            world
                .get_mut::<Transform>(proxy)
                .unwrap()
                .get_mut()
                .position = [0.0, 5.0, 0.0];
            world.insert(layer, UiNumbering(2));
            (proxy, before)
        };
        assert!(state.scene.sub_object_selection().is_none());

        // A drag of the old proxy moves nothing.
        assert!(!state.scene.record_gizmo_drag(&[(proxy, before)]));
        assert_eq!(
            state.scene.world().get::<UiMovers>(layer).unwrap().0[0],
            [0.0; 3]
        );
        assert!(state.scene.pending_notice.take().is_some());
        assert!(state
            .scene
            .world()
            .get::<InstanceSelection>(layer)
            .is_none());

        // Delete with a stale selection takes neither plants nor the whole object.
        {
            let mut world = state.scene.world_mut();
            select_first(&mut world, layer);
            world.insert(layer, UiNumbering(3));
        }
        assert_eq!(crate::ui::hierarchy::delete_selection(&mut state), 0);
        assert!(exists(&state, &id));
        assert!(state.scene.pending_notice.is_some());
        assert!(state
            .scene
            .world()
            .get::<InstanceSelection>(layer)
            .is_none());
    }

    /// A test kind that can delete: whether each sub-object is there.
    struct UiDeletables(Vec<bool>);

    /// A step whose handles were numbered over something since replaced is refused and dropped.
    #[test]
    fn a_sub_object_step_is_refused_after_a_renumbering() {
        use engine_backend::scene::pick::sync_instance_proxy;
        use engine_backend::scene::{HandleSet, InstanceHandle, SceneWorldExt};
        use plugin_editor_api::undo::lock;
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Layer"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        let layer = state.scene.world().entity_for(&id).expect("the layer");
        let (proxy, before) = {
            let mut world = state.scene.world_mut();
            world.insert(layer, UiMovers(vec![[1.0, 0.0, 0.0]]));
            world.insert(layer, UiNumbering(1));
            world.select(Some(layer));
            engine_backend::scene::pick::select_sub_objects(
                &mut world,
                layer,
                HandleSet::single(InstanceHandle(0)),
                false,
            );
            let proxy = sync_instance_proxy(&mut world).expect("a proxy");
            let before = world
                .get::<engine_backend::scene::Transform>(proxy)
                .unwrap()
                .load();
            world
                .get_mut::<engine_backend::scene::Transform>(proxy)
                .unwrap()
                .get_mut()
                .position = [1.0, 5.0, 0.0];
            (proxy, before)
        };
        assert!(state.scene.record_gizmo_drag(&[(proxy, before)]));
        state.scene.world_mut().insert(layer, UiNumbering(2));

        assert!(!state.scene.undo());
        assert_eq!(
            state.scene.world().get::<UiMovers>(layer).unwrap().0[0],
            [1.0, 5.0, 0.0],
            "nothing was moved"
        );
        assert!(state.scene.pending_notice.is_some());
        assert_eq!(
            lock(state.scene.history()).undo_label().as_deref(),
            Some("Add")
        );
    }

    static UI_DELETABLES: engine_backend::scene::pick::SubObjectFns =
        engine_backend::scene::pick::SubObjectFns {
            noun: "deletables",
            pick_ray: |_, _, _, _, _, _| {},
            resolve: |_, _, _| None,
            count: |world, object| {
                world
                    .get::<UiDeletables>(object)
                    .map_or(0, |things| things.0.len() as u64)
            },
            numbering: None,
            pick_volume: None,
            apply: Some(|world, object, edit| {
                use engine_backend::scene::pick::{EditError, InstanceEdit};
                let (set, there) = match edit {
                    InstanceEdit::Delete { set } => (set, false),
                    InstanceEdit::Restore { set } => (set, true),
                    InstanceEdit::Transform { .. } => return Err(EditError::Unsupported),
                };
                let mut things = world
                    .get_mut::<UiDeletables>(object)
                    .ok_or(EditError::Unsupported)?;
                for handle in set.iter() {
                    things.0[handle.0 as usize] = there;
                }
                let set = set.clone();
                Ok(if there {
                    InstanceEdit::Delete { set }
                } else {
                    InstanceEdit::Restore { set }
                })
            }),
        };

    inventory::submit! {
        engine_backend::scene::pick::PickRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.ui_deletables",
            shape: |_, _| None,
            hit: None,
            triangles: None,
            sub_objects: Some(&UI_DELETABLES),
        }
    }

    #[test]
    fn delete_removes_the_sub_objects_of_a_kind_that_can_as_one_undo_step() {
        use engine_backend::scene::SceneWorldExt;
        use plugin_editor_api::undo::lock;
        let mut state = LevelEditorState::new();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: object("Layer"),
                parent_id: None,
            },
        )
        .affected_ids[0]
            .clone();
        state.scene.select_object(Some(id.clone()));
        let layer = {
            let mut world = state.scene.world_mut();
            let layer = world.entity_for(&id).expect("the layer");
            world.insert(layer, UiDeletables(vec![true, true]));
            select_first(&mut world, layer);
            layer
        };
        let there = |state: &LevelEditorState| {
            state
                .scene
                .world()
                .get::<UiDeletables>(layer)
                .unwrap()
                .0
                .clone()
        };

        assert_eq!(crate::ui::hierarchy::delete_selection(&mut state), 1);
        assert!(exists(&state, &id));
        assert_eq!(there(&state), [false, true]);
        assert!(state.scene.sub_object_selection().is_none());
        assert_eq!(
            lock(state.scene.history()).undo_label().as_deref(),
            Some("Delete")
        );
        assert!(state.scene.undo());
        assert_eq!(there(&state), [true, true]);
        assert_eq!(state.scene.sub_object_selection(), Some((1, false)));
        assert!(state.scene.redo());
        assert_eq!(there(&state), [false, true]);
    }
}
