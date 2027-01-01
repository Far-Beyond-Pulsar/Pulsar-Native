//! The level editor as the editor assembles it: the shell
//! (`ui_level_editor`) with every installed plugin's editor registrations linked,
//! each registering its tool modes, create entries, World Settings
//! sections, undo steps, save hooks and editor data through the shell's
//! extension points (`ui_level_editor::extend`).
//!
//! These tests live here because the plugins' editor crates depend on the
//! shell: linking them into the shell's own unit tests would link a second
//! copy of it.

#![expect(clippy::disallowed_methods)]

use std::sync::{Arc, Mutex, PoisonError};

use engine_backend::scene::SceneWorldExt as _;
use installed_plugins::voxel_plugin::voxel_component::{
    VoxelTerrainComponent, VoxelTerrainLayersComponent, presets::VoxelWorldPreset,
};
use installed_plugins::voxel_plugin::voxel_editor::level_editor::add_world::AddVoxelWorld;
use ui_level_editor::LevelEditorState;
use ui_level_editor::commands::{SceneCommand, execute_command};
use ui_level_editor::extend;
use ui_level_editor::scene_edit::{components, level_io, objects};

/// The process has one open project: held by the test that opens one.
static PROJECT: Mutex<()> = Mutex::new(());

/// The Create menu: each kind adds one selected object with the
/// components its name promises, as one undo step.
#[test]
fn every_create_kind_adds_one_selected_object_with_its_components() {
    let expected: &[(&str, &[&str])] = &[
        ("empty", &[]),
        ("folder", &[]),
        ("camera", &[]),
        // A facade: the character brings what it is built from.
        (
            "character",
            &[
                "CharacterComponent",
                "SkeletalMeshComponent",
                "AnimationComponent",
                "CharacterControllerComponent",
                "PlayerInputComponent",
            ],
        ),
        (
            "npc",
            &[
                "NavAgentComponent",
                "SensesComponent",
                "NoticeableComponent",
                "AiControllerComponent",
            ],
        ),
        (
            "npc_guard",
            &[
                "PatrolRouteComponent",
                "NavAgentComponent",
                "SensesComponent",
                "NoticeableComponent",
                "AiControllerComponent",
            ],
        ),
        ("light_point", &["LightComponent"]),
        ("light_spot", &["LightComponent"]),
        ("light_directional", &["LightComponent"]),
        ("light_rect", &["LightComponent"]),
        ("mesh_cube", &["StaticMeshComponent"]),
        ("mesh_sphere", &["StaticMeshComponent"]),
        ("mesh_cylinder", &["StaticMeshComponent"]),
        ("mesh_plane", &["StaticMeshComponent"]),
        ("sky", &["AtmosphereComponent"]),
        ("wind", &["WindComponent"]),
        ("fluid_pond", &["FluidBodyComponent"]),
        ("fluid_spring", &["FluidPortComponent"]),
        ("fluid_drain", &["FluidPortComponent"]),
        ("fluid_fire", &["FluidFireComponent"]),
        ("decal", &["DecalComponent"]),
        ("sprite2d", &["Sprite2DComponent"]),
        ("tilemap2d", &["Tilemap2DComponent"]),
        ("physics2d.static_collider", &["Collider2DComponent"]),
        (
            "physics2d.body",
            &["RigidBody2DComponent", "Collider2DComponent"],
        ),
        ("physics2d.trigger", &["Collider2DComponent"]),
        (
            "physics2d.character",
            &[
                "RigidBody2DComponent",
                "Collider2DComponent",
                "Character2DComponent",
            ],
        ),
        ("geometry.block", &["GeometryComponent"]),
        ("geometry.stairs", &["GeometryComponent"]),
    ];
    let menu: Vec<&str> = expected.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(
        extend::create_entries()
            .into_iter()
            .filter(|entry| entry.menu_label.is_some())
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        menu,
        "the Create menu, in order"
    );
    for &(kind, classes) in expected {
        let mut state = LevelEditorState::new();
        let result = extend::create(&mut state, kind);
        assert!(result.changed, "{kind}: {}", result.no_op_reason);
        let id = result.affected_ids[0].clone();
        assert_eq!(state.scene.selected_object(), Some(id.clone()), "{kind}");
        assert_eq!(
            components::get_component_class_names(&state.scene.world(), &id),
            classes,
            "{kind}"
        );

        assert!(state.scene.undo(), "{kind}");
        assert!(
            objects::get_all_objects(&state.scene.world()).is_empty(),
            "{kind}"
        );
    }
}

/// An NPC with no place asked for stands where the user looks, and where
/// they asked for one when they did.
#[test]
fn an_npc_is_added_where_the_user_looks() {
    use ui_level_editor::scene_edit::create;
    let seen = [3.0, 0.5, -4.0];
    let asked = [1.0, 0.0, 2.0];
    let mut state = LevelEditorState::new();
    let results = [
        (create::create(&mut state, "npc", Some(seen)), seen),
        (create::create_at(&mut state, "npc", asked), asked),
        (create::create(&mut state, "npc", None), [0.0; 3]),
    ];
    for (result, place) in results {
        let id = &result.affected_ids[0];
        let npc = objects::get_object(&state.scene.world(), id).expect("it was added");
        assert_eq!(npc.transform.position, place);
    }
}

