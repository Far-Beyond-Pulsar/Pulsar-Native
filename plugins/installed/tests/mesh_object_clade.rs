//! A mesh object with a cooked Clade (`clade.mesh_objects`, Plugin_Meshes#60), through the
//! editor's real renderer: it draws composed, turning the setting off gives the mesh back, and it
//! follows the object being hidden, moved and removed, in one viewport and in two.
//!
//! The plant is the generated one of the Clade regression case (`common/clade_plant.rs`), written
//! into a temporary project. Set `MESH_CLADE_DUMP_DIR` to keep the frames.

// The meshes' features register with the renderer as in the editor.
use installed_plugins as _;

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_state::settings::ConfigValue;
use helio_mesh_api::OwnedGeometryWants;
use helio_vg_format::debug_view::VgDebugView;
use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use installed_plugins::meshes_plugin::meshes_component::host_part::mesh_plants_named;
use serde_json::json;
use ui_level_editor::commands::{execute_command, SceneCommand};
use ui_level_editor::scene_edit::components;
use ui_level_editor::LevelEditorState;

#[path = "common/clade_plant.rs"]
mod clade_plant;
#[path = "common/impostor_scene.rs"]
mod impostor_scene;
#[path = "common/regress_target.rs"]
mod regress_target;

use impostor_scene::{add_object, device, read_texture, shipped_pipeline};
use regress_target::Target;

const SIZE: u32 = 256;
/// Looks in a row (four frames each) the depth must hold still.
const STILL: usize = 4;
/// Depth texels two looks at a still scene may differ in.
const STILL_TEXELS: usize = 8;

/// The whole tree (about 6 m tall), seen level from 10 m.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 3.0, 10.0],
    yaw: 0.0,
    pitch: 0.0,
};

/// Among the branches, inside the tree's bounding sphere, where the whole-plant proxy never
/// draws (`clade_draws_proxy`), at any render scale. From [`CAMERA`] the tree may be small
/// enough for its proxy, which the tier view paints as other virtual geometry, not as a
/// composed plant.
const NEAR: EditorCameraState = EditorCameraState {
    position: [0.0, 3.0, 2.6],
    yaw: 0.0,
    pitch: 0.0,
};

/// The tests set the engine's settings and project, which the process shares.
static ENGINE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The engine over `project`, held until the returned guard drops.
fn engine(project: &std::path::Path) -> std::sync::MutexGuard<'static, ()> {
    let held = ENGINE.lock().unwrap_or_else(|error| error.into_inner());
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        engine_state::EngineContext::new().set_global();
        pulsar_settings::register_all_settings(engine_state::global_config());
    });
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    held
}

struct Shot {
    depth: Vec<f32>,
    color: Vec<u8>,
}

impl Shot {
    /// Depth texels that differ from `other`'s (relative: reversed depth).
    fn differing(&self, other: &Shot) -> usize {
        self.depth
            .iter()
            .zip(&other.depth)
            .filter(|(a, b)| (**a - **b).abs() > 1e-4 * a.abs().max(b.abs()))
            .count()
    }

    /// Pixels in the composed plants' colour of the "Composed Plants" debug view.
    fn composed_pixels(&self) -> usize {
        self.color
            .chunks_exact(4)
            .filter(|p| {
                let (r, g, b) = (u32::from(p[0]), u32::from(p[1]), u32::from(p[2]));
                g > 120 && g > 2 * r && 2 * g > 3 * b
            })
            .count()
    }
}

fn shot(target: &Target, renderer: &HelioRenderer) -> Shot {
    let depth = renderer.debug_depth_texture().expect("a drawn frame");
    let depth = read_texture(
        &target.device,
        &target.queue,
        depth,
        wgpu::TextureAspect::DepthOnly,
    )
    .chunks_exact(4)
    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    .collect();
    let color = read_texture(
        &target.device,
        &target.queue,
        &target.texture,
        wgpu::TextureAspect::All,
    );
    Shot { depth, color }
}

/// Renders from [`CAMERA`] until the depth holds still and `ready` accepts the frame.
fn settle(
    target: &Target,
    renderer: &mut HelioRenderer,
    what: &str,
    ready: impl FnMut(&HelioRenderer, &Shot) -> bool,
) -> Shot {
    settle_from(CAMERA, target, renderer, what, ready)
}

/// [`settle`] from `camera`.
fn settle_from(
    camera: EditorCameraState,
    target: &Target,
    renderer: &mut HelioRenderer,
    what: &str,
    mut ready: impl FnMut(&HelioRenderer, &Shot) -> bool,
) -> Shot {
    let mut last: Option<Shot> = None;
    let mut still = 0;
    target
        .until(renderer, camera, what, |renderer| {
            let now = shot(target, renderer);
            still = match &last {
                Some(last) if now.differing(last) <= STILL_TEXELS => still + 1,
                _ => 0,
            };
            let done = still >= STILL && ready(renderer, &now);
            last = Some(now);
            done
        })
        .unwrap_or_else(|error| panic!("{error}"));
    if let Some(dir) = std::env::var_os("MESH_CLADE_DUMP_DIR") {
        let name = what.replace(' ', "_");
        target
            .write(&std::path::Path::new(&dir).join(format!("{name}.png")))
            .expect("write dump");
    }
    last.expect("a frame was looked at")
}

