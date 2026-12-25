//! What a game uses of a player's device that the system lets it have only
//! once it is declared in the app and the player agreed: a microphone.
//!
//! The plugin whose components use it says for which projects
//! ([`DeviceUseRegistration`]). Each platform declares it in its own way as
//! it packages the game ([`device_uses`]). Neither knows the other.

use std::collections::BTreeMap;
use std::path::Path;

/// Something systems ask the player about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceUse {
    Microphone,
}

/// A plugin's word on what games made with it use.
pub struct DeviceUseRegistration {
    /// The package that submitted it (`PluginBuilder::origin`).
    pub origin: &'static str,
    pub name: &'static str,
    pub uses: DeviceUse,
    /// Why the game of the project at the path uses it, as its players are
    /// told when they are asked. `None`: it does not. Reads files: called off
    /// the UI thread.
    pub reason: fn(&Path) -> Option<String>,
}

impl pulsar_plugins::Contribution for DeviceUseRegistration {
    const CATEGORY: &'static str = "build.device_use";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.into()
    }

    fn label(&self) -> String {
        self.name.into()
    }
}

pulsar_plugins::registration!(DeviceUseRegistration);

/// What the game of the project at `project_root` uses, by the enabled
/// plugins, and why: the first one's word for each.
pub fn device_uses(project_root: &Path) -> BTreeMap<DeviceUse, String> {
    let mut uses = BTreeMap::new();
    for plugin in pulsar_plugins::registered::<DeviceUseRegistration>() {
        if !uses.contains_key(&plugin.uses)
            && let Some(reason) = (plugin.reason)(project_root)
        {
            uses.insert(plugin.uses, reason);
        }
    }
    uses
}
