//! The registrations a kind submits so the editor can pick its content and show
//! its icons: editor icons ([`ViewIconRegistration`]) and the pick contract
//! ([`super::pick::PickRegistration`], in `pick.rs`).
use glam::Vec2;
use pulsar_scenedb::{Entity, World};

/// A kind's editor icon (the lights' billboards): a camera-facing quad
/// drawn at a constant size on screen, which picking tests instead of a box.
/// The kind's plugin root submits one; picking names no kind.
pub struct ViewIconRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"lights.icons"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    /// `object`'s icon, when it has one of this kind: its width and height
    /// in world units per unit of view depth.
    pub icon: fn(world: &World, object: Entity) -> Option<[f32; 2]>,
}

impl pulsar_plugins::Contribution for ViewIconRegistration {
    const CATEGORY: &'static str = "render.view_icon";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewIconRegistration);

/// The image of a kind's editor icons, and the buffer of icon rows it is drawn
/// over. The viewport icon plugin draws every registered one; the engine knows
/// neither the kinds nor the pass.
pub struct ViewIconImageRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"lights.icon"`).
    pub name: &'static str,
    /// The key of the icon rows the kind publishes.
    pub rows: &'static str,
    /// A PNG, which each row's colour multiplies.
    pub png: &'static [u8],
}

impl pulsar_plugins::Contribution for ViewIconImageRegistration {
    const CATEGORY: &'static str = "render.view_icon_image";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewIconImageRegistration);

/// `object`'s editor icon size (the first [`ViewIconRegistration`] that has
/// one).
pub(super) fn view_icon(world: &World, object: Entity) -> Option<Vec2> {
    pulsar_plugins::registered::<ViewIconRegistration>()
        .find_map(|registration| (registration.icon)(world, object))
        .map(Vec2::from_array)
}
