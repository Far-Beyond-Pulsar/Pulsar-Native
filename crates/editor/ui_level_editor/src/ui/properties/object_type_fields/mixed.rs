//! Which properties differ across a selection that is edited as one.

use std::any::Any;
use std::collections::HashMap;

use pulsar_reflection::PropertyMetadata;

use crate::scene_edit::classes::property_equals_default;
use crate::state::LevelEditorState;
use crate::ui::selection::MassEdit;

/// The answers for one state of the scene and the selection.
#[derive(Default)]
pub(super) struct MixedValues {
    revision: u64,
    selection: Vec<String>,
    /// The other objects an edit goes to; none when edits are not shared.
    peers: Vec<String>,
    known: HashMap<(String, usize, usize), bool>,
}

impl MixedValues {
    /// Whether another object of the selection holds another value of property
    /// `prop_ix` than `value`, which the primary `shown` holds.
    pub(super) fn differs(
        &mut self,
        state: &LevelEditorState,
        shown: &str,
        (class_name, index): (&str, usize),
        (prop_ix, property): (usize, &PropertyMetadata),
        value: &dyn Any,
    ) -> bool {
        let world = state.scene.world();
        let revision = world.revision();
        let selection = crate::scene_edit::objects::selected_object_ids(&world);
        if selection.len() < 2 {
            return false;
        }
        drop(world);
        if revision != self.revision || selection != self.selection {
            self.peers = match crate::ui::selection::mass_edit(state, shown) {
                MassEdit::All(peers) => peers,
                _ => Vec::new(),
            };
            self.known.clear();
            self.revision = revision;
            self.selection = selection;
        }
        let key = (class_name.to_string(), index, prop_ix);
        if let Some(differs) = self.known.get(&key) {
            return *differs;
        }
        let world = state.scene.world();
        let differs = self.peers.iter().any(|peer| {
            crate::scene_edit::components::with_world_component(
                &world,
                peer,
                class_name,
                index,
                |other| !property_equals_default((property.getter)(other).as_ref(), value),
            )
            .unwrap_or(false)
        });
        self.known.insert(key, differs);
        differs
    }
}

#[cfg(test)]
mod tests {
    use super::MixedValues;
    use crate::core::commands::{execute_command, SceneCommand};
    use crate::scene_edit::objects::select_objects;
    use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
    use crate::state::LevelEditorState;
    use engine_backend::scene::SceneWorldExt;
    use installed_plugins::physics2d_plugin::Joint2DComponent;
    use pulsar_reflection::EngineClass;

    fn joint_to(state: &mut LevelEditorState, name: &str) -> String {
        let data = SceneObjectData {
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
        };
        let command = SceneCommand::AddObject {
            data,
            parent_id: None,
        };
        let id = execute_command(state, command).affected_ids[0].clone();
        set_target(state, &id, name);
        id
    }

    fn set_target(state: &mut LevelEditorState, id: &str, target: &str) {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(id).unwrap();
        let mut joint = Joint2DComponent::default();
        joint.connected_object = target.into();
        pulsar_world_registry::instances::attach_value(&mut world, object, joint).unwrap();
    }

    #[test]
    fn a_property_is_mixed_while_the_selection_disagrees_on_it() {
        let mut state = LevelEditorState::new();
        let left = joint_to(&mut state, "Left");
        let right = joint_to(&mut state, "Right");
        select_objects(&mut state.scene.world_mut(), &[right.clone(), left.clone()]);

        let properties = Joint2DComponent::default().get_properties();
        let (target_ix, target) = properties
            .iter()
            .enumerate()
            .find(|(_, p)| p.name == "connected_object")
            .unwrap();
        let mut mixed = MixedValues::default();
        let shown: String = "Left".into();
        let differs = |mixed: &mut MixedValues, state: &LevelEditorState| {
            mixed.differs(
                state,
                &left,
                ("Joint2DComponent", 0),
                (target_ix, target),
                &shown,
            )
        };
        assert!(differs(&mut mixed, &state));

        let command = SceneCommand::SetComponentPropertyOnMany {
            targets: vec![(left.clone(), 0), (right.clone(), 0)],
            class_name: "Joint2DComponent".into(),
            prop_name: "connected_object".into(),
            value: Box::new(shown.clone()),
        };
        assert!(execute_command(&mut state, command).changed);
        assert!(!differs(&mut mixed, &state));

        select_objects(&mut state.scene.world_mut(), std::slice::from_ref(&left));
        assert!(!differs(&mut mixed, &state));
    }
}
