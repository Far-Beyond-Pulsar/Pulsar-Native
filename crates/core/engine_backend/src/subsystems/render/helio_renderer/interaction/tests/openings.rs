//! Clicks that go through an opening.
use super::*;

/// An opening 5 m ahead of the origin that leads to one 1000 km east, which
/// faces back along +Z.
struct TestPassage;

inventory::submit! {
    pulsar_solids::PassagesRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.passage",
        passages: |world, out| {
            let opening = |centre| pulsar_solids::Opening {
                centre,
                turn: glam::DQuat::IDENTITY,
                half: glam::DVec2::ONE,
            };
            for _ in world.query::<&TestPassage>() {
                out.push(pulsar_solids::Passage {
                    entry: opening(DVec3::NEG_Z * 5.0),
                    exit: opening(EXIT),
                });
            }
        },
    }
}

const EXIT: DVec3 = DVec3::new(1.0e6, 0.0, 0.0);

#[test]
fn a_click_on_an_opening_picks_what_shows_in_it() {
    let mut world = World::new();
    let interaction = SceneInteraction::default();
    let pick = |world: &World, x: f32| {
        let query = interaction.pick_query(world, DVec3::ZERO, Vec3::new(x, 0.0, -1.0));
        query.resolve().map(|hit| (hit.id, hit.distance.round()))
    };
    let at = |world: &mut World, id: &str, position: DVec3| {
        let object = spawn_marked(world, id, 0.0, TestBox);
        world
            .get_mut::<Transform>(object)
            .unwrap()
            .get_mut()
            .position = position.to_array();
    };
    at(&mut world, "behind the opening", DVec3::NEG_Z * 9.0);
    at(&mut world, "beside the opening", DVec3::new(9.0, 0.0, -9.0));
    // The exit's front is +Z: 3.5 m before it, and one behind its back.
    at(&mut world, "beyond", EXIT + DVec3::Z * 3.5);
    at(&mut world, "behind the exit", EXIT - DVec3::Z * 3.5);
    let door = spawn_marked(&mut world, "door", 100.0, TestPassage);
    assert_eq!(pick(&world, 0.0), Some(("beyond".into(), 8.0)));
    assert_eq!(pick(&world, 1.0).unwrap().0, "beside the opening");
    at(&mut world, "in front", DVec3::NEG_Z * 3.0);
    assert_eq!(pick(&world, 0.0).unwrap().0, "in front");
    world.despawn(door);
    let hidden = world.entity_for("in front").expect("the object");
    world.despawn(hidden);
    assert_eq!(pick(&world, 0.0).unwrap().0, "behind the opening");
}
