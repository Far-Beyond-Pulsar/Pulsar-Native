//! One step of a vehicle: who is asked what, and in which order.

use std::sync::Arc;

use glam::{Vec2, Vec3};

use crate::contact::{self, Contact};
use crate::coupling::Side;
use crate::spec::{SpecError, VehicleSpec, WheelSpec};
use crate::state::{
    solid, usable, BodyMotion, Controls, EngineMode, Probe, ProbeHit, Step, StepOutput,
    VehicleState, WheelImpulse, WheelReadout,
};
use crate::suspension::{self, Strut};
use crate::tire::{self, Patch, TireForce};
use crate::wheel::{self, Torques};
use crate::{aero, assist, brake, driveline, engine, gearbox, steer};

/// Slower than this, m/s and rad/s, a vehicle nobody drives counts as
/// standing.
const STILL: f32 = 0.05;

/// What [`crate::Readout::acceleration`] is a multiple of, m/s².
const ONE_G: f32 = 9.81;

/// A vehicle being simulated.
pub struct Vehicle {
    spec: Arc<VehicleSpec>,
    state: VehicleState,
    probes: Vec<Probe>,
    output: StepOutput,
    wheels: Vec<Working>,
    /// By wheel, for the functions that take them all at once.
    contacts: Vec<Option<Contact>>,
    struts: Vec<Strut>,
    tires: Vec<TireForce>,
    sides: Vec<Side>,
    drive_torques: Vec<f32>,
    driveline: driveline::Scratch,
}

/// One wheel during a step.
#[derive(Clone, Copy, Default)]
struct Working {
    steer: f32,
    /// `None` in the air.
    patch: Option<Patch>,
    /// The most its brake holds, before ABS, N m.
    brake: f32,
    /// What turned it last, for the readout.
    torques: Torques,
    /// The tire's force summed over the parts of the step.
    force: Vec2,
}

impl Vehicle {
    /// At rest, its engine off. Every step after this allocates nothing.
    pub fn new(spec: Arc<VehicleSpec>) -> Result<Self, SpecError> {
        spec.check()?;
        let count = spec.wheels.len();
        Ok(Self {
            state: VehicleState::at_rest(&spec),
            probes: Vec::with_capacity(count),
            output: StepOutput {
                wheels: vec![WheelImpulse::default(); count],
                readouts: vec![WheelReadout::default(); count],
                ..StepOutput::default()
            },
            wheels: vec![Working::default(); count],
            contacts: vec![None; count],
            struts: vec![Strut::default(); count],
            tires: vec![TireForce::default(); count],
            sides: spec
                .wheels
                .iter()
                .map(|wheel| Side {
                    speed: 0.0,
                    inertia: wheel.inertia,
                    torque: 0.0,
                })
                .collect(),
            drive_torques: vec![0.0; count],
            driveline: driveline::Scratch::new(&spec),
            spec,
        })
    }

    pub fn spec(&self) -> &Arc<VehicleSpec> {
        &self.spec
    }

    /// Everything the next step goes by, besides what it is told.
    pub fn state(&self) -> &VehicleState {
        &self.state
    }

    /// Go on from `state`. False, and nothing changed, when it cannot be this
    /// vehicle's ([`VehicleState::fits`]).
    pub fn restore(&mut self, state: &VehicleState) -> bool {
        let fits = state.fits(&self.spec);
        if fits {
            self.state.copy_from(state);
        }
        fits
    }

    /// What the last step said.
    pub fn output(&self) -> &StepOutput {
        &self.output
    }

    /// Where to look for the ground of each wheel, for the next
    /// [`step`](Self::step).
    pub fn probes(&mut self, body: &BodyMotion) -> &[Probe] {
        let (spec, state) = (&self.spec, &self.state);
        self.probes.clear();
        self.probes
            .extend(spec.wheels.iter().enumerate().map(|(index, wheel)| {
                let steer = steer::wheel_angle(spec, index, state.steer);
                contact::probe(wheel, spec.body.center_of_mass, body, steer)
            }));
        &self.probes
    }

