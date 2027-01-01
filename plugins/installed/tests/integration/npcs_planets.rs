//! NPCs on planets: they walk round them upright and go along when the planet
//! moves and turns. The NPC plugin knows no planet and the terrain no NPC:
//! they meet through `pulsar_solids` and `pulsar_gravity`.

use crate::common::session::session;

use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::{DQuat, DVec3, EulerRot};
use installed_plugins::{npcs_plugin, voxel_plugin};
use npcs_plugin::npcs_component::agent::{self, Goal, Movement, Status};
use npcs_plugin::npcs_component::build::{self, needs_steps, NavmeshBuilder};
use npcs_plugin::npcs_component::{budget, navigation, senses};
use npcs_plugin::npcs_component::{
    NavAgentComponent, NavAreaComponent, NavmeshComponent, NoticeableComponent, SensesComponent,
};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_liquids::Liquids;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    attach_value, place_component, set_component_property, tick_live_components, ComponentPayload,
    ComponentRuntimeState,
};
use voxel_plugin::voxel_component::{
    data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape},
    runtime::{wait_for_voxel_worlds, VoxelWorlds},
    world::append_edits,
    VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

const RADIUS: f64 = 1200.0;
const FRAME: f32 = 1.0 / 60.0;

/// A place on the ground around an edge of the cube that the maps of a planet
/// are the faces of: so many metres past it, and along it.
fn spot(past: f64, along: f64) -> DVec3 {
    let edge = DVec3::new(1.0, 1.0, 0.2).normalize();
    let over = DVec3::new(-1.0, 1.0, 0.0).normalize();
    (edge * RADIUS + over * past + edge.cross(over) * along).normalize() * RADIUS
}

/// A level with a bare ball in it that pulls.
struct Level {
    world: World,
    planet: Entity,
    terrain: Entity,
}

