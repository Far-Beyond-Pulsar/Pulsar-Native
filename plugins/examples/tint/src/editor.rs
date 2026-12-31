//! What the plugin adds to the editor: an entry of the Create menu.

use ui_level_editor::LevelEditorState;
use ui_level_editor::commands::{CommandResult, TypedComponent};
use ui_level_editor::extend::{CreateEntry, add_object};
use ui_level_editor::scene_edit::{ObjectType, Transform};

use crate::ScreenTintComponent;

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.add(CreateEntry {
        origin: p.origin(),
        id: "example_screen_tint",
        menu_label: Some(|| "Screen Tint".to_owned()),
        environment_label: None,
        quick_add: None,
        order: 390,
        offered: None,
        create: add_tint,
    });
}

/// One command, which one undo takes back.
fn add_tint(state: &mut LevelEditorState) -> CommandResult {
    add_object(
        state,
        "Screen Tint",
        ObjectType::Empty,
        Transform::default(),
        vec![TypedComponent::new(ScreenTintComponent::default())],
    )
}