    /// One step. `hits` are the answers to [`probes`](Self::probes), by wheel;
    /// a missing one is a wheel in the air. The body itself is held still:
    /// whoever simulates it applies the impulses.
    pub fn step(
        &mut self,
        step: &Step,
        body: &BodyMotion,
        controls: &Controls,
        hits: &[Option<ProbeHit>],
    ) -> &StepOutput {
        self.output.wheels.fill(WheelImpulse::default());
        self.output.air = Default::default();
        if !usable(body, step) {
            return &self.output;
        }
        let controls = controls.tidy();
        let spec = self.spec.clone();
        self.state.steer = steer::advance(
            &spec.steering,
            controls.steer,
            body,
            self.state.steer,
            step.seconds,
        );
        self.stand(&spec, step, body, hits);
        let driven = self.roll(&spec, step, body, &controls);
        self.output.air = aero::impulse(&spec.aero, spec.body.center_of_mass, body, step.seconds);
        self.publish(&spec, step, body, &controls, driven);
        &self.output
    }

    /// Contacts and springs.
    fn stand(
        &mut self,
        spec: &VehicleSpec,
        step: &Step,
        body: &BodyMotion,
        hits: &[Option<ProbeHit>],
    ) {
        for (index, wheel) in spec.wheels.iter().enumerate() {
            let steer = steer::wheel_angle(spec, index, self.state.steer);
            self.wheels[index].steer = steer;
            self.contacts[index] = solid(hits.get(index).copied().flatten())
                .and_then(|hit| contact::resolve(wheel, body, &hit, steer));
        }
        suspension::solve(spec, body, step, &self.contacts, &mut self.struts);
        for (index, wheel) in spec.wheels.iter().enumerate() {
            let state = &mut self.state.wheels[index];
            let contact = self.contacts[index].as_ref();
            state.compression = match contact {
                Some(contact) => contact.compression,
                None => suspension::fall(&wheel.suspension, state.compression, step.seconds),
            };
            if contact.is_none() {
                state.stretch = Vec2::ZERO;
            }
            self.wheels[index].patch = contact.map(|contact| {
                let velocity = body.velocity_at(contact.point) - contact.ground_velocity;
                let along =
                    |of: &dyn Fn(Vec3) -> f32| Vec2::new(of(contact.forward), of(contact.right));
                Patch {
                    load: self.struts[index].load,
                    surface: contact.surface,
                    velocity: along(&|way| velocity.dot(way)),
                    inverse_mass: along(&|way| body.inverse_mass_at(contact.point, way)),
                    seconds: step.seconds,
                }
            });
        }
    }

    /// Driveline, brakes, tires and wheel speeds, in parts of a step.
    fn roll(
        &mut self,
        spec: &VehicleSpec,
        step: &Step,
        body: &BodyMotion,
        controls: &Controls,
    ) -> driveline::Driven {
        let forward_speed = body.forward_speed();
        if let Some(drive) = &spec.drive {
            engine::switch(&drive.engine, controls.engine_on, &mut self.state.engine);
            let driving = self.driving(spec, step, body, controls.throttle);
            gearbox::advance(
                drive,
                controls,
                &driving,
                step.seconds,
                &mut self.state.gear,
            );
        }
        let hold = spec.assists.auto_hold && assist::holds(controls, body);
        for (working, wheel) in self.wheels.iter_mut().zip(&spec.wheels) {
            working.brake = brake::torque(&spec.axles[wheel.axle], controls, hold);
            working.force = Vec2::ZERO;
        }

        let mut driven = driveline::Driven::default();
        let (parts, seconds) = step.inner();
        for _ in 0..parts {
            // The tires as the wheels turn now; then what turns the wheels.
            for (index, wheel) in spec.wheels.iter().enumerate() {
                let state = &mut self.state.wheels[index];
                let patch = self.wheels[index].patch.as_ref();
                self.tires[index] = patch.map_or_else(TireForce::default, |patch| {
                    let tread = state.speed * wheel.radius;
                    tire::advance(&wheel.tire, patch, tread, seconds, &mut state.stretch)
                });
            }
            if let Some(drive) = &spec.drive {
                let left = if spec.assists.traction_control {
                    assist::traction(spec, &self.tires)
                } else {
                    1.0
                };
                for (index, wheel) in spec.wheels.iter().enumerate() {
                    let side = &mut self.sides[index];
                    side.speed = self.state.wheels[index].speed;
                    side.inertia = effective_inertia(wheel, &self.tires[index], seconds);
                    side.torque = -self.tires[index].force.x * wheel.radius;
                }
                driven = driveline::advance(
                    &driveline::Drive {
                        spec,
                        drive,
                        throttle: controls.throttle * left,
                        gear: &self.state.gear,
                        wheels: &self.sides,
                        seconds,
                    },
                    &mut self.state.engine,
                    &mut self.driveline,
                    &mut self.drive_torques,
                );
            }
            for (index, wheel) in spec.wheels.iter().enumerate() {
                let working = &mut self.wheels[index];
                let state = &mut self.state.wheels[index];
                let tire = &self.tires[index];
                let rolling = working.patch.as_ref().map_or(0.0, |patch| {
                    let (speed, radius) = (patch.velocity.x.abs(), wheel.radius);
                    tire::rolling_torque(&wheel.tire, patch.surface, patch.load, speed, radius)
                });
                state.released = if spec.assists.abs {
                    let (peak, released) = (wheel.tire.peak_slip, state.released);
                    assist::abs(peak, tire, forward_speed, released, seconds)
                } else {
                    0.0
                };
                working.torques = Torques {
                    drive: self.drive_torques[index],
                    brake: working.brake * (1.0 - state.released),
                    rolling,
                };
                state.speed = wheel::spin(wheel, state.speed, working.torques, tire, seconds);
                state.turn(seconds);
                working.force += tire.force;
            }
        }
        for working in &mut self.wheels {
            working.force /= parts as f32;
        }
        driven
    }