/// Content packs are their own seam, not Create entries: the sky's
/// panoramas register as `StarterContent`, which the plugin catalog lists, and
/// the Create menu holds only entries that add an object.
#[test]
fn starter_content_is_registered_through_its_own_seam() {
    let packs: Vec<_> = extend::starter_contents()
        .into_iter()
        .map(|pack| pack.id)
        .collect();
    assert_eq!(packs, ["sky.deep_space_panoramas", "voxel.ground_textures"]);
    for pack in extend::starter_contents() {
        assert_eq!(pack.license, "CC0 1.0", "{}", pack.id);
        assert!(!pack.files.is_empty(), "{}", pack.id);
        for file in pack.files {
            assert_eq!(file.sha256.len(), 64, "{}", file.url);
            assert!(file.url.starts_with("https://"), "{}", file.url);
        }
    }
    assert!(extend::create_entry("sky_panoramas").is_none());
    assert!(
        pulsar_plugins::contributions()
            .iter()
            .any(|c| c.category == "editor.starter_content" && c.id == "sky.deep_space_panoramas"),
        "the plugin catalog lists the pack"
    );
}

/// The plugins' tool modes follow Level Edit in the mode picker, and the
/// World Settings sections and environment mixer list the plugins'.
#[test]
fn the_plugins_register_their_modes_sections_and_mixer_entries() {
    let state = LevelEditorState::new();
    let modes: Vec<_> = state
        .editor
        .tool_mode_registry
        .modes()
        .iter()
        .map(|mode| mode.id().0)
        .collect();
    assert_eq!(
        modes,
        [
            "level_edit",
            "spline",
            // Geometry uses splines when they are there, so it registers after.
            "geometry.model",
            "sprites.tile_paint",
            "sprites.tile_paint_start",
            "physics.colliders",
            "physics2d.colliders",
            "voxel_sculpt",
            "terrain",
            "foliage",
            "npcs.navigation",
            "decals.place",
            "water.edit",
            "fluids.edit"
        ]
    );
    let sections: Vec<_> = extend::level_component_sections()
        .into_iter()
        .map(|section| section.class_name)
        .collect();
    assert_eq!(
        sections,
        ["AtmosphereComponent", "WindComponent", "World2DComponent"]
    );
    // The 2D world's settings are offered in 2D levels only.
    let offered = |path: &str| -> Vec<&str> {
        extend::level_component_sections_for(Some(std::path::Path::new(path)))
            .into_iter()
            .map(|section| section.class_name)
            .collect()
    };
    assert_eq!(
        offered("scene.level"),
        ["AtmosphereComponent", "WindComponent"]
    );
    assert_eq!(
        offered("scene.level2d"),
        ["AtmosphereComponent", "WindComponent", "World2DComponent"]
    );
    let listed: Vec<_> = extend::environment_listings()
        .into_iter()
        .map(|listing| listing.class_name)
        .collect();
    assert_eq!(
        listed,
        [
            "LightComponent",
            "GlobalFogComponent",
            "LocalFogVolumeComponent",
            "RayFogComponent",
            "PostProcessVolumeComponent",
            "ReflectionCaptureComponent",
            "TimeOfDayComponent",
            "RayFogVolumeComponent",
            "FluidVolumeComponent",
            "WaterVolumeComponent",
        ]
    );
    let presets: Vec<_> = extend::environment_presets()
        .into_iter()
        .map(|preset| preset.id)
        .collect();
    assert_eq!(presets, ["clear_day", "golden_hour", "overcast"]);
    assert!(
        extend::viewport::debug_overlays().any(|overlay| overlay.id == "portal_links"),
        "the portals' overlay"
    );
}

#[test]
fn the_mixer_adds_each_volume_in_one_undo_step() {
    {
        let class = "FluidVolumeComponent";
        let entry = extend::environment_listings()
            .into_iter()
            .find(|listing| listing.class_name == class)
            .and_then(|listing| listing.create_entry)
            .expect("the volume listing offers a create entry");
        let mut state = LevelEditorState::new();
        let result = extend::create(&mut state, entry);
        assert!(result.changed, "{}", result.no_op_reason);
        let id = state.scene.selected_object().expect("created volume");
        assert_eq!(
            components::get_component_class_names(&state.scene.world(), &id),
            [class]
        );
        assert!(state.scene.undo());
        assert!(objects::get_all_objects(&state.scene.world()).is_empty());
    }
}

/// A starter setup adds a sky and its rig (a sun and a moon) when missing,
/// as undoable steps.
#[test]
fn a_starter_setup_adds_a_sky_and_a_sun() {
    let mut state = LevelEditorState::new();
    let result = extend::apply_environment_preset(&mut state, "golden_hour");
    assert!(result.changed, "{}", result.no_op_reason);
    let world = state.scene.world();
    assert_eq!(
        installed_plugins::sky_plugin::sky_component::atmospheres(&world).len(),
        1
    );
    assert_eq!(
        installed_plugins::lights_plugin::lights_component::directional_lights(&world).len(),
        2,
        "the sky rig's sun and moon"
    );
    drop(world);
    let again = extend::apply_environment_preset(&mut state, "golden_hour");
    assert!(!again.changed, "already applied");
}

