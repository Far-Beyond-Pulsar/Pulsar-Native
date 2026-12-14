use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, ListenerId, NamespaceSchema, OwnerHandle,
    SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "vr";
pub const DOMINANT_HAND: &str = "dominant_hand";
const ANIMATE_PANELS: &str = "animate_panels";

struct Number {
    key: &'static str,
    default: f64,
    min: f64,
    max: f64,
    step: f64,
}

impl Number {
    const fn new(key: &'static str, default: f64, min: f64, max: f64, step: f64) -> Self {
        Self {
            key,
            default,
            min,
            max,
            step,
        }
    }

    fn field(&self, label: &str, description: &str, page: &str) -> SchemaEntry {
        SchemaEntry::new(description, self.default)
            .label(label)
            .page(page)
            .field_type(FieldType::Slider {
                min: self.min,
                max: self.max,
                step: self.step,
            })
            .validator(Validator::float_range(self.min, self.max))
    }

    fn read(&self, owner: Option<&OwnerHandle>) -> f64 {
        owner
            .and_then(|owner| owner.get(self.key).ok())
            .and_then(|value| value.as_float().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(self.default)
            .clamp(self.min, self.max)
    }
}

const SCALE: Number = Number::new("interface_scale", 100., 75., 175., 5.);
const DISTANCE: Number = Number::new("floating_panel_distance", 1.05, 0.6, 2.5, 0.05);
const SCROLL: Number = Number::new("panel_scroll_speed", 900., 150., 1800., 50.);
const FLY: Number = Number::new("flight_speed", 4., 0., 12., 0.25);
const RISE: Number = Number::new("vertical_speed", 2.5, 0., 8., 0.25);
const TURN: Number = Number::new("snap_turn_angle", 30., 0., 90., 5.);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Navigation {
    pub flight_speed: f64,
    pub vertical_speed: f64,
    pub snap_turn_radians: f64,
}

impl Default for Navigation {
    fn default() -> Self {
        Self::read(None)
    }
}

impl Navigation {
    fn read(owner: Option<&OwnerHandle>) -> Self {
        Self {
            flight_speed: FLY.read(owner),
            vertical_speed: RISE.read(owner),
            snap_turn_radians: TURN.read(owner).to_radians(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Preferences {
    pub interface_scale: f64,
    pub floating_panel_distance: f64,
    pub panel_scroll_speed: f64,
    pub animate_panels: bool,
    pub navigation: Navigation,
}

impl Preferences {
    fn read(owner: Option<&OwnerHandle>) -> Self {
        Self {
            interface_scale: SCALE.read(owner) / 100.,
            floating_panel_distance: DISTANCE.read(owner),
            panel_scroll_speed: SCROLL.read(owner),
            animate_panels: owner
                .and_then(|owner| owner.get(ANIMATE_PANELS).ok())
                .and_then(|value| value.as_bool().ok())
                .unwrap_or(true),
            navigation: Navigation::read(owner),
        }
    }
}

/// A settings snapshot for a VR loop. Steady frames only check a dirty bit.
pub struct Watch {
    owner: Option<OwnerHandle>,
    changed: Arc<AtomicBool>,
    _listener: Option<ListenerId>,
    current: Preferences,
}

impl Watch {
    pub fn new(cfg: &ConfigManager) -> Self {
        let owner = cfg.owner_handle(NS, OWNER);
        let changed = Arc::new(AtomicBool::new(false));
        let listener = owner.as_ref().map(|owner| {
            let changed = changed.clone();
            owner.on_any_change(move |_| changed.store(true, Ordering::Release))
        });
        let current = Preferences::read(owner.as_ref());
        Self {
            owner,
            changed,
            _listener: listener,
            current,
        }
    }

    pub fn current(&mut self) -> Preferences {
        if self.changed.load(Ordering::Relaxed) && self.changed.swap(false, Ordering::AcqRel) {
            self.current = Preferences::read(self.owner.as_ref());
        }
        self.current
    }
}

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("VR", "Editing in virtual reality")
        .setting(
            SCALE.key,
            SCALE.field(
                "Editor Interface Scale (%)",
                "Resize editor panels and the hand dock in VR",
                "Interface",
            ),
        )
        .setting(
            DISTANCE.key,
            DISTANCE.field(
                "Floating Panel Distance (m)",
                "Distance in front of you when you float or reposition a panel",
                "Interface",
            ),
        )
        .setting(
            ANIMATE_PANELS,
            SchemaEntry::new("Slide view-attached panels into place when they open", true)
                .label("Animate View Panels")
                .page("Interface")
                .field_type(FieldType::Checkbox),
        )
        .setting(
            DOMINANT_HAND,
            SchemaEntry::new(
                "The hand that points and holds the cursor. The other carries the panels",
                "right",
            )
            .label("Dominant Hand")
            .page("Controls")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Right", "right"),
                    DropdownOption::new("Left", "left"),
                ],
            })
            .validator(Validator::string_one_of(["right", "left"])),
        )
        .setting(
            SCROLL.key,
            SCROLL.field(
                "Panel Scroll Speed (px/s)",
                "How fast the dominant stick scrolls a panel at full tilt",
                "Controls",
            ),
        )
        .setting(
            FLY.key,
            FLY.field(
                "Flight Speed (m/s)",
                "Horizontal movement speed at full stick tilt. Set to zero to disable",
                "Movement",
            ),
        )
        .setting(
            RISE.key,
            RISE.field(
                "Vertical Flight Speed (m/s)",
                "Movement speed while flying up or down. Set to zero to disable",
                "Movement",
            ),
        )
        .setting(
            TURN.key,
            TURN.field(
                "Snap Turn Angle (°)",
                "Degrees per snap turn. Set to zero to disable",
                "Movement",
            ),
        );

    let _ = cfg.register(NS, OWNER, schema);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_vr_loops_see_updated_preferences() {
        let config = Box::leak(Box::new(ConfigManager::new()));
        register(config);
        let mut watch = Watch::new(config);
        assert_eq!(watch.current().interface_scale, 1.0);
        let owner = config.owner_handle(NS, OWNER).unwrap();
        owner.set(SCALE.key, 150.0).unwrap();
        owner.set(TURN.key, 0.0).unwrap();
        let current = watch.current();
        assert_eq!(current.interface_scale, 1.5);
        assert_eq!(current.navigation.snap_turn_radians, 0.0);
    }
}