impl Level {
    fn new() -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let named = SpawnObject::new("planet").with_id("planet");
        let planet = world.spawn_object(named).unwrap();
        let mut ball = VoxelTerrainComponent::planet(RADIUS);
        ball.gravity = 9.81;
        let terrain = attach_value(&mut world, planet, ball).unwrap();
        attach_value(&mut world, planet, VoxelTerrainLayersComponent::flat(0.0)).unwrap();
        let mut level = Self {
            world,
            planet,
            terrain,
        };
        level.turn(0.0);
        let home = level.object("navmesh", DVec3::ZERO);
        attach_value(&mut level.world, home, NavmeshComponent::of_level()).unwrap();
        assert!(wait_for_voxel_worlds(
            &mut level.world,
            Duration::from_secs(60)
        ));
        level
    }

    /// Put the planet where it is after `seconds` of going and turning.
    fn turn(&mut self, seconds: f64) {
        let mut at = self.world.get_mut::<Transform>(self.planet).unwrap();
        let at = at.get_mut();
        at.position =
            (DVec3::new(900.0, -40.0, 300.0) + DVec3::new(3.0, 1.0, -2.0) * seconds).to_array();
        at.rotation = [20.0, 30.0 + 4.0 * seconds as f32, -50.0];
    }

    fn placed(&self, object: Entity) -> (DVec3, DQuat) {
        let at = self.world.get::<Transform>(object).unwrap().load();
        let [x, y, z] = at.rotation.map(|degrees| f64::from(degrees).to_radians());
        (
            DVec3::from_array(at.position),
            DQuat::from_euler(EulerRot::YXZ, y, x, z),
        )
    }

    /// Where on the planet something is.
    fn on_planet(&self, object: Entity) -> DVec3 {
        let ((middle, turn), (at, _)) = (self.placed(self.planet), self.placed(object));
        turn.inverse() * (at - middle)
    }

    fn to_world(&self, on_planet: DVec3) -> DVec3 {
        let (middle, turn) = self.placed(self.planet);
        middle + turn * on_planet
    }

    fn object(&mut self, name: &str, position: DVec3) -> Entity {
        let named = SpawnObject::new(name).with_id(name);
        let object = self.world.spawn_object(named).unwrap();
        self.world
            .get_mut::<Transform>(object)
            .unwrap()
            .get_mut()
            .position = position.to_array();
        object
    }

    /// An NPC on the ground `way` from the planet's middle.
    fn npc(&mut self, name: &str, way: DVec3) -> (Entity, Entity) {
        let npc = self.object(name, self.to_world(way.normalize() * RADIUS));
        let agent = attach_value(&mut self.world, npc, NavAgentComponent::default()).unwrap();
        (npc, agent)
    }

    fn settle(&mut self, builder: &mut NavmeshBuilder) {
        let until = Instant::now() + Duration::from_secs(60);
        let mut seen = None;
        loop {
            if seen != Some(self.world.revision()) || needs_steps(&self.world) {
                seen = Some(self.world.revision());
                builder.update(&mut self.world);
            }
            let now = navigation::of(&self.world);
            if builder.is_idle() && !now.is_some_and(|n| n.read().is_settling()) {
                return;
            }
            assert!(Instant::now() < until, "the navmesh never settled");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The length of the way between two places of the planet, and how near
    /// it comes to a third.
    fn way(&self, from: DVec3, to: DVec3, past: DVec3) -> Option<(f64, f64)> {
        let navigation = navigation::of(&self.world)?;
        let (from, to) = (self.to_world(from), self.to_world(to));
        let route = navigation.read().route("", from, to);
        let route = route.map_err(|why| println!("no way: {why:?}")).ok()?;
        let past = self.to_world(past);
        let near = route.points.windows(2).map(|ends| {
            let way = ends[1].point - ends[0].point;
            let along = (past - ends[0].point).dot(way) / way.length_squared().max(1e-9);
            past.distance(ends[0].point + way * along.clamp(0.0, 1.0))
        });
        (!route.partial).then(|| (route.length, near.fold(f64::INFINITY, f64::min)))
    }
}

/// What a game does every frame.
struct Play {
    hub: EventHub,
    state: ComponentRuntimeState,
    worlds: VoxelWorlds,
}

impl Play {
    fn new() -> Self {
        Self {
            hub: EventHub::new(),
            state: ComponentRuntimeState::default(),
            worlds: VoxelWorlds::default(),
        }
    }

    fn frame(&mut self, level: &mut Level) {
        build::play(&mut level.world);
        tick_live_components(&mut level.world, &self.hub, FRAME, 1, &mut self.state);
        self.hub.flush(FlushPoint::AfterSystems);
        self.worlds.step(&mut level.world);
    }
}

#[test]
fn a_planet_has_ground_where_people_are_and_what_stands_on_it_is_walked_round() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let (from, to, middle) = (spot(-7.0, -0.4), spot(7.0, 0.4), spot(0.0, 0.0));
    level.npc("npc", from);
    let mut builder = NavmeshBuilder::default();
    level.settle(&mut builder);
    let around = from.angle_between(to) * RADIUS;
    let (straight, _) = level.way(from, to, middle).expect("bare ground");
    assert!((straight - around).abs() < 0.2, "{straight} for {around}");

    // Turned as it stands there: upright.
    let up = level.to_world(middle) - level.to_world(DVec3::ZERO);
    let turn = DQuat::from_rotation_arc(DVec3::Y, up.normalize()).to_euler(EulerRot::YXZ);
    let turn = [turn.1, turn.0, turn.2].map(|angle| angle.to_degrees() as f32);
    let crate_ = level.object("crate", level.to_world(middle));
    { level.world.get_mut::<Transform>(crate_).unwrap() }
        .get_mut()
        .rotation = turn;
    let collider = NewInstance::new("ColliderComponent");
    place_component(
        &mut level.world,
        crate_,
        collider,
        ComponentPayload::Default,
    )
    .unwrap();
    let size = serde_json::json!([2.0, 2.0, 2.0]);
    let class = "ColliderComponent";
    set_component_property(&mut level.world, crate_, class, 0, "half_extents", size).unwrap();
    level.settle(&mut builder);
    let (length, near) = level.way(from, to, middle).expect("round the box");
    assert!(
        length > straight + 0.3 && near > 2.3,
        "{length} m, {near} m from its middle"
    );
    let built = builder.built();

    // The planet goes elsewhere with all that is on it: nothing is built.
    for object in [crate_, level.world.entity_for("npc").unwrap()] {
        let (at, (_, turn)) = (level.on_planet(object), level.placed(object));
        let (_, planet) = level.placed(level.planet);
        let on = planet.inverse() * turn;
        level.turn(7.0);
        let turn = (level.placed(level.planet).1 * on).to_euler(EulerRot::YXZ);
        let at = level.to_world(at);
        {
            let mut pose = level.world.get_mut::<Transform>(object).unwrap();
            let pose = pose.get_mut();
            pose.position = at.to_array();
            pose.rotation = [turn.1, turn.0, turn.2].map(|angle| angle.to_degrees() as f32);
        }
        level.turn(0.0);
    }
    level.turn(7.0);
    level.settle(&mut builder);
    assert_eq!(
        builder.built(),
        built,
        "tiles built for a planet that moved"
    );
    let (after, _) = level.way(from, to, middle).expect("as before");
    assert!((after - length).abs() < 1e-3, "{after} for {length}");

    // A blocked area and a hole count as they do in the level.
    level.world.despawn_tree(crate_);
    let zone = level.object("zone", level.to_world(middle));
    let blocks = NavAreaComponent {
        size: [4.0; 3],
        blocks: true,
        ..NavAreaComponent::default()
    };
    let area = attach_value(&mut level.world, zone, blocks).unwrap();
    level.settle(&mut builder);
    let (_, near) = level.way(from, to, middle).expect("round the area");
    assert!(near > 1.9, "{near}");
    level.world.despawn(area);
    level.settle(&mut builder);
    let (length, _) = level.way(from, to, middle).expect("bare again");
    assert!((length - straight).abs() < 0.2, "{length} for {straight}");
    let dug = VoxelBrushEdit {
        center: middle.to_array(),
        radius: 3.0,
        shape: VoxelBrushShape::Sphere,
        op: VoxelBrushOp::Remove,
        material: 0,
        height: 0.0,
    };
    append_edits(&mut level.world, level.terrain, vec![dug]).unwrap();
    builder.update(&mut level.world);
    let limit = Duration::from_secs(60);
    assert!(wait_for_voxel_worlds(&mut level.world, limit));
    level.settle(&mut builder);
    let (_, near) = level.way(from, to, middle).expect("round the hole");
    assert!(near > 2.9, "{near}");
}