    fn driving(
        &self,
        spec: &VehicleSpec,
        step: &Step,
        body: &BodyMotion,
        throttle: f32,
    ) -> gearbox::Driving {
        let forward_speed = body.forward_speed();
        let mut driving = gearbox::Driving {
            engine_speed: self.state.engine.speed,
            forward_speed,
            grade: step.gravity.dot(body.rotation * Vec3::NEG_Z),
            ..Default::default()
        };
        // From the state alone, so a restored vehicle shifts as the one it was
        // saved from, and no bump in the road moves it.
        let driven = spec
            .wheels
            .iter()
            .find(|wheel| spec.axles[wheel.axle].drive_share > 0.0);
        if let (Some(drive), Some(wheel)) = (&spec.drive, driven) {
            let gear = self.state.gear.gear;
            let air = 0.5 * aero::AIR_DENSITY * spec.aero.drag_area * forward_speed.powi(2);
            let resist = air / body.mass + wheel.tire.rolling_resistance * ONE_G;
            let pull = |gear| {
                let (radius, mass) = (wheel.radius, body.mass);
                gearbox::pull(drive, gear, forward_speed, throttle, radius, mass, resist)
            };
            driving.pull = pull(gear);
            driving.next_pull = pull(gear.saturating_add(gear.signum()));
        }
        for (index, wheel) in spec.wheels.iter().enumerate() {
            let share = spec.axles[wheel.axle].drive_share;
            if share > 0.0 {
                let speed = self.state.wheels[index].speed;
                let count = spec.wheels_of(wheel.axle).count() as f32;
                driving.wheel_speed += speed * share / count;
                // As the wheel's own state has it: the stretch of a tire that
                // rolls is its slip times its relaxation length.
                let slip = self.state.wheels[index].stretch.x / wheel.tire.relaxation;
                driving.spinning |= slip.abs() > 1.5 * wheel.tire.peak_slip;
            }
        }
        driving
    }

    fn publish(
        &mut self,
        spec: &VehicleSpec,
        step: &Step,
        body: &BodyMotion,
        controls: &Controls,
        driven: driveline::Driven,
    ) {
        let (state, output) = (&self.state, &mut self.output);
        let mut pushed = output.air.linear;
        for (index, contact) in self.contacts.iter().enumerate() {
            let (working, wheel) = (&self.wheels[index], &state.wheels[index]);
            let (strut, tire) = (&self.struts[index], &self.tires[index]);
            if let Some(contact) = contact {
                let force = contact.normal * strut.load
                    + contact.forward * working.force.x
                    + contact.right * working.force.y;
                output.wheels[index] = WheelImpulse {
                    impulse: force * step.seconds,
                    point: contact.point,
                };
                pushed += output.wheels[index].impulse;
            }
            output.readouts[index] = WheelReadout {
                on_ground: contact.is_some(),
                surface: contact.map_or_else(Default::default, |contact| contact.surface),
                load: strut.load,
                compression: wheel.compression,
                compression_speed: strut.speed,
                slip: tire.slip,
                slip_angle: tire.slip_angle,
                grip_used: tire.grip_used,
                skid_speed: tire.skid_speed,
                force: working.force,
                steer: working.steer,
                speed: wheel.speed,
                angle: wheel.angle,
                drive_torque: working.torques.drive,
                brake_torque: working.torques.brake,
            };
        }

        let felt = body.rotation.inverse() * pushed / (body.mass * step.seconds * ONE_G);
        let engine = spec.drive.as_ref().map(|drive| &drive.engine);
        output.readout = crate::Readout {
            speed: body.linear.length(),
            forward_speed: body.forward_speed(),
            engine: engine.map_or(EngineMode::Off, |_| state.engine.mode),
            engine_speed: state.engine.speed,
            engine_torque: driven.engine_torque,
            engine_full_torque: engine.map_or(0.0, |e| e.torque.at(state.engine.speed)),
            throttle: driven.throttle,
            gear: state.gear.gear,
            shifting: state.gear.shifting > 0.0,
            grounded_wheels: self.contacts.iter().flatten().count() as u32,
            acceleration: Vec2::new(-felt.z, felt.x),
        };

        let turning = |wheel: &crate::state::WheelState, spec: &crate::spec::WheelSpec| {
            (wheel.speed * spec.radius).abs() > STILL
        };
        // Steering held to one side keeps nobody awake, and neither does an
        // idling engine.
        let wheels = state.wheels.iter().zip(&spec.wheels);
        output.resting = controls.throttle == 0.0
            && body.linear.length() < STILL
            && body.angular.length() < STILL
            && !wheels.into_iter().any(|(wheel, spec)| turning(wheel, spec));
    }
}

