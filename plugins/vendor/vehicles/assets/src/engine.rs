//! The `.vengine` file: an engine or motor with its clutch and gearbox, and
//! its sound.

use serde::{Deserialize, Deserializer, Serialize};

use crate::document::{broken, words, Document, Extra, Finding, Fixes, Repair, VERSION};

words! {
    EngineKind { Combustion = "combustion", Electric = "electric" }
}

words! {
    /// Who changes gear.
    ShiftMode { Automatic = "automatic", Sequential = "sequential", Manual = "manual" }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineFile {
    pub version: u32,
    pub id: String,
    pub kind: EngineKind,
    /// `[rpm, N·m]` at full throttle.
    pub torque: Vec<[f64; 2]>,
    /// Braking with the throttle closed (a motor's regeneration):
    /// `[N·m, N·m per rpm]`.
    pub drag: [f64; 2],
    /// Flywheel included, kg·m².
    pub inertia: f64,
    /// rpm; a motor has none.
    pub idle: f64,
    /// No fuel past this, rpm.
    pub red_line: f64,
    /// It stops running below this, rpm; a motor never does.
    pub stall: f64,
    /// A motor has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clutch: Option<ClutchData>,
    pub gearbox: GearboxData,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<SoundData>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for EngineFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            id: String::new(),
            kind: EngineKind::default(),
            torque: vec![[1000.0, 110.0], [4500.0, 180.0], [6500.0, 130.0]],
            drag: [12.0, 0.008],
            inertia: 0.18,
            idle: 850.0,
            red_line: 6600.0,
            stall: 500.0,
            clutch: None,
            gearbox: GearboxData::default(),
            sound: None,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClutchData {
    /// The most it passes on, N·m.
    pub torque: f64,
    /// Seconds.
    pub engage_time: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for ClutchData {
    fn default() -> Self {
        Self {
            torque: 320.0,
            engage_time: 0.35,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GearboxData {
    pub mode: ShiftMode,
    /// First gear first.
    pub ratios: Vec<f64>,
    /// As positive numbers. One number is read too.
    #[serde(deserialize_with = "one_or_many")]
    pub reverse: Vec<f64>,
    /// Share of the torque that reaches the wheels.
    pub efficiency: f64,
    /// Seconds a shift interrupts the drive.
    pub shift_time: f64,
    /// Seconds an automatic box stays in a gear at least.
    pub hold_time: f64,
    /// Where an automatic box shifts up, barely open throttle, rpm.
    pub eco_rpm: f64,
    /// The same at full throttle.
    pub power_rpm: f64,
    /// Played as a gear goes in; empty: nothing.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shift_asset: String,
    #[serde(flatten)]
    pub extra: Extra,
}

fn one_or_many<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Gears {
        One(f64),
        Many(Vec<f64>),
    }
    Ok(match Gears::deserialize(deserializer)? {
        Gears::One(gear) => vec![gear],
        Gears::Many(gears) => gears,
    })
}

impl Default for GearboxData {
    fn default() -> Self {
        Self {
            mode: ShiftMode::default(),
            ratios: vec![3.6, 2.1, 1.4, 1.03, 0.82],
            reverse: vec![3.3],
            efficiency: 0.92,
            shift_time: 0.25,
            hold_time: 0.6,
            eco_rpm: 2400.0,
            power_rpm: 6200.0,
            shift_asset: String::new(),
            extra: Extra::new(),
        }
    }
}

/// One looping recording; audio plays it higher and louder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundData {
    /// Empty: a silent engine.
    pub sound_asset: String,
    /// The engine speed it was recorded at.
    pub rpm: f64,
    /// `[throttle 0 to 1, loudness 0 to 1]`.
    pub volume: Vec<[f64; 2]>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for SoundData {
    fn default() -> Self {
        Self {
            sound_asset: String::new(),
            rpm: 3000.0,
            volume: vec![[0.0, 0.5], [1.0, 1.0]],
            extra: Extra::new(),
        }
    }
}

impl Document for EngineFile {
    const WHAT: &'static str = "engine (.vengine)";
}

impl EngineFile {
    pub fn is_electric(&self) -> bool {
        self.kind == EngineKind::Electric
    }

    pub fn repair(&mut self) -> Vec<Repair> {
        let mut f = Fixes::default();
        let usual = Self::default();
        if self.torque.is_empty() {
            f.note(
                "torque",
                "an empty curve",
                format!("{:?}", usual.torque),
                "at least one [rpm, N·m] point",
            );
            self.torque = usual.torque.clone();
        }
        f.curve("torque", &mut self.torque, -1.0e7, 1.0e7, "a torque in N·m");
        f.not_negative("drag[0]", &mut self.drag[0]);
        f.not_negative("drag[1]", &mut self.drag[1]);
        f.positive("inertia", &mut self.inertia, usual.inertia);
        f.positive("red_line", &mut self.red_line, usual.red_line);
        let limit = self.red_line;
        f.within("idle", &mut self.idle, 0.0, limit, "from 0 to the red line");
        f.within(
            "stall",
            &mut self.stall,
            0.0,
            limit,
            "from 0 to the red line",
        );
        if let Some(clutch) = &mut self.clutch {
            f.positive("clutch.torque", &mut clutch.torque, 320.0);
            f.not_negative("clutch.engage_time", &mut clutch.engage_time);
        }
        let box_ = &mut self.gearbox;
        let gears = GearboxData::default();
        if box_.ratios.is_empty() {
            f.note(
                "gearbox.ratios",
                "no forward gear",
                "[1.0]",
                "at least one gear",
            );
            box_.ratios = vec![1.0];
        }
        for (name, list) in [("ratios", &mut box_.ratios), ("reverse", &mut box_.reverse)] {
            if list.len() > 127 {
                f.note(
                    format!("gearbox.{name}"),
                    format!("{} gears", list.len()),
                    "127 gears",
                    "127 gears or fewer",
                );
                list.truncate(127);
            }
            for (i, gear) in list.iter_mut().enumerate() {
                f.positive(format!("gearbox.{name}[{i}]"), gear, 1.0);
            }
        }
        f.positive("gearbox.efficiency", &mut box_.efficiency, gears.efficiency);
        f.share("gearbox.efficiency", &mut box_.efficiency);
        f.not_negative("gearbox.shift_time", &mut box_.shift_time);
        f.not_negative("gearbox.hold_time", &mut box_.hold_time);
        f.not_negative("gearbox.eco_rpm", &mut box_.eco_rpm);
        f.not_negative("gearbox.power_rpm", &mut box_.power_rpm);
        if let Some(sound) = &mut self.sound {
            f.positive("sound.rpm", &mut sound.rpm, 3000.0);
            f.curve(
                "sound.volume",
                &mut sound.volume,
                0.0,
                1.0,
                "a loudness from 0 to 1",
            );
        }
        f.0
    }

    pub fn validate(&self) -> Vec<Finding> {
        let mut found: Vec<_> = broken(self.clone().repair()).collect();
        let gears = &self.gearbox;
        if let EngineKind::Other(word) = &self.kind {
            found.push(Finding::unknown_word(
                "kind",
                word,
                EngineKind::WORDS,
                "combustion",
            ));
        }
        if let ShiftMode::Other(word) = &gears.mode {
            found.push(Finding::unknown_word(
                "gearbox.mode",
                word,
                ShiftMode::WORDS,
                "automatic",
            ));
        }
        let peak = self.torque.iter().map(|p| p[1]).fold(0.0, f64::max);
        if !self.torque.is_empty() && peak <= 0.0 {
            found.push(Finding::error(
                "torque",
                "the engine never pushes: no point of the torque curve is above 0",
                "give the curve torque in N·m",
            ));
        }
        if gears.ratios.windows(2).any(|g| g[1] >= g[0]) {
            found.push(Finding::warning(
                "gearbox.ratios",
                "the gears are out of order: each must have a smaller ratio than the one before",
                "sort the ratios from first gear (largest) to top gear (smallest)",
            ));
        }
        if !self.is_electric() {
            if self.idle > 0.0 && self.stall >= self.idle {
                found.push(Finding::error(
                    "stall",
                    format!(
                        "the engine stalls at {} rpm, not below its idle of {} rpm",
                        self.stall, self.idle
                    ),
                    "set the stall speed below the idle speed",
                ));
            }
            if let Some(clutch) = self.clutch.as_ref().filter(|c| c.torque < peak) {
                found.push(Finding::warning(
                    "clutch.torque",
                    format!("the clutch holds {} N·m and the engine gives {peak} N·m, so it slips at full throttle", clutch.torque),
                    "raise the clutch torque above the engine's peak",
                ));
            }
        }
        if gears.mode != ShiftMode::Manual
            && gears.mode != ShiftMode::Sequential
            && gears.ratios.len() > 1
        {
            if gears.power_rpm > self.red_line {
                found.push(Finding::warning(
                    "gearbox.power_rpm",
                    format!(
                        "it shifts up at {} rpm, past the red line of {} rpm, so it never does",
                        gears.power_rpm, self.red_line
                    ),
                    "set the full-throttle shift speed below the red line",
                ));
            }
            if gears.eco_rpm > gears.power_rpm || gears.eco_rpm < self.idle {
                found.push(Finding::warning(
                    "gearbox.eco_rpm",
                    format!("the gentle shift speed ({} rpm) is not between idle and the full-throttle shift speed", gears.eco_rpm),
                    "set it above the idle speed and below the full-throttle shift speed",
                ));
            }
        }
        found
    }

    pub fn references(&self) -> Vec<Vec<String>> {
        let sound = self.sound.as_ref().map(|s| &s.sound_asset);
        let names = sound.into_iter().chain([&self.gearbox.shift_asset]);
        names
            .filter(|s| !s.is_empty())
            .map(|s| vec![s.clone()])
            .collect()
    }
}
