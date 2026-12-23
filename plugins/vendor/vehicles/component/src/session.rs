//! The vehicles of a session, on the game's thread: a [`Fleet`] in the
//! session's scope.
//!
//! Every frame, before physics takes its steps, [`drive`] looks at each
//! vehicle: its files when they are ready or changed, what its last step
//! showed, and what is asked of it now. A vehicle that rests is a comparison.
//!
//! Until its files are read a vehicle's body is switched off, or it would fall
//! through the ground for want of wheels.

use std::collections::HashSet;
use std::sync::Arc;

use glam::{DQuat, DVec3, EulerRot, Vec3};
use physics_api::drive::BodyDriverHere;
use pulsar_events::EventHub;
use pulsar_scene_model::attachments::{self, ComponentInstanceId, NewInstance};
use pulsar_scene_model::hierarchy_transform::{world_transform_of, write_transforms};
use pulsar_scene_model::world_ext::SceneWorldExt;
use pulsar_scene_model::{Name, TransformValue};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_component_lifecycle::{ActorCx, ActorTable, ViewPose};
use pulsar_world_registry::{
    ComponentPayload, SessionScope, SystemContext, attach_component, get_component_property,
    set_component_property,
};
use serde_json::{Value, json};
use vehicles_assets::resolved::{BodyShape, BodyShapeKind, ResolvedVehicle};
use vehicles_sim::engine::to_rpm;
use vehicles_sim::{Readout, Vehicle, VehicleState};

use crate::component::{BODY_CLASS_NAME, SimulationDetail, VehicleComponent};
use crate::driver::{Driven, Link, VehicleDriver};
use crate::events::{self, Happening};
use crate::files::{self, Loaded, Order};
use crate::input::Player;
use crate::problems::Problems;
use crate::settings::{self, Settings};
use crate::wheels::{self, Show};
use crate::wish::Wish;

pub(crate) const MESH: &str = "StaticMeshComponent";
pub(crate) const COLLIDER: &str = "ColliderComponent";

/// On the component of a vehicle that drives: what it was made of.
struct Made(Arc<Loaded>);

struct Car {
    instance: Entity,
    object: Entity,
    /// What people call the object.
    name: String,
    player: Player,
    order: Order,
    /// Of the files, as last asked for.
    revision: u64,
    /// The files asked for are not here yet.
    waiting: bool,
    running: Option<Running>,
}

struct Running {
    loaded: Arc<Loaded>,
    link: Arc<Link>,
    show: Show,
    asked: Wish,
    /// Of the driver, as last looked at.
    steps: u64,
}

/// Every vehicle of a session.
pub struct Fleet {
    driver: Arc<VehicleDriver>,
    /// The vehicle whose component carries the driver for physics to find.
    home: Option<Entity>,
    cars: Vec<Car>,
    problems: Problems,
    moves: Vec<(Entity, TransformValue)>,
    happened: Vec<Happening>,
}

impl Fleet {
    fn new(hub: &EventHub) -> Self {
        events::register(hub);
        let mut problems = Problems::default();
        problems.clear();
        Self {
            driver: Arc::default(),
            home: None,
            cars: Vec::new(),
            problems,
            moves: Vec::new(),
            happened: Vec::new(),
        }
    }
}

/// The vehicle's lifecycle: it joins and leaves its session's [`Fleet`]. It has
/// no tick, so a vehicle costs its class nothing.
pub fn actor() -> ActorTable {
    ActorTable {
        component_type: pulsar_scenedb::component_id::<VehicleComponent>,
        type_name: std::any::type_name::<VehicleComponent>(),
        instances: |world, out| {
            out.extend(world.query::<&VehicleComponent>().map(|(entity, _)| entity));
        },
        is_instance: |world, entity| world.get::<VehicleComponent>(entity).is_some(),
        construct: None,
        begin_play: Some(begin_play),
        tick: None,
        end_play: None,
        end_play_world: Some(end_play),
        handler_events: &[],
        event: None,
    }
}

fn begin_play(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
    let (hub, object) = (cx.events, cx.entity);
    let name = match world.get::<Name>(object) {
        Some(name) if !name.0.is_empty() => name.0.clone(),
        _ => world.stable_id_of(object).unwrap_or("a vehicle").to_owned(),
    };
    let fleet = cx.session.get_or_insert_with(|| Fleet::new(hub));
    fleet.cars.retain(|car| car.instance != instance);
    let car = Car {
        instance,
        object,
        name,
        player: Player::new(hub, object),
        order: Order::default(),
        revision: 0,
        waiting: true,
        running: None,
    };
    let at = fleet
        .cars
        .partition_point(|car| car.instance.bits() < instance.bits());
    fleet.cars.insert(at, car);
}

