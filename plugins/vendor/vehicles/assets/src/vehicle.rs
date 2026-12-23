//! The `.vehicle` file: mass, shapes, axles with their springs and wheels,
//! steering, brakes, air and seats.
//!
//! Places are in body axes from the object's origin, metres: +Y up, the
//! vehicle looks along -Z, +X is its right.

use serde::{Deserialize, Serialize};

use crate::document::{words, Document, Extra, Finding, Fixes, Reference, Repair, VERSION};

words! {
    ShapeKind { Box = "box", Sphere = "sphere", Capsule = "capsule" }
}

words! {
    /// What couples the two sides of an axle, or the driven axles. `none`
    /// (between axles) is `open`.
    DifferentialKind { Open = "open", None = "none", LimitedSlip = "limited_slip", Locked = "locked" }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VehicleFile {
    pub version: u32,
    pub id: String,
    /// kg, wheels included.
    pub mass: f64,
    pub center_of_mass: [f64; 3],
    /// kg·m² about x, y, z; 0: from the shapes.
    pub inertia: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<Reference>,
    /// What the body collides with.
    pub shapes: Vec<ShapeData>,
    pub layer: String,
    /// `null` or absent: a trailer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<Reference>,
    pub final_drive: f64,
    pub axles: Vec<AxleData>,
    pub center_differential: DifferentialData,
    pub steering: SteeringData,
    pub brakes: BrakeData,
    pub aero: AeroData,
    pub seats: Vec<SeatData>,
    /// Played when the body hits something; empty: nothing.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub impact_asset: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for VehicleFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            id: String::new(),
            mass: 1300.0,
            center_of_mass: [0.0, 0.5, 0.0],
            inertia: [0.0; 3],
            mesh: None,
            shapes: Vec::new(),
            layer: "Vehicle".into(),
            engine: None,
            final_drive: 4.0,
            axles: Vec::new(),
            center_differential: DifferentialData::default(),
            steering: SteeringData::default(),
            brakes: BrakeData::default(),
            aero: AeroData::default(),
            seats: Vec::new(),
            impact_asset: String::new(),
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShapeData {
    pub kind: ShapeKind,
    pub center: [f64; 3],
    /// Degrees about x, then y, then z.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f64; 3]>,
    /// A box's full sides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[f64; 3]>,
    /// A sphere's or capsule's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// A capsule's straight part, along Y.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AxleData {
    pub name: String,
    /// The wheel every place on this axle carries.
    pub wheel: Reference,
    /// Share of the steering angle, -1 to 1.
    pub steer: f64,
    /// Whether the engine turns it.
    pub driven: bool,
    /// Share of the vehicle's brake torque, 0 to 1.
    pub brake: f64,
    /// Share of the handbrake torque.
    pub handbrake: f64,
    pub suspension: SuspensionData,
    pub differential: DifferentialData,
    pub wheels: Vec<PlaceData>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for AxleData {
    fn default() -> Self {
        Self {
            name: String::new(),
            wheel: Reference::default(),
            steer: 0.0,
            driven: false,
            brake: 0.5,
            handbrake: 0.0,
            suspension: SuspensionData::default(),
            differential: DifferentialData::default(),
            wheels: Vec::new(),
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SuspensionData {
    /// Ride frequency, Hz.
    pub frequency: f64,
    /// `[bump, rebound]`, as a share of critical damping.
    pub damping: [f64; 2],
    pub travel: TravelData,
    /// N per metre of difference across the axle.
    pub anti_roll: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for SuspensionData {
    fn default() -> Self {
        Self {
            frequency: 1.5,
            damping: [0.3, 0.4],
            travel: TravelData::default(),
            anti_roll: 0.0,
            extra: Extra::new(),
        }
    }
}

/// Room up and down from the resting place, m.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TravelData {
    pub bump: f64,
    pub droop: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for TravelData {
    fn default() -> Self {
        Self {
            bump: 0.09,
            droop: 0.11,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DifferentialData {
    pub kind: DifferentialKind,
    /// A limited slip's limit without drive, N·m.
    pub preload: f64,
    /// Share of the driving torque added to it.
    pub power: f64,
    /// Share of the braking torque added to it.
    pub coast: f64,
    /// Between axles: the frontmost driven axle's share of the torque; 0: all
    /// driven axles equal.
    #[serde(skip_serializing_if = "is_zero")]
    pub split: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

impl Default for DifferentialData {
    fn default() -> Self {
        Self {
            kind: DifferentialKind::Open,
            preload: 80.0,
            power: 0.3,
            coast: 0.15,
            split: 0.0,
            extra: Extra::new(),
        }
    }
}

/// One wheel's place.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaceData {
    /// `FL`: what scripts and messages call it.
    pub name: String,
    /// The wheel's centre at rest.
    pub mount: [f64; 3],
    /// What moves with it; absent: the child object `Wheel_<name>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<PartData>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// A child object or a bone of the body's skeletal mesh, by name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SteeringData {
    /// `[m/s, degrees]`: the largest wheel angle over the speed.
    pub max_angle: Vec<[f64; 2]>,
    /// Degrees per second.
    pub rate: f64,
    /// 0: both wheels the same angle, 1: each on its own circle.
    pub ackermann: f64,
    /// 0 to 1.
    pub counter_steer: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for SteeringData {
    fn default() -> Self {
        Self {
            max_angle: vec![[0.0, 35.0], [30.0, 12.0], [60.0, 5.0]],
            rate: 180.0,
            ackermann: 0.8,
            counter_steer: 0.0,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrakeData {
    /// All wheels together at full pedal, N·m.
    pub max_torque: f64,
    /// All wheels together at full handbrake, N·m.
    pub handbrake_torque: f64,
    pub abs: bool,
    pub traction_control: bool,
    pub auto_hold: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for BrakeData {
    fn default() -> Self {
        Self {
            max_torque: 5200.0,
            handbrake_torque: 2600.0,
            abs: true,
            traction_control: false,
            auto_hold: false,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AeroData {
    /// Drag coefficient times frontal area, m².
    pub drag_area: f64,
    /// Downforce coefficient times area at `[front, rear]` axle, m²; negative
    /// lifts.
    pub lift_area: [f64; 2],
    pub center: [f64; 3],
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for AeroData {
    fn default() -> Self {
        Self {
            drag_area: 0.65,
            lift_area: [0.0; 2],
            center: [0.0, 0.5, 0.0],
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeatData {
    pub name: String,
    pub at: [f64; 3],
    /// Where whoever sat there stands after getting out.
    pub exit: [f64; 3],
    #[serde(flatten)]
    pub extra: Extra,
}

impl Document for VehicleFile {
    const WHAT: &'static str = "vehicle (.vehicle)";
}

impl VehicleFile {
    /// Replaces what cannot be simulated, and says what it replaced. What
    /// needs the wheels and engine it names is [`crate::validate_vehicle`]'s.
    pub fn repair(&mut self) -> Vec<Repair> {
        let mut f = Fixes::default();
        f.positive("mass", &mut self.mass, 1300.0);
        f.positive("final_drive", &mut self.final_drive, 4.0);
        for (i, value) in self.center_of_mass.iter_mut().enumerate() {
            f.number(format!("center_of_mass[{i}]"), value);
        }
        for (i, value) in self.inertia.iter_mut().enumerate() {
            f.not_negative(format!("inertia[{i}]"), value);
        }
        for (i, shape) in self.shapes.iter_mut().enumerate() {
            let at = format!("shapes[{i}]");
            for value in shape
                .center
                .iter_mut()
                .chain(shape.rotation.iter_mut().flatten())
            {
                f.number(format!("{at}.center"), value);
            }
            for value in shape.size.iter_mut().flatten() {
                f.positive(format!("{at}.size"), value, 1.0);
            }
            if let Some(radius) = &mut shape.radius {
                f.positive(format!("{at}.radius"), radius, 0.5);
            }
            if let Some(height) = &mut shape.height {
                f.not_negative(format!("{at}.height"), height);
            }
        }
        for (i, axle) in self.axles.iter_mut().enumerate() {
            let at = format!("axles[{i}]");
            f.within(
                format!("{at}.steer"),
                &mut axle.steer,
                -1.0,
                1.0,
                "from -1 to 1",
            );
            f.share(format!("{at}.brake"), &mut axle.brake);
            f.share(format!("{at}.handbrake"), &mut axle.handbrake);
            let spring = &mut axle.suspension;
            f.positive(
                format!("{at}.suspension.frequency"),
                &mut spring.frequency,
                1.5,
            );
            f.not_negative(
                format!("{at}.suspension.damping[0]"),
                &mut spring.damping[0],
            );
            f.not_negative(
                format!("{at}.suspension.damping[1]"),
                &mut spring.damping[1],
            );
            f.not_negative(
                format!("{at}.suspension.travel.bump"),
                &mut spring.travel.bump,
            );
            f.not_negative(
                format!("{at}.suspension.travel.droop"),
                &mut spring.travel.droop,
            );
            if spring.travel.bump + spring.travel.droop <= 0.0 {
                let usual = TravelData::default();
                f.note(
                    format!("{at}.suspension.travel"),
                    "no travel",
                    "0.09 up, 0.11 down",
                    "some travel up or down",
                );
                spring.travel = usual;
            }
            f.not_negative(format!("{at}.suspension.anti_roll"), &mut spring.anti_roll);
            repair_differential(
                &mut f,
                &format!("{at}.differential"),
                &mut axle.differential,
            );
            for (w, place) in axle.wheels.iter_mut().enumerate() {
                for value in &mut place.mount {
                    f.number(format!("{at}.wheels[{w}].mount"), value);
                }
            }
        }
        repair_differential(&mut f, "center_differential", &mut self.center_differential);
        let steering = &mut self.steering;
        if steering.max_angle.is_empty() {
            f.note(
                "steering.max_angle",
                "an empty curve",
                "[[0, 35]]",
                "at least one [m/s, degrees] point",
            );
            steering.max_angle = vec![[0.0, 35.0]];
        }
        f.curve(
            "steering.max_angle",
            &mut steering.max_angle,
            0.0,
            85.0,
            "from 0 to 85 degrees",
        );
        f.positive("steering.rate", &mut steering.rate, 180.0);
        f.share("steering.ackermann", &mut steering.ackermann);
        f.share("steering.counter_steer", &mut steering.counter_steer);
        f.not_negative("brakes.max_torque", &mut self.brakes.max_torque);
        f.not_negative("brakes.handbrake_torque", &mut self.brakes.handbrake_torque);
        f.not_negative("aero.drag_area", &mut self.aero.drag_area);
        for value in self.aero.lift_area.iter_mut().chain(&mut self.aero.center) {
            f.number("aero", value);
        }
        for (i, seat) in self.seats.iter_mut().enumerate() {
            for value in seat.at.iter_mut().chain(&mut seat.exit) {
                f.number(format!("seats[{i}]"), value);
            }
        }
        f.0
    }

    /// The assets it names, as a cook asks for them.
    pub fn references(&self) -> Vec<Vec<String>> {
        let wheels = self.axles.iter().map(|axle| &axle.wheel);
        let named = self.mesh.iter().chain(&self.engine).chain(wheels);
        let mut all: Vec<_> = named
            .map(Reference::names)
            .filter(|n| !n.is_empty())
            .collect();
        if !self.impact_asset.is_empty() {
            all.push(vec![self.impact_asset.clone()]);
        }
        all.sort();
        all.dedup();
        all
    }

    /// Findings the file alone shows about words it uses.
    pub(crate) fn unknown_words(&self) -> Vec<Finding> {
        let mut found = Vec::new();
        for (i, shape) in self.shapes.iter().enumerate() {
            if let ShapeKind::Other(word) = &shape.kind {
                found.push(Finding::unknown_word(
                    format!("shapes[{i}].kind"),
                    word,
                    ShapeKind::WORDS,
                    "no shape",
                ));
            }
        }
        let mut differential = |at: String, data: &DifferentialData| {
            if let DifferentialKind::Other(word) = &data.kind {
                found.push(Finding::unknown_word(
                    at,
                    word,
                    DifferentialKind::WORDS,
                    "open",
                ));
            }
        };
        for (i, axle) in self.axles.iter().enumerate() {
            differential(format!("axles[{i}].differential.kind"), &axle.differential);
        }
        differential("center_differential.kind".into(), &self.center_differential);
        found
    }
}

fn repair_differential(f: &mut Fixes, at: &str, data: &mut DifferentialData) {
    f.not_negative(format!("{at}.preload"), &mut data.preload);
    f.not_negative(format!("{at}.power"), &mut data.power);
    f.not_negative(format!("{at}.coast"), &mut data.coast);
    f.share(format!("{at}.split"), &mut data.split);
}
