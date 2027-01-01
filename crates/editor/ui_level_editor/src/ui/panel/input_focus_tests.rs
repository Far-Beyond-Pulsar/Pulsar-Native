//! Keys typed into a text field of the level editor stay in the field: the
//! hierarchy's search and the Inspector's own fields.

use gpui::{px, size, AppContext as _, Focusable as _, TestAppContext, VisualTestContext};

use super::LevelEditorPanel;
use crate::commands::{execute_command, SceneCommand};
use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
use crate::{HierarchyPanelWrapper, PropertiesPanelWrapper, TransformTool};

#[gpui::test]
fn typing_in_a_text_field_leaves_the_scene_alone(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ui::init(cx);
        // In the order the editor binds them.
        plugin_editor_api::bind_undo_keys(cx);
        crate::extend::bind_level_editor_shortcuts(cx);
        crate::extend::bind_mode_shortcuts(cx);
        crate::extend::bind_clipboard_shortcuts(cx);
    });
    let mut editor = None;
    let window = cx.open_window(size(px(1600.), px(900.)), |window, cx| {
        let panel = cx.new(|cx| LevelEditorPanel::new(window, cx));
        editor = Some(panel.clone());
        ui::Root::new(panel.into(), window, cx)
    });
    let editor = editor.expect("built with the window");
    let cx = &mut VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();

    let state = cx.read(|cx| editor.read(cx).shared_state.clone());
    let id = {
        let mut state = state.write();
        let id = execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: "Kept".to_string(),
                    object_type: ObjectType::Empty,
                    transform: Transform::default(),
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
        state.scene.select_object(Some(id.clone()));
        id
    };
    let search = cx.read(|cx| {
        editor.read(cx).side_panels[0]
            .view()
            .downcast::<HierarchyPanelWrapper>()
            .expect("the hierarchy")
            .read(cx)
            .search_input()
    });
    let exists = || {
        let state = state.read();
        let world = state.scene.world();
        crate::scene_edit::objects::get_object_transform(&world, &id).is_some()
    };
    let tool = || state.read().editor.current_tool;

    // The keys do work while the editor has them.
    let editor_focus = cx.read(|cx| editor.read(cx).focus_handle.clone());
    cx.update(|window, cx| window.focus(&editor_focus, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("r");
    assert_eq!(tool(), TransformTool::Scale);

    cx.update(|window, cx| window.focus(&search.focus_handle(cx), cx));
    cx.run_until_parked();
    let edits = state.read().scene.edit_count;
    cx.simulate_input("qwex f");
    cx.simulate_keystrokes(
        "delete backspace end alt-up escape secondary-a secondary-d secondary-x secondary-v \
         secondary-z secondary-shift-z",
    );
    cx.run_until_parked();

    assert!(exists(), "the object is still there");
    assert_eq!(state.read().scene.edit_count, edits, "nothing was edited");
    assert_eq!(state.read().scene.selected_object(), Some(id.clone()));
    assert_eq!(tool(), TransformTool::Scale);

    // The same keys in the Inspector: its number fields are text fields too.
    let properties = cx.read(|cx| {
        editor.read(cx).side_panels[1]
            .view()
            .downcast::<PropertiesPanelWrapper>()
            .expect("the inspector")
    });
    // Its sections are built by the next draw, which the panel's own frame
    // pump asks for.
    cx.update(|window, cx| {
        properties.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    cx.run_until_parked();
    let position = cx.read(|cx| {
        let section = properties.read(cx).transform_section.clone();
        section
            .expect("the selected object's transform")
            .read(cx)
            .position_inputs(cx)
    });
    let objects = || {
        let state = state.read();
        let world = state.scene.world();
        crate::scene_edit::objects::get_all_objects(&world).len()
    };
    let before = objects();
    for field in position {
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        cx.run_until_parked();
        cx.simulate_input("qwex f123");
        let typed = cx.read(|cx| field.read(cx).text().to_string());
        assert!(typed.contains("123"), "the field has the keys: {typed}");
        cx.simulate_keystrokes(
            "end delete backspace alt-up escape secondary-a secondary-d secondary-x \
             secondary-v secondary-z secondary-shift-z",
        );
        cx.run_until_parked();
        assert_eq!(objects(), before, "nothing was added or removed");
        assert_eq!(state.read().scene.selected_object(), Some(id.clone()));
        assert_eq!(tool(), TransformTool::Scale);
    }

    // Back on the editor, the same undo takes the added object away.
    cx.update(|window, cx| window.focus(&editor_focus, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("secondary-z");
    cx.run_until_parked();
    assert!(!exists(), "undo reaches the level outside a text field");
}
