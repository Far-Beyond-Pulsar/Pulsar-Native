//! NPCs in the engine's own water: the NPC plugin knows no water volume and
//! the water plugin no NPC; they meet through `pulsar_liquids`.

use crate::common::session::session;

use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins::{character_plugin, npcs_plugin, water_plugin};
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::{budget, build, navigation, NavAgentComponent, NavmeshComponent};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_liquids::Liquids;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    attach_value, place_component, tick_live_components, ComponentPayload, ComponentRuntimeState,
};
use serde_json::json;
use water_plugin::water_component::WATER_VOLUME_CLASS_NAME;

const FRAME: f32 = 1.0 / 60.0;
/// The surface, and how deep the feet are of one who floats.
const LEVEL: f64 = -0.3;
const DEEP: f64 = 0.7 * 1.8;

struct Level(World);

impl Level {
    /// A basin 3 m deep, 10 m long at its bottom, with a slope of 25° down to
    /// it from either side, full of water with no waves on it, or as many as it may have.
    fn new() -> Self {
        Self::with_waves(0.0)
    }

    fn with_waves(amplitude: f32) -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let mut level = Self(world);
        let (sin, cos) = 25.0_f64.to_radians().sin_cos();
        let across = 3.0 * cos / sin;
        level.solid("bed", [0.0, -3.5, 0.0], [20.0, 0.5, 6.0], 0.0);
        for side in [-1.0, 1.0] {
            let half = 3.0 / sin * 0.5;
            // The middle of its top, and from there into it.
            let top = DVec3::new(side * (5.0 + across * 0.5), -1.5, 0.0);
            let at = top + DVec3::new(side * sin, -cos, 0.0) * 0.5;
            let slope = [half as f32, 0.5, 6.0];
            level.solid(&format!("slope{side}"), at.into(), slope, side * 25.0);
            let at = [side * (5.0 + across + 10.0), -2.0, 0.0];
            level.solid(&format!("land{side}"), at, [10.0, 2.0, 6.0], 0.0);
        }
        let sea = level.object("sea", [0.0, LEVEL, 0.0]);
        let water = json!({ "bounded": false, "wave_amplitude": amplitude });
        level.place(sea, WATER_VOLUME_CLASS_NAME, water);
        let home = level.object("navmesh", [0.0; 3]);
        let covers = NavmeshComponent {
            size: [70.0, 12.0, 14.0],
            ..NavmeshComponent::default()
        };
        attach_value(&mut level.0, home, covers).unwrap();
        level
    }

    fn object(&mut self, name: &str, position: [f64; 3]) -> Entity {
        let named = SpawnObject::new(name).with_id(name);
        let object = self.0.spawn_object(named).unwrap();
        let mut at = self.0.get_mut::<Transform>(object).unwrap();
        at.get_mut().position = position;
        drop(at);
        object
    }

    fn place(&mut self, on: Entity, class: &str, properties: serde_json::Value) -> Entity {
        let new = NewInstance::new(class);
        place_component(&mut self.0, on, new, ComponentPayload::Json(properties)).unwrap()
    }

    fn solid(&mut self, name: &str, at: [f64; 3], half: [f32; 3], roll: f64) {
        let object = self.object(name, at);
        let mut pose = self.0.get_mut::<Transform>(object).unwrap();
        pose.get_mut().rotation = [0.0, 0.0, roll as f32];
        drop(pose);
        self.place(object, "ColliderComponent", json!({ "half_extents": half }));
    }

    fn at(&self, object: Entity) -> DVec3 {
        self.0
            .get::<Transform>(object)
            .unwrap()
            .load()
            .position
            .into()
    }

    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(60);
        build::play(&mut self.0);
        while navigation::of(&self.0).is_none_or(|n| n.read().is_arriving()) {
            assert!(Instant::now() < until, "the navmesh never settled");
            std::thread::sleep(Duration::from_millis(5));
            build::play(&mut self.0);
        }
    }

    /// A character that walks by itself goes the same way as an object that is
    /// moved: whether it swam all of the middle, and where its feet were there over the
    /// surface.
    fn cross(&mut self, npc: Entity, agent: Entity, feet: f64) -> (f64, f64) {
        let (hub, mut state) = (EventHub::new(), ComponentRuntimeState::default());
        let goal = DVec3::new(20.0, 0.0, 0.0);
        agent::move_to(&mut self.0, agent, Goal::Point(goal)).unwrap();
        let (mut lowest, mut highest) = (f64::INFINITY, f64::NEG_INFINITY);
        let until = Instant::now() + Duration::from_secs(120);
        while agent::status(&self.0, agent) == Status::Moving {
            let at = self.at(npc);
            assert!(Instant::now() < until, "it is still at {at}");
            build::play(&mut self.0);
            tick_live_components(&mut self.0, &hub, FRAME, 1, &mut state);
            hub.flush(FlushPoint::AfterSystems);
            if at.x.abs() < 5.0 {
                assert!(agent::swims(&self.0, agent), "{at}");
                let feet = at - DVec3::Y * feet;
                let under = Liquids::with_waves(&self.0).at(feet).expect("water").depth;
                lowest = lowest.min(-under);
                highest = highest.max(-under);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let at = self.at(npc);
        assert_eq!(agent::status(&self.0, agent), Status::Arrived, "{at}");
        assert!((at - goal).with_y(0.0).length() < 0.6, "{at}");
        assert!(!agent::swims(&self.0, agent), "{at}");
        (lowest, highest)
    }
}

#[test]
fn an_npc_crosses_a_basin_of_the_engines_water() {
    let _session = session();
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let npc = level.object("npc", [-20.0, 0.0, 0.0]);
    let agent = attach_value(&mut level.0, npc, NavAgentComponent::default()).unwrap();
    level.settle();
    let (lowest, highest) = level.cross(npc, agent, 0.0);
    // It is as high over the navmesh as it was where it stood at first, and
    // that is up to a tenth of a metre off the ground.
    assert!((lowest + DEEP).abs() < 0.12, "{lowest}");
    assert!((highest + DEEP).abs() < 0.12, "{highest}");
}

/// Waves lift both of them higher than the navmesh is looked for, and neither loses its
/// way over that.
#[test]
fn waves_lift_those_who_swim_and_they_go_on() {
    let _session = session();
    budget::take_the_time_it_needs();
    for is_character in [false, true] {
        let mut level = Level::with_waves(0.06);
        let middle = if is_character { 0.9 } else { 0.0 };
        let npc = level.object("npc", [-20.0, middle + 0.1, 0.0]);
        if is_character {
            level.place(npc, character_plugin::CHARACTER_CLASS_NAME, json!({}));
        }
        let agent = attach_value(&mut level.0, npc, NavAgentComponent::default()).unwrap();
        level.settle();
        let (lowest, highest) = level.cross(npc, agent, middle);
        println!("character {is_character}: its feet were {lowest} to {highest} m over the waves");
        // It takes a moment to follow the surface.
        assert!(lowest > -DEEP - 0.6 && highest < -DEEP + 0.6);
    }
}

/// A character swims by itself where the water is as deep; it is asked for the
/// way and the speed.
#[test]
fn a_character_crosses_a_basin_of_the_engines_water() {
    let _session = session();
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let npc = level.object("npc", [-20.0, 1.0, 0.0]);
    let class = character_plugin::CHARACTER_CLASS_NAME;
    let character = level.place(npc, class, json!({}));
    let settings = NavAgentComponent {
        swim_speed: 1.5,
        ..NavAgentComponent::default()
    };
    let agent = attach_value(&mut level.0, npc, settings).unwrap();
    level.settle();
    // Its object is at its middle.
    let (lowest, highest) = level.cross(npc, agent, 0.9);
    println!("its feet were {lowest} to {highest} m over the surface");
    assert!(lowest > -1.8 && highest < -1.0, "{lowest} to {highest}");
    let character = { &level.0 }.get::<character_plugin::CharacterComponent>(character);
    assert_eq!(character.unwrap().swim_speed, 1.5);
}
