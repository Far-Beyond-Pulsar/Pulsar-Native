//! The motion of a moving surface with holes or seen through: the history of
//! each texel follows the surface that is drawn there.

use super::*;
use common::material_graphs::{textured_graph, write_png};

/// Holes across a face of the screen's texture, half as wide as their spacing.
const HOLES: u32 = 4;
const TEXTURE: u32 = 256;

/// A cube drawn with a material that is cut out by a grid of holes.
fn cut_out_mesh(folder: &std::path::Path) -> StaticMeshComponent {
    let texture = folder.join("holes.png");
    let step = TEXTURE / HOLES;
    write_png(&texture, TEXTURE, |x, y| {
        let hole = x % step < step / 2 && y % step < step / 2;
        [230, 120, 40, if hole { 0 } else { 255 }]
    });
    let material = textured_graph(&folder.join("cut_out"), &texture, true);
    let mut mesh = typed_mesh();
    for slot in &mut mesh.material_slots.slots {
        slot.surface_override = None;
        slot.material_asset = material.as_str().into();
    }
    mesh
}

fn drop_typed(state: &mut LevelEditorState, mesh: StaticMeshComponent) -> String {
    let id = add_object(state, "screen", ObjectType::Empty);
    let entity = state.scene.world().entity_for(&id).expect("the object");
    pulsar_world_registry::attach_value(&mut state.scene.world_mut(), entity, mesh)
        .expect("the mesh attaches");
    id
}

fn place(state: &mut LevelEditorState, id: &str, at: glam::Vec3, scale: [f32; 3]) {
    execute_command(
        state,
        SceneCommand::SetTransform {
            id: id.to_string(),
            position: Some(at.as_dvec3().to_array()),
            rotation: None,
            scale: Some(scale),
        },
    );
}

fn on_picture(renderer: &HelioRenderer, at: glam::Vec3) -> glam::Vec2 {
    let at = renderer.project_world_point(at.as_dvec3());
    glam::Vec2::from(at.expect("in front of the camera"))
}

/// Whether a still frame has holes in the screen whose corners are `corners`.
fn shows_holes(harness: &Harness, renderer: &mut HelioRenderer, corners: [glam::Vec3; 2]) -> bool {
    let frame = harness.still_frames(renderer, 8);
    let [least, most] = corners.map(|corner| on_picture(renderer, corner));
    let width = frame.depth_width as usize;
    let nearest = frame.depth.iter().copied().fold(0.0, f32::max);
    let behind: Vec<bool> = frame
        .depth
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            let at = glam::vec2((i % width) as f32, (i / width) as f32) / width as f32;
            at.cmpge(least).all() && at.cmple(most).all()
        })
        .map(|(_, &depth)| depth_differs(depth, nearest))
        .collect();
    let holes = behind.iter().filter(|&&behind| behind).count();
    holes * 8 > behind.len() && holes < behind.len()
}

/// The texels of the still wall and of the screen before it, each held to its
/// motion: none, and `step` of the picture's width.
fn motions(harness: &Harness, renderer: &HelioRenderer, step: glam::Vec2) -> (usize, usize) {
    let depth = renderer.debug_depth_texture().expect("the depth");
    let width = depth.width() as f32;
    let depth = bytemuck_f32(&harness.read_texture(depth, wgpu::TextureAspect::DepthOnly));
    let motion = motion_texels(harness, renderer);
    assert_eq!(motion.len(), depth.len());
    let expected = step * width;

    // By depth: the wall's is the smaller of the two under reversed Z.
    let wall_depth = depth
        .iter()
        .copied()
        .filter(|&d| d > 0.0)
        .fold(f32::MAX, f32::min);
    let (mut on_wall, mut on_screen) = (0, 0);
    for (&d, texel) in depth.iter().zip(&motion).filter(|(d, _)| **d > 0.0) {
        let moved = glam::vec2(texel[0], texel[1]);
        let own = texel[3] as u32 & 1 != 0;
        if d < wall_depth * 1.2 {
            on_wall += 1;
            assert!(
                !own || moved.length() < 0.05,
                "the still wall moves by {moved}"
            );
        } else {
            on_screen += 1;
            assert!(own, "the screen is marked as still");
            // The face's thickness is within a hundredth of its distance.
            assert!(
                (moved - expected).length() < 0.05,
                "the screen moves by {moved}, not {expected}"
            );
        }
    }
    (on_wall, on_screen)
}

/// A screen passes in front of a still wall. Through its holes the wall keeps
/// its own (no) motion; the solid parts have the screen's. A see-through pane
/// writes no motion over the wall at all.
#[test]
fn a_moving_screens_holes_keep_the_motion_of_what_shows_through() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    let folder = tempfile::tempdir().expect("a folder for the material");
    let radius = typed_mesh().bounds_local[3];
    let mut harness = Harness::new(device, queue, radius);
    // Straight on: the screen's face is at one depth, so all of it moves alike.
    harness.camera.position[1] = 0.0;
    harness.camera.pitch = 0.0;
    let view = harness.texture.create_view(&Default::default());
    let step = glam::vec3(0.04 * radius, 0.0, 0.0);
    let start = glam::vec3(-0.1 * radius, 0.0, 0.5 * radius);

    for glass in [false, true] {
        let mut state = LevelEditorState::new();
        let wall = drop_mesh(&mut state);
        place(
            &mut state,
            &wall,
            glam::vec3(0.0, 0.0, -3.0 * radius),
            // The sky shows around it: a still frame is one with depth in it.
            [4.0, 4.0, 0.1],
        );
        let screen = if glass {
            drop_mesh_with(
                &mut state,
                json!({
                    "base_color": [0.2, 0.4, 1.0, 1.0],
                    "metallic": 0.0,
                    "roughness": 0.7,
                    "emissive_color": [0.0, 0.0, 0.0],
                    "emissive_intensity": 0.0,
                    "alpha": 0.5,
                }),
            )
        } else {
            drop_typed(&mut state, cut_out_mesh(folder.path()))
        };
        place(&mut state, &screen, start, [1.0, 1.0, 0.01]);
        let mut renderer = harness.renderer(&state);
        renderer.editor_mailbox().set_viewport_grid(false);

        // The screen's material builds in the background: until its holes show.
        let half = radius / 3.0f32.sqrt();
        let corner = glam::vec3(-0.9 * half, 0.9 * half, 0.0);
        let waiting = std::time::Instant::now();
        while !shows_holes(&harness, &mut renderer, [start + corner, start - corner]) && !glass {
            assert!(
                waiting.elapsed() < std::time::Duration::from_secs(120),
                "the screen's holes never showed"
            );
        }

        for i in 1..=4 {
            place(
                &mut state,
                &screen,
                start + step * i as f32,
                [1.0, 1.0, 0.01],
            );
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer
                .render_frame(&harness.device, &harness.queue, &view, SIZE, SIZE, FORMAT)
                .expect("a frame");
            harness
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        let end = start + step * 4.0;
        let moved = on_picture(&renderer, end) - on_picture(&renderer, end - step);
        let (on_wall, on_screen) = motions(&harness, &renderer, moved);
        println!("glass {glass}: {on_wall} texels of the wall, {on_screen} of the screen");
        assert!(on_wall > 1000, "the wall shows");
        assert_eq!(on_screen == 0, glass, "only a solid screen is in the depth");
    }
}