fn terrains(state: &LevelEditorState) -> Vec<VoxelTerrainComponent> {
    state
        .scene
        .world()
        .query::<&VoxelTerrainComponent>()
        .map(|(_, terrain)| terrain.clone())
        .collect()
}

/// Create Voxel Terrain: a ready-made world in one undoable step (the voxel
/// plugin's command, run by the shell's `execute_command`).
#[test]
fn a_voxel_world_is_one_undo_step_that_selects_its_terrain_and_moves_the_camera() {
    let mut state = LevelEditorState::new();
    // A level with a sky already: the world's sky takes its place.
    assert!(extend::create(&mut state, "sky").changed);
    let before = state.scene.world().children_of(None).len();

    let created = execute_command(
        &mut state,
        SceneCommand::Extension(Box::new(AddVoxelWorld {
            preset: VoxelWorldPreset::Earth,
        })),
    );
    assert!(created.changed, "{}", created.no_op_reason);
    let terrain = created.affected_ids[0].clone();
    assert_eq!(terrains(&state).len(), 1);
    assert!(terrains(&state)[0].editable, "sculpted at once");
    assert_eq!(state.scene.selected_object(), Some(terrain));
    let camera = state
        .editor
        .camera_request
        .clone()
        .expect("the camera over the ground");
    assert!(camera.position[1] > 6_371_000.0);
    {
        let world = state.scene.world();
        assert_eq!(
            installed_plugins::sky_plugin::sky_component::atmospheres(&world).len(),
            1
        );
        assert_eq!(
            installed_plugins::foliage_plugin::foliage_component::winds(&world).len(),
            1
        );
        assert_eq!(
            installed_plugins::lights_plugin::lights_component::directional_lights(&world).len(),
            1
        );
    }

    assert!(state.scene.undo());
    assert!(terrains(&state).is_empty(), "one undo removes the world");
    assert_eq!(state.scene.world().children_of(None).len(), before);
    assert_eq!(
        installed_plugins::sky_plugin::sky_component::atmospheres(&state.scene.world()).len(),
        1,
        "the level's sky is back"
    );
    assert!(state.scene.redo());
    assert_eq!(terrains(&state).len(), 1);
    assert_eq!(
        installed_plugins::sky_plugin::sky_component::atmospheres(&state.scene.world()).len(),
        1
    );
}

/// How the Foliage brush scatters a volume's meshes is the volume's own
/// property: saved with the level and read back with it.
#[test]
fn foliage_brush_rules_are_saved_with_the_volume() {
    use installed_plugins::foliage_plugin::foliage_component::FoliageVolume;
    use installed_plugins::foliage_plugin::foliage_component::stored::PlantBrushRule;
    use ui_level_editor::commands::TypedComponent;
    use ui_level_editor::scene_edit::{ObjectType, SceneObjectData, Transform};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foliage.level");
    let rule = PlantBrushRule {
        mesh: "assets/trees/oak.mesh".into(),
        per_100_m2: 27.0,
        scale_min: 0.7,
        align_to_normal: true,
        ..Default::default()
    };
    let volume = FoliageVolume {
        brush_rules: vec![rule.clone()],
        ..Default::default()
    };
    let mut state = LevelEditorState::new();
    let added = execute_command(
        &mut state,
        SceneCommand::AddObjectWithComponents {
            data: SceneObjectData {
                id: String::new(),
                name: "trees".to_string(),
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
            components: vec![TypedComponent::new(volume)],
        },
    );
    assert!(added.changed, "{}", added.no_op_reason);
    level_io::save_to_file(&state.scene.world(), &path).unwrap();

    let restored = LevelEditorState::new();
    level_io::load_from_file_with_editor_state(&mut restored.scene.world_mut(), &path).unwrap();
    let world = restored.scene.world();
    let rules: Vec<_> = world
        .query::<&FoliageVolume>()
        .flat_map(|(_, volume)| volume.brush_rules.clone())
        .collect();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].mesh, rule.mesh);
    assert_eq!(
        (
            rules[0].per_100_m2,
            rules[0].scale_min,
            rules[0].align_to_normal
        ),
        (27.0, 0.7, true)
    );
}

