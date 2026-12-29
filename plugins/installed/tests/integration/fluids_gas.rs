//! Gas and fire in a building of physics colliders, with no renderer: smoke
//! waits behind a shut door, goes on when it opens, and leaves by the window
//! once that is broken or a fan takes it out.

use std::any::Any;

use engine_backend::scene::{SceneWorldExt, Transform};
use glam::Vec3;
use helio_fog_api::MediumBlock;
use helio_pass_volumetric_fog::PlacedMedium;
use installed_plugins::fluids_plugin::fluids_component::ground::to_world;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use installed_plugins::fluids_plugin::fluids_component::simulation::Simulation;
use installed_plugins::fog_plugin::fog_component::live::{publish_media, LiveMedia};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_component_lifecycle::SessionKind;
use pulsar_world_registry::pulsar_scene_model::attachments;
use pulsar_world_registry::{end_session, tick_live_components, ComponentRuntimeState};
use serde_json::json;

use crate::basin::{attach, place};

/// Two rooms of 5 x 4 x 3 m beside each other along x, with walls and a roof
/// 20 cm thick, a doorway between them and a window in the far one: each
/// block's lowest and highest corner.
const HOUSE: [[[f64; 3]; 2]; 12] = [
    [[-10.0, -1.0, -10.0], [25.0, 0.0, 15.0]],
    [[-0.2, 3.0, -0.2], [10.4, 3.2, 4.2]],
    [[-0.2, 0.0, -0.2], [0.0, 3.0, 4.2]],
    [[0.0, 0.0, -0.2], [10.2, 3.0, 0.0]],
    [[0.0, 0.0, 4.0], [10.2, 3.0, 4.2]],
    [[5.0, 0.0, 0.0], [5.2, 3.0, 1.5]],
    [[5.0, 0.0, 2.5], [5.2, 3.0, 4.0]],
    [[5.0, 2.0, 1.5], [5.2, 3.0, 2.5]],
    [[10.2, 0.0, -0.2], [10.4, 3.0, 1.0]],
    [[10.2, 0.0, 3.0], [10.4, 3.0, 4.2]],
    [[10.2, 0.0, 1.0], [10.4, 1.0, 3.0]],
    [[10.2, 2.0, 1.0], [10.4, 3.0, 3.0]],
];
/// The door in its doorway, 4 cm thick, and the glass.
const DOOR: [[f64; 3]; 2] = [[5.08, 0.0, 1.5], [5.12, 2.0, 2.5]];
const GLASS: [[f64; 3]; 2] = [[10.29, 1.0, 1.0], [10.31, 2.0, 3.0]];
/// The volume of a room, m³.
const ROOM: f64 = 5.0 * 4.0 * 3.0;

struct Level {
    world: World,
    state: ComponentRuntimeState,
    hub: EventHub,
}

impl Level {
    fn new() -> Self {
        Self::of(SessionKind::Headless)
    }

    fn of(kind: SessionKind) -> Self {
        let mut state = ComponentRuntimeState::default();
        state.scope_mut().set_kind(kind);
        let mut level = Self {
            world: World::new(),
            state,
            hub: EventHub::new(),
        };
        for (index, block) in HOUSE.iter().enumerate() {
            level.block(&format!("Block {index}"), *block);
        }
        level
    }

    fn block(&mut self, name: &str, [min, max]: [[f64; 3]; 2]) -> Entity {
        let half = [0, 1, 2].map(|k| (max[k] - min[k]) * 0.5);
        let middle = [0, 1, 2].map(|k| min[k] + half[k]);
        let half = json!(half);
        place(
            &mut self.world,
            name,
            middle,
            "ColliderComponent",
            &[("half_extents", half)],
        )
    }

    /// The door is a body that something moves: here this test.
    fn door(&mut self) -> Entity {
        let door = self.block("Door", DOOR);
        let kind = json!("Kinematic");
        attach(
            &mut self.world,
            door,
            "RigidBodyComponent",
            &[("body_type", kind)],
        );
        door
    }

    fn sensor(&mut self, name: &str, at: [f64; 3]) -> Entity {
        place(&mut self.world, name, at, "FluidSensorComponent", &[])
    }

    fn play(&mut self, seconds: f64) {
        for _ in 0..(seconds * 60.0).round() as usize {
            tick_live_components(&mut self.world, &self.hub, 1.0 / 60.0, 1, &mut self.state);
            self.hub.flush(FlushPoint::AfterSystems);
            if let Some(fluids) = self.state.scope().resource::<FluidSession>() {
                fluids.wait();
            }
        }
    }

