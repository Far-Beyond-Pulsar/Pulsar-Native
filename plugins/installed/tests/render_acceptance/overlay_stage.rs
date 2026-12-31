//! What the editor draws over the picture is drawn over the finished picture:
//! neither its exposure nor its lens reaches it.

use super::*;
use installed_plugins::lens_plugin::lens_component::CameraLensComponent;
use installed_plugins::post_plugin::post_component::PostProcessVolumeComponent;
use ui_level_editor::commands::TypedComponent;

/// Where the selection outline's yellow is (`outline_pixels`, by place).
fn outline(frame: &Frame) -> Vec<bool> {
    frame
        .color
        .chunks_exact(4)
        .map(|px| px[0] >= 230 && (160..=230).contains(&px[1]) && px[2] <= 60)
        .collect()
}

/// The outline of a selected mesh keeps its colour and its sharp edge while
/// the picture under it is three stops darker and far out of focus.
#[test]
fn a_selection_outline_is_drawn_over_the_exposed_and_blurred_picture() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    let harness = Harness::new(device, queue, typed_mesh().bounds_local[3]);

    let mut volume = PostProcessVolumeComponent::default();
    volume.unbound = true;
    volume.blend_weight = 1.0;
    volume.overrides.override_exposure = true;
    volume.settings.exposure_compensation = -3.0;
    let mut lens = CameraLensComponent::default();
    lens.focal_length_mm = 85.0;
    lens.f_number = 1.4;
    lens.focus_distance_m = 0.3;
    lens.drive_field_of_view = false;

    let mut state = LevelEditorState::new();
    let id = drop_mesh(&mut state);
    state.scene.select_object(Some(id.clone()));
    let mut renderer = harness.renderer(&state);
    let plain = harness.still_frames(&mut renderer, 0);
    plain.dump("overlay_stage_plain");
    for (name, component) in [
        ("exposure", TypedComponent::new(volume)),
        ("lens", TypedComponent::new(lens)),
    ] {
        execute_command(
            &mut state,
            SceneCommand::AddObjectWithComponents {
                data: SceneObjectData {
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
                },
                parent_id: None,
                components: vec![component],
            },
        );
    }
    state.scene.select_object(Some(id));
    let changed = harness.frames(&mut renderer, || {});
    changed.dump("overlay_stage_changed");

    let (before, after) = (outline(&plain), outline(&changed));
    let drawn = before.iter().filter(|&&on| on).count();
    let kept = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| **a && **b)
        .count();
    let picture = changed.difference(&plain).color_pixels;
    println!("OVERLAY: {kept} of {drawn} outline pixels stay, {picture} pixels change");
    assert!(drawn >= 32, "the outline does not show: {drawn} pixels");
    assert!(
        picture > 1000,
        "the picture did not change: {picture} pixels"
    );
    assert!(
        kept * 20 >= drawn * 19,
        "the picture's exposure or lens reaches the outline: {kept} of {drawn} pixels stay"
    );
}