/// What the Problems panel lists as missing files of a level, with what the
/// plugins bring: it knows the objects of a mesh and of a material that are not
/// there. A material is shared by all that is drawn with it.
#[test]
fn a_mesh_and_a_material_that_are_not_there_lead_to_their_objects() {
    use engine_backend::scene::{SpawnObject, asset_users};
    use installed_plugins::meshes_plugin::meshes_component::mesh_materials::MeshMaterialInstances;

    let _open = PROJECT.lock().unwrap_or_else(PoisonError::into_inner);
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    let state = LevelEditorState::new();
    let mut world = state.scene.world_mut();
    let mut place = |id: &str, mesh: &str, material: &str| {
        world
            .spawn_object(SpawnObject::new(id).with_id(id))
            .unwrap();
        let data = serde_json::json!({
            "mesh_asset": mesh,
            "material_slots": { "slots": [{ "name": "a", "material_asset": material }] },
        });
        components::add_component(&mut world, id, "StaticMeshComponent".into(), data);
    };
    place("cliff", "meshes/gone.fbx", "");
    place("arch", "", "materials/gone.json");
    place("wall", "", "materials/gone.json");
    // The renderer does this in a frame.
    MeshMaterialInstances::default().step(&mut world);
    assert!(world.resolve_assets_blocking(std::time::Duration::from_secs(60)));

    let failed = world.failed_assets();
    let ids: Vec<_> = failed.iter().map(|asset| asset.id).collect();
    let objects = asset_users::objects_using(&world, &ids);
    let objects_of = |file: &str| {
        let at = failed
            .iter()
            .position(|asset| asset.source.replace('\\', "/").contains(file));
        let at = at.unwrap_or_else(|| panic!("{file} is not among {failed:?}"));
        let objects = objects[at].iter();
        let mut ids: Vec<_> = objects
            .map(|object| world.stable_id_of(*object).unwrap().to_string())
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(objects_of("meshes/gone.fbx"), ["cliff"]);
    assert_eq!(objects_of("materials/gone.json"), ["arch", "wall"]);
}

/// A level save writes the voxel terrain's edits into the file beside the
/// level (the voxel plugin's save hook, run while the viewport renderer
/// keeps drawing), the level names it, and loading the level gets the edits
/// back from it.
#[test]
fn a_level_save_files_the_voxel_edits_beside_it() {
    let _open = PROJECT.lock().unwrap_or_else(PoisonError::into_inner);
    use engine_backend::scene::SceneWorldExt as _;
    use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
    use installed_plugins::voxel_plugin::voxel_component::data::{
        VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape,
    };
    use installed_plugins::voxel_plugin::voxel_component::{edit_files, world as voxel_world};
    use ui_level_editor::scene_edit::{ObjectType, SceneObjectData, Transform};
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .unwrap();

    // A flat terrain dug where the camera looks.
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    let terrain = {
        let state = state.read();
        let mut world = state.scene.world_mut();
        let id = objects::add_object(
            &mut world,
            SceneObjectData {
                id: String::new(),
                name: "Terrain".into(),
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
            None,
        );
        components::add_component(
            &mut world,
            &id,
            "VoxelTerrainComponent".into(),
            serde_json::to_value(VoxelTerrainComponent::plane(512.0)).unwrap(),
        );
        components::add_component(
            &mut world,
            &id,
            "VoxelTerrainLayersComponent".into(),
            serde_json::to_value(VoxelTerrainLayersComponent::flat(2.0)).unwrap(),
        );
        let owner = world.entity_for(&id).unwrap();
        let terrain = engine_backend::scene::attachments::enabled_components_of::<
            VoxelTerrainComponent,
        >(&world, owner)[0]
            .0;
        let edits = (0..64)
            .map(|k| VoxelBrushEdit {
                center: [
                    f64::from(k % 8) * 3.0 - 10.0,
                    2.0,
                    f64::from(k / 8) * 3.0 - 30.0,
                ],
                radius: 2.5,
                shape: VoxelBrushShape::Sphere,
                op: VoxelBrushOp::Remove,
                material: 0,
                height: 0.0,
            })
            .collect();
        voxel_world::append_edits(&mut world, terrain, edits).unwrap();
        terrain
    };

    // The editor's viewport renderer, settled on the dig, running the
    // pipeline a level that names none runs (the default pipelines plugin's
    // deferred graph, registered for the open project).
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    let scene = state.read().scene.shared_scene();
    let mut renderer = HelioRenderer::new(scene.clone());
    {
        use engine_backend::subsystems::render::helio_renderer::pipelines;
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
                pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
            )));
    }
    renderer.set_editor_camera_state(EditorCameraState {
        position: [0.0, 14.0, 0.0],
        yaw: 0.0,
        pitch: -0.5,
    });
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 320,
            height: 180,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut frame = || {
        let rendered = renderer
            .render_frame(&device, &queue, &view, 320, 180, FORMAT)
            .is_some();
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rendered
    };
    for _ in 0..4000 {
        if !frame() {
            break;
        }
    }

    // Saved on another thread while the viewport keeps drawing.
    let path = project.path().join("dug.level");
    let saving = {
        let (state, path) = (state, path.clone());
        std::thread::spawn(move || extend::save_level_now(&state, &path))
    };
    while !saving.is_finished() {
        frame();
    }
    saving.join().unwrap().unwrap();
    let saved = scene
        .read()
        .world
        .get::<VoxelTerrainComponent>(terrain)
        .unwrap()
        .edits
        .clone();
    assert_eq!(saved.unfiled(), 0, "the save filed every edit");
    let filed = saved.filed().expect("the save filed the edits");
    assert!(filed.file.starts_with("dug."), "{}", filed.file);
    assert!(project.path().join(&filed.file).is_file());

    let mut loaded = engine_backend::scene::new_scene();
    engine_backend::scene::RuntimeLevel::load_into(&path, &mut loaded.world).unwrap();
    let mut journals: Vec<_> = loaded
        .world
        .query::<&VoxelTerrainComponent>()
        .map(|(_, terrain)| terrain.edits.clone())
        .collect();
    assert_eq!(journals.len(), 1);
    assert_eq!(journals[0].unread(), saved.len(), "the level lists no edit");
    edit_files::read(&mut journals[0]).unwrap();
    assert_eq!(journals[0], saved);
}

