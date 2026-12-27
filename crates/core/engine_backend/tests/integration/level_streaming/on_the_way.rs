//! What happens while something is on the move or on its way in or out.

use super::*;

/// A viewer on a planet that flies along sees as far as one at rest, and what
/// is ahead of them when they run over its ground.
#[test]
fn a_viewer_on_a_moving_planet_looks_ahead_over_its_ground() {
    const DT: Duration = Duration::from_millis(16);
    const SPEED: f64 = 30_000.0;
    const START: f64 = 1.0e9;
    let (mut world, mut streaming) = planet(START);
    let viewer = carry(&mut world, START, 1000.0);
    streaming.follow_frames(&world, Duration::ZERO);
    assert!(streaming.step(&mut world, &[viewer], Duration::MAX));
    let at_rest = ids(&world);
    assert!(has(&world, "n100") && !has(&world, "n125"));

    let x = START + SPEED * DT.as_secs_f64();
    let position = carry(&mut world, x, 1000.0);
    let ahead = carry(&mut world, x, 1001.0);
    streaming.follow_frames(&world, DT);
    // What a viewer that runs `pace` metres a second over the ground wants.
    let run = |pace: f64| {
        let mut velocity = [0, 1, 2].map(|axis| (ahead[axis] - position[axis]) * pace);
        velocity[0] += SPEED;
        StreamingSource {
            velocity,
            ..StreamingSource::at(position)
        }
    };
    assert!(streaming.step(&mut world, &[run(0.0)], Duration::MAX));
    assert_eq!(ids(&world), at_rest);
    assert!(streaming.step(&mut world, &[run(100.0)], Duration::MAX));
    assert!(has(&world, "n125") && !has(&world, "n145"));
}

/// Who rides a train sees what the train comes to.
#[test]
fn a_viewer_on_a_small_moving_space_looks_ahead_in_the_level() {
    const DT: Duration = Duration::from_millis(16);
    let mut train = object("train", 0.0, None, undeclared(""));
    train["props"] = json!({"rigid_frame": true});
    let mut objects = vec![train, object("seat", 1.0, Some("train"), block(1.0))];
    objects.extend((0..50).map(|n| {
        let id = format!("b{n:02}");
        object(&id, f64::from(n) * 10.0, None, block(1.0))
    }));
    let (mut world, cells) = load(objects);
    let mut streaming = LevelStreaming::new(cells.unwrap());
    streaming.follow_frames(&world, Duration::ZERO);
    go(&mut streaming, &mut world, 0.0);
    assert!(has(&world, "seat") && !has(&world, "b18"));

    let train = world.entity_for("train").unwrap();
    let moved = world
        .shared_view()
        .update::<Transform>(train, |value| value.position[0] = 1.6);
    moved.unwrap();
    streaming.follow_frames(&world, DT);
    let rider = StreamingSource {
        velocity: [100.0, 0.0, 0.0],
        ..StreamingSource::at([1.6, 0.0, 0.0])
    };
    assert!(streaming.step(&mut world, &[rider], Duration::MAX));
    assert!(has(&world, "seat") && has(&world, "b18"));
}
