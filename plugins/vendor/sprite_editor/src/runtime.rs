//! What the plugin registers for a game (and the editor).

use engine_backend::scene::class_spec::ActorTable;
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use sprite_component::SpriteAnimatorComponent;

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ───────────────────────────────────────────────────
    // Lifecycle: the animator ticks while a session plays and drives the
    // object's `SpriteComponent` (`sprite_component::animator`).
    p.components().class::<SpriteAnimatorComponent>(ClassSpec {
        actor: Some(ActorTable::of_world::<SpriteAnimatorComponent>()),
        ..ClassSpec::default()
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(
            ours.iter()
                .any(|summary| summary.category == "component.class")
        );
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.sprite_editor"),
                "{summary:?}"
            );
        }
    }

    #[test]
    fn the_animator_registers_under_its_class_name() {
        assert_eq!(
            sprite_component::ANIMATOR_CLASS_NAME,
            "SpriteAnimatorComponent"
        );
    }
}
