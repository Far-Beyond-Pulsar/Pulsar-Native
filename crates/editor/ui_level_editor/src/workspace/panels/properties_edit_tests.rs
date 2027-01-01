//! What the open properties panel writes, and what it shows of others' edits.

use super::perf_tests::{open_fixture_on, scene_with_components};
use super::PropertiesPanelWrapper;
use crate::scene_edit::collab;
use engine_backend::scene::SceneWorldExt;
use gpui::{Entity, Focusable, TestAppContext};
use ui::input::InputState;

const JOINT: &str = "Joint2DComponent";

fn position_inputs(
    panel: &Entity<PropertiesPanelWrapper>,
    cx: &mut gpui::VisualTestContext,
) -> [Entity<InputState>; 3] {
    cx.update(|_, cx| {
        let section = panel.read(cx).transform_section.clone().expect("section");
        section.read(cx).position_inputs(cx)
    })
}

#[gpui::test]
fn a_position_typed_at_planetary_distance_is_read_back_exactly(cx: &mut TestAppContext) {
    let state = scene_with_components(&[]);
    let id = state.read().scene.selected_object().expect("selected");
    let mut f = open_fixture_on(cx, state.clone());
    let inputs = position_inputs(&f.panel, &mut f.cx);
    let typed = ["6400000.125", "-6399999.875", "12000000.001"];
    for (input, text) in inputs.iter().zip(typed) {
        f.cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
        f.cx.run_until_parked();
        f.cx.simulate_keystrokes("ctrl-a");
        f.cx.simulate_input(text);
        f.cx.run_until_parked();
    }
    f.cx.update(|window, _| window.blur());
    f.cx.run_until_parked();

    let position = {
        let state = state.read();
        let world = state.scene.world();
        crate::scene_edit::objects::get_object_transform(&world, &id)
            .expect("transform")
            .position
    };
    assert_eq!(position, [6400000.125, -6399999.875, 12000000.001]);
    let shown =
        f.cx.update(|_, cx| inputs.map(|input| input.read(cx).text().to_string()));
    assert_eq!(shown, typed);
}

#[gpui::test]
fn the_open_panel_shows_what_a_collaborator_changed(cx: &mut TestAppContext) {
    let state = scene_with_components(&[]);
    let id = state.read().scene.selected_object().expect("selected");
    {
        let state = state.read();
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).expect("object");
        let joint = installed_plugins::physics2d_plugin::Joint2DComponent::default();
        pulsar_world_registry::instances::attach_value(&mut world, object, joint)
            .expect("attached");
    }
    let mut f = open_fixture_on(cx, state.clone());

    // Written as an edit from another editor of a shared session is.
    {
        let state = state.read();
        let mut node = collab::node_of(&state.scene.world(), &id).expect("node");
        node["transform"]["position"] = serde_json::json!([3.0, 4.0, 5.0]);
        node["components"][0]["data"]["connected_object"] = serde_json::json!("Post");
        let plan = collab::plan_node(&state.scene.world(), &id, &node).expect("plan");
        collab::write_planned(&mut state.scene.world_mut(), &id, &node, plan).expect("written");
    }
    f.cx.run_until_parked();

    let inputs = position_inputs(&f.panel, &mut f.cx);
    let shown =
        f.cx.update(|_, cx| inputs.map(|input| input.read(cx).text().to_string()));
    assert_eq!(shown, ["3.000", "4.000", "5.000"]);
    let panel = f.panel.clone();
    let joined = f.cx.update(|_, cx| {
        let section = panel.read(cx).object_type_fields_section.clone();
        section
            .expect("section")
            .read(cx)
            .shown_text(JOINT, "connected_object")
    });
    assert_eq!(joined.as_deref(), Some("Post"));
}