#[test]
fn people_walk_round_a_planet_that_goes_and_turns_past_each_other() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let mut people = Vec::new();
    for n in 0..6 {
        let ends = [-8.0, 8.0].map(|past| spot(past, (f64::from(n) - 2.5) * 1.2));
        for (side, [from, to]) in [[ends[0], ends[1]], [ends[1], ends[0]]]
            .into_iter()
            .enumerate()
        {
            let (npc, agent) = level.npc(&format!("{side}{n}"), from);
            let goal = Goal::Point(level.to_world(to));
            agent::move_to(&mut level.world, agent, goal).unwrap();
            people.push((npc, agent, to));
        }
    }
    let mut play = Play::new();
    let limit = Instant::now() + Duration::from_secs(90);
    let (mut seconds, mut closest) = (0.0, f64::INFINITY);
    let mut before: Vec<DVec3> = people.iter().map(|p| level.on_planet(p.0)).collect();
    // They stay with it when they are there, too.
    let mut still = 0;
    while still < 60 {
        assert!(Instant::now() < limit, "they never arrived");
        let began = Instant::now();
        level.turn(seconds);
        play.frame(&mut level);
        seconds += f64::from(FRAME);
        let done = |agent| agent::status(&level.world, agent) != Status::Moving;
        still += usize::from(people.iter().all(|&(_, agent, _)| done(agent)));
        for (who, &(npc, ..)) in people.iter().enumerate() {
            let on = level.on_planet(npc);
            let step = on.distance(std::mem::replace(&mut before[who], on));
            let most = 1.6 * f64::from(FRAME) * 1.1 + 0.02;
            assert!(step <= most, "{who} went {step} m in a frame");
            assert!((on.length() - RADIUS).abs() < 0.4, "{who} is at {on}");
            let ((_, turn), (_, planet)) = (level.placed(npc), level.placed(level.planet));
            let up = (turn * DVec3::Y).dot(planet * on.normalize());
            assert!(up > 0.9999 || seconds < 1.0, "{who} leans: {up}");
        }
        for (who, at) in before.iter().enumerate() {
            let others = before[who + 1..].iter().map(|other| other.distance(*at));
            closest = closest.min(others.fold(f64::INFINITY, f64::min));
        }
        std::thread::sleep(Duration::from_millis(8).saturating_sub(began.elapsed()));
    }
    println!("there after {seconds:.1} s, never nearer than {closest:.2} m");
    assert!(closest > 0.45, "{closest}");
    for (who, &(npc, agent, to)) in people.iter().enumerate() {
        assert_eq!(agent::status(&level.world, agent), Status::Arrived, "{who}");
        let off = level.on_planet(npc).distance(to);
        assert!(off < 2.5, "{who} is {off} m off");
    }
}

