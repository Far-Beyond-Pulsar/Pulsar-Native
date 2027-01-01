//! Source files through their importer or loader to what a player sees and
//! hears: a static FBX and a skinned, animated glTF to pixels, and OGG, MP3
//! and FLAC sounds to mixed samples. `fixtures/arm.gltf` is a flat strip from
//! x = 0 to 2 and y = 0 to 1, skinned to a root and an arm, whose clip `Bob`
//! lifts the root one unit and `Wave` turns the arm 90 degrees.
//!
//! The pictures are skipped without a GPU adapter; a software one will do.

#![expect(clippy::disallowed_methods)]

use asset_import::{importer_for, Imported, OptionValues, Previous};
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins::audio_plugin::audio_component::engine::{AudioEngine, PlayCommand};
use installed_plugins::lights_plugin::lights_component::{LightComponent, LightType};
use installed_plugins::meshes_plugin::meshes_component::components::SkeletalMeshComponent;
use installed_plugins::skeletal_animation_plugin::animation_component::{
    run_animation_phase, AnimationComponent,
};
use pulsar_reflection::AssetRef;
use quasar_audio::{Placed, Start, VoiceControl};
use std::any::Any;
use std::path::{Path, PathBuf};
use std::time::Duration;
use ui_level_editor::LevelEditorState;

mod common;
use common::pictures::{device, picture, SIDE};

/// The project's folder is the process's: one test at a time.
static ONE_PROJECT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// An empty project folder, made the engine's.
fn project() -> (tempfile::TempDir, PathBuf) {
    let project = tempfile::tempdir().expect("a project folder");
    let root = project.path().canonicalize().expect("its path");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    (project, root)
}

/// `source`, as `name` in the project at `root`, imported beside it at `scale`
/// times its size.
fn import(root: &Path, name: &str, source: &[u8], scale: f64) -> Imported {
    let path = root.join(name);
    std::fs::write(&path, source).expect("the source file");
    let extension = path.extension().unwrap().to_str().unwrap().to_owned();
    let mut options = OptionValues::new();
    if scale != 1.0 {
        // An FBX file's option; a centimetre file takes 0.01.
        options.insert("unit_scale".into(), Box::new(scale));
    }
    importer_for(&extension)
        .expect("an importer")
        .import(
            &path,
            &path.with_extension("mesh"),
            &options,
            &Previous {
                project_root: root,
                outputs: &[],
            },
        )
        .expect("the source imports")
}

/// A level lit by a sun, with whatever `place` attaches to an object at the
/// origin.
fn level<T>(
    place: impl FnOnce(&mut pulsar_scenedb::World, pulsar_scenedb::Entity) -> T,
) -> (LevelEditorState, T) {
    let state = LevelEditorState::new();
    let placed = {
        let mut world = state.scene.world_mut();
        let object = world
            .spawn_object(SpawnObject::new("object"))
            .expect("spawn");
        let sun = world.spawn_object(SpawnObject::new("sun")).expect("spawn");
        let mut light = LightComponent::default();
        light.general.light_type = LightType::Directional;
        light.intensity.intensity = 6.0;
        pulsar_world_registry::attach_value(&mut world, sun, light).expect("attach");
        world
            .get_mut::<Transform>(sun)
            .expect("a transform")
            .get_mut()
            .rotation = [-20.0, 205.0, 0.0];
        let placed = place(&mut world, object);
        assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
        placed
    };
    (state, placed)
}

/// Pixels that differ visibly between two pictures.
fn changed(a: &[[u8; 4]], b: &[[u8; 4]]) -> Vec<usize> {
    (0..a.len())
        .filter(|&i| (0..3).any(|c| a[i][c].abs_diff(b[i][c]) > 24))
        .collect()
}

/// The mean row of `pixels`, counted from the top.
fn row(pixels: &[usize]) -> f32 {
    pixels.iter().map(|&i| i as u32 / SIDE).sum::<u32>() as f32 / pixels.len() as f32
}