// A held edit is what its field draws, writes nothing, and the field reads the
// object again once the edit is discarded.
#[gpui::test]
fn a_field_draws_a_held_value_until_it_is_discarded(cx: &mut TestAppContext) {
    use crate::commands::{duplicate_and_select, execute_command, SceneCommand};
    use crate::state::batch_preview::HeldEdit;

    let state = scene_with_components(&[]);
    let first = state.read().scene.selected_object().expect("selected");
    {
        let state = state.read();
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&first).expect("object");
        let joint = installed_plugins::physics2d_plugin::Joint2DComponent::default();
        pulsar_world_registry::instances::attach_value(&mut world, object, joint)
            .expect("attached");
    }
    let second = duplicate_and_select(&mut state.write(), &first).expect("copy");
    let ids = [first.clone(), second.clone()];
    crate::scene_edit::objects::select_objects(&mut state.read().scene.world_mut(), &ids);
    state.write().batch_preview.on = true;
    let mut f = open_fixture_on(cx, state.clone());

    let held_fields = |f: &mut super::perf_tests::Fixture| {
        f.cx.update(|window, _| window.refresh());
        f.cx.run_until_parked();
        let panel = f.panel.clone();
        f.cx.update(|_, cx| {
            let section = panel.read(cx).object_type_fields_section.clone();
            section.expect("section").read(cx).held_fields()
        })
    };
    assert_eq!(held_fields(&mut f), 0);
    {
        let mut state = state.write();
        let selection = state.scene.selected_objects();
        state.batch_preview.hold(
            selection,
            HeldEdit {
                targets: ids.iter().map(|id| (id.clone(), 0)).collect(),
                class_name: JOINT.to_string(),
                prop_name: "connected_object".to_string(),
                display_name: "Connected Object".to_string(),
                value: std::sync::Arc::new(parking_lot::Mutex::new(Box::new("Post".to_string()))),
            },
        );
    }
    assert_eq!(held_fields(&mut f), 1, "the field draws the held value");
    let written = crate::ui::properties::batch_preview::lines(&state.read());
    assert!(
        written.iter().any(|line| line.ends_with("\"\" → \"Post\"")),
        "{written:?}"
    );

    state.write().batch_preview.take();
    assert_eq!(held_fields(&mut f), 0, "the field reads the object again");

    // Applying writes both objects, and the field reads the same value.
    execute_command(
        &mut state.write(),
        SceneCommand::ApplyToMany {
            transforms: Vec::new(),
            properties: vec![crate::commands::PropertyOnMany {
                targets: ids.iter().map(|id| (id.clone(), 0)).collect(),
                class_name: JOINT.to_string(),
                prop_name: "connected_object".to_string(),
                value: Box::new("Post".to_string()),
            }],
        },
    );
    assert_eq!(held_fields(&mut f), 0);
    let panel = f.panel.clone();
    let shown = f.cx.update(|_, cx| {
        let section = panel.read(cx).object_type_fields_section.clone();
        section
            .expect("section")
            .read(cx)
            .shown_text(JOINT, "connected_object")
    });
    assert_eq!(shown.as_deref(), Some("Post"));
}

// With several objects of one kind selected a typed transform number goes to
// all of them. A preview holds it, and the field goes back when it is dropped.
#[gpui::test]
fn a_typed_position_moves_every_selected_object_or_is_held(cx: &mut TestAppContext) {
    use crate::commands::{duplicate_and_select, execute_command, SceneCommand};

    let state = scene_with_components(&[]);
    let first = state.read().scene.selected_object().expect("selected");
    let second = duplicate_and_select(&mut state.write(), &first).expect("copy");
    let ids = [first.clone(), second.clone()];
    crate::scene_edit::objects::select_objects(&mut state.read().scene.world_mut(), &ids);
    execute_command(
        &mut state.write(),
        SceneCommand::SetTransform {
            id: second.clone(),
            position: Some([7.0, 0.0, 9.0]),
            rotation: None,
            scale: None,
        },
    );
    let mut f = open_fixture_on(cx, state.clone());
    let positions = || {
        let state = state.read();
        let world = state.scene.world();
        ids.each_ref().map(|id| {
            crate::scene_edit::objects::get_object_transform(&world, id)
                .expect("transform")
                .position
        })
    };
    let before = positions();
    let y = position_inputs(&f.panel, &mut f.cx)[1].clone();
    let enter = |f: &mut super::perf_tests::Fixture, text: &str| {
        f.cx.update(|window, cx| {
            let focus = y.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            y.update(cx, |input, cx| input.set_value(text, window, cx));
        });
        f.cx.run_until_parked();
    };
    let shown = |f: &mut super::perf_tests::Fixture| {
        f.cx.update(|window, _| window.refresh());
        f.cx.run_until_parked();
        f.cx.update(|_, cx| y.read(cx).text().to_string())
    };

    enter(&mut f, "5");
    let moved = positions();
    for (now, was) in moved.iter().zip(before) {
        assert_eq!(*now, [was[0], 5.0, was[2]], "only Y is shared");
    }
    assert!(state.write().scene.undo());
    assert_eq!(positions(), before, "one undo step for both");

    state.write().batch_preview.on = true;
    enter(&mut f, "6");
    assert_eq!(positions(), before, "nothing is written yet");
    let lines = crate::ui::properties::batch_preview::lines(&state.read());
    assert_eq!(lines[0], "Position Y");
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(shown(&mut f), "6");

    state.write().batch_preview.take();
    let text = shown(&mut f);
    assert_eq!(text.parse::<f64>().ok(), Some(before[0][1]), "{text}");
    // Leaving the field afterwards does not hold the dropped number again.
    f.cx.update(|window, _| window.blur());
    f.cx.run_until_parked();
    assert!(crate::ui::properties::batch_preview::lines(&state.read()).is_empty());

    enter(&mut f, "8");
    crate::ui::properties::batch_preview::apply(&mut state.write());
    assert_eq!(shown(&mut f).parse::<f64>().ok(), Some(8.0));
    f.cx.update(|window, _| window.blur());
    f.cx.run_until_parked();
    assert!(positions().iter().all(|position| position[1] == 8.0));
    assert!(crate::ui::properties::batch_preview::lines(&state.read()).is_empty());
}