#[test]
fn those_who_fly_go_round_a_planet_that_goes_and_turns() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let mut birds = Vec::new();
    for n in 0..4 {
        // Through where the other side comes from, over an edge of the maps.
        let ends = [-60.0, 60.0].map(|past| {
            let along = (f64::from(n) - 1.5) * 3.0;
            let out = spot(past, along);
            out + out.normalize() * 2.0
        });
        for (side, [from, to]) in [[ends[0], ends[1]], [ends[1], ends[0]]]
            .into_iter()
            .enumerate()
        {
            let bird = level.object(&format!("{side}{n}"), level.to_world(from));
            let flies = NavAgentComponent {
                movement: Movement::Flying,
                walk_speed: 8.0,
                ..NavAgentComponent::default()
            };
            let agent = attach_value(&mut level.world, bird, flies).unwrap();
            let goal = Goal::Point(level.to_world(to));
            agent::move_to(&mut level.world, agent, goal).unwrap();
            birds.push((bird, agent, to));
        }
    }
    let mut play = Play::new();
    let limit = Instant::now() + Duration::from_secs(90);
    let (mut seconds, mut closest) = (0.0, f64::INFINITY);
    let mut before: Vec<DVec3> = birds.iter().map(|bird| level.on_planet(bird.0)).collect();
    // They stay with it when they are there, too.
    let mut still = 0;
    while still < 60 {
        assert!(Instant::now() < limit, "they never arrived");
        let began = Instant::now();
        level.turn(seconds);
        play.frame(&mut level);
        seconds += f64::from(FRAME);
        let done = |agent| agent::status(&level.world, agent) != Status::Moving;
        still += usize::from(birds.iter().all(|&(_, agent, _)| done(agent)));
        for (who, &(bird, ..)) in birds.iter().enumerate() {
            let on = level.on_planet(bird);
            let step = on.distance(std::mem::replace(&mut before[who], on));
            assert!(step <= 8.0 * f64::from(FRAME) * 1.6, "{who} went {step} m");
            assert!(on.length() > RADIUS - 0.4, "{who} is in the ground at {on}");
            let ((_, turn), (_, planet)) = (level.placed(bird), level.placed(level.planet));
            let up = (turn * DVec3::Y).dot(planet * on.normalize());
            assert!(up > 0.86 || seconds < 1.0, "{who} leans: {up}");
        }
        for (who, at) in before.iter().enumerate() {
            let others = before[who + 1..].iter().map(|other| other.distance(*at));
            closest = closest.min(others.fold(f64::INFINITY, f64::min));
        }
        std::thread::sleep(Duration::from_millis(8).saturating_sub(began.elapsed()));
    }
    println!("there after {seconds:.1} s, never nearer than {closest:.2} m");
    assert!(closest > 1.5, "{closest}");
    for (who, &(bird, agent, to)) in birds.iter().enumerate() {
        assert_eq!(agent::status(&level.world, agent), Status::Arrived, "{who}");
        let off = level.on_planet(bird).distance(to);
        assert!(off < 1.75, "{who} is {off} m off");
    }
}