fn end_play(world: &mut World, cx: &mut ActorCx<'_>) {
    let (object, instance) = (cx.entity, cx.instance);
    let Some(fleet) = cx.session.resource_mut::<Fleet>() else {
        return;
    };
    let is_it = |car: &Car| match instance {
        Some(instance) => car.instance == instance,
        None => car.object == object,
    };
    let Some(at) = fleet.cars.iter().position(is_it) else {
        return;
    };
    let car = fleet.cars.remove(at);
    if let Some(running) = &car.running {
        fleet.driver.leave(running.link.clone());
        running.show.end(world);
        // Switched on again it goes on as it was.
        if let Some(mut vehicle) = world.get_mut::<VehicleComponent>(car.instance) {
            vehicle.kept.saved.state = Some(running.link.state());
            vehicle.kept.live = None;
        }
        world.remove::<Made>(car.instance);
    }
    release(world, &car);
    if fleet.home == Some(car.instance) {
        world.remove::<BodyDriverHere>(car.instance);
        fleet.home = None;
    }
}

/// The level is left: its vehicles are gone already.
pub fn level_ended(_world: &mut World, scope: &mut SessionScope) {
    let empty = |fleet: &mut Fleet| fleet.cars.is_empty();
    if scope.resource_mut::<Fleet>().is_some_and(empty) {
        scope.remove_resource::<Fleet>();
    }
}

/// The system `pulsar.vehicles.drive`.
pub fn drive(ctx: &mut SystemContext<'_>) {
    let scope = ctx.runtime.scope_mut();
    let view = scope
        .resource::<ViewPose>()
        .map(|view| DVec3::from(view.position));
    // Out of the scope while the world and the events are used too.
    let Some(mut fleet) = scope.remove_resource::<Fleet>() else {
        return;
    };
    if !fleet.cars.is_empty() {
        profiling::profile_scope!("Vehicles::drive");
        fleet.frame(ctx.world, ctx.events, ctx.delta_seconds, view);
    }
    fleet.problems.publish();
    ctx.runtime.scope_mut().insert_resource(fleet);
}

impl Fleet {
    fn frame(&mut self, world: &mut World, hub: &EventHub, seconds: f32, view: Option<DVec3>) {
        let settings = Settings::read(engine_state::settings::global_config());
        self.driver.set(&settings);
        self.settle(world);
        let mut cars = std::mem::take(&mut self.cars);
        for car in &mut cars {
            self.sync(car, world, hub, seconds, view, &settings);
        }
        self.cars = cars;
        write_transforms(world, &self.moves);
        self.moves.clear();
    }

    /// Keep the driver where physics finds it: on a vehicle that lives.
    fn settle(&mut self, world: &mut World) {
        let there = |home: &Entity| world.get::<BodyDriverHere>(*home).is_some();
        if self.home.as_ref().is_some_and(there) {
            return;
        }
        let mut cars = self.cars.iter().map(|car| car.instance);
        self.home = cars.find(|car| world.is_alive(*car));
        if let Some(home) = self.home {
            world.insert(home, BodyDriverHere(self.driver.clone()));
        }
    }

    fn sync(
        &mut self,
        car: &mut Car,
        world: &mut World,
        hub: &EventHub,
        seconds: f32,
        view: Option<DVec3>,
        settings: &Settings,
    ) {
        if !car.player.is_quiet() {
            let vehicle = world.get_mut::<VehicleComponent>(car.instance);
            let reset = vehicle.is_some_and(|mut vehicle| car.player.drive(&mut vehicle));
            if reset && let Err(why) = crate::component::set_upright(world, car.instance) {
                tracing::warn!("vehicles: `{}` cannot be put upright: {why}", car.name);
            }
        }
        let Some(vehicle) = world.get::<VehicleComponent>(car.instance) else {
            return;
        };
        let wish = vehicle.wish();
        let simple = vehicle.simulation_detail == SimulationDetail::Simple;
        let rays = simple || settings.rays_only;
        let revision = files::revision();
        let same = car.order.vehicle == *vehicle.vehicle_asset
            && car.order.engine == *vehicle.engine_asset
            && car.order.wheel == *vehicle.wheel_asset
            && car.order.rays == rays;
        if !same {
            car.order = Order {
                vehicle: vehicle.vehicle_asset.to_string(),
                engine: vehicle.engine_asset.to_string(),
                wheel: vehicle.wheel_asset.to_string(),
                rays,
            };
        }
        if !same || revision != car.revision {
            (car.waiting, car.revision) = (true, revision);
        }
        if car.waiting {
            self.load(car, world);
        }
        if let Some(running) = &mut car.running {
            if running.asked != wish {
                running.asked = wish;
                running.link.ask(wish);
            }
            // Someone replaced the component by a copy of it.
            let vehicle = world.get::<VehicleComponent>(car.instance);
            if vehicle.is_some_and(|vehicle| vehicle.kept.live.is_none())
                && let Some(mut vehicle) = world.get_mut::<VehicleComponent>(car.instance)
            {
                vehicle.kept.live = Some(running.link.clone());
            }
            self.show(car, world, hub, seconds, view, settings);
        }
    }