// A number typed digit by digit is one undo step, and what a preview holds is
// drawn again at each digit.
#[gpui::test]
fn a_number_typed_in_digits_undoes_in_one_step(cx: &mut TestAppContext) {
    let state = scene_with_components(&[]);
    let id = state.read().scene.selected_object().expect("selected");
    let other =
        crate::commands::duplicate_and_select(&mut state.write(), &id).expect("a second object");
    let ids = [id, other];
    crate::scene_edit::objects::select_objects(&mut state.read().scene.world_mut(), &ids);
    let mut f = open_fixture_on(cx, state.clone());
    let heights = || {
        let state = state.read();
        let world = state.scene.world();
        ids.each_ref().map(|id| {
            crate::scene_edit::objects::get_object_transform(&world, id)
                .expect("transform")
                .position[1]
        })
    };
    // Only an active window tells a field that it was left.
    f.cx.update(|window, _| window.activate_window());
    f.cx.run_until_parked();
    let before = heights();
    let y = position_inputs(&f.panel, &mut f.cx)[1].clone();
    let type_into = |f: &mut super::perf_tests::Fixture, texts: &[&str]| {
        f.cx.update(|window, cx| {
            let focus = y.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.refresh();
        });
        // A frame with the field focused, so that leaving it is seen.
        f.cx.run_until_parked();
        for text in texts {
            f.cx.update(|window, cx| {
                y.update(cx, |input, cx| input.set_value(*text, window, cx));
            });
            f.cx.run_until_parked();
        }
    };
    let leave = |f: &mut super::perf_tests::Fixture| {
        f.cx.update(|window, _| {
            window.blur();
            window.refresh();
        });
        f.cx.run_until_parked();
    };

    type_into(&mut f, &["2", "25"]);
    leave(&mut f);
    assert_eq!(heights(), [25.0; 2]);
    assert!(state.write().scene.undo());
    assert_eq!(heights(), before, "one undo takes the whole number back");

    // Typed again after leaving the field: a step of its own.
    type_into(&mut f, &["3"]);
    leave(&mut f);
    type_into(&mut f, &["4"]);
    leave(&mut f);
    assert!(state.write().scene.undo());
    assert_eq!(heights(), [3.0; 2]);

    state.write().batch_preview.on = true;
    let drawn = |f: &mut super::perf_tests::Fixture| {
        let panel = f.panel.clone();
        f.cx.update(|_, cx| {
            let section = panel.read(cx).transform_section.clone();
            section.expect("section").read(cx).shown_held()[1]
        })
    };
    type_into(&mut f, &["7"]);
    assert_eq!(drawn(&mut f), Some(7.0));
    type_into(&mut f, &["71"]);
    assert_eq!(drawn(&mut f), Some(71.0), "the panel follows the typing");
    // Back to what the objects have: nothing is held, and the field keeps
    // the focus.
    type_into(&mut f, &["3"]);
    assert_eq!(drawn(&mut f), None);
    assert!(f
        .cx
        .update(|window, cx| y.read(cx).focus_handle(cx).is_focused(window)));
}