    /// It makes the building on its own thread, and in its own time.
    fn wait_for_physics(&mut self) {
        for _ in 0..10 {
            self.play(0.5);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn fluids(&self) -> &FluidSession {
        let fluids = self.state.scope().resource::<FluidSession>();
        fluids.expect("fluids are in play")
    }

    /// Calls a method of an object's component the way a script does.
    fn ask<R: 'static>(
        &mut self,
        object: Entity,
        class: &str,
        method: &str,
        mut args: Vec<Box<dyn Any>>,
    ) -> R {
        let is_it = |instance: &Entity| {
            attachments::meta(&self.world, *instance).is_some_and(|meta| meta.class_name == class)
        };
        let instances = attachments::instances(&self.world, object);
        let instance = instances.into_iter().find(is_it).expect("it has one");
        let class = pulsar_world_registry::component_id_for_class(class).expect("registered");
        let answer = self
            .world
            .call_component_method(instance, class, method, &mut args);
        let answer = answer.unwrap().expect("a value").downcast();
        *answer.unwrap_or_else(|_| panic!("{method} answers something else"))
    }

    /// Cubic metres of gas in each room, and outside.
    fn gas(&self) -> [f64; 3] {
        let gas = |simulation: &mut Simulation| {
            let world = simulation.world();
            assert!(world.balance().is_empty(), "off by {:?}", world.balance());
            let mut gas = [0.0; 3];
            for brick in world.air() {
                let block = brick.block();
                for (cell, bits, parts) in brick.pockets() {
                    let corner = [cell % 8, cell / 8 % 8, cell / 64];
                    // The middle of what is open of the cell: one that a wall
                    // goes through has a part on each side.
                    let open = || (0..64u32).filter(|bit| bits >> bit & 1 == 1);
                    let middle = |shift: u32| {
                        let sum: u32 = open().map(|bit| bit >> shift & 3).sum();
                        (f64::from(sum) / open().count() as f64 + 0.5) * 0.25
                    };
                    let [x, y, z] = to_world(
                        [0, 1, 2].map(|k| block.min[k] + corner[k] as f64 + middle(2 * k as u32)),
                    );
                    let is_in = (0.0..3.0).contains(&y) && (0.0..4.0).contains(&z);
                    let place = match x {
                        0.0..5.1 if is_in => 0,
                        5.1..10.25 if is_in => 1,
                        _ => 2,
                    };
                    let part: f32 = parts.sum();
                    gas[place] += f64::from(part) * f64::from(bits.count_ones()) / 64.0;
                }
            }
            gas
        };
        self.fluids().shared().with(gas).expect("it runs")
    }
}

#[test]
fn smoke_waits_for_a_door_and_leaves_by_a_broken_window() {
    let _session = crate::session::session();
    let mut level = Level::new();
    let door = level.door();
    let glass = level.block("Glass", GLASS);
    let near = level.sensor("Near", [2.5, 2.0, 2.0]);
    let far = level.sensor("Far", [7.5, 2.0, 2.0]);
    level.wait_for_physics();
    let leak = [
        ("fluid", json!("smoke")),
        ("litres_per_second", json!(1000.0)),
    ];
    let fire = place(
        &mut level.world,
        "Leak",
        [1.5, 0.5, 2.0],
        "FluidPortComponent",
        &leak,
    );
    level.play(25.0);
    let shut = level.gas();
    println!("25 s of smoke behind a shut door: {shut:.3?} m3");
    assert!((shut[0] - 25.0).abs() < 0.5, "{shut:?}");
    assert_eq!(shut[1..], [0.0; 2], "through a wall, the door or the roof");
    let share = |level: &mut Level, sensor| -> f64 {
        let smoke: Vec<Box<dyn Any>> = vec![Box::new("smoke".to_string())];
        level.ask(sensor, "FluidSensorComponent", "gas_share", smoke)
    };
    assert!(share(&mut level, near) > 0.2);
    assert_eq!(share(&mut level, far), 0.0);
    assert_eq!(
        level.ask::<String>(near, "FluidSensorComponent", "gas", vec![]),
        "smoke"
    );
    assert!(level.ask::<f64>(near, "FluidSensorComponent", "warmth", vec![]) > 5.0);

    level.world.despawn_tree(fire);
    // It slides into the wall.
    level
        .world
        .get_mut::<Transform>(door)
        .unwrap()
        .get_mut()
        .position[2] += 1.0;
    level.play(30.0);
    let open = level.gas();
    println!("30 s after the door opened: {open:.3?} m3");
    assert!(open[1] > 0.1 * shut[0], "{open:?}");
    assert_eq!(open[2], 0.0, "the window is whole");
    assert!((open[0] + open[1] - shut[0]).abs() < 1.0e-2, "{open:?}");
    assert!(share(&mut level, far) > 0.05);

    level.world.despawn_tree(glass);
    level.play(60.0);
    let broken = level.gas();
    println!("a minute after the window broke: {broken:.3?} m3");
    // Most of it lies under the ceiling, over the window's top.
    assert!(broken[0] + broken[1] < shut[0] - 0.3, "{broken:?}");
    assert!(broken[2] > 0.05, "{broken:?}");

    let fan = [
        ("kind", json!("Drain")),
        ("fluid", json!("air")),
        ("litres_per_second", json!(1000.0)),
        ("radius", json!(1.5)),
    ];
    place(
        &mut level.world,
        "Fan",
        [2.5, 2.5, 2.0],
        "FluidPortComponent",
        &fan,
    );
    level.play(60.0);
    let aired = level.gas();
    println!("a minute after a fan started: {aired:.3?} m3");
    assert!(aired[0] + aired[1] < 0.5 * shut[0], "{aired:?}");
}

/// A game that is seen hands its smoke and flames to the fog, each where it
/// is, and takes them away when the play ends.
#[test]
fn smoke_and_flames_are_handed_to_the_fog() {
    let _session = crate::session::session();
    let mut level = Level::of(SessionKind::Standalone);
    level.door();
    level.block("Glass", GLASS);
    level.wait_for_physics();
    let oil = [
        ("fluid", json!("oil")),
        ("size", json!([1.0, 1.0])),
        ("depth", json!(0.05)),
    ];
    place(
        &mut level.world,
        "Oil",
        [2.5, 0.05, 2.0],
        "FluidBodyComponent",
        &oil,
    );
    level.play(1.0);
    place(
        &mut level.world,
        "Torch",
        [2.5, 0.1, 2.0],
        "FluidFireComponent",
        &[("radius", json!(0.6))],
    );
    level.play(15.0);

    LiveMedia::default().show(&mut level.world);
    let media = publish_media(&level.world, &mut Vec::new()).expect("there is smoke");
    let media = media.downcast_ref::<Vec<PlacedMedium>>().unwrap();
    // The most that stops light, and that glows, in the room, in the one
    // behind the door, and over the roof.
    let mut most = [[0.0f32; 2]; 3];
    for placed in media {
        let volume = placed.medium.size().map(f64::from);
        let across = MediumBlock::ACROSS;
        for block in placed.medium.blocks.iter() {
            for index in 0..MediumBlock::POINTS {
                let at = [
                    index % across,
                    index / across % across,
                    index / across / across,
                ];
                if at
                    .iter()
                    .any(|along| !(1..=MediumBlock::OWN).contains(along))
                {
                    continue;
                }
                let place = |k: usize| {
                    let blocks =
                        f64::from(block.at[k]) + (at[k] as f64 - 0.5) / MediumBlock::OWN as f64;
                    placed.position[k] + (blocks / f64::from(placed.medium.side) - 0.5) * volume[k]
                };
                let [x, y, z] = [0, 1, 2].map(place);
                let is_in = (0.5..3.5).contains(&z) && y < 2.9;
                let room = match x {
                    0.5..4.7 if is_in => 0,
                    5.6..9.8 if is_in => 1,
                    _ if y > 3.6 => 2,
                    _ => continue,
                };
                let glow = block
                    .glow
                    .as_ref()
                    .map_or(0.0, |glow| glow[index].0[0].to_f32());
                let seen = [block.points[index].0[3].to_f32(), glow];
                most[room] = [0, 1].map(|k| most[room][k].max(seen[k]));
            }
        }
    }
    println!("stops and glows a metre at most: {most:?}");
    assert!(most[0][0] > 0.3 && most[0][1] > 1.0, "{most:?}");
    assert_eq!(most[1..], [[0.0; 2]; 2], "through the door or the roof");

    end_session(&mut level.world, &level.hub, &mut level.state);
    assert!(publish_media(&level.world, &mut Vec::new()).is_none());
}

/// A script's torch lights the oil on the floor: its smoke fills the shut
/// house, and puts it out before the oil is gone.
#[test]
fn oil_burns_until_its_smoke_puts_it_out() {
    let _session = crate::session::session();
    let mut level = Level::new();
    level.block("Glass", GLASS);
    let pool = [
        ("fluid", json!("oil")),
        ("size", json!([4.0, 3.0])),
        ("depth", json!(1.0)),
    ];
    place(
        &mut level.world,
        "Oil",
        [2.5, 0.05, 2.0],
        "FluidBodyComponent",
        &pool,
    );
    let torch = place(
        &mut level.world,
        "Torch",
        [2.5, 0.2, 2.0],
        "FluidFireComponent",
        &[("burning", json!(false))],
    );
    level.wait_for_physics();
    let fires = |level: &Level| {
        level
            .fluids()
            .shared()
            .with(|s| s.world().fires().count())
            .unwrap()
    };
    assert_eq!(fires(&level), 0, "it does not burn yet");
    let at: Vec<Box<dyn Any>> = vec![Box::new(Vec3::new(2.5, 0.05, 2.0)), Box::new(0.5f32)];
    assert!(level.ask::<bool>(torch, "FluidFireComponent", "ignite_at", at));
    level.play(10.0);
    assert!(fires(&level) > 1, "it spreads");
    level.play(110.0);
    let smoke = level.gas();
    println!(
        "two minutes after it was lit: {smoke:.3?} m3, {} fires",
        fires(&level)
    );
    assert_eq!(fires(&level), 0, "it chokes");
    assert!(
        (0.4 * ROOM..1.4 * ROOM).contains(&(smoke[0] + smoke[1])),
        "{smoke:?}"
    );
    assert_eq!(smoke[2], 0.0, "the house is shut");
    let oil = |s: &mut Simulation| s.world().sample([2.5, 2.0, 0.1]).map(|sample| sample.depth);
    assert!(
        level.fluids().shared().with(oil).unwrap().is_some(),
        "there is oil left"
    );
}
