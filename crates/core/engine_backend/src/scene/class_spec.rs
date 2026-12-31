//! A plugin's component classes, as its root registers them:
//! `p.components().class::<T>(ClassSpec { requires, systems, actor, gpu,
//! streams, scenery, solid, role, one_server, presentation })`.
//!
//! - **requires**: the classes placed with it. Placing the class (the
//!   editor's Add Component, a script's add:
//!   `pulsar_world_registry::place_component`) attaches each one the object
//!   lacks as its own component-instance entity, nested under it. Each must
//!   come from a plugin whose `class` contract the registering plugin
//!   requires; the loader refuses any other
//!   (`pulsar_world_registry::required_class`).
//! - **systems**: per-frame work ordered by labels
//!   (`pulsar_world_registry::systems`), run while the class is registered.
//! - **actor**: its lifecycle events, a capability table of its own
//!   (`pulsar_component_lifecycle`), never reflected methods: not reachable
//!   from Blueprints.
//! - **gpu**: the source rows the class derives and their join
//!   ([`SceneRowsRegistration`]).
//! - **streams**: how far it matters around its object, when an object that
//!   carries it may be taken out of the world while it is far away
//!   ([`crate::scene::level_streaming`]). Absent, its objects stay.
//! - **reach_assets**: the assets that is read from, for a class like a mesh:
//!   when one changes, what a level's files say of the reach is old.
//! - **as_loaded**: what its own loading changes of the value a level gives, so
//!   that streaming does not take it for something play changed
//!   ([`crate::scene::level_streaming::AsLoaded`]). For a class that `streams`.
//! - **scenery**: with `streams`, that it is only there to be seen: the game
//!   goes on the same without it. An object made of nothing else but
//!   [`StreamingRole::Passive`] data, with nothing solid in or above it, comes in
//!   from as far as the project's scenery distance says.
//! - **solid**: the same for a class bodies stand on or run into: its
//!   objects may leave the world too, but never from around a body
//!   ([`crate::scene::level_streaming::StreamingBodiesRegistration`]). In place
//!   of `streams`.
//! - **role**: for a class with neither, whether its objects may leave with
//!   what else they have: data that goes with its object, something that acts by
//!   itself, or something that is looked up from anywhere
//!   ([`crate::scene::level_streaming::StreamingRole`]).
//! - **one_server**: its objects act by themselves, so in a world that several
//!   servers share one of them alone has each ([`is_one_servers`]). Absent,
//!   they are scenery, which is on every server.
//! - **presentation**: its own card, or a facade: one card and one script
//!   component over itself and what it requires
//!   (`pulsar_world_registry::Presentation`).
//!
//! How others do it: Unity's `[RequireComponent(typeof(T))]` adds the
//! required component to the same GameObject when one is added (and keeps
//! it from being removed); another engine's actor classes create their default
//! subobjects in the constructor (`CreateDefaultSubobject`), and its
//! components tick in tick groups with prerequisites; Bevy 0.15's required
//! components insert defaults on the same entity. Ours attaches the
//! required classes as separate instances (component instances are
//! entities, `pulsar_scene_model::attachments`), so each keeps its own
//! identity, data and plugin: a disabled plugin's member loads unresolved
//! with its data, the rest keep working.

use crate::scene::level_streaming::{
    AsLoaded, Reach, ReachAssets, SolidClassRegistration, SolidReach, StreamingClassRegistration,
    StreamingRole, StreamingRoleRegistration,
};
use pulsar_component_lifecycle::ActorRegistration;
pub use pulsar_component_lifecycle::{
    Actor, ActorCx, ActorTable, ConstructInfo, ConstructReason, SessionKind, SessionScope,
    ViewPose, WorldActor,
};
use pulsar_plugins::PluginBuilder;
use pulsar_world_registry::{
    Presentation, System, SystemRegistration, WorldComponentClass, WorldComponentRegistration,
};