/// The assistant's spline tools are the splines plugin's
/// (`ui_level_editor::extend::AiToolNamespace`): reached through the
/// level editor's tool entry point like the shell's own.
#[test]
fn the_assistants_spline_tools_edit_an_open_level() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("splines.level");
    std::fs::write(&level, "{}").unwrap();
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    state.write().scene.current_scene = Some(level.clone());
    ui_level_editor::ai_sessions::register_editor(&state);
    let call = |tool: &str, args: serde_json::Value| {
        ui_level_editor::ai_tools::execute_ai_tool(&level, tool, args)
            .unwrap_or_else(|e| panic!("{tool}: {e}"))
    };
    let spline = call(
        "level_editor_create_spline",
        json!({ "points": [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 0.0, 10.0]] }),
    );
    let spline_id = spline["id"].as_str().unwrap().to_string();
    let edited = call(
        "level_editor_edit_spline",
        json!({ "id": spline_id, "append_points": [[0.0, 0.0, 10.0]], "closed": true }),
    );
    assert_eq!(edited["point_count"], 4);
    assert_eq!(call("level_editor_list_splines", json!({}))["count"], 1);
    assert!(state.write().scene.undo(), "the edit is undoable");
    ui_level_editor::ai_sessions::unregister_editor(&state);
}

/// A tool call's steps on single points are one undo step, and a wrong one
/// changes nothing.
#[test]
fn the_assistants_spline_tools_edit_points_and_their_handles() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("handles.level");
    std::fs::write(&level, "{}").unwrap();
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    state.write().scene.current_scene = Some(level.clone());
    ui_level_editor::ai_sessions::register_editor(&state);
    let call = |tool: &str, args: serde_json::Value| {
        ui_level_editor::ai_tools::execute_ai_tool(&level, tool, args)
    };
    let spline = call(
        "level_editor_create_spline",
        json!({
            "algorithm": "bezier",
            "points": [
                { "position": [0.0, 0.0, 0.0], "leave": [1.0, 2.0, 3.0] },
                [10.0, 0.0, 0.0],
            ],
        }),
    )
    .unwrap();
    let id = spline["id"].as_str().unwrap().to_string();
    assert_eq!(spline["points"][0]["leave"], json!([1.0, 2.0, 3.0]));
    let read = || {
        let listed = call("level_editor_list_splines", json!({ "id": id })).unwrap();
        listed["splines"][0].clone()
    };
    let before = read();

    let wrong = json!({
        "id": id,
        "point_edits": [{ "delete": { "index": 0 } }, { "delete": { "index": 5 } }],
    });
    assert!(call("level_editor_edit_spline", wrong).is_err());
    assert_eq!(read(), before, "a refused call changes nothing");

    let edits = json!({
        "id": id,
        "point_edits": [
            { "insert": { "segment": 0, "share": 0.5 } },
            { "duplicate": { "index": 2 } },
            { "set": { "index": 3, "position": [10.0, 5.0, 0.0] } },
        ],
    });
    let edited = call("level_editor_edit_spline", edits).unwrap();
    assert_eq!(edited["point_count"], 4);
    assert_eq!(edited["points"][0]["arrive"], before["points"][0]["arrive"]);
    assert!(state.write().scene.undo());
    assert_eq!(read(), before, "the steps of one call are one undo step");
    ui_level_editor::ai_sessions::unregister_editor(&state);
}

