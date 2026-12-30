use installed_plugins::sky_plugin::sky_component::{
    level_atmosphere, AtmosphereComponent, ATMOSPHERE_CLASS,
};

use super::*;
use crate::commands::{execute_command, SceneCommand, TypedComponent};
use crate::extend::{add_object, LevelComponentSection};
use crate::scene_edit::{objects, ObjectType, Transform};

fn create_sky(state: &mut LevelEditorState) -> crate::commands::CommandResult {
    let sky = TypedComponent::new(AtmosphereComponent::default());
    let at = Transform::default();
    add_object(state, "Sky", ObjectType::Empty, at, vec![sky])
}

// The sky plugin's own is in its editor crate, which these tests do not link.
pulsar_plugins::inventory::submit! {
    LevelComponentSection {
        origin: pulsar_plugins::engine_origin!(),
        title: || "Sky".into(),
        sidebar_title: || "Sky".into(),
        sidebar_missing: String::new,
        order: 0,
        class_name: ATMOSPHERE_CLASS,
        find: level_atmosphere,
        missing_note: String::new,
        create_label: String::new,
        create: create_sky,
        describe: |_, _| String::new(),
    }
}

#[test]
fn only_what_world_settings_shows_draws_it_again() {
    let mut state = LevelEditorState::new();
    let folder = objects::add_folder(&mut state.scene.world_mut(), "folder", None);
    let mut watch = WorldSettingsWatch::new(&state, false);
    let mut environment = WorldSettingsWatch::new(&state, true);
    assert!(!watch.poll(&state));
    let mut polled = |state: &LevelEditorState| (watch.poll(state), environment.poll(state));

    // A drag, a click and edits of another object.
    let position = Some([1.0, 2.0, 3.0]);
    assert!(objects::set_transform(
        &state.scene.world(),
        &folder,
        position,
        None,
        None
    ));
    assert_eq!(polled(&state), (false, false));
    state.scene.select_object(Some(folder.clone()));
    assert_eq!(polled(&state), (false, false));
    objects::set_name(&mut state.scene.world_mut(), &folder, "renamed".into());
    assert_eq!(polled(&state), (false, true), "the window lists names");
    objects::add_folder(&mut state.scene.world_mut(), "another", None);
    assert!(!polled(&state).0);

    // The level's sky: made, edited, renamed, removed and brought back.
    let sky = create_sky(&mut state).affected_ids[0].clone();
    assert_eq!(polled(&state), (true, true));
    {
        let mut world = state.scene.world_mut();
        let (instance, _) = level_atmosphere(&world).unwrap();
        let _ = &mut *world.get_mut::<AtmosphereComponent>(instance).unwrap();
    }
    assert_eq!(polled(&state), (true, true));
    objects::set_name(&mut state.scene.world_mut(), &sky, "Evening".into());
    assert_eq!(polled(&state), (true, true));
    execute_command(&mut state, SceneCommand::RemoveObject { id: sky });
    assert_eq!(polled(&state), (true, true));
    assert!(state.scene.undo());
    assert_eq!(polled(&state), (true, true));
    assert_eq!(polled(&state), (false, false));

    // The settings are not in the world.
    state.scene.world_settings.time_scale = 2.0;
    assert_eq!(polled(&state), (true, true));
    assert_eq!(polled(&state), (false, false));
}
