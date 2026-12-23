//! What a tire holds.
//!
//! The tread is dragged from its place by the slip velocity and lets go as
//! the tire rolls (first-order relaxation, as in transient tire models):
//! `d' = (d + h vs) / (1 + h |v| / L)`. At speed `d / L` is the ordinary slip;
//! standing still it is a spring that holds, without a division by the speed.
//! The force over the combined slip follows the shape of the Magic Formula
//! (Pacejka), `sin(C atan(B x))`, scaled so that it peaks at 1 at the peak
//! slip and keeps `slide` of it.

use std::f32::consts::{FRAC_2_PI, FRAC_PI_2};

use glam::Vec2;

use crate::spec::{SurfaceGrip, SurfaceIndex, TireSpec};

/// Below this speed a damper on the tread settles a standing vehicle, m/s.
const DAMPED_BELOW: f32 = 3.0;

/// Share of critical damping of the tread on the body it carries.
const DAMPING: f32 = 0.7;

/// The furthest the tread is dragged, in combined slip over peak slip, while
/// it slides.
const FURTHEST: f32 = 15.0;

/// Faster than this no velocity is taken to be, m/s.
const FASTEST: f32 = 1.0e3;

/// How a tire meets the ground during a step. Pairs are forwards and to the
/// right of the wheel, along the ground.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Patch {
    /// What presses it on the ground, N.
    pub load: f32,
    pub surface: SurfaceIndex,
    /// How fast the wheel's place on the body moves over the ground, m/s.
    pub velocity: Vec2,
    /// How easily a push there moves the body that way, 1/kg.
    pub inverse_mass: Vec2,
    /// How long the body will feel the force, seconds: the whole step, of
    /// which [`advance`] solves a part at a time.
    pub seconds: f32,
}

/// The force on the body, and how the tire comes to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TireForce {
    /// N, forwards and to the right.
    pub force: Vec2,
    /// How much more the tire pushes forwards for a faster tread, N per m/s,
    /// never negative: what keeps [`crate::wheel::spin`] stable.
    pub slope: f32,
    /// [`crate::WheelReadout::slip`].
    pub slip: f32,
    /// [`crate::WheelReadout::slip_angle`].
    pub slip_angle: f32,
    /// [`crate::WheelReadout::grip_used`].
    pub grip_used: f32,
    /// [`crate::WheelReadout::skid_speed`].
    pub skid_speed: f32,
}

fn surface(tire: &TireSpec, index: SurfaceIndex) -> SurfaceGrip {
    let found = tire.surfaces.get(usize::from(index.0));
    found.or(tire.surfaces.first()).copied().unwrap_or_default()
}

/// The most force forwards and sideways, N: grip times load, less at high load.
fn peak_force(tire: &TireSpec, index: SurfaceIndex, load: f32) -> Vec2 {
    let load = if load.is_finite() {
        load.clamp(0.0, 1.0e8)
    } else {
        0.0
    };
    let over = load / tire.reference_load - 1.0;
    let kept = (1.0 - tire.load_sensitivity * over).clamp(0.4, 1.3);
    let grip = surface(tire, index).grip * kept * load;
    Vec2::new(tire.grip[0], tire.grip[1]) * grip
}

/// `C` of the shape and `B` that puts the peak at 1.
fn shape(slide: f32) -> (f32, f32) {
    let c = 2.0 - FRAC_2_PI * slide.clamp(0.0, 0.98).asin();
    (c, (FRAC_PI_2 / c).tan())
}

/// The share of the peak force at combined slip `rho` (1 at the peak). Past
/// the peak the argument grows faster, so that a locked wheel (some ten peak
/// slips) keeps what `slide` says and not only tends to it.
fn share(slide: f32, rho: f32) -> f32 {
    let (c, b) = shape(slide);
    let past = (rho - 1.0).max(0.0) / 4.0;
    let x = rho + (rho - 1.0).max(0.0) * past * past;
    (c * (x * b).atan()).sin()
}

/// Force for the tread's slip as shares of the peak slips, N.
fn curve(tire: &TireSpec, peak: Vec2, slip: Vec2) -> (Vec2, f32) {
    let rho = slip.length();
    if rho < 1.0e-9 {
        return (Vec2::ZERO, rho);
    }
    (peak * slip * (share(tire.slide, rho) / rho), rho)
}