/// The panel's shapes, Flatten and Snap all as tool calls, each one undo step,
/// and none of them on a locked spline.
#[test]
fn the_assistants_spline_tools_make_shapes_and_flatten_them() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("shapes.level");
    std::fs::write(&level, "{}").unwrap();
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    state.write().scene.current_scene = Some(level.clone());
    ui_level_editor::ai_sessions::register_editor(&state);
    let call = |tool: &str, args: serde_json::Value| {
        ui_level_editor::ai_tools::execute_ai_tool(&level, tool, args)
    };
    let spline = call(
        "level_editor_create_spline",
        json!({ "shape": { "kind": "circle", "radius": 3.0, "count": 6 } }),
    )
    .unwrap();
    let id = spline["id"].as_str().unwrap().to_string();
    assert_eq!(spline["point_count"], 6);
    assert_eq!(spline["closed"], true);

    let flatten = json!({ "id": id, "operation": "flatten", "offset": 2.0 });
    let flat = call("level_editor_edit_spline", flatten.clone()).unwrap();
    assert_eq!(flat["points"][0]["position"][1], 2.0);
    assert!(state.write().scene.undo());
    let listed = call("level_editor_list_splines", json!({ "id": id })).unwrap();
    assert_eq!(listed["splines"][0]["points"], spline["points"]);

    let snap = json!({ "id": id, "operation": "snap", "step": 2.0 });
    let snapped = call("level_editor_edit_spline", snap).unwrap();
    // The first point of a circle of radius 3 goes to 4, the nearest multiple.
    assert_eq!(snapped["points"][0]["position"][0], 4.0);

    let stray = json!({ "id": id, "operation": "reverse", "step": 2.0 });
    assert!(call("level_editor_edit_spline", stray).is_err());

    execute_command(
        &mut state.write(),
        SceneCommand::SetVisibility {
            id: id.clone(),
            visible: None,
            locked: Some(true),
        },
    );
    let locked = call("level_editor_edit_spline", flatten).unwrap_err();
    assert!(locked.to_string().contains("locked"), "{locked}");
    ui_level_editor::ai_sessions::unregister_editor(&state);
}

/// An assistant writes a behavior, is told why one cannot run, and asks about
/// the level's NPCs and the ways they could go.
#[test]
fn the_assistants_npc_tools_write_behaviors_and_ask_npcs() {
    let _open = PROJECT.lock().unwrap_or_else(PoisonError::into_inner);
    use serde_json::json;
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    let level = project.path().join("npcs.level");
    std::fs::write(&level, "{}").unwrap();
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    state.write().scene.current_scene = Some(level.clone());
    ui_level_editor::ai_sessions::register_editor(&state);
    let call = |tool: &str, args: serde_json::Value| {
        ui_level_editor::ai_tools::execute_ai_tool(&level, tool, args)
    };

    let format = call("behavior_format", json!({})).unwrap();
    let cards = format["cards"].as_array().unwrap();
    assert!(cards.iter().any(|card| card["kind"] == "wait"), "{cards:?}");
    let version = &format["file"]["version"];
    let behavior = |kind: &str| {
        json!({
            "version": version, "root": "a", "memory": [],
            "nodes": { "a": { "kind": kind, "settings": {} } },
        })
    };
    let path = "ai/pause.behavior";
    let write = |kind: &str| {
        let args = json!({ "path": path, "behavior": behavior(kind) });
        call("behavior_write", args)
    };
    let refused = write("no_such_card");
    assert!(
        refused.is_err() || refused.as_ref().unwrap()["written"] == false,
        "{refused:?}"
    );
    assert!(!project.path().join(path).exists(), "nothing was written");
    let outside = json!({ "path": "../out.behavior", "behavior": behavior("wait") });
    assert!(call("behavior_write", outside).is_err());
    assert_eq!(write("wait").unwrap()["written"], true);
    let read = call("behavior_read", json!({ "path": path })).unwrap();
    assert_eq!(read["runs"], true, "{read}");
    assert_eq!(read["outline"].as_array().unwrap().len(), 1);

    // A write names what was read, and a refused one leaves the file alone.
    let file = project.path().join(path);
    let mut renamed = behavior("wait");
    renamed["nodes"]["a"]["name"] = json!("Later");
    let replace = |revision: Option<&serde_json::Value>| {
        let mut args = json!({ "path": path, "behavior": renamed });
        if let Some(revision) = revision {
            args["revision"] = revision.clone();
        }
        call("behavior_write", args)
    };
    let first = std::fs::read_to_string(&file).unwrap();
    assert!(replace(None).is_err(), "the file is there already");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), first);
    let written = replace(Some(&read["revision"])).unwrap();
    assert_eq!(written["written"], true, "{written}");
    let read = call("behavior_read", json!({ "path": path })).unwrap();
    assert_eq!(read["revision"], written["revision"]);
    let changed = first.clone() + "\n";
    std::fs::write(&file, &changed).unwrap();
    assert!(replace(Some(&read["revision"])).is_err(), "changed since");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);

    // A new task needs no graph in the file: one is made, then changed in steps.
    let shout = "ai/shout.behavior";
    let mut with_task = behavior("graph");
    with_task["nodes"]["a"]["task"] = json!("t1");
    with_task["tasks"] = json!([{
        "id": "t1", "name": "Shout", "kind": "task",
        "variables": [{ "id": "v1", "name": "Count", "type": "integer" }],
    }]);
    let args = json!({ "path": shout, "behavior": with_task });
    assert_eq!(call("behavior_write", args).unwrap()["written"], true);
    let shout_file = project.path().join(shout);
    let edit = |steps: serde_json::Value| {
        let args = json!({ "path": shout, "task": "Shout", "steps": steps });
        call("behavior_task_edit", args)
    };
    let edited = edit(json!([
        { "do": "add_node", "definition": "set_Count", "as": "set" },
        { "do": "set_value", "node": "set", "pin": "value", "value": 3 },
        { "do": "connect", "from": "input", "from_pin": "start", "to": "set", "to_pin": "exec" },
        { "do": "connect", "from": "set", "from_pin": "exec_out", "to": "finish", "to_pin": "exec" },
        { "do": "rename_variable", "variable": "Count", "to": "Shouts" },
    ]))
    .unwrap();
    assert_eq!(edited["written"], true, "{edited}");
    assert_eq!(edited["nodes"][0]["definition"], "set_Shouts", "{edited}");
    let args = json!({ "path": shout, "task": "t1", "search": "finish" });
    let graph = call("behavior_task_read", args).unwrap();
    // The wire from Task Input to Finish gave way.
    assert_eq!(graph["wires"].as_array().unwrap().len(), 2, "{graph}");
    assert!(graph["found"]["matches"].as_u64() >= Some(1), "{graph}");
    let nodes = graph["nodes"].as_array().unwrap();
    let set = nodes.iter().find(|node| node["definition"] == "set_Shouts");
    let pins = set.unwrap()["inputs"].as_array().unwrap();
    assert!(pins.iter().any(|pin| pin["value"] == 3), "{graph}");
    // A refused call changes nothing, whichever step or check refuses it.
    let before = std::fs::read_to_string(&shout_file).unwrap();
    for steps in [
        json!([{ "do": "remove_node", "node": "finish" }]),
        json!([{ "do": "remove_node", "node": "input" }]),
        json!([
            { "do": "remove_node", "node": "finish" },
            { "do": "connect", "from": "input", "from_pin": "start", "to": "gone", "to_pin": "exec" },
        ]),
        json!([{ "do": "rename_variable", "variable": "Shouts", "to": "" }]),
    ] {
        assert!(edit(steps.clone()).is_err(), "{steps}");
        assert_eq!(std::fs::read_to_string(&shout_file).unwrap(), before);
    }

    let npc = extend::create(&mut state.write(), "npc").affected_ids[0].clone();
    let listed = call("npc_list", json!({})).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["npcs"][0]["id"], json!(npc));
    let idle = call("npc_why", json!({ "id": npc })).unwrap_err();
    assert!(idle.to_string().contains("played"), "{idle}");
    // Debugging is refused while nothing is played, and for what is not there.
    for (args, said) in [
        (json!({ "id": npc }), "played"),
        (json!({ "id": "nobody" }), "nobody"),
        (json!({ "id": npc, "act": "jump" }), "jump"),
        (json!({ "id": npc, "wait_seconds": 51 }), "50"),
    ] {
        let why = call("npc_debug", args).unwrap_err().to_string();
        assert!(why.contains(said), "{why}");
    }
    let none = call("npc_list", json!({ "behavior": "ai/none.behavior" })).unwrap();
    assert_eq!(none["count"], 0, "{none}");
    let way = json!({ "from": [0.0, 0.0, 0.0], "to": [5.0, 0.0, 0.0] });
    let nowhere = call("nav_test_path", way).unwrap_err();
    assert!(nowhere.to_string().contains("navmesh"), "{nowhere}");
    ui_level_editor::ai_sessions::unregister_editor(&state);
}

