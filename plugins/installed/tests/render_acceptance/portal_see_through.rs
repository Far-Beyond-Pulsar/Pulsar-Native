//! What a portal shows of what lets light through: glass, particles and water,
//! against the same standing where the portal shows it, and none of what stands
//! behind the opening in the camera's own world.

use super::portal_views::{differences, Place, Stage, FAR};
use super::*;
use installed_plugins::particles_plugin::particles_component::{
    ParticleEmitterComponent, ParticleEmitterShape,
};
use installed_plugins::water_plugin::water_component::WaterVolumeComponent;
use ui_level_editor::commands::TypedComponent;

fn add(state: &mut LevelEditorState, at: [f32; 3], component: TypedComponent) {
    let added = execute_command(
        state,
        SceneCommand::AddObjectWithComponents {
            data: SceneObjectData {
                id: String::new(),
                name: "Seen Through".to_string(),
                object_type: ObjectType::Empty,
                transform: Transform {
                    position: at.map(f64::from),
                    ..Default::default()
                },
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
    assert!(added.changed, "the object was not added");
}

fn pane(state: &mut LevelEditorState, place: Place) {
    let id = drop_mesh_with(
        state,
        json!({
            "base_color": [0.1, 0.9, 0.3, 1.0],
            "metallic": 0.0,
            "roughness": 0.4,
            "emissive_color": [0.0, 1.0, 0.2],
            "emissive_intensity": 0.5,
            "alpha": 0.5,
        }),
    );
    place.set(state, &id);
}

/// The pixels of the opening, a little in from its edge.
fn opening(stage: &Stage) -> Vec<bool> {
    stage.opening(SIZE, 3.0)
}

/// How many pixels of `region` differ.
fn off(a: &Frame, b: &Frame, region: &[bool]) -> usize {
    differences(a, b, &[], region).color_pixels
}

/// Draws `scene` where the opening shows it, beyond the far portal, behind the
/// opening and on the far portal's other side, and gives the four with the
/// pixels each changes in the opening.
///
/// Its content is placed at `x` along the first axis and moved by `z` along the
/// third.
fn four(
    stage: &Stage,
    label: &str,
    frames: usize,
    scene: impl Fn(&mut LevelEditorState, f32, f32),
) -> [(Frame, usize); 4] {
    let inside = opening(stage);
    let draw = |mut state: LevelEditorState, at: Option<[f32; 2]>| {
        if let Some([x, z]) = at {
            scene(&mut state, x, z);
        }
        let mut renderer = stage.harness.renderer(&state);
        stage.harness.frames_at_least(&mut renderer, || {}, frames)
    };
    let (plain, linked) = (
        draw(LevelEditorState::new(), None),
        draw(stage.linked(0.0), None),
    );
    [
        ("standing", LevelEditorState::new(), [0.0, 0.0], &plain),
        ("through", stage.linked(0.0), [FAR, 0.0], &linked),
        ("behind", stage.linked(0.0), [0.0, 0.0], &linked),
        // Nearer than the opening, were it not cut off at its plane.
        (
            "before",
            stage.linked(0.0),
            [FAR, 4.0 * stage.radius],
            &linked,
        ),
    ]
    .map(|(name, state, at, empty)| {
        let frame = draw(state, Some(at));
        frame.dump(&format!("portal_{label}_{name}"));
        let changed = off(&frame, empty, &inside);
        println!("PORTAL {label} {name}: {changed} pixels");
        (frame, changed)
    })
}

/// A pane with a wall behind it looks through a portal as it does standing
/// there: its colour over what is behind it, which it does not hide.
#[test]
fn glass_seen_through_a_portal_is_the_picture_of_glass_standing_there() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    let glass = |state: &mut LevelEditorState, x: f32, z: f32| {
        pane(
            state,
            Place {
                at: [x - 0.3 * r, 0.1 * r, z - 1.5 * r],
                turn: 20.0,
                scale: [0.6, 0.6, 0.05],
            },
        );
    };
    let [(standing, shown), (through, _), (_, behind), (_, before)] =
        four(&stage, "glass", 40, glass);
    let wrong = off(&through, &standing, &opening(&stage));
    assert!(shown > 500, "the pane does not show: {shown}");
    assert!(wrong * 50 <= shown, "{wrong} of {shown} pixels are off");
    assert_eq!(behind, 0, "glass behind the opening shows in it");
    assert_eq!(before, 0, "glass on the far portal's other side shows");
}

/// Still particles fill the same part of the opening, and none come through it
/// from behind.
#[test]
fn particles_are_seen_through_a_portal() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    let cloud = |state: &mut LevelEditorState, x: f32, z: f32| {
        let color = [0.1, 1.0, 0.2, 1.0];
        let emitter = ParticleEmitterComponent {
            max_particles: 4000,
            emit_rate: 40_000.0,
            lifetime: 600.0,
            lifetime_variation: 0.0,
            shape: ParticleEmitterShape::Sphere,
            spawn_radius: 0.6 * r,
            velocity: [0.0; 3],
            velocity_variation: [0.0; 3],
            start_size: 0.15 * r,
            end_size: 0.15 * r,
            start_color: color,
            end_color: color,
            ..Default::default()
        };
        add(state, [x, 0.0, z - 2.0 * r], TypedComponent::new(emitter));
    };
    let [(standing, shown), (through, seen), (_, behind), (_, before)] =
        four(&stage, "particles", 40, cloud);
    let wrong = off(&through, &standing, &opening(&stage));
    assert!(shown > 500, "the particles do not show: {shown}");
    assert!(
        seen.abs_diff(shown) * 20 <= shown && wrong * 10 <= shown,
        "{seen} pixels for {shown}, {wrong} of them off"
    );
    assert_eq!(behind, 0, "particles behind the opening show in it");
    assert_eq!(before, 0, "particles on the far portal's other side shows");
}

/// A pool beyond a portal has its surface there, its own colour and all, and
/// one behind the opening has none in it.
#[test]
fn water_is_seen_through_a_portal() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    let pool = |state: &mut LevelEditorState, x: f32, z: f32| {
        let water = WaterVolumeComponent {
            size: [2.0 * r, 2.0 * r, 2.0 * r],
            bounded: true,
            wave_amplitude: 0.0,
            is_windless: true,
            use_global_wind: false,
            foam_amount: 0.0,
            caustics_enabled: false,
            glow: [0.2, 1.0, 0.4],
            ..Default::default()
        };
        add(
            state,
            [x, -1.2 * r, z - 2.5 * r],
            TypedComponent::new(water),
        );
    };
    let [(standing, shown), (through, _), (_, behind), (_, before)] =
        four(&stage, "water", 40, pool);
    let wrong = off(&through, &standing, &opening(&stage));
    assert!(shown > 500, "the pool does not show: {shown}");
    assert!(wrong * 20 <= shown, "{wrong} of {shown} pixels are off");
    assert_eq!(behind, 0, "water behind the opening shows in it");
    assert_eq!(before, 0, "water on the far portal's other side shows");
}