    /// The files of `car` were asked for: use them once they are read.
    fn load(&mut self, car: &mut Car, world: &mut World) {
        if car.order.vehicle.trim().is_empty() {
            car.waiting = false;
            self.stop(car, world);
            self.problems.forget(&car.name);
            self.problems.no_file(&car.name);
            return;
        }
        let Some(outcome) = files::get(&car.order) else {
            if car.running.is_none() {
                hold(world, car);
            }
            return;
        };
        car.waiting = false;
        self.problems.forget(&car.name);
        match outcome {
            Ok(loaded) => self.start(car, world, loaded),
            // One that drives goes on as it did: its file is being edited.
            Err(why) => self.problems.file(&car.name, &car.order.vehicle, &why),
        }
        release(world, car);
    }

    fn stop(&mut self, car: &mut Car, world: &mut World) {
        if let Some(running) = car.running.take() {
            self.driver.leave(running.link.clone());
            running.show.end(world);
            if let Some(mut vehicle) = world.get_mut::<VehicleComponent>(car.instance) {
                vehicle.kept.live = None;
            }
            world.remove::<Made>(car.instance);
        }
        release(world, car);
    }

    /// Drive `car` as `loaded` says, from where it is: keeping its speed and
    /// gear when it already drives, or was saved driving.
    fn start(&mut self, car: &mut Car, world: &mut World, loaded: Arc<Loaded>) {
        for finding in &loaded.findings {
            self.problems
                .about(&car.name, &finding.at, &finding.what, &finding.fix);
        }
        let spec = loaded.vehicle.spec.clone();
        let mut simulated = match Vehicle::new(spec.clone()) {
            Ok(simulated) => simulated,
            Err(error) => {
                let why = error.to_string();
                self.problems.file(&car.name, &car.order.vehicle, &why);
                return;
            }
        };
        if instances_of(world, car.object, BODY_CLASS_NAME)
            .next()
            .is_none()
        {
            self.problems.no_component(&car.name, BODY_CLASS_NAME);
        }
        let Some(vehicle) = world.get::<VehicleComponent>(car.instance) else {
            return;
        };
        let (wish, mut saved) = (vehicle.wish(), vehicle.kept.saved.clone());
        let old = car.running.take();
        let state = old
            .as_ref()
            .map(|old| old.link.state())
            .or(saved.state.take());
        if !state.is_some_and(|state| simulated.restore(&state)) {
            let speed = forward_speed(world, car.object);
            simulated.restore(&VehicleState::rolling(&spec, speed));
        }

        balance(world, car.object, &loaded.vehicle);
        let same_shapes = old.as_ref().is_some_and(|old| {
            let was = &old.loaded.vehicle;
            was.shapes == loaded.vehicle.shapes && was.layer == loaded.vehicle.layer
        });
        if !same_shapes {
            shape(world, car.object, &loaded.vehicle, &mut saved.made);
        }
        if !loaded.vehicle.mesh.is_empty() {
            let mesh = instances_of(world, car.object, MESH).next();
            let own = mesh.and_then(|mesh| property(world, mesh, MESH, "mesh_asset"));
            let was = old.as_ref().map(|old| json!(old.loaded.vehicle.mesh));
            if own.is_some_and(|own| own == json!("") || Some(own) == was) {
                set(
                    world,
                    car.object,
                    MESH,
                    "mesh_asset",
                    json!(loaded.vehicle.mesh),
                );
            }
        }
        for part in std::iter::once(car.object).chain(world.descendants_of(Some(car.object))) {
            wheels::movable(world, part);
        }
        let mut show = Show::new(
            world,
            car.object,
            &car.name,
            &loaded.vehicle,
            &mut saved.rest,
            &mut self.problems,
        );

        let driven = Driven::new(car.object, simulated);
        let link = driven.link.clone();
        link.ask(wish);
        if let Some(old) = old {
            self.driver.leave(old.link);
            show.follow(old.show, world);
        }
        self.driver.join(driven);
        if let Some(mut vehicle) = world.get_mut::<VehicleComponent>(car.instance) {
            vehicle.kept.saved = saved;
            vehicle.kept.live = Some(link.clone());
        }
        world.insert(car.instance, Made(loaded.clone()));
        car.running = Some(Running {
            loaded,
            link,
            show,
            asked: wish,
            steps: 0,
        });
    }