#[test]
fn what_comes_to_a_planet_while_it_is_played_is_flown_round() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let mut play = Play::new();
    let up = |out: DVec3| out + out.normalize() * 1.0;
    let (from, to, middle) = (up(spot(-15.0, 0.0)), up(spot(15.0, 0.0)), spot(0.0, 0.0));
    let bird = level.object("bird", level.to_world(from));
    let flies = NavAgentComponent {
        movement: Movement::Flying,
        walk_speed: 6.0,
        ..NavAgentComponent::default()
    };
    let agent = attach_value(&mut level.world, bird, flies).unwrap();
    let limit = Instant::now() + Duration::from_secs(60);
    let fly = |level: &mut Level, play: &mut Play, to: DVec3| {
        let goal = Goal::Point(level.to_world(to));
        agent::move_to(&mut level.world, agent, goal).unwrap();
        let mut nearest = f64::INFINITY;
        while agent::status(&level.world, agent) == Status::Moving {
            assert!(
                Instant::now() < limit,
                "it never arrived, or never flew round"
            );
            play.frame(level);
            nearest = nearest.min(level.on_planet(bird).distance(middle));
            std::thread::sleep(Duration::from_millis(8));
        }
        assert_eq!(agent::status(&level.world, agent), Status::Arrived);
        nearest
    };
    let bare = fly(&mut level, &mut play, to);
    assert!(bare < 1.5, "{bare}");

    // A box 6 m a side, upright there.
    let out = level.to_world(middle) - level.to_world(DVec3::ZERO);
    let turn = DQuat::from_rotation_arc(DVec3::Y, out.normalize()).to_euler(EulerRot::YXZ);
    let turn = [turn.1, turn.0, turn.2].map(|angle| angle.to_degrees() as f32);
    let tower = level.object("tower", level.to_world(middle));
    { level.world.get_mut::<Transform>(tower).unwrap() }
        .get_mut()
        .rotation = turn;
    let class = "ColliderComponent";
    let collider = NewInstance::new(class);
    let default = ComponentPayload::Default;
    place_component(&mut level.world, tower, collider, default).unwrap();
    let size = serde_json::json!([3.0, 3.0, 3.0]);
    set_component_property(&mut level.world, tower, class, 0, "half_extents", size).unwrap();
    // It is read a moment after it came, later where the machine is busy: until
    // then the bird flies through.
    let nearest = [from, to].into_iter().cycle().find_map(|end| {
        let nearest = fly(&mut level, &mut play, end);
        (nearest >= 3.0).then_some(nearest)
    });
    let round = nearest.expect("they never end");
    assert!(round < 5.5, "{round}");
}