#[test]
fn an_imported_static_mesh_is_drawn() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (_project, root) = project();
    let cube =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx");
    let imported = import(
        &root,
        "cube.fbx",
        &std::fs::read(cube).expect("the cube"),
        0.01,
    );
    let asset = imported
        .asset
        .strip_prefix(&root)
        .unwrap_or(&imported.asset);
    let asset = asset.to_str().expect("a path").to_owned();
    assert!(asset.ends_with(".mesh"), "{asset}");
    // The source is gone: only what the import wrote can be drawn.
    std::fs::remove_file(root.join("cube.fbx")).expect("remove the source");

    let (empty, ()) = level(|_, _| ());
    let (state, ()) = level(|world, object| {
        let data = serde_json::json!({ "mesh_asset": asset }).to_string();
        let cache = pulsar_world_registry::instances::DefaultCache::default();
        pulsar_world_registry::instances::attach_cached_default(
            world,
            object,
            "StaticMeshComponent",
            &data,
            &cache,
        )
        .expect("attach");
    });
    let eye = [0.0, 0.0, 4.0];
    let drawn = changed(&picture(&gpu, &state, eye), &picture(&gpu, &empty, eye));
    assert!(drawn.len() > 1000, "{} pixels drawn", drawn.len());
}

#[test]
fn an_imported_skinned_mesh_is_drawn_as_its_imported_clips_pose_it() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (_project, root) = project();
    let imported = import(&root, "arm.gltf", include_bytes!("fixtures/arm.gltf"), 1.0);
    let ids = |kind: &str| -> Vec<String> {
        let outputs = imported.outputs.iter().filter(|o| o.kind == kind);
        outputs.map(|o| o.id.clone().expect("an id")).collect()
    };
    let (mesh, clips) = (ids("skmesh"), ids("animseq"));
    assert_eq!(clips.len(), 2, "Wave and Bob");

    let (state, animator) = level(|world, object| {
        let mut skeletal = SkeletalMeshComponent::default();
        skeletal.mesh = AssetRef::parse(&mesh[0]);
        skeletal.attach_assets();
        pulsar_world_registry::attach_value(world, object, skeletal).expect("attach");
        pulsar_world_registry::attach_value(world, object, AnimationComponent::default())
            .expect("attach")
    });
    let scrub = |clip: &str, seconds: f32| {
        let mut world = state.scene.world_mut();
        let mut args: Vec<Box<dyn Any>> = vec![Box::new(clip.to_owned()), Box::new(seconds)];
        let component = pulsar_scenedb::component_id::<AnimationComponent>();
        world
            .call_component_method(animator, component, "anim_scrub_sequence", &mut args)
            .expect("scrub");
        run_animation_phase(&mut world, 0.0);
        assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
        run_animation_phase(&mut world, 0.0);
    };
    let (empty, ()) = level(|_, _| ());
    let eye = [1.0, 1.0, 5.0];
    let nothing = picture(&gpu, &empty, eye);
    let shape = || changed(&picture(&gpu, &state, eye), &nothing);

    // `Wave` at its start is the bind pose.
    scrub(&clips[0], 0.0);
    let bind = shape();
    assert!(bind.len() > 500, "{} pixels drawn", bind.len());
    // `Bob` lifts the whole strip one unit.
    scrub(&clips[1], 0.5);
    let lifted = shape();
    assert!(
        row(&lifted) + 20.0 < row(&bind),
        "not lifted: row {} then {}",
        row(&bind),
        row(&lifted)
    );
    // `Wave` turns the arm, which folds the strip up on itself.
    scrub(&clips[0], 1.0);
    let waved = shape();
    assert!(
        waved.len() * 5 < bind.len() * 4,
        "the arm did not turn: {} then {} pixels",
        bind.len(),
        waved.len()
    );
}

/// A second of a tone in each compressed format, from its file to the mix.
#[test]
fn a_compressed_sound_is_decoded_and_mixed() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let (_project, root) = project();
    let files: [(&str, &[u8]); 3] = [
        ("tone.ogg", include_bytes!("fixtures/sounds/tone.ogg")),
        ("tone.mp3", include_bytes!("fixtures/sounds/tone.mp3")),
        ("tone.flac", include_bytes!("fixtures/sounds/tone.flac")),
    ];
    for (name, bytes) in files {
        std::fs::write(root.join(name), bytes).expect("the sound file");
        let engine = AudioEngine::offline();
        engine.play(PlayCommand {
            asset: root.join(name).display().to_string().into(),
            control: VoiceControl::new(Placed::centred(0.5), 1.0, 1.0),
            start: Start::default(),
            after: None,
        });
        engine
            .wait_loaded(Duration::from_secs(30))
            .expect("decoded");
        let mut mixed = vec![[0.0f32; 2]; 12_000];
        engine.render(&mut mixed);
        let power: f32 = mixed.iter().map(|[l, r]| l * l + r * r).sum();
        let rms = (power / (2 * mixed.len()) as f32).sqrt();
        assert!(rms > 0.02, "{name} is silent: rms {rms}");
    }
}
