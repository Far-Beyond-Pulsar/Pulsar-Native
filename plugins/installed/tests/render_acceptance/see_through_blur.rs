//! Depth of field and motion blur of what is seen through a glass pane.

use super::*;
use installed_plugins::lens_plugin::lens_component::CameraLensComponent;
use installed_plugins::post_plugin::post_component::PostProcessVolumeComponent;
use ui_level_editor::commands::TypedComponent;

/// Columns the pane covers, and columns beside it.
const THROUGH: std::ops::Range<usize> = 40..100;
const BESIDE: std::ops::Range<usize> = 156..216;

/// The rows in which the wall's upper edge goes from the sky to the wall,
/// over `columns`: a tenth to nine tenths of the way.
fn edge_rows(frame: &[u8], columns: std::ops::Range<usize>) -> usize {
    let rows: Vec<f32> = frame
        .chunks_exact(SIZE as usize * 4)
        .map(|row| {
            let sum: u32 = columns.clone().map(|x| u32::from(row[x * 4])).sum();
            sum as f32 / columns.len() as f32
        })
        .collect();
    const FAR: usize = 48;
    let middle = SIZE as usize / 2;
    let (sky, wall) = (rows[middle - FAR], rows[middle + FAR]);
    assert!((wall - sky).abs() > 40.0, "no edge: {sky} and {wall}");
    rows[middle - FAR..middle + FAR]
        .iter()
        .map(|value| (value - sky) / (wall - sky))
        .filter(|part| (0.1..0.9).contains(part))
        .count()
}

/// How wide the edge is through the pane and beside it.
fn edges(frame: &[u8]) -> [usize; 2] {
    [edge_rows(frame, THROUGH), edge_rows(frame, BESIDE)]
}

fn alike([through, beside]: [usize; 2]) -> bool {
    through.abs_diff(beside) * 4 <= beside.max(4)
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

fn add_typed(state: &mut LevelEditorState, name: &str, component: TypedComponent) {
    execute_command(
        state,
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

/// A wall behind a glass pane that covers half of the wall's upper edge.
struct Scene {
    harness: Harness,
    state: LevelEditorState,
    wall: (String, glam::Vec3, [f32; 3]),
    pane: (String, glam::Vec3, [f32; 3]),
    /// Metres from the camera to the wall's face.
    wall_away: f32,
    radius: f32,
}

fn scene(device: wgpu::Device, queue: wgpu::Queue, motion_blur: bool) -> Scene {
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    let radius = typed_mesh().bounds_local[3];
    let half = radius / 3.0f32.sqrt();
    let mut harness = Harness::new(device, queue, radius);
    harness.camera.position[1] = 0.0;
    harness.camera.pitch = 0.0;
    let mut state = LevelEditorState::new();
    let wall = (
        drop_mesh(&mut state),
        glam::vec3(0.0, -4.0 * half, -2.0 * radius),
        [8.0, 4.0, 0.1],
    );
    let pane = (
        drop_mesh_with(
            &mut state,
            json!({
                "base_color": [0.6, 0.8, 1.0, 1.0],
                "metallic": 0.0,
                "roughness": 0.0,
                "emissive_color": [0.0, 0.0, 0.0],
                "emissive_intensity": 0.0,
                "alpha": 0.3,
            }),
        ),
        glam::vec3(-4.0 * half, 0.0, 0.5 * radius),
        [4.0, 4.0, 0.01],
    );
    for (id, at, scale) in [&wall, &pane] {
        place(&mut state, id, *at, *scale);
    }
    // The volume's own settings: no bloom, whose glow lies over the edge.
    let mut volume = PostProcessVolumeComponent::default();
    volume.unbound = true;
    volume.blend_weight = 1.0;
    volume.settings.bloom_enabled = false;
    volume.settings.motion_blur_enabled = motion_blur;
    add_typed(&mut state, "look", TypedComponent::new(volume));
    let wall_away = harness.camera.position[2] as f32 - wall.1.z - 0.1 * half;
    Scene {
        harness,
        state,
        wall,
        pane,
        wall_away,
        radius,
    }
}

/// The lens blurs the wall as far as the wall is from its focus, through glass
/// as beside it, and leaves it sharp through glass that itself is out of focus.
#[test]
fn a_lens_blurs_what_is_behind_glass_by_its_own_distance() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let mut widths = Vec::new();
    for (name, near) in [("sharp", false), ("blurred", true)] {
        let mut scene = scene(device.clone(), queue.clone(), false);
        let mut lens = CameraLensComponent::default();
        lens.focal_length_mm = 85.0;
        lens.f_number = 1.4;
        lens.max_coc_px = 12.0;
        lens.focus_distance_m = if near { 0.3 } else { scene.wall_away };
        lens.drive_field_of_view = false;
        add_typed(&mut scene.state, "lens", TypedComponent::new(lens));
        let mut renderer = scene.harness.renderer(&scene.state);
        renderer.editor_mailbox().set_viewport_grid(false);
        let frame = scene.harness.still_frames(&mut renderer, 8);
        frame.dump(&format!("glass_lens_{name}"));
        widths.push(edges(&frame.color));
    }
    println!("GLASS LENS: {widths:?} rows through and beside");
    assert!(widths[0].iter().all(|&rows| rows <= 3), "in focus");
    assert!(widths[1].iter().all(|&rows| rows >= 6), "out of focus");
    assert!(alike(widths[1]), "the pane changes the blur");
}

/// Motion blur smears the wall by the wall's own motion, through glass as
/// beside it. Glass that passes in front of a still wall smears nothing of it.
#[test]
fn motion_blur_follows_what_moves_behind_glass_and_not_the_glass() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let mut widths = Vec::new();
    for wall_moves in [true, false] {
        let mut scene = scene(device.clone(), queue.clone(), true);
        let mut renderer = scene.harness.renderer(&scene.state);
        renderer.editor_mailbox().set_viewport_grid(false);
        scene.harness.still_frames(&mut renderer, 8);

        const FRAMES: i32 = 5;
        let view = scene.harness.texture.create_view(&Default::default());
        let step = 0.2 * scene.radius;
        for left in (0..FRAMES).rev() {
            // The last frame shows both where they were.
            // The wall comes down, so its upper edge lags behind and smears.
            let back = left as f32 * step;
            let ((id, at, scale), off) = if wall_moves {
                (&scene.wall, glam::vec3(0.0, back, 0.0))
            } else {
                (&scene.pane, glam::vec3(-back, 0.0, 0.0))
            };
            place(&mut scene.state, id, *at + off, *scale);
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            let harness = &scene.harness;
            renderer
                .render_frame(&harness.device, &harness.queue, &view, SIZE, SIZE, FORMAT)
                .expect("a frame");
            harness
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the device finishes");
        }
        let color = scene
            .harness
            .read_texture(&scene.harness.texture, wgpu::TextureAspect::All);
        let frame = Frame {
            color,
            depth: Vec::new(),
            depth_width: 0,
        };
        frame.dump(&format!("glass_motion_wall_{wall_moves}"));
        widths.push(edges(&frame.color));
    }
    println!("GLASS MOTION: {widths:?} rows through and beside");
    assert!(widths[0].iter().all(|&rows| rows >= 6), "the wall smears");
    assert!(alike(widths[0]), "the pane changes the smear");
    assert!(
        widths[1].iter().all(|&rows| rows <= 3),
        "the glass smears it"
    );
}
