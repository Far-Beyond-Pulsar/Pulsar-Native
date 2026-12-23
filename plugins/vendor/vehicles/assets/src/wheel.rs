//! The `.vwheel` file: a wheel's size, its tire, and what it makes of each
//! surface.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::document::{broken, words, Document, Extra, Finding, Fixes, Reference, Repair, VERSION};

words! {
    /// How the ground under a wheel is found.
    Contact { Cylinder = "cylinder", Ray = "ray" }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WheelFile {
    pub version: u32,
    pub id: String,
    /// Of the tire's outside, m.
    pub radius: f64,
    /// m.
    pub width: f64,
    /// kg, tire and disc included.
    pub mass: f64,
    /// About the axle, kg·m²; 0: from mass and radius.
    pub inertia: f64,
    pub contact: Contact,
    pub tire: TireData,
    /// By a physics material's surface name. A name not here counts as
    /// `default`, and a wheel without `default` grips it fully.
    pub surfaces: BTreeMap<String, SurfaceData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<Reference>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for WheelFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            id: String::new(),
            radius: 0.31,
            width: 0.205,
            mass: 18.0,
            inertia: 0.0,
            contact: Contact::default(),
            tire: TireData::default(),
            surfaces: BTreeMap::new(),
            mesh: None,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TireData {
    /// Peak force over load, `[drive and brake, cornering]`.
    pub grip: [f64; 2],
    /// Slip at the forward peak: 0.1 is 10 %.
    pub peak_slip: f64,
    /// Slip angle at the sideways peak, degrees.
    pub peak_angle: f64,
    /// Share of the peak a sliding tire keeps.
    pub slide: f64,
    /// Share of grip lost at twice the rated load.
    pub load_sensitivity: f64,
    /// The rated load, N.
    pub reference_load: f64,
    /// m.
    pub relaxation: f64,
    pub rolling_resistance: f64,
    /// Played when the tire starts to slide; empty: nothing.
    pub skid_asset: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for TireData {
    fn default() -> Self {
        Self {
            grip: [1.05, 1.0],
            peak_slip: 0.1,
            peak_angle: 8.0,
            slide: 0.75,
            load_sensitivity: 0.15,
            reference_load: 3700.0,
            relaxation: 0.3,
            rolling_resistance: 0.013,
            skid_asset: String::new(),
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SurfaceData {
    /// Multiplies the tire's grip.
    pub grip: f64,
    /// Multiplies its rolling resistance.
    pub rolling: f64,
    /// Force against the way over the ground, N per m/s.
    pub drag: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for SurfaceData {
    fn default() -> Self {
        Self {
            grip: 1.0,
            rolling: 1.0,
            drag: 0.0,
            extra: Extra::new(),
        }
    }
}

impl Document for WheelFile {
    const WHAT: &'static str = "wheel (.vwheel)";
}

impl WheelFile {
    /// Its inertia about the axle, kg·m².
    pub fn spin_inertia(&self) -> f64 {
        if self.inertia > 0.0 {
            self.inertia
        } else {
            0.6 * self.mass * self.radius * self.radius
        }
    }

    /// Replaces what cannot be simulated, and says what it replaced.
    pub fn repair(&mut self) -> Vec<Repair> {
        let mut f = Fixes::default();
        let usual = TireData::default();
        f.positive("radius", &mut self.radius, 0.31);
        f.positive("width", &mut self.width, 0.205);
        f.positive("mass", &mut self.mass, 18.0);
        f.not_negative("inertia", &mut self.inertia);
        let tire = &mut self.tire;
        f.not_negative("tire.grip[0]", &mut tire.grip[0]);
        f.not_negative("tire.grip[1]", &mut tire.grip[1]);
        f.positive("tire.peak_slip", &mut tire.peak_slip, usual.peak_slip);
        f.positive("tire.peak_angle", &mut tire.peak_angle, usual.peak_angle);
        f.within(
            "tire.peak_angle",
            &mut tire.peak_angle,
            0.0,
            85.0,
            "below 85 degrees",
        );
        f.within("tire.slide", &mut tire.slide, 0.0, 0.98, "from 0 to 0.98");
        f.share("tire.load_sensitivity", &mut tire.load_sensitivity);
        f.positive(
            "tire.reference_load",
            &mut tire.reference_load,
            usual.reference_load,
        );
        f.positive("tire.relaxation", &mut tire.relaxation, usual.relaxation);
        f.not_negative("tire.rolling_resistance", &mut tire.rolling_resistance);
        for (name, on) in &mut self.surfaces {
            f.not_negative(format!("surfaces.{name}.grip"), &mut on.grip);
            f.not_negative(format!("surfaces.{name}.rolling"), &mut on.rolling);
            f.not_negative(format!("surfaces.{name}.drag"), &mut on.drag);
        }
        f.0
    }

    pub fn validate(&self) -> Vec<Finding> {
        let mut found: Vec<_> = broken(self.clone().repair()).collect();
        if let Contact::Other(word) = &self.contact {
            found.push(Finding::unknown_word(
                "contact",
                word,
                Contact::WORDS,
                "cylinder",
            ));
        }
        if self.tire.grip.iter().any(|g| *g == 0.0) {
            found.push(Finding::warning(
                "tire.grip",
                "the tire has no grip, so it cannot drive, stop or turn",
                "give both grip values a number around 1",
            ));
        }
        found
    }

    pub fn references(&self) -> Vec<Vec<String>> {
        let mesh = self.mesh.iter().map(Reference::names);
        let skid = [self.tire.skid_asset.clone()];
        let skid = skid.into_iter().filter(|s| !s.is_empty()).map(|s| vec![s]);
        mesh.filter(|names| !names.is_empty()).chain(skid).collect()
    }
}
