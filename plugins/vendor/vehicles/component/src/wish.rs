//! What is asked of a vehicle, and the pedals and lever it makes.

use vehicles_sim::state::EngineMode;
use vehicles_sim::{Controls, Selector, Vehicle};

/// Rolling the other way faster than this, m/s, a vehicle brakes first. A
/// little under what the gearbox still engages at.
const TURNS_BELOW: f32 = 0.8;

/// What a driver, player or script, wants.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wish {
    /// -1 to 1; below 0 backwards, which only an automatic does by itself.
    pub throttle: f32,
    /// 0 to 1.
    pub brake: f32,
    /// -1 (left) to 1 (right).
    pub steer: f32,
    /// 0 to 1.
    pub handbrake: f32,
    /// The pedal: 0 to 1.
    pub clutch: f32,
    pub engine_on: bool,
    pub automatic: bool,
    /// Without `automatic`. `None`: the gear it is in.
    pub gear: Option<i8>,
}

impl Wish {
    /// The controls for the next step. From the wish and the vehicle's own
    /// state alone, so the same wishes drive the same way.
    pub fn controls(&self, vehicle: &Vehicle, forward_speed: f32) -> Controls {
        let state = vehicle.state();
        let mut controls = Controls {
            throttle: self.throttle,
            brake: self.brake,
            steer: self.steer,
            handbrake: self.handbrake,
            clutch: self.clutch,
            selector: Selector::Drive,
            engine_on: self.engine_on,
        };
        if !self.automatic {
            let gearbox = vehicle.spec().drive.as_ref().map(|drive| &drive.gearbox);
            let most = |gears: usize| i8::try_from(gears).unwrap_or(i8::MAX);
            let (back, up) = gearbox.map_or((0, 0), |gearbox| {
                (most(gearbox.reverse.len()), most(gearbox.forward.len()))
            });
            let gear = self.gear.unwrap_or(state.gear.gear);
            controls.selector = Selector::Gear(gear.clamp(-back, up));
            controls.throttle = self.throttle.max(0.0);
            return controls;
        }
        let backwards = if self.throttle == 0.0 {
            state.gear.gear < 0
        } else {
            self.throttle < 0.0
        };
        let pull = self.throttle.abs();
        let along = if backwards {
            -forward_speed
        } else {
            forward_speed
        };
        if pull > 0.0 && along < -TURNS_BELOW {
            // Still going the other way: that pedal is the brake.
            (controls.throttle, controls.brake) = (0.0, self.brake.max(pull));
        } else {
            controls.throttle = pull;
            if backwards {
                controls.selector = Selector::Reverse;
            }
        }
        // Whoever has no clutch to work turns the key again by stepping on it.
        if state.engine.mode == EngineMode::Stalled && pull > 0.1 {
            controls.engine_on = false;
        }
        controls
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use vehicles_sim::sample;

    use super::*;

    #[test]
    fn an_automatic_brakes_before_it_turns_around() {
        let vehicle = Vehicle::new(Arc::new(sample::hatchback())).unwrap();
        let wish = |throttle| Wish {
            throttle,
            automatic: true,
            engine_on: true,
            ..Wish::default()
        };
        let forward = wish(1.0).controls(&vehicle, 0.0);
        assert_eq!((forward.throttle, forward.selector), (1.0, Selector::Drive));
        let still_rolling = wish(-0.5).controls(&vehicle, 10.0);
        assert_eq!((still_rolling.throttle, still_rolling.brake), (0.0, 0.5));
        let back = wish(-0.5).controls(&vehicle, 0.1);
        assert_eq!((back.throttle, back.selector), (0.5, Selector::Reverse));
        let rolling_back = wish(1.0).controls(&vehicle, -5.0);
        assert_eq!((rolling_back.throttle, rolling_back.brake), (0.0, 1.0));
    }

    #[test]
    fn a_gear_that_is_not_there_is_the_nearest() {
        let vehicle = Vehicle::new(Arc::new(sample::hatchback())).unwrap();
        let gears = vehicle.spec().drive.as_ref().unwrap().gearbox.forward.len() as i8;
        let wish = Wish {
            gear: Some(99),
            throttle: -1.0,
            ..Wish::default()
        };
        let controls = wish.controls(&vehicle, 0.0);
        assert_eq!(controls.selector, Selector::Gear(gears));
        assert_eq!(controls.throttle, 0.0);
    }
}
