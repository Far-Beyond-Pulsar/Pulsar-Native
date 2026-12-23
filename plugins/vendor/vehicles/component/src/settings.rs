//! Project Settings > Vehicles. A running level takes a change with its next
//! frame.

use engine_state::settings::{
    ConfigManager, DropdownOption, FieldType, NS_PROJECT, NamespaceSchema, SchemaEntry, Validator,
};

/// The project settings owner.
pub const OWNER: &str = "vehicles";

/// What a project chose for all its vehicles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Wheels look for ground with a line, whatever their files ask for.
    pub rays_only: bool,
    /// Least parts a second a step is solved in ([`vehicles_sim::Step`]).
    pub inner_rate: f32,
    /// Vehicles are stepped on several threads from this many that move.
    pub parallel_from: usize,
    /// Wheels farther from the view than this, metres, are not moved.
    pub wheel_distance: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            rays_only: false,
            inner_rate: 480.0,
            parallel_from: 8,
            wheel_distance: 200.0,
        }
    }
}

impl Settings {
    /// The project's, the default for any that is missing.
    pub fn read(config: &ConfigManager) -> Self {
        let defaults = Self::default();
        let get = |key: &str| config.get(NS_PROJECT, OWNER, key).ok();
        let int = |key: &str, default: i64| {
            let value = get(key).and_then(|value| value.as_int().ok());
            value.unwrap_or(default).max(1)
        };
        Self {
            rays_only: get("max_contact_quality")
                .and_then(|value| value.as_str().ok().map(|word| word == "ray"))
                .unwrap_or(defaults.rays_only),
            inner_rate: int("inner_rate", defaults.inner_rate as i64) as f32,
            parallel_from: int("parallel_from", defaults.parallel_from as i64) as usize,
            wheel_distance: int("wheel_visual_distance", defaults.wheel_distance as i64) as f32,
        }
    }
}

fn slider(description: &str, label: &str, default: i64, (min, max): (i64, i64)) -> SchemaEntry {
    SchemaEntry::new(description, default)
        .label(label)
        .page("Simulation")
        .field_type(FieldType::Slider {
            min: min as f64,
            max: max as f64,
            step: 1.0,
        })
        .validator(Validator::int_range(min, max))
}

fn choice(description: &str, label: &str, page: &str, options: [(&str, &str); 2]) -> SchemaEntry {
    let shown = options.map(|(value, name)| DropdownOption::new(name, value));
    SchemaEntry::new(description, options[0].0)
        .label(label)
        .page(page)
        .field_type(FieldType::Dropdown {
            options: shown.to_vec(),
        })
}

/// Register the `project.vehicles` settings.
pub fn register(config: &'static ConfigManager) {
    let defaults = Settings::default();
    let schema = NamespaceSchema::new("Vehicles", "How cars, trucks and trailers are simulated")
        .setting(
            "max_contact_quality",
            choice(
                "How wheels may look for ground. Cylinder: the whole wheel rolls over kerbs. Ray: \
                 one line under each wheel, cheaper, and it jumps up kerbs",
                "Best Wheel Contact",
                "Simulation",
                [("cylinder", "Cylinder"), ("ray", "Ray")],
            ),
        )
        .setting(
            "inner_rate",
            slider(
                "Tires and engine are solved at least this many times a second. Higher is steadier \
                 for light wheels on strong engines, and costs in proportion",
                "Tire Rate (Hz)",
                defaults.inner_rate as i64,
                (240, 960),
            ),
        )
        .setting(
            "parallel_from",
            slider(
                "From this many moving vehicles on, several threads share them. It never changes \
                 how they drive",
                "Several Threads From",
                defaults.parallel_from as i64,
                (1, 256),
            ),
        )
        .setting(
            "wheel_visual_distance",
            slider(
                "Wheels of vehicles farther from the camera than this are not turned or moved. \
                 The vehicle still drives",
                "Wheel Distance (m)",
                defaults.wheel_distance as i64,
                (10, 5000),
            ),
        )
        .setting(
            "units",
            choice(
                "How the vehicle editors show speeds",
                "Speed Units",
                "Editors",
                [("kmh", "km/h"), ("mph", "mph")],
            ),
        );
    let _ = config.register(NS_PROJECT, OWNER, schema);
}

/// The layer for colliders a file puts on `layer`. A project that has no
/// layers has only `Default`, and is not told about each one it lacks.
pub(crate) fn layer<'a>(config: &ConfigManager, layer: &'a str) -> &'a str {
    let table = config.get(NS_PROJECT, "physics", "collision_layers").ok();
    let named = table.and_then(|table| table.as_str().ok().map(|path| !path.trim().is_empty()));
    if named.unwrap_or(false) {
        layer
    } else {
        "Default"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_without_choices_has_the_defaults() {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert_eq!(Settings::read(config), Settings::default());
        register(config);
        assert_eq!(Settings::read(config), Settings::default());
        let owner = config.owner_handle(NS_PROJECT, OWNER).unwrap();
        owner.set("max_contact_quality", "ray").unwrap();
        owner.set("inner_rate", 240_i64).unwrap();
        let chosen = Settings::read(config);
        assert!(chosen.rays_only);
        assert_eq!(chosen.inner_rate, 240.0);
        assert_eq!(layer(config, "Vehicle"), "Default");
    }
}