#[test]
fn a_guard_on_the_side_of_a_planet_sees_who_is_before_it() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let mut play = Play::new();
    let out = DVec3::new(0.2, -0.3, 1.0).normalize();
    let ahead = out.any_orthonormal_vector();
    let place = |along: f64| (out * RADIUS + ahead * along).normalize();
    let (guard, agent) = level.npc("guard", place(0.0));
    let team = |team: &str| NoticeableComponent {
        team: team.into(),
        ..NoticeableComponent::default()
    };
    attach_value(&mut level.world, guard, team("Guards")).unwrap();
    attach_value(&mut level.world, guard, SensesComponent::default()).unwrap();
    // It walks a little, so that it looks where it goes.
    let goal = Goal::Point(level.to_world(place(3.0) * RADIUS));
    agent::move_to(&mut level.world, agent, goal).unwrap();
    let mut thieves = Vec::new();
    for (name, along) in [("before", 10.0), ("behind", -8.0)] {
        let thief = level.object(name, level.to_world(place(along) * RADIUS));
        attach_value(&mut level.world, thief, team("Thieves")).unwrap();
        thieves.push(thief);
    }
    let limit = Instant::now() + Duration::from_secs(60);
    while agent::status(&level.world, agent) == Status::Moving {
        assert!(Instant::now() < limit, "it never arrived");
        play.frame(&mut level);
        std::thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(agent::status(&level.world, agent), Status::Arrived);
    // Where a game runs its scripts.
    for _ in 0..30 {
        senses::look(&level.world, FRAME);
        senses::notice(&mut level.world);
    }
    let seen = senses::known(&level.world, guard).seen;
    let seen: Vec<Entity> = seen.into_iter().map(|(who, ..)| who).collect();
    assert_eq!(seen, [thieves[0]]);
}

/// Ground comes as it walks: no more than a part of its way is there at once.
#[test]
fn a_far_place_is_reached_over_ground_that_comes_on_the_way() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let mut play = Play::new();
    let (from, to) = (spot(-650.0, 0.0), spot(650.0, 100.0));
    let far = from.angle_between(to) * RADIUS;
    assert!(far > 1050.0, "{far} m are covered from the start");
    let (cart, agent) = level.npc("cart", from);
    // Slow enough that a software renderer's machine builds the ground ahead of it.
    level
        .world
        .get_mut::<NavAgentComponent>(agent)
        .unwrap()
        .walk_speed = 10.0;
    let goal = Goal::Point(level.to_world(to));
    agent::move_to(&mut level.world, agent, goal).unwrap();
    let limit = Instant::now() + Duration::from_secs(240);
    let (mut frames, mut went, mut before) = (0, 0.0, level.on_planet(cart));
    while agent::status(&level.world, agent) == Status::Moving {
        assert!(Instant::now() < limit, "{went:.0} of {far:.0} m");
        play.frame(&mut level);
        frames += 1;
        let on = level.on_planet(cart);
        went += on.distance(std::mem::replace(&mut before, on));
        // The ground is built beside this loop, which gets a game frame's time.
        std::thread::sleep(Duration::from_millis(16));
    }
    println!("{went:.0} for {far:.0} m in {frames} frames");
    assert_eq!(agent::status(&level.world, agent), Status::Arrived);
    assert!(before.distance(to) < 1.0, "{before} for {to}");
    // It goes round ground that is not there yet, when the machine is busy.
    assert!(went < far * 1.1, "{went} for {far}");
}