/// Drags the tread along for `seconds` and answers with the force.
/// `tread_speed` is the wheel's speed times its radius, m/s; `stretch` is
/// [`crate::state::WheelState::stretch`].
pub fn advance(
    tire: &TireSpec,
    patch: &Patch,
    tread_speed: f32,
    seconds: f32,
    stretch: &mut Vec2,
) -> TireForce {
    let tidy = |v: f32| {
        if v.is_finite() {
            v.clamp(-FASTEST, FASTEST)
        } else {
            0.0
        }
    };
    let (along, across) = (tidy(patch.velocity.x), tidy(patch.velocity.y));
    let tread = tidy(tread_speed);
    let slip = Vec2::new(tread - along, -across);
    let length = tire.relaxation;
    let kept = 1.0 / (1.0 + seconds * along.abs() / length);
    let mut drag = (*stretch + slip * seconds) * kept;

    // In shares of the peak slips.
    let scale = Vec2::new(tire.peak_slip, tire.peak_angle.tan()) * length;
    let rho = (drag / scale).length();
    // A tread that no longer slides holds no more than at its peak, so that a
    // wheel that spun or locked stores no push.
    let most = (1.0 + 7.0 * slip.length()).min(FURTHEST);
    if rho > most {
        drag *= most / rho;
    }
    if !drag.is_finite() {
        drag = Vec2::ZERO;
    }
    *stretch = drag;

    let peak = peak_force(tire, patch.surface, patch.load);
    let (mut force, rho) = curve(tire, peak, drag / scale);
    let (c, b) = shape(tire.slide);
    // N per metre of stretch about the middle.
    let stiffness = peak * (c * b) / scale;

    let speed = along.abs().max(across.abs()).max(tread.abs());
    let fade = (1.0 - speed / DAMPED_BELOW).clamp(0.0, 1.0);
    let ease = Vec2::new(patch.inverse_mass.x, patch.inverse_mass.y).max(Vec2::splat(1.0e-6));
    let damper = Vec2::new((stiffness.x / ease.x).sqrt(), (stiffness.y / ease.y).sqrt())
        * (2.0 * DAMPING * fade);
    // The damper made implicit over the body's step, so it cannot overshoot:
    // c / (1 + c T / m).
    let felt = damper / (Vec2::ONE + damper * ease * patch.seconds.max(0.0));
    force += felt * slip;

    // Never outside the friction ellipse.
    let used = Vec2::new(
        if peak.x > 0.0 { force.x / peak.x } else { 0.0 },
        if peak.y > 0.0 { force.y / peak.y } else { 0.0 },
    )
    .length();
    if used > 1.0 {
        force /= used;
    }
    if peak.x <= 0.0 {
        force.x = 0.0;
    }
    if peak.y <= 0.0 {
        force.y = 0.0;
    }
    if !force.is_finite() {
        force = Vec2::ZERO;
    }

    TireForce {
        force,
        slope: stiffness.x * seconds * kept + damper.x,
        slip: drag.x / length,
        slip_angle: (drag.y / length).atan(),
        grip_used: rho,
        skid_speed: slip.length(),
    }
}

/// The force of a tire that has rolled at one slip and slip angle for long,
/// N, forwards and to the right: the curves an editor draws. [`advance`]
/// comes to the same.
pub fn steady(
    tire: &TireSpec,
    surface: SurfaceIndex,
    load: f32,
    slip: f32,
    slip_angle: f32,
) -> Vec2 {
    let slips = Vec2::new(
        slip / tire.peak_slip,
        slip_angle.clamp(-1.55, 1.55).tan() / tire.peak_angle.tan(),
    );
    if !slips.is_finite() {
        return Vec2::ZERO;
    }
    curve(tire, peak_force(tire, surface, load), slips).0
}

/// The torque that slows a rolling wheel of `radius`, N m, not negative:
/// rolling resistance and what the surface takes to push aside at `speed`
/// m/s.
pub fn rolling_torque(
    tire: &TireSpec,
    index: SurfaceIndex,
    load: f32,
    speed: f32,
    radius: f32,
) -> f32 {
    let on = surface(tire, index);
    let force =
        tire.rolling_resistance * on.rolling * load.max(0.0) + on.drag * speed.abs().min(FASTEST);
    let torque = force * radius;
    if torque.is_finite() {
        torque.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    fn tire() -> TireSpec {
        sample::hatchback().wheels[0].tire.clone()
    }

    #[test]
    fn the_curve_peaks_at_the_peak_slip_and_keeps_the_sliding_share() {
        let tire = tire();
        let at = |slip| steady(&tire, SurfaceIndex::DEFAULT, 3200.0, slip, 0.0).x;
        assert!((at(0.1) - 3200.0).abs() < 1.0);
        assert!(at(0.05) < at(0.1) && at(0.2) < at(0.1));
        assert!((at(1.0) / 3200.0 - 0.75).abs() < 0.02, "{}", at(1.0));
        assert_eq!(at(-0.1), -at(0.1));
        let both = steady(&tire, SurfaceIndex::DEFAULT, 3200.0, 0.1, 0.14);
        assert!(both.length() <= 3200.0);
    }

    #[test]
    fn a_rolling_tire_comes_to_the_steady_force() {
        let tire = tire();
        let patch = Patch {
            load: 3200.0,
            velocity: Vec2::new(20.0, -1.0),
            inverse_mass: Vec2::splat(1.0 / 325.0),
            seconds: 1.0 / 60.0,
            ..Patch::default()
        };
        let mut stretch = Vec2::ZERO;
        let mut force = TireForce::default();
        for _ in 0..480 {
            force = advance(&tire, &patch, 21.0, 1.0 / 480.0, &mut stretch);
        }
        let want = steady(&tire, SurfaceIndex::DEFAULT, 3200.0, 0.05, (0.05f32).atan());
        assert!(
            (force.force - want).length() < 20.0,
            "{} {want}",
            force.force
        );
    }
}