/// How a class is registered (see the module docs).
#[derive(Clone, Copy, Default)]
pub struct ClassSpec {
    /// Classes placed with it, by class name.
    pub requires: &'static [&'static str],
    /// Its per-frame systems, ordered by label.
    pub systems: &'static [System],
    /// Its lifecycle events (`begin_play`, `tick`, `end_play`): the
    /// capability registry's table, `ActorTable::of::<T>()`
    /// (`pulsar_component_lifecycle`).
    pub actor: Option<ActorTable>,
    /// The source rows it derives for its plugin's passes.
    #[cfg(feature = "render")]
    pub gpu: Option<ClassRows>,
    /// Its objects may leave the world while they are far away.
    pub streams: Option<Reach>,
    /// With `streams`: it is only there to be seen, so how much of it is in the
    /// world may differ from one machine to the next.
    pub scenery: bool,
    /// As `streams`, in metres whatever the object's scale: how far a sound is
    /// heard. Set one of the two.
    pub streams_metres: Option<Reach>,
    /// With either or `solid`, for a class whose reach is read from assets: which ones. A
    /// level's files say how far an object matters, and with this also as of
    /// which versions of them ([`crate::scene::level_streaming::heads`]). No tick
    /// asks for such a reach: it may read files.
    pub reach_assets: Option<ReachAssets>,
    /// With either, for a class whose loading fills in what a level may
    /// leave out.
    pub as_loaded: Option<AsLoaded>,
    /// As `streams`, for what is solid: how far its shape goes from its object.
    /// Instead of both.
    pub solid: Option<SolidReach>,
    /// Without any of these: whether its objects may leave the world
    /// all the same. Every class should say it; one that does not keeps its
    /// objects in the world.
    pub role: Option<StreamingRole>,
    /// Of several servers that share a world, one alone has its objects.
    pub one_server: bool,
    pub presentation: Presentation,
}

/// A class's source rows and their join: registered as the plugin's
/// [`SceneRowsRegistration`] named `name`.
#[cfg(feature = "render")]
#[derive(Clone, Copy)]
pub struct ClassRows {
    pub name: &'static str,
    pub register_columns:
        fn(&mut pulsar_scenedb::gpu::SceneGpuStore, &std::sync::Arc<wgpu::Device>),
    pub derivation: Option<
        fn(
            &wgpu::Device,
            helio_scene_join::RowJoinKeys,
        ) -> Box<dyn helio_scene_join::SceneDerivation>,
    >,
}

#[cfg(feature = "render")]
use super::SceneRowsRegistration;

/// A class whose objects one server alone has ([`ClassSpec::one_server`]).
pub struct OneServerClassRegistration {
    pub origin: &'static str,
    pub class_name: &'static str,
}

impl pulsar_plugins::Contribution for OneServerClassRegistration {
    const CATEGORY: &'static str = "level.one_server_class";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(OneServerClassRegistration);

/// Whether objects with a component of `class_name` act by themselves, so that
/// of several servers that share a world one alone has each.
pub fn is_one_servers(class_name: &str) -> bool {
    pulsar_plugins::registered::<OneServerClassRegistration>()
        .any(|registration| registration.class_name == class_name)
}

/// The component section of a plugin's builder.
pub struct Components<'b> {
    builder: &'b mut PluginBuilder,
}

impl Components<'_> {
    /// Register class `T` as `spec` says.
    pub fn class<T: WorldComponentClass>(&mut self, spec: ClassSpec) -> &mut Self {
        let origin = self.builder.origin();
        let registration = WorldComponentRegistration {
            origin,
            requires: spec.requires,
            presentation: spec.presentation,
            ..T::REGISTRATION
        };
        let class_name = registration.class_name;
        self.builder.add(registration);
        for system in spec.systems {
            self.builder.add(SystemRegistration {
                origin,
                class_name,
                system: *system,
            });
        }
        if let Some(table) = spec.actor {
            self.builder.add(ActorRegistration {
                origin,
                class_name,
                table,
            });
        }
        let reach = spec.streams.map(|reach| (reach, false));
        if let Some((reach, in_metres)) = reach.or(spec.streams_metres.map(|reach| (reach, true))) {
            self.builder.add(StreamingClassRegistration {
                origin,
                class_name,
                reach,
                in_metres,
                reach_assets: spec.reach_assets,
                scenery: spec.scenery && !in_metres,
                as_loaded: spec.as_loaded,
            });
        }
        if let Some(reach) = spec.solid {
            self.builder.add(SolidClassRegistration {
                origin,
                class_name,
                reach,
                reach_assets: spec.reach_assets,
            });
        }
        if let Some(role) = spec.role {
            self.builder.add(StreamingRoleRegistration {
                origin,
                class_name,
                role,
            });
        }
        if spec.one_server {
            self.builder
                .add(OneServerClassRegistration { origin, class_name });
        }
        #[cfg(feature = "render")]
        if let Some(rows) = spec.gpu {
            self.builder.add(SceneRowsRegistration {
                origin,
                name: rows.name,
                register_columns: rows.register_columns,
                derivation: rows.derivation,
            });
        }
        self
    }
}

/// `p.components()` on a plugin's builder.
pub trait ComponentsBuilder {
    fn components(&mut self) -> Components<'_>;
}

impl ComponentsBuilder for PluginBuilder {
    fn components(&mut self) -> Components<'_> {
        Components { builder: self }
    }
}
