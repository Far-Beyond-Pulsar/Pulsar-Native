//! What the vehicles plugin registers for a game (and the editor).

use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use vehicles_component::{MEMBERS, VehicleComponent};

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components().class::<VehicleComponent>(ClassSpec {
        requires: MEMBERS,
        ..ClassSpec::default()
    });
}

#[cfg(test)]
mod tests {
    /// Every registration of the plugin names this root, so it resolves to
    /// the plugin's id.
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(
            ours.iter()
                .any(|s| s.category == "component.class" && s.label.contains("VehicleComponent")),
            "{ours:?}"
        );
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.vehicles"),
                "{summary:?}"
            );
        }
    }
}