    /// Show what the last steps of `car` did.
    fn show(
        &mut self,
        car: &mut Car,
        world: &mut World,
        hub: &EventHub,
        seconds: f32,
        view: Option<DVec3>,
        settings: &Settings,
    ) {
        let Some(running) = &mut car.running else {
            return;
        };
        let (steps, step, readout) = running
            .link
            .look(|shown| (shown.steps, shown.seconds, shown.readout));
        let new = steps - running.steps;
        if new > 0 {
            running.steps = steps;
            running.link.happened(&mut self.happened);
            for happening in self.happened.drain(..) {
                events::publish(hub, car.object, happening);
            }
            tell(world, car.instance, &readout);
        }
        if !running.show.advance(seconds, new, step) {
            return;
        }
        let far = view.is_some_and(|view| {
            let at = world_transform_of(world, car.object).map(|at| DVec3::from(at.position));
            at.is_some_and(|at| at.distance(view) > f64::from(settings.wheel_distance))
        });
        if !far {
            running.show.pose(
                world,
                &running.link,
                seconds,
                &car.name,
                &mut self.problems,
                &mut self.moves,
            );
        }
    }
}

/// Write the readouts on the component, if they differ.
fn tell(world: &mut World, instance: Entity, readout: &Readout) {
    let now = |vehicle: &VehicleComponent| {
        vehicle.speed == readout.speed
            && vehicle.forward_speed == readout.forward_speed
            && vehicle.rpm == to_rpm(readout.engine_speed)
            && vehicle.gear == i32::from(readout.gear)
            && vehicle.is_shifting == readout.shifting
            && vehicle.grounded_wheels == readout.grounded_wheels as i32
            && vehicle.longitudinal_g == readout.acceleration.x
            && vehicle.lateral_g == readout.acceleration.y
    };
    if world.get::<VehicleComponent>(instance).is_none_or(now) {
        return;
    }
    if let Some(mut vehicle) = world.get_mut::<VehicleComponent>(instance) {
        vehicle.speed = readout.speed;
        vehicle.forward_speed = readout.forward_speed;
        vehicle.rpm = to_rpm(readout.engine_speed);
        vehicle.gear = i32::from(readout.gear);
        vehicle.is_shifting = readout.shifting;
        vehicle.grounded_wheels = readout.grounded_wheels as i32;
        vehicle.longitudinal_g = readout.acceleration.x;
        vehicle.lateral_g = readout.acceleration.y;
    }
}

/// Switch the body of `car` off until its files are read.
fn hold(world: &mut World, car: &Car) {
    let Some(body) = instances_of(world, car.object, BODY_CLASS_NAME).next() else {
        return;
    };
    let on = property(world, body, BODY_CLASS_NAME, "enabled") == Some(json!(true));
    if !on {
        return;
    }
    if let Some(mut vehicle) = world.get_mut::<VehicleComponent>(car.instance) {
        vehicle.kept.saved.held = true;
    }
    set(world, car.object, BODY_CLASS_NAME, "enabled", json!(false));
}

fn release(world: &mut World, car: &Car) {
    let held = world.get::<VehicleComponent>(car.instance);
    if held.is_some_and(|vehicle| vehicle.kept.saved.held) {
        if let Some(mut vehicle) = world.get_mut::<VehicleComponent>(car.instance) {
            vehicle.kept.saved.held = false;
        }
        set(world, car.object, BODY_CLASS_NAME, "enabled", json!(true));
    }
}

fn forward_speed(world: &World, object: Entity) -> f32 {
    let body = instances_of(world, object, BODY_CLASS_NAME).next();
    let velocity = body.and_then(|body| property(world, body, BODY_CLASS_NAME, "linear_velocity"));
    let velocity = velocity.and_then(|velocity| serde_json::from_value::<[f32; 3]>(velocity).ok());
    let pose = world_transform_of(world, object);
    let ahead = pose.map_or(DVec3::NEG_Z, |pose| rotation(&pose) * DVec3::NEG_Z);
    velocity.map_or(0.0, |velocity| Vec3::from(velocity).dot(ahead.as_vec3()))
}