fn renderer(state: &LevelEditorState) -> HelioRenderer {
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer.editor_mailbox().set_viewport_realtime(false);
    renderer.set_camera_jitter_override(Some([0.0, 0.0]));
    renderer.set_frame_delta_override(Some(1.0 / 60.0));
    renderer
}

fn mesh_objects(on: bool) {
    engine_state::settings::renderer_settings::set(
        engine_state::global_config(),
        "clade",
        "mesh_objects",
        ConfigValue::Bool(on),
    )
    .unwrap_or_else(|error| panic!("clade.mesh_objects: {error:?}"));
}

/// The entities a viewport's mesh-plant wants are on.
fn want_holders(state: &LevelEditorState) -> usize {
    state.scene.world().query::<&OwnedGeometryWants>().count()
}

#[test]
fn a_mesh_object_with_a_clade_draws_it_and_off_restores_the_mesh() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .try_init();
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage < 20
        || limits.max_storage_textures_per_shader_stage < 8
        || !device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
    {
        eprintln!("skipping: the adapter lacks the virtual-geometry device limits");
        return;
    }
    let project = tempfile::tempdir().expect("a project folder");
    let _engine = engine(project.path());
    clade_plant::write_plant(project.path()).expect("the plant");
    mesh_objects(false);

    let target = Target::new(device, queue, SIZE);
    let mut state = LevelEditorState::new();
    let mut first = renderer(&state);
    let empty = settle(&target, &mut first, "empty", |_, _| true);
    let empty_near = settle_from(NEAR, &target, &mut first, "empty near", |_, _| true);

    let id = add_object(&mut state, "tree");
    components::add_component(
        &mut state.scene.world_mut(),
        &id,
        "StaticMeshComponent".to_string(),
        json!({ "mesh_asset": clade_plant::MESH_FILE }),
    );
    let classic = settle(&target, &mut first, "classic", |_, shot| {
        shot.differing(&empty) > 500
    });
    let covered = classic.differing(&empty);
    assert_eq!(mesh_plants_named(&first), 0, "off by default");

    let debug = |renderer: &mut HelioRenderer, mode: u32| {
        renderer.editor_mailbox().set_viewport_debug_mode(mode);
    };
    let tier = VgDebugView::PlantTier.id();
    let classic_near = settle_from(NEAR, &target, &mut first, "classic near", |_, shot| {
        shot.differing(&empty_near) > 500
    });
    let covered_near = classic_near.differing(&empty_near);
    debug(&mut first, tier);
    let classic_tier = settle_from(NEAR, &target, &mut first, "classic tier view", |_, _| true);
    debug(&mut first, 0);

    // About as much of the frame as the mesh: an object taken out of the classic draws and not
    // drawn by the plants' run covers nothing.
    let like_the_mesh = |shot: &Shot| {
        let now = shot.differing(&empty);
        now > covered / 2 && now < covered * 3 / 2
    };
    mesh_objects(true);
    let clade = settle(&target, &mut first, "clade", |renderer, shot| {
        mesh_plants_named(renderer) == 1 && like_the_mesh(shot)
    });
    debug(&mut first, tier);
    settle_from(NEAR, &target, &mut first, "clade tier view", |_, shot| {
        shot.composed_pixels() > classic_tier.composed_pixels() + covered_near / 4
    });
    debug(&mut first, 0);

    mesh_objects(false);
    let restored = settle(&target, &mut first, "restored", |renderer, shot| {
        mesh_plants_named(renderer) == 0 && like_the_mesh(shot)
    });
    assert!(
        restored.differing(&classic) <= covered / 100,
        "off does not restore the mesh: {} texels differ",
        restored.differing(&classic)
    );
    assert_eq!(want_holders(&state), 0);
    mesh_objects(true);

    // A second viewport of the scene draws it too, and leaves nothing behind when it closes.
    let both = |renderer: &HelioRenderer, shot: &Shot| {
        mesh_plants_named(renderer) == 1 && like_the_mesh(shot)
    };
    settle(&target, &mut first, "first of two", both);
    // Each viewport holds the mesh it draws on an entity of its own.
    let meshes =
        |state: &LevelEditorState| state.scene.world().query::<&StaticMeshComponent>().count();
    let alone = meshes(&state);
    let mut second = renderer(&state);
    settle(&target, &mut second, "second of two", both);
    settle(&target, &mut first, "first beside the second", both);
    assert_eq!(want_holders(&state), 2);
    drop(second);
    settle(&target, &mut first, "first alone", both);
    assert_eq!(
        want_holders(&state),
        1,
        "the closed viewport's wants remain"
    );
    assert_eq!(meshes(&state), alone, "its holders remain");

    let visible = |state: &mut LevelEditorState, visible: bool| {
        let command = SceneCommand::SetVisibility {
            id: id.clone(),
            visible: Some(visible),
            locked: None,
        };
        assert!(execute_command(state, command).changed);
    };
    visible(&mut state, false);
    settle(&target, &mut first, "hidden", |_, shot| {
        shot.differing(&empty) <= STILL_TEXELS
    });
    visible(&mut state, true);
    settle(&target, &mut first, "shown again", both);

    let moved = SceneCommand::SetTransform {
        id: id.clone(),
        position: Some([2.0, 0.0, 0.0]),
        rotation: None,
        scale: None,
    };
    assert!(execute_command(&mut state, moved).changed);
    let there = settle(&target, &mut first, "moved", both);
    assert!(
        there.differing(&clade) > covered / 4,
        "the plant did not move with its object"
    );

    execute_command(&mut state, SceneCommand::RemoveObject { id: id.clone() });
    settle(&target, &mut first, "removed", |renderer, shot| {
        mesh_plants_named(renderer) == 0 && shot.differing(&empty) <= STILL_TEXELS
    });
    assert!(state.scene.undo());
    settle(&target, &mut first, "removal undone", both);
    mesh_objects(false);
}

