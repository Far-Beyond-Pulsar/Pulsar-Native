//! Planets that go by themselves, in a saved game.

use engine_backend::scene::frames::{
    frame_time, keep_frames, pose_at, pose_of, set_pose, FramePose, FrameTime,
};

use super::*;

const PLANET: &str = "00000001-0000-4000-8000-000000000000";
const SOMEONE: &str = "00000002-0000-4000-8000-000000000000";

/// A level with a planet and a hero, split into regions.
fn planet_project() -> Project {
    let project = project();
    let object = |id: &str, x: f64, props: serde_json::Value| {
        json!({ "id": id, "name": id, "object_type": "Empty", "parent": null,
                "visible": true, "locked": false, "props": props,
                "transform": { "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                               "scale": [1.0, 1.0, 1.0] } })
    };
    let level = json!({
        "version": "2.3", "metadata": {},
        "objects": [
            object(PLANET, 0.0, json!({ "rigid_frame": true })),
            object(SOMEONE, 1.0e5, json!({})),
        ],
        "components": { SOMEONE: [placed(HERO, "Hero")] },
    });
    let file = project.path().join("test.level");
    std::fs::write(&file, level.to_string()).unwrap();
    level_files::split_into_regions(&file, "test.level", |_| Default::default()).unwrap();
    project
}

/// The save has where the planet was, and writes that a second time when the
/// scripts have begun and it has gone on.
#[test]
fn a_planet_goes_on_after_a_saved_game_is_loaded() {
    let dir = planet_project();
    let mut game = play(dir.path());
    let kept = {
        let world = &mut game.scene_store.write().world;
        let pose = FramePose {
            position: [5.0e8, 0.0, 0.0].into(),
            velocity: [30_000.0, 0.0, 0.0].into(),
            ..FramePose::still_at(frame_time(world))
        };
        let planet = entity(world, PLANET);
        set_pose(world, planet, pose).unwrap();
        keep_frames(world)
    };
    let saved = save(&mut game, "s");
    let state = saved.objects.get(PLANET);
    assert!(state.is_some_and(|it| it.transform.is_some()));

    let mut again = new_game(dir.path());
    again.load_game("s");
    again.start_frame_time(kept.time, Some(kept.clone()));
    let later = FrameTime(kept.time.0 + 1_000_000_000);
    again.set_frame_time(later);
    again.process_level_requests().unwrap();
    again.tick_once();
    let world = &again.scene_store.read().world;
    assert_eq!(frame_time(world), later);
    let pose = pose_of(world, entity(world, PLANET));
    assert_eq!(pose, Some(pose_at(&kept.poses[0].pose, later)));
}

/// Without a host that shares its clock, the save has the time and the way of the
/// planet. A level that is entered again goes on from where it was left.
#[test]
fn a_planet_goes_on_from_the_save_alone() {
    let dir = planet_project();
    let mut game = play(dir.path());
    let speed = 30_000.0;
    let (time, x) = {
        let world = &mut game.scene_store.write().world;
        let planet = entity(world, PLANET);
        let pose = FramePose {
            position: [5.0e8, 0.0, 0.0].into(),
            velocity: [speed, 0.0, 0.0].into(),
            ..FramePose::still_at(frame_time(world))
        };
        set_pose(world, planet, pose).unwrap();
        (frame_time(world), pose.position.x)
    };
    save(&mut game, "s");
    let mut again = new_game(dir.path());
    again.load_game("s");
    again.process_level_requests().unwrap();
    again.tick_once();
    let world = &again.scene_store.read().world;
    let now = frame_time(world);
    let pose = pose_of(world, entity(world, PLANET)).unwrap();
    assert!(now >= time, "{now:?} {time:?}");
    assert_eq!(pose.velocity.x, speed);
    let way = pose.position.x - x - speed * now.seconds_since(time);
    assert!(way.abs() < 1e-3, "{way}");
}