/// The assistant adds what the plugins register: a starter setup is several
/// undo steps and says how many, and an add button that is disabled refuses.
#[test]
fn the_assistant_applies_a_starter_setup() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("setup.level");
    std::fs::write(&level, "{}").unwrap();
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    state.write().scene.current_scene = Some(level.clone());
    ui_level_editor::ai_sessions::register_editor(&state);
    let call = |tool: &str, args: serde_json::Value| {
        ui_level_editor::ai_tools::execute_ai_tool(&level, tool, args)
    };

    let listed = call("level_editor_list_create_entries", json!({})).unwrap();
    let presets = listed["presets"].as_array().unwrap();
    assert!(
        presets.iter().any(|preset| preset["id"] == "clear_day"),
        "{presets:?}"
    );

    let made = call(
        "level_editor_create_entry",
        json!({ "preset": "clear_day" }),
    )
    .unwrap();
    let steps = made["undo_steps"].as_u64().unwrap();
    assert!(steps > 1, "{made}");

    // There is a sun now, so the add button for one is disabled.
    let sun = json!({ "entry": "environment_directional_light" });
    let refused = call("level_editor_create_entry", sun).unwrap_err();
    assert!(refused.to_string().contains("not offered"), "{refused}");

    for _ in 0..steps {
        assert!(state.write().scene.undo());
    }
    assert!(objects::get_all_objects(&state.read().scene.world()).is_empty());
    assert!(!state.read().scene.can_undo());
    ui_level_editor::ai_sessions::unregister_editor(&state);
}

