//! The stored flights, and which of them a run flies.

use crate::Result;
use engine_fs::virtual_fs;
use serde_json::Value;
use std::path::Path;

/// A flight of `flights/`.
pub struct Stored {
    /// The levels it goes through places of, by name ([`crate::level_name`]); none
    /// for a flight relative to the camera, which flies any.
    pub levels: &'static [&'static str],
    pub name: &'static str,
    pub text: &'static str,
    /// Looks for frame spikes: flown only when asked for.
    pub smooth: bool,
}

/// The levels of Intel's Sponza, which stand in one place: its base scene and
/// the same with each add-on.
const INTEL_SPONZA: &[&str] = &[
    "intel_sponza",
    "intel_sponza_candles",
    "intel_sponza_curtains",
    "intel_sponza_flood",
    "intel_sponza_ivy",
    "intel_sponza_knight",
    "intel_sponza_trees",
];

pub const STORED: &[Stored] = &[
    // The length of the nave: the far view, a stop half a metre from a
    // column, a step sideways past it, a stop at a curtain, the head turned.
    Stored {
        levels: INTEL_SPONZA,
        name: "nave",
        text: include_str!("../flights/intel_sponza/nave.json"),
        smooth: false,
    },
    // The shaded aisle behind the curtains.
    Stored {
        levels: INTEL_SPONZA,
        name: "aisle",
        text: include_str!("../flights/intel_sponza/aisle.json"),
        smooth: false,
    },
    // `assets/examples/voxel_planet`: 160 m over grass at 20 m/s, at eye
    // height, a slight turn halfway.
    Stored {
        levels: &["voxel_planet"],
        name: "low",
        text: include_str!("../flights/voxel_planet/low.json"),
        smooth: false,
    },
    Stored {
        levels: &[],
        name: "walk",
        text: include_str!("../flights/walk.json"),
        smooth: false,
    },
    Stored {
        levels: &[],
        name: "climb",
        text: include_str!("../flights/climb.json"),
        smooth: false,
    },
    // Turning fast on the spot, and a 300 m run and back.
    Stored {
        levels: &[],
        name: "turns",
        text: include_str!("../flights/turns.json"),
        smooth: true,
    },
    Stored {
        levels: &[],
        name: "dash",
        text: include_str!("../flights/dash.json"),
        smooth: true,
    },
    // Over the planet of `assets/examples/voxel_planet`, heights from its
    // round ground: low and fast, down from 3000 m, up and down, and across
    // 4 km of it.
    Stored {
        levels: &["voxel_planet"],
        name: "cruise",
        text: include_str!("../flights/voxel_planet/cruise.json"),
        smooth: true,
    },
    Stored {
        levels: &["voxel_planet"],
        name: "descent",
        text: include_str!("../flights/voxel_planet/descent.json"),
        smooth: true,
    },
    Stored {
        levels: &["voxel_planet"],
        name: "updown",
        text: include_str!("../flights/voxel_planet/updown.json"),
        smooth: true,
    },
    Stored {
        levels: &["voxel_planet"],
        name: "crossing",
        text: include_str!("../flights/voxel_planet/crossing.json"),
        smooth: true,
    },
];

