//! How the component reaches the picture: the scene publishes a value each frame, and the feature's
//! node puts the pass that reads it into the frame.

use std::any::Any;
use std::sync::Arc;

use engine_backend::subsystems::render::RenderFeatureRegistration;
use helio_feature_api::{Feature, FeatureRegistrar, FeatureSet, pass_node};
use helio_frame_api::{FrameNode, Slot};
use pulsar_scene_model::attachments::enabled_components;
use pulsar_scenedb::World;
use pulsar_world_registry::ScenePayloadRegistration;

use crate::ScreenTintComponent;
use crate::pass::{TINT, Tint, TintPass, TintPorts};

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.add(ScenePayloadRegistration {
        origin: p.origin(),
        key: TINT.key(),
        publish,
        settling: |_| false,
    });
    p.add(RenderFeatureRegistration {
        origin: p.origin(),
        features: || FeatureSet::new().with(TintFeature),
        configure: |config| config,
    });
}

/// The strongest tint of the level. `None`, and no work for the pass, where there is none.
fn publish(world: &World, _problems: &mut Vec<String>) -> Option<Arc<dyn Any + Send + Sync>> {
    let tints = enabled_components::<ScreenTintComponent>(world).map(|(_, _, tint)| tint);
    let tint = tints.max_by(|a, b| a.strength.total_cmp(&b.strength))?;
    let [r, g, b] = tint.color;
    let strength = tint.strength.clamp(0.0, 1.0);
    (strength > 0.0).then(|| Arc::new(Tint([r, g, b, strength])) as _)
}

struct TintFeature;

impl Feature for TintFeature {
    fn id(&self) -> &'static str {
        "example.tint"
    }

    fn register(&self, registrar: &mut FeatureRegistrar<'_>) {
        // An edit of the shader is seen while the editor runs.
        registrar.swappable::<TintPass>();
        registrar.node(
            pass_node(
                "example_tint",
                "Screen Tint",
                "Passes: Example",
                "Mixes the level's screen tint into the picture.",
                |build| {
                    let pass = TintPass::new(build.env.device, build.env.scene_format());
                    build.graph.add_pass(Box::new(pass));
                    Ok(())
                },
            )
            .with_ports::<TintPorts>()
            // Before the tone map, so a colour brighter than white stays one.
            .in_slot(Slot::Resolved, 100)
            .main_only(),
        );
    }
}