/// A river 27 m wide lies across the way on a planet that goes and turns:
/// people walk down the bank, swim, and walk up the other.
#[test]
fn people_swim_a_river_on_a_planet_that_goes_and_turns() {
    let _session = session();
    budget::take_the_time_it_needs();
    let mut level = Level::new();
    let bed = (-6..=6).map(|n| VoxelBrushEdit {
        // It is 3 m deep, and its banks are as steep as 24°.
        center: (spot(0.0, f64::from(n) * 10.0).normalize() * (RADIUS + 30.0)).to_array(),
        radius: 33.0,
        shape: VoxelBrushShape::Sphere,
        op: VoxelBrushOp::Remove,
        material: 0,
        height: 0.0,
    });
    append_edits(&mut level.world, level.terrain, bed.collect()).unwrap();
    const SEA: f64 = -0.3;
    let sea = serde_json::json!({
        "bounded": false, "surface_height_offset": SEA, "wave_amplitude": 0.0,
    });
    let new = NewInstance::new("WaterVolumeComponent");
    place_component(
        &mut level.world,
        level.planet,
        new,
        ComponentPayload::Json(sea),
    )
    .unwrap();
    let limit = Duration::from_secs(60);
    assert!(wait_for_voxel_worlds(&mut level.world, limit));
    let mut people = Vec::new();
    for n in 0..4 {
        let along = f64::from(n) * 1.5 - 2.25;
        let ends = [-20.0, 20.0].map(|past| spot(past, along));
        let from = ends[usize::from(n % 2 == 1)];
        let to = ends[usize::from(n % 2 == 0)];
        let npc = level.object(&format!("npc{n}"), level.to_world(from));
        let swims = NavAgentComponent {
            walk_speed: 3.0,
            swim_speed: 2.0,
            ..NavAgentComponent::default()
        };
        let agent = attach_value(&mut level.world, npc, swims).unwrap();
        let goal = Goal::Point(level.to_world(to));
        agent::move_to(&mut level.world, agent, goal).unwrap();
        people.push((npc, agent, to));
    }
    let mut play = Play::new();
    let limit = Instant::now() + Duration::from_secs(120);
    let (mut seconds, mut swum) = (0.0, [0; 4]);
    while { people.iter() }.any(|one| agent::status(&level.world, one.1) == Status::Moving) {
        assert!(Instant::now() < limit, "they never arrived");
        let began = Instant::now();
        level.turn(seconds);
        play.frame(&mut level);
        seconds += f64::from(FRAME);
        for (who, one) in people.iter().enumerate() {
            let high = level.on_planet(one.0).length() - RADIUS;
            // Its feet are 0.7 of its height under the surface, or on ground
            // that is higher.
            let floats = SEA - 0.7 * 1.8;
            assert!(high > floats - 0.25, "{who} is {high} m up");
            if agent::swims(&level.world, one.1) {
                swum[who] += 1;
                assert!(high < floats + 0.5, "{who} is {high} m up");
            }
        }
        std::thread::sleep(Duration::from_millis(8).saturating_sub(began.elapsed()));
    }
    for (who, &(npc, agent, to)) in people.iter().enumerate() {
        let at = level.on_planet(npc);
        let status = agent::status(&level.world, agent);
        assert_eq!(status, Status::Arrived, "{who} at {at}");
        assert!(at.normalize().angle_between(to.normalize()) * RADIUS < 2.5);
        assert!(swum[who] > 200, "{who} swam {} frames", swum[who]);
    }
}

/// What reads the water off the game's thread, as the navmesh's builder does,
/// has it with the planet where it was when it asked: not where it is by now.
#[test]
fn water_asked_for_stays_where_the_planet_was() {
    let _session = session();
    let mut level = Level::new();
    let sea = serde_json::json!({
        "bounded": false, "surface_height_offset": -0.3, "wave_amplitude": 0.0,
    });
    let new = NewInstance::new("WaterVolumeComponent");
    place_component(
        &mut level.world,
        level.planet,
        new,
        ComponentPayload::Json(sea),
    )
    .unwrap();
    let mut play = Play::new();
    // Two metres under the sea, on the planet.
    let under = spot(0.0, 0.0) * ((RADIUS - 2.3) / RADIUS);
    let limit = Instant::now() + Duration::from_secs(60);
    let (liquids, then, depth) = loop {
        assert!(Instant::now() < limit, "there is no sea");
        play.frame(&mut level);
        let (liquids, then) = (Liquids::of(&level.world), level.to_world(under));
        if let Some(wet) = liquids.at(then).filter(|_| !liquids.live.is_empty()) {
            break (liquids, then, wet.depth);
        }
        std::thread::sleep(Duration::from_millis(8));
    };
    assert!((depth - 2.0).abs() < 0.2, "{depth} m under");

    for seconds in 1..=3 {
        level.turn(f64::from(seconds));
        play.frame(&mut level);
    }
    let old = liquids.at(then).expect("still in it").depth;
    assert!((old - depth).abs() < 0.01, "{old} for {depth}");
    let now = Liquids::of(&level.world).at(level.to_world(under));
    let now = now.expect("the sea went with its planet").depth;
    assert!((now - depth).abs() < 0.01, "{now} for {depth}");
}

const BALL: f64 = 40.0;