/// How hard a wheel is to spin up during a part of a step of `seconds`, its
/// tire's pull at the end of the part taken into it, kg m². The driveline and
/// [`wheel::spin`] both go by this, so that what one predicts the other does.
pub(crate) fn effective_inertia(wheel: &WheelSpec, tire: &TireForce, seconds: f32) -> f32 {
    wheel.inertia + seconds * wheel.radius * wheel.radius * tire.slope.max(0.0)
}

#[cfg(test)]
mod tests {
    use glam::{Mat3, Quat};

    use super::*;
    use crate::sample;

    fn body(linear: Vec3) -> BodyMotion {
        BodyMotion {
            rotation: Quat::IDENTITY,
            linear,
            angular: Vec3::ZERO,
            mass: 1300.0,
            inverse_inertia: Mat3::from_diagonal(Vec3::splat(1.0 / 1800.0)),
        }
    }

    fn vehicle() -> Vehicle {
        Vehicle::new(Arc::new(sample::hatchback())).unwrap()
    }

    #[test]
    fn a_vehicle_in_the_air_is_pushed_by_no_wheel() {
        let mut vehicle = vehicle();
        assert_eq!(vehicle.probes(&body(Vec3::ZERO)).len(), 4);
        let output = vehicle.step(
            &Step::default(),
            &body(Vec3::NEG_Z * 5.0),
            &Controls::default(),
            &[None; 4],
        );
        assert_eq!(output.wheels, [WheelImpulse::default(); 4]);
        assert_eq!(output.readout.grounded_wheels, 0);
        assert_eq!(output.readout.forward_speed, 5.0);
        assert!(!output.resting);
    }

    #[test]
    fn a_step_that_is_not_made_of_numbers_changes_nothing() {
        let mut vehicle = vehicle();
        let before = vehicle.state().clone();
        let driving = Controls {
            throttle: 1.0,
            engine_on: true,
            ..Controls::default()
        };
        let broken = body(Vec3::splat(f32::NAN));
        vehicle.step(&Step::default(), &broken, &driving, &[]);
        let none = Step {
            seconds: 0.0,
            ..Step::default()
        };
        vehicle.step(&none, &body(Vec3::ZERO), &driving, &[]);
        assert_eq!(vehicle.state(), &before);
    }

    #[test]
    fn a_vehicle_goes_on_from_a_state_that_fits_it() {
        let mut vehicle = vehicle();
        let state = VehicleState::rolling(vehicle.spec(), 12.0);
        assert!(vehicle.restore(&state));
        assert_eq!(vehicle.state(), &state);
        let mut other = state.clone();
        other.wheels.pop();
        assert!(!vehicle.restore(&other));
        assert_eq!(vehicle.state(), &state);
    }

    #[test]
    fn a_trailer_has_no_engine() {
        let mut spec = sample::hatchback();
        spec.drive = None;
        assert!(Vehicle::new(Arc::new(spec.clone())).is_err());
        spec.axles[0].drive_share = 0.0;
        let mut trailer = Vehicle::new(Arc::new(spec)).unwrap();
        let on = Controls {
            engine_on: true,
            ..Controls::default()
        };
        let output = trailer.step(&Step::default(), &body(Vec3::ZERO), &on, &[]);
        assert_eq!(output.readout.engine, EngineMode::Off);
        assert!(output.resting);
    }
}
