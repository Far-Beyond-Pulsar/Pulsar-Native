//! A click hits what the picture shows under it, through a lens that bends the
//! picture, and the gizmo sits on its object there.

use super::*;
use engine_backend::scene::GizmoType;
use installed_plugins::lens_plugin::lens_component::{
    CameraLensComponent, LensElementKind, LensElementProps, LensProjectionModel, LensRegionShape,
};

/// A wide fisheye that blurs and shades nothing: only its geometry shows.
fn fisheye() -> CameraLensComponent {
    let mut lens = CameraLensComponent::default();
    lens.view_id = 0;
    lens.focal_length_mm = 16.0;
    lens.f_number = 32.0;
    lens.focus_distance_m = 10.0;
    lens.max_coc_px = 0.0;
    lens.elements = vec![LensElementProps {
        kind: LensElementKind::Projection,
        shape: LensRegionShape::FullFrame,
        projection_model: LensProjectionModel::Equidistant,
        ..LensElementProps::default()
    }];
    lens
}

fn add_lens(state: &mut LevelEditorState) {
    let id = add_object(state, "lens", ObjectType::Empty);
    let added = components::add_component(
        &mut state.scene.world_mut(),
        &id,
        "CameraLensComponent".to_string(),
        serde_json::to_value(fisheye()).expect("the lens serializes"),
    );
    assert!(added.is_some(), "the lens was refused");
}

#[test]
fn a_click_through_a_fisheye_hits_what_the_picture_shows_there() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    let radius = typed_mesh().bounds_local[3];
    let harness = Harness::new(device, queue, radius);

    let mut state = LevelEditorState::new();
    add_lens(&mut state);
    let mesh = drop_mesh(&mut state);
    // Far from the lens's centre, where it bends the picture the most.
    let place = [3.0 * radius, 2.0 * radius, 0.0];
    move_to(&mut state, &mesh, place);
    let mut renderer = harness.renderer(&state);
    renderer.editor_mailbox().set_viewport_grid(false);
    let with = harness.still_frames(&mut renderer, 8);
    with.dump("lens_picking");

    // The picture against the picks, but for the blended pixels of the edge.
    let hit = |x: u32, y: u32| {
        let at = |v: u32| (v as f32 + 0.5) / SIZE as f32;
        renderer.editor_surface_hit(at(x), at(y)).is_some()
    };
    let shown = |x: u32, y: u32| {
        let [r, _, b, _] = pixel(&with, x, y);
        r > b.saturating_add(60)
    };
    let (mut inside, mut wrong) = (0, 0);
    for (x, y) in (2..SIZE - 2).flat_map(|x| (2..SIZE - 2).map(move |y| (x, y))) {
        let around = [(x - 2, y), (x + 2, y), (x, y - 2), (x, y + 2)];
        let drawn = shown(x, y);
        if around.iter().any(|&(x, y)| shown(x, y) != drawn) {
            continue;
        }
        inside += u32::from(drawn);
        wrong += u32::from(hit(x, y) != drawn);
    }
    assert!(inside > 100, "the mesh covers only {inside} pixels");
    assert_eq!(
        wrong, 0,
        "picks that miss the picture, of {inside} on the mesh"
    );

    // The gizmo's handles meet at the mesh's own place in the picture.
    let centre = glam::Vec3::from(place).as_dvec3();
    let at = renderer
        .project_world_point(centre)
        .expect("the lens shows the mesh");
    renderer.handle_left_click(at[0], at[1]);
    assert_eq!(
        renderer.get_scene_db_selected_id().as_deref(),
        Some(mesh.as_str()),
        "a click on the mesh selects it"
    );
    let mut frame = |mode| {
        let view = harness.texture.create_view(&Default::default());
        for _ in 0..3 {
            renderer.queue_gizmo_mode(mode);
            renderer.render_frame(&harness.device, &harness.queue, &view, SIZE, SIZE, FORMAT);
        }
        harness.read_texture(&harness.texture, wgpu::TextureAspect::All)
    };
    let without = frame(GizmoType::None);
    let handles = frame(GizmoType::Translate);
    let changed: Vec<glam::Vec2> = without
        .chunks_exact(4)
        .zip(handles.chunks_exact(4))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| {
            glam::vec2(
                (i as u32 % SIZE) as f32 + 0.5,
                (i as u32 / SIZE) as f32 + 0.5,
            )
        })
        .collect();
    let pivot = glam::Vec2::from(at) * SIZE as f32;
    let nearest = changed
        .iter()
        .map(|p| p.distance(pivot))
        .fold(f32::MAX, f32::min);
    assert!(
        nearest < 3.0,
        "the handles are {nearest} pixels from the mesh's centre at {pivot}, {} pixels drawn",
        changed.len()
    );
}