/// A ball that is no terrain and pulls.
fn ball(world: &World, wells: &mut Vec<pulsar_gravity::Well>) {
    wells.extend(world.entity_for("test.ball").and_then(|object| {
        let at = world.get::<Transform>(object)?.load();
        Some(pulsar_gravity::Well {
            object,
            centre: at.position.into(),
            radius: BALL,
            pull: 9.81,
            reach: BALL * 3.0,
        })
    }));
}

pulsar_plugins::inventory::submit! {
    pulsar_gravity::GravityRegistration {
        origin: "engine",
        name: "test.ball",
        wells: ball,
    }
}

/// A character walks by itself: it is told which way in the world.
#[test]
fn a_character_is_led_round_a_ball() {
    let _session = session();
    // An unoptimized build gets too little done in a frame's share.
    budget::take_the_time_it_needs();
    let mut world = World::new();
    world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
    let mut object = |name: &str, position: DVec3| {
        let named = SpawnObject::new(name).with_id(name);
        let object = world.spawn_object(named).unwrap();
        { world.get_mut::<Transform>(object).unwrap() }
            .get_mut()
            .position = position.to_array();
        object
    };
    let middle = DVec3::new(20.0, 500.0, -60.0);
    let way = |angle: f64| DVec3::new(angle.sin(), angle.cos(), 0.3).normalize();
    let planet = object("test.ball", middle);
    let home = object("navmesh", DVec3::ZERO);
    let hero = object("hero", middle + way(0.4) * (BALL + 1.0));
    let place = |world: &mut World, on: Entity, class: &str| {
        place_component(
            world,
            on,
            NewInstance::new(class),
            ComponentPayload::Default,
        )
        .unwrap()
    };
    place(&mut world, planet, "ColliderComponent");
    for (name, value) in [
        ("shape", serde_json::json!("Sphere")),
        ("radius", serde_json::json!(BALL)),
    ] {
        set_component_property(&mut world, planet, "ColliderComponent", 0, name, value).unwrap();
    }
    attach_value(&mut world, home, NavmeshComponent::of_level()).unwrap();
    place(&mut world, hero, "CharacterComponent");
    let agent = attach_value(&mut world, hero, NavAgentComponent::default()).unwrap();
    // A third of the way round, to its underside.
    let to = middle + way(2.5) * BALL;
    agent::move_to(&mut world, agent, Goal::Point(to)).unwrap();
    let (hub, mut state) = (EventHub::new(), ComponentRuntimeState::default());
    let limit = Instant::now() + Duration::from_secs(120);
    let mut frames = 0;
    while agent::status(&world, agent) == Status::Moving || frames < 60 {
        assert!(Instant::now() < limit, "it never arrived");
        build::play(&mut world);
        tick_live_components(&mut world, &hub, FRAME, 1, &mut state);
        hub.flush(FlushPoint::AfterSystems);
        frames += 1;
        let pose = world.get::<Transform>(hero).unwrap().load();
        let away = DVec3::from_array(pose.position) - middle;
        let height = away.length() - BALL;
        assert!(
            (-0.3..1.5).contains(&height),
            "{height} m up after {frames}"
        );
        let [x, y, z] = { pose.rotation }.map(|degrees| f64::from(degrees).to_radians());
        let up = DQuat::from_euler(EulerRot::YXZ, y, x, z) * DVec3::Y;
        assert!(
            up.dot(away.normalize()) > 0.99 || frames < 60,
            "leans after {frames}: {up}"
        );
        // Physics runs beside this loop and gets the time a frame takes in a game;
        // one that lags behind looks like something in the way.
        std::thread::sleep(Duration::from_millis(16));
    }
    assert_eq!(agent::status(&world, agent), Status::Arrived);
    let end = DVec3::from_array(world.get::<Transform>(hero).unwrap().load().position);
    println!("there after {frames} frames, {:.2} m off", end.distance(to));
    assert!(end.distance(to) < 1.7, "{end} for {to}");
}