/// The flights of `level` ([`crate::level_name`]), by name with their arguments:
/// those `asked` for, or every stored one that flies it, the smoothness routes
/// being those of a `smooth` run.
pub fn flights(level: &str, asked: &[String], smooth: bool) -> Result<Vec<(String, Value)>> {
    let stored: Vec<&Stored> = STORED
        .iter()
        .filter(|flight| flight.levels.is_empty() || flight.levels.contains(&level))
        .collect();
    let parse = |flight: &Stored| Ok((flight.name.to_owned(), serde_json::from_str(flight.text)?));
    if asked.is_empty() {
        return stored
            .into_iter()
            .filter(|flight| flight.smooth == smooth)
            .map(parse)
            .collect();
    }
    let find = |asked: &String| {
        if let Some(flight) = stored.iter().find(|flight| flight.name == asked) {
            return parse(flight);
        }
        let path = Path::new(asked);
        if !virtual_fs::is_file(path) {
            let names: Vec<&str> = stored.iter().map(|flight| flight.name).collect();
            let names = names.join(", ");
            return Err(format!("{asked} is neither a file nor one of {names}").into());
        }
        let arguments: Value = serde_json::from_str(&virtual_fs::read_to_string(path)?)
            .map_err(|e| format!("{asked}: {e}"))?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Ok((name.into_owned(), arguments))
    };
    asked.iter().map(find).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// any level start where its camera is.
    #[test]
    fn the_stored_flights_are_whole() {
        for stored in STORED {
            let name = stored.name;
            let flight: Value = serde_json::from_str(stored.text).expect(name);
            let keys = flight["keys"].as_array().expect("keys");
            let seconds: Vec<f64> = keys
                .iter()
                .map(|key| key["seconds"].as_f64().expect("seconds"))
                .collect();
            assert_eq!(seconds[0], 0.0, "{name}");
            assert!(seconds.windows(2).all(|p| p[0] < p[1]), "{name}");
            if stored.levels.is_empty() {
                assert_eq!(flight["relative"], true, "{name}");
                for axis in ["x", "y", "z", "yaw", "pitch"] {
                    assert_eq!(keys[0][axis].as_f64(), Some(0.0), "{name} {axis}");
                }
            }
            if stored.smooth {
                // A picture stalls its frame, and a fixed step is not the
                // wall clock's motion.
                assert!(flight.get("captures").is_none(), "{name}");
                assert!(flight.get("step_seconds").is_none(), "{name}");
                continue;
            }
            let captures = flight["captures"].as_array().expect("captures");
            assert!(captures.len() >= 4, "{name}");
            assert!(captures.iter().all(|at| at
                .as_f64()
                .is_some_and(|at| at <= seconds[seconds.len() - 1])));
        }
    }

    /// long and fast as they say.
    #[test]
    fn the_planet_routes_go_over_the_round_ground() {
        /// The ground's distance from the planet's centre where they start.
        const GROUND: f64 = 6_371_109.5;
        let keys = |name: &str| -> Vec<(f64, f64, f64)> {
            let stored = STORED.iter().find(|flight| flight.name == name);
            let flight: Value = serde_json::from_str(stored.expect(name).text).expect(name);
            let number = |key: &Value, at: &str| key[at].as_f64().expect("a number");
            flight["keys"]
                .as_array()
                .expect("keys")
                .iter()
                .map(|key| {
                    let [x, y, z] = ["x", "y", "z"].map(|at| number(key, at));
                    let height = (x * x + y * y + z * z).sqrt() - GROUND;
                    (number(key, "seconds"), x, height)
                })
                .collect()
        };
        let near = |a: f64, b: f64| (a - b).abs() < 0.01;
        let cruise = keys("cruise");
        assert!(cruise.iter().all(|k| near(k.2, 40.0)), "{cruise:?}");
        assert!(cruise.iter().all(|k| near(k.1, 100.0 * k.0)));
        assert!(near(cruise[cruise.len() - 1].1, 1000.0));
        let crossing = keys("crossing");
        assert!(crossing.iter().all(|k| near(k.2, 200.0)), "{crossing:?}");
        assert!(crossing.iter().all(|k| near(k.1, 400.0 * k.0)));
        assert!(near(crossing[crossing.len() - 1].1, 4000.0));
        let descent = keys("descent");
        assert!(near(descent[0].2, 3000.0));
        let last = descent[descent.len() - 1];
        assert!(near(last.0, 10.0) && near(last.2, 40.0), "{last:?}");
        let heights: Vec<f64> = keys("updown").iter().map(|k| k.2.round()).collect();
        assert_eq!(heights, [20.0, 500.0, 20.0, 500.0, 20.0, 500.0, 20.0]);
    }
}