/// Weigh the body as the vehicle's file says.
fn balance(world: &mut World, object: Entity, vehicle: &ResolvedVehicle) {
    let body = &vehicle.spec.body;
    let center = body.center_of_mass.to_array();
    set(world, object, BODY_CLASS_NAME, "mass", json!(body.mass));
    set(
        world,
        object,
        BODY_CLASS_NAME,
        "custom_center_of_mass",
        json!(true),
    );
    set(
        world,
        object,
        BODY_CLASS_NAME,
        "center_of_mass",
        json!(center),
    );
    set(
        world,
        object,
        BODY_CLASS_NAME,
        "inertia",
        json!(body.inertia.to_array()),
    );
}

/// Give `object` the file's colliders, in place of those `made` earlier,
/// unless its author gave it some.
fn shape(
    world: &mut World,
    object: Entity,
    vehicle: &ResolvedVehicle,
    made: &mut Vec<ComponentInstanceId>,
) {
    for old in made.drain(..) {
        if let Some(old) = attachments::instance_by_id(world, old) {
            attachments::detach(world, old);
        }
    }
    let wheels: HashSet<Entity> = wheels::objects(world, object, vehicle)
        .into_iter()
        .collect();
    let below = world.descendants_of(Some(object)).into_iter();
    let mut parts = std::iter::once(object).chain(below.filter(|part| !wheels.contains(part)));
    let solid = |part: Entity| {
        instances_of(world, part, COLLIDER).any(|collider| attachments::is_enabled(world, collider))
    };
    if parts.any(solid) {
        return;
    }
    let layer = settings::layer(engine_state::settings::global_config(), &vehicle.layer);
    for shape in &vehicle.shapes {
        let spec = NewInstance::new(COLLIDER);
        let id = spec.id;
        let payload = ComponentPayload::Json(collider(shape, layer));
        match attach_component(world, object, spec, payload) {
            Ok(_) => made.push(id),
            Err(error) => tracing::warn!("vehicles: a body shape cannot be made: {error}"),
        }
    }
}

/// `shape` as physics' collider component holds it.
fn collider(shape: &BodyShape, layer: &str) -> Value {
    let mut data = match shape.kind {
        BodyShapeKind::Box { size } => {
            json!({ "shape": "Box", "half_extents": (size * 0.5).to_array() })
        }
        BodyShapeKind::Sphere { radius } => json!({ "shape": "Sphere", "radius": radius }),
        BodyShapeKind::Capsule { radius, height } => {
            json!({ "shape": "Capsule", "radius": radius, "height": height, "axis": "Y" })
        }
    };
    data["center"] = json!(shape.center.to_array());
    data["layer"] = json!(layer);
    let (y, x, z) = shape.rotation.to_euler(EulerRot::YXZ);
    if [x, y, z] != [0.0; 3] {
        data["rotation"] = json!([x, y, z].map(f32::to_degrees));
    }
    data
}

// ── Other plugins' components, by class name ────────────────────────────────

/// The instances of `class` on `object`.
pub(crate) fn instances_of<'a>(
    world: &'a World,
    object: Entity,
    class: &'a str,
) -> impl Iterator<Item = Entity> + 'a {
    let instances = attachments::instances(world, object).into_iter();
    instances.filter(move |instance| {
        attachments::meta(world, *instance).is_some_and(|meta| meta.class_name == class)
    })
}

pub(crate) fn property(world: &World, instance: Entity, class: &str, name: &str) -> Option<Value> {
    get_component_property(world, instance, class, 0, name).ok()
}

/// Write a property of the first `class` on `object`, if it differs.
pub(crate) fn set(world: &mut World, object: Entity, class: &str, name: &str, value: Value) {
    let Some(instance) = instances_of(world, object, class).next() else {
        return;
    };
    if property(world, instance, class, name).as_ref() == Some(&value) {
        return;
    }
    if let Err(error) = set_component_property(world, instance, class, 0, name, value) {
        tracing::warn!("vehicles: {class}.{name} cannot be set: {error}");
    }
}

pub(crate) fn rotation(pose: &TransformValue) -> DQuat {
    let [x, y, z] = pose.rotation.map(|angle| f64::from(angle).to_radians());
    DQuat::from_euler(EulerRot::YXZ, y, x, z)
}

/// Where the seat `name` is and where one gets out of it, in the vehicle's
/// axes.
pub(crate) fn seat(world: &World, instance: Entity, name: &str) -> Result<(Vec3, Vec3), String> {
    let made = world.get::<Made>(instance);
    let made = made.ok_or("the vehicle does not drive (yet)")?;
    let mut seats = made.0.vehicle.seats.iter();
    let seat = seats.find(|seat| seat.name == name);
    let seat = seat.ok_or_else(|| format!("the vehicle has no seat `{name}`"))?;
    Ok((seat.at, seat.exit))
}