/// The 2D level kind (`.level2d`, the sprites plugin's): its camera picker
/// offers the front view only (the 3D views look at the world's plane
/// edge-on), Save As defaults to the kind's extension, and a new file starts
/// with a camera looking straight at the plane (#2311).
#[test]
fn the_2d_level_kind_offers_its_view_its_extension_and_a_camera() {
    let kind = extend::level_kinds()
        .into_iter()
        .find(|kind| kind.id == "sprites.level2d")
        .expect("the sprites plugin registers the 2D kind");

    // The camera picker: a 2D level offers the front view, the editor's own
    // 3D kind every mode.
    let two_d = std::path::Path::new("scene.level2d");
    assert_eq!(
        extend::offered_camera_modes(Some(two_d)),
        vec![ui_level_editor::CameraMode::Front],
        "a 2D level hides the 3D camera modes"
    );
    for scene in [
        None,
        Some(std::path::Path::new("scene.level")),
        Some(std::path::Path::new("scene.level.json")),
    ] {
        assert_eq!(
            extend::offered_camera_modes(scene).len(),
            5,
            "the 3D kind offers every camera mode"
        );
    }

    // Save As: the kind's extension, not `untitled.level`.
    assert_eq!(
        extend::save_as_default_name(Some(two_d)),
        "untitled.level2d"
    );
    assert_eq!(extend::save_as_default_name(None), "untitled.level");
    assert_eq!(
        extend::save_as_default_name(Some(std::path::Path::new("scene.level"))),
        "untitled.level"
    );

    // A new file of the kind, as the file manager writes it from the kind's
    // default content: it starts with a camera, and loads as one.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scene.level2d");
    let content = serde_json::json!({
        "version": "2.0",
        "objects": (kind.default_objects)(),
        "metadata": { "created": "", "modified": "", "editor_version": "" },
        "world_settings": {
            "render_pipeline": (kind.render_pipeline)(),
            "pipeline_version": engine_backend::subsystems::render::helio_renderer::pipelines::PIPELINE_VERSION,
        },
    });
    std::fs::write(&path, serde_json::to_vec(&content).unwrap()).unwrap();

    let state = LevelEditorState::new();
    let (_, settings) =
        level_io::load_from_file_with_editor_state(&mut state.scene.world_mut(), &path).unwrap();
    assert_eq!(
        settings.render_pipeline.as_deref(),
        Some((kind.render_pipeline)().as_str()),
        "the level runs the pipeline its kind names"
    );
    let world = state.scene.world();
    let objects = objects::get_all_objects(&world);
    assert_eq!(objects.len(), 1, "a new 2D level has a camera");
    assert_eq!(objects[0].name, "Camera");
    assert_eq!(
        objects[0].object_type,
        ui_level_editor::scene_edit::ObjectType::Camera
    );
    use engine_backend::scene::attachments;
    use helio_component::components::{CameraComponent, CameraProjectionKind};
    let owner = world.entity_for(&objects[0].id).unwrap();
    let cameras = attachments::enabled_components_of::<CameraComponent>(&world, owner);
    assert_eq!(
        cameras.len(),
        1,
        "the camera object carries a camera component"
    );
    assert_eq!(cameras[0].1.projection, CameraProjectionKind::Orthographic);
    assert_eq!(
        cameras[0].1.orthographic_size,
        installed_plugins::sprites_plugin::sprites_editor::level2d::ORTHOGRAPHIC_HALF_HEIGHT,
        "the starter camera shows what the played view starts at"
    );
}

/// The names the plugins give the level editor are read when they are shown,
/// so a language switch applies to them (Pulsar-Native#480). Every name
/// resolves to a text, not to its key.
#[test]
fn the_plugins_names_follow_the_language() {
    fn names() -> Vec<(String, String)> {
        let mut names = Vec::new();
        for preset in extend::environment_presets() {
            names.push((preset.id.to_string(), (preset.label)()));
        }
        for listing in extend::environment_listings() {
            names.push((listing.class_name.to_string(), (listing.label)()));
        }
        for section in extend::level_component_sections() {
            for text in [
                section.title,
                section.sidebar_title,
                section.sidebar_missing,
                section.missing_note,
                section.create_label,
            ] {
                names.push((section.class_name.to_string(), text()));
            }
        }
        for field in extend::world_setting_fields() {
            names.push((field.id.to_string(), (field.label)()));
            names.push((field.id.to_string(), (field.section_title)()));
        }
        for entry in extend::create_entries() {
            if let Some(label) = entry.environment_label {
                names.push((entry.id.to_string(), label()));
            }
            if let Some((_, tooltip)) = entry.quick_add {
                names.push((entry.id.to_string(), tooltip()));
            }
        }
        for kind in extend::level_kinds() {
            names.push((kind.id.to_string(), (kind.display_name)()));
        }
        names
    }

    ui_level_editor::set_locale("en");
    let english = names();
    for (id, name) in &english {
        let is_key = name.contains('.') && !name.contains(' ');
        assert!(!name.is_empty() && !is_key, "{id}: `{name}`");
    }

    ui_level_editor::set_locale("de");
    let german = names();
    ui_level_editor::set_locale("en");
    for id in ["clear_day", "AtmosphereComponent", "streaming.load_range"] {
        let first = |names: &[(String, String)]| {
            names
                .iter()
                .find(|(name_id, _)| name_id == id)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| panic!("{id} is registered"))
        };
        assert_ne!(first(&english), first(&german), "{id}");
    }
}