/// An opening 9 m across at `x`, linked to the portals with the same `link`.
fn add_portal(state: &mut LevelEditorState, name: &str, x: f64, link: i32) -> String {
    let id = add_object(state, name);
    let place = SceneCommand::SetTransform {
        id: id.clone(),
        position: Some([x, 3.0, 0.0]),
        rotation: None,
        scale: None,
    };
    assert!(execute_command(state, place).changed);
    let component = SceneCommand::AddComponent {
        id: id.clone(),
        class_name: "PortalComponent".into(),
        value: None,
    };
    assert!(execute_command(state, component).changed);
    set_portal(state, &id, "link_id", Box::new(link));
    set_portal(state, &id, "width", Box::new(9.0_f32));
    set_portal(state, &id, "height", Box::new(9.0_f32));
    id
}

fn set_portal(
    state: &mut LevelEditorState,
    id: &str,
    property: &str,
    value: Box<dyn std::any::Any + Send>,
) {
    let command = SceneCommand::SetComponentProperty {
        id: id.to_string(),
        class_name: "PortalComponent".into(),
        component_index: 0,
        prop_name: property.into(),
        value,
    };
    assert!(execute_command(state, command).changed, "portal {property}");
}

/// The plants' run draws the camera's own view only, so a portal keeps showing the mesh of an
/// object drawn as a Clade: neither nothing (its classic draws taken out everywhere) nor less.
#[test]
fn a_portal_keeps_showing_the_mesh_of_an_object_drawn_as_a_clade() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage < 20
        || limits.max_storage_textures_per_shader_stage < 8
        || !device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
    {
        eprintln!("skipping: the adapter lacks the virtual-geometry device limits");
        return;
    }
    let project = tempfile::tempdir().expect("a project folder");
    let _engine = engine(project.path());
    clade_plant::write_plant(project.path()).expect("the plant");
    mesh_objects(false);

    let target = Target::new(device, queue, SIZE);
    let mut state = LevelEditorState::new();
    // The near opening faces the camera; the trees stand 100 m to the side, at the far one.
    let near = add_portal(&mut state, "near", 0.0, 1);
    let turned = SceneCommand::SetTransform {
        id: near,
        position: None,
        rotation: Some([0.0, 180.0, 0.0]),
        scale: None,
    };
    assert!(execute_command(&mut state, turned).changed);
    let far = add_portal(&mut state, "far", 100.0, 2);
    for z in [-4.0, 4.0] {
        let id = add_object(&mut state, "tree");
        components::add_component(
            &mut state.scene.world_mut(),
            &id,
            "StaticMeshComponent".to_string(),
            json!({ "mesh_asset": clade_plant::MESH_FILE }),
        );
        let place = SceneCommand::SetTransform {
            id,
            position: Some([100.0, 0.0, z]),
            rotation: None,
            scale: None,
        };
        assert!(execute_command(&mut state, place).changed);
    }
    let mut renderer = renderer(&state);
    let unlinked = settle(&target, &mut renderer, "portal unlinked", |_, _| true);
    set_portal(&mut state, &far, "link_id", Box::new(1_i32));
    let classic = settle(&target, &mut renderer, "portal classic", |_, shot| {
        shot.differing(&unlinked) > 200
    });
    let through = classic.differing(&unlinked);

    mesh_objects(true);
    let shows_the_mesh = |shot: &Shot| shot.differing(&classic) <= through / 10;
    settle(&target, &mut renderer, "portal clade", |renderer, shot| {
        mesh_plants_named(renderer) == 2 && shows_the_mesh(shot)
    });
    target.frames(&mut renderer, CAMERA, 16);
    let kept = shot(&target, &renderer);
    assert!(
        shows_the_mesh(&kept),
        "{} of {through} texels seen through the portal changed",
        kept.differing(&classic)
    );
    mesh_objects(false);
}
