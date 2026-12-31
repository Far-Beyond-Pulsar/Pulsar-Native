//! What plugins add to the renderer: the Helio features of the object kinds
//! they own (kinds neither Helio's presets nor this crate know) and those
//! features' settings. Every pipeline the engine runs builds over Helio's
//! default features and these: the default preset, the registered presets
//! and render-graph assets (`pipelines`).

use helio_feature_api::FeatureSet;
use helio_frame_api::upscale::UpscalerChoice;
use pulsar_settings::overrides::{SettingOverride, SettingRef};

/// A plugin's features and how they read the project's settings.
pub struct RenderFeatureRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// The plugin's features.
    pub features: fn() -> FeatureSet,
    /// Adds the plugin's feature settings to a renderer config, from the
    /// project's settings ([`super::project_settings::resolved`] of the
    /// groups the plugin registers in `pulsar_settings`).
    pub configure: fn(helio::RendererConfig) -> helio::RendererConfig,
}

/// The features' ids and, under each, the node kinds it registers (each
/// feature registers into a registry of its own here, so a node shows under
/// the feature that added it: `NodeRegistry::feature_nodes`) and the scene
/// buffers its passes read (`FeatureRegistrar::consumes`, category
/// `render.reads`, id the buffer key), which the catalog links to the plugin
/// providing each.
impl pulsar_plugins::Contribution for RenderFeatureRegistration {
    const CATEGORY: &'static str = "render.features";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        (self.features)().ids().join("+")
    }

    fn label(&self) -> String {
        "Render features".into()
    }

    fn children(&self) -> Vec<pulsar_plugins::Summary> {
        let features = (self.features)();
        let mut registry = helio_feature_api::NodeRegistry::new();
        let reads = features.register_into(&mut registry);
        let nodes = registry.feature_nodes();
        features
            .ids()
            .into_iter()
            .map(|feature| pulsar_plugins::Summary {
                children: nodes
                    .get(feature)
                    .into_iter()
                    .flatten()
                    .map(|kind| {
                        let title = registry
                            .get(kind)
                            .map_or_else(|| kind.to_string(), |node| node.title.clone());
                        pulsar_plugins::Summary::new("render.node", *kind, title, self.origin)
                    })
                    .chain(
                        reads
                            .iter()
                            .filter(|read| read.feature == feature)
                            .map(|read| {
                                pulsar_plugins::Summary::new(
                                    "render.reads",
                                    read.key,
                                    format!("{} ({} B rows)", read.key, read.row_bytes),
                                    self.origin,
                                )
                            }),
                    )
                    .collect(),
                ..pulsar_plugins::Summary::new("render.feature", feature, feature, self.origin)
            })
            .collect()
    }
}

pulsar_plugins::registration!(RenderFeatureRegistration);

/// The scene buffers the frame defines ([`helio_frame_api::FRAME_BUFFERS`]),
/// listed as the engine's so the plugin catalog links a feature's read of
/// one to the frame, not to a kind's contract.
pub struct FrameBuffersRegistration {
    /// `pulsar_plugins::engine_origin!()`: the frame is the engine's.
    pub origin: &'static str,
    pub keys: &'static [&'static str],
}

impl pulsar_plugins::Contribution for FrameBuffersRegistration {
    const CATEGORY: &'static str = "render.frame_buffers";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        "helio.frame".into()
    }

    fn label(&self) -> String {
        "Frame buffers".into()
    }

    fn children(&self) -> Vec<pulsar_plugins::Summary> {
        self.keys
            .iter()
            .map(|key| pulsar_plugins::Summary::new("render.frame_buffer", *key, *key, self.origin))
            .collect()
    }
}

pulsar_plugins::registration!(FrameBuffersRegistration);

inventory::submit! {
    FrameBuffersRegistration {
        origin: pulsar_plugins::engine_origin!(),
        keys: helio_frame_api::FRAME_BUFFERS,
    }
}

/// Every registered plugin's features: the aggregate the engine builds its
/// graphs over. It keeps no ownership; the plugin catalog
/// (`plugin_manager::catalog`) reads which plugin and feature brought each
/// node from the registrations themselves.
pub fn plugin_features() -> FeatureSet {
    pulsar_plugins::registered::<RenderFeatureRegistration>()
        .fold(FeatureSet::new(), |set, registration| {
            set.extended(&(registration.features)())
        })
}

/// The node kinds of the render features whose plugin is disabled, each with
/// the plugin's id: what a graph asset can still name that no longer exists.
/// (A registration whose origin is the engine's or no plugin's is never gated,
/// so it is never listed.)
pub fn disabled_feature_nodes() -> Vec<(String, &'static str)> {
    let mut absent = Vec::new();
    for registration in pulsar_plugins::all_registered::<RenderFeatureRegistration>() {
        if pulsar_plugins::origin_enabled(registration.origin) {
            continue;
        }
        let Some(plugin) = pulsar_plugins::plugin_of(registration.origin) else {
            continue;
        };
        let mut scratch = helio_feature_api::NodeRegistry::new();
        (registration.features)().register_into(&mut scratch);
        absent.extend(
            scratch
                .list()
                .into_iter()
                .map(|node| (node.kind.clone(), plugin.id.as_str())),
        );
    }
    absent
}

/// `config` with the project's settings of Helio's own features (the ambient
/// occlusion, which darkens the indirect light of creases finer than the
/// indirect diffuse resolves, and the denoiser) and every registered plugin's.
/// The plugins' upscalers are asked for anew each time ([`asked_anew`]).
pub fn configure(config: helio::RendererConfig) -> helio::RendererConfig {
    let occlusion = helio_presets::AoSettings::from_settings(&super::project_settings::resolved(
        &helio::helio_settings::AMBIENT_OCCLUSION,
    ));
    let denoiser = helio_presets::DenoiseSettings::from_settings(
        &super::project_settings::resolved(&helio::helio_settings::DENOISE),
    );
    let config = config.with_feature(occlusion).with_feature(denoiser);
    asked_anew(
        config,
        pulsar_plugins::registered::<RenderFeatureRegistration>()
            .map(|registration| registration.configure),
    )
}

/// `config` as `plugins` set it, starting with no upscaler asked for. A plugin
/// only ever adds its request to the [`UpscalerChoice`], so one kept from the
/// running renderer's config would hold a switched-off upscaler on.
fn asked_anew(
    config: helio::RendererConfig,
    plugins: impl Iterator<Item = fn(helio::RendererConfig) -> helio::RendererConfig>,
) -> helio::RendererConfig {
    plugins.fold(
        config.with_feature(UpscalerChoice::default()),
        |config, ask| ask(config),
    )
}

/// How much wider than its frame a camera's view must render, as whatever
/// owns the camera's optics says (a fisheye or barrel-distorted lens maps
/// past the frame and crops back). Submitted by that plugin.
pub struct ViewOverscanRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"lens.overscan"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    /// The overscan of `view` (1: none) in `world`.
    pub overscan: fn(&pulsar_scenedb::World, &ViewCamera) -> f32,
}

impl pulsar_plugins::Contribution for ViewOverscanRegistration {
    const CATEGORY: &'static str = "render.view_overscan";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewOverscanRegistration);

/// The largest overscan any registration asks of `view` (1: none).
pub fn view_overscan(world: &pulsar_scenedb::World, view: &ViewCamera) -> f32 {
    pulsar_plugins::registered::<ViewOverscanRegistration>()
        .map(|registration| (registration.overscan)(world, view))
        .fold(1.0, f32::max)
}

/// How optics bend a view's picture: from a place in the picture (0 to 1 from
/// its top left) to the place in the straight picture that is shown there,
/// which can be outside it.
pub type ViewRayMap = std::sync::Arc<dyn Fn([f32; 2]) -> [f32; 2] + Send + Sync>;

/// How a camera's optics bend its view, as whatever owns them says, so that a
/// click picks what the lens shows under it ([`super::DrawnLens`]). Submitted by
/// that plugin.
pub struct ViewRayMapRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"lens.ray_map"`).
    pub name: &'static str,
    /// The map of `view` in `world`; `None`: its picture is straight.
    pub ray_map: fn(&pulsar_scenedb::World, &ViewCamera) -> Option<ViewRayMap>,
}

impl pulsar_plugins::Contribution for ViewRayMapRegistration {
    const CATEGORY: &'static str = "render.view_ray_map";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewRayMapRegistration);

/// How `view`'s optics bend its picture (`None`: it is straight). The camera's
/// optics have one owner; were two to answer, the first registered wins.
pub fn view_ray_map(world: &pulsar_scenedb::World, view: &ViewCamera) -> Option<ViewRayMap> {
    pulsar_plugins::registered::<ViewRayMapRegistration>()
        .find_map(|registration| (registration.ray_map)(world, view))
}

/// The view a frame is drawn for, as a plugin's camera optics and per-view
/// settings pick theirs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCamera {
    pub view_id: u32,
    /// The object of the scene camera the view looks through; `None` for a
    /// host's own camera (the editor's, a free camera). What is on it is the
    /// view's before anything matched by `view_id`.
    pub object: Option<pulsar_scenedb::Entity>,
    /// Width over height.
    pub aspect: f32,
    /// Where the view is taken from, in the world.
    pub eye: glam::DVec3,
    /// Where it looks, in the world.
    pub forward: glam::Vec3,
    /// The cameras it stands between while it blends; empty while it looks
    /// through one.
    pub shares: crate::scene::CameraShares,
}

/// A kind whose pass matches its rows to a view tells that pass which row
/// this view's camera brings (`helio_frame_api::view::SelectedRow`), so the
/// GPU picks what the CPU did.
pub struct ViewSelectionRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"lens.selection"`).
    pub name: &'static str,
    /// Publishes this frame's choice for `view` into `payloads`; nothing when
    /// the camera brings none of its own.
    pub publish: fn(&pulsar_scenedb::World, &ViewCamera, &mut helio_core::ScenePayloads),
}

impl pulsar_plugins::Contribution for ViewSelectionRegistration {
    const CATEGORY: &'static str = "render.view_selection";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewSelectionRegistration);

/// Every registration's choice for `view`.
pub fn view_selections(
    world: &pulsar_scenedb::World,
    view: &ViewCamera,
    payloads: &mut helio_core::ScenePayloads,
) {
    for registration in pulsar_plugins::registered::<ViewSelectionRegistration>() {
        (registration.publish)(world, view, payloads);
    }
}

/// The vertical field of view a camera's view renders, as whatever owns the
/// camera's optics says (a lens renders the field of view of its focal length
/// on its sensor). Submitted by that plugin.
pub struct ViewFieldOfViewRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin
    /// (`"lens.field_of_view"`): what the plugin catalog lists it by.
    pub name: &'static str,
    /// The vertical field of view, radians, of `view` in `world`; `None`:
    /// the view keeps its own.
    pub field_of_view: fn(&pulsar_scenedb::World, &ViewCamera) -> Option<f32>,
    /// The object, or component instance, whose optics set `view`'s field of
    /// view; `None`: nothing does.
    pub source: fn(&pulsar_scenedb::World, &ViewCamera) -> Option<pulsar_scenedb::Entity>,
    /// The setting the field of view takes the place of in an editor
    /// viewport.
    pub overrides: SettingRef,
}

impl pulsar_plugins::Contribution for ViewFieldOfViewRegistration {
    const CATEGORY: &'static str = "render.view_field_of_view";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ViewFieldOfViewRegistration);

/// The vertical field of view, radians, a registration gives `view` (`None`:
/// none does, the view keeps its own). The camera's optics have one owner;
/// were two to answer, the first registered wins.
pub fn view_field_of_view(world: &pulsar_scenedb::World, view: &ViewCamera) -> Option<f32> {
    view_optics_field_of_view(world, view).map(|optics| optics.radians)
}

/// [`view_field_of_view`] with the registration that gave it.
pub fn view_optics_field_of_view(
    world: &pulsar_scenedb::World,
    view: &ViewCamera,
) -> Option<DrawnFieldOfView> {
    pulsar_plugins::registered::<ViewFieldOfViewRegistration>().find_map(|registration| {
        let radians = (registration.field_of_view)(world, view)?;
        Some(DrawnFieldOfView {
            radians,
            set_by: Some(registration.name),
        })
    })
}

/// The setting a plugin's optics replace in `view`, naming the object
/// that does it: `None` when `drawn` is the view's own field of view.
pub fn view_field_of_view_override(
    world: &pulsar_scenedb::World,
    view: &ViewCamera,
    drawn: DrawnFieldOfView,
) -> Option<SettingOverride> {
    let set_by = drawn.set_by?;
    let registration = pulsar_plugins::registered::<ViewFieldOfViewRegistration>()
        .find(|registration| registration.name == set_by)?;
    let source = (registration.source)(world, view)?;
    let object = pulsar_scene_model::attachments::object_of(world, source);
    Some(SettingOverride {
        setting: registration.overrides,
        object: world
            .get::<pulsar_scene_model::Name>(object)
            .map_or_else(|| "an unnamed object".to_owned(), |name| name.0.clone()),
        value: format!("{:.1}°", drawn.radians.to_degrees()),
    })
}

/// The resolutions the renderer draws at, and the upscaling preset that sets
/// the share between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawnResolution {
    /// Width and height the scene is rendered at.
    pub internal: [u32; 2],
    /// Width and height of the picture presented.
    pub output: [u32; 2],
    /// The preset in effect, by its `tsr_quality` setting value (`off` when
    /// frames are not upscaled temporally): under "Automatic", the one the
    /// scene's content and the size chose.
    pub upscaling: &'static str,
}

impl DrawnResolution {
    pub(super) fn of(config: &helio::RendererConfig) -> Self {
        let size = config.render_size();
        Self {
            internal: size.internal,
            output: size.output,
            upscaling: config.tsr_quality.map_or("off", helio::TsrQuality::name),
        }
    }
}

/// The vertical field of view a perspective frame drew with, and what set it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawnFieldOfView {
    pub radians: f32,
    /// The [`ViewFieldOfViewRegistration::name`] that set it; `None`: the
    /// view's own (an editor viewport's is the project setting
    /// `rendering.camera_fov_y_degrees`).
    pub set_by: Option<&'static str>,
}

/// A set of world-space lines an editor viewport draws for a plugin's kind
/// (a spline's curve), through the renderer's editor debug lines.
pub trait EditorLines: Send {
    /// The lines to draw now, when they changed since the last call
    /// (`None`: keep what is drawn).
    fn poll(&mut self, world: &pulsar_scenedb::World) -> Option<Vec<helio::WorldVertex>>;

    /// Whether this set shows a running game, and is drawn over one instead of
    /// an editor viewport's scene (a simulation's debug view). Such a set is
    /// empty unless the project asks for it.
    fn in_game(&self) -> bool {
        false
    }

    /// The same for triangles, three vertices each: a surface shown on the
    /// level, blended by its colour's alpha. Asked after [`Self::poll`].
    fn poll_triangles(
        &mut self,
        _world: &pulsar_scenedb::World,
    ) -> Option<Vec<helio::WorldVertex>> {
        None
    }
}

/// A plugin's editor line set: `name` is its debug-line group, `new` makes
/// one watching `world`. Submitted by the plugin's root crate.
pub struct EditorLinesRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub name: &'static str,
    pub new: fn(&pulsar_scenedb::World) -> Box<dyn EditorLines>,
}

impl pulsar_plugins::Contribution for EditorLinesRegistration {
    const CATEGORY: &'static str = "render.editor_lines";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(EditorLinesRegistration);

/// Every registered line set, watching `world`.
pub fn editor_lines(world: &pulsar_scenedb::World) -> Vec<(&'static str, Box<dyn EditorLines>)> {
    pulsar_plugins::registered::<EditorLinesRegistration>()
        .map(|registration| (registration.name, (registration.new)(world)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// The test plugins' switches: the card's vendor, and any card's.
        static ON: Cell<[bool; 2]> = const { Cell::new([false; 2]) };
    }

    fn cards(mut config: helio::RendererConfig) -> helio::RendererConfig {
        if ON.get()[0] {
            config
                .features
                .edit::<UpscalerChoice>()
                .prefer("test.cards");
        }
        config
    }

    fn any(mut config: helio::RendererConfig) -> helio::RendererConfig {
        if ON.get()[1] {
            config
                .features
                .edit::<UpscalerChoice>()
                .otherwise("test.any");
        }
        config
    }

    #[test]
    fn an_upscaler_switched_off_is_no_longer_asked_for() {
        let plugins: [fn(helio::RendererConfig) -> helio::RendererConfig; 2] = [cards, any];
        let mut config = helio::RendererConfig::new(64, 64, wgpu::TextureFormat::Rgba8Unorm);
        // The same config, configured again as a changed setting does.
        for on in [[true, true], [false, true], [true, false], [false, false]] {
            ON.set(on);
            config = asked_anew(config, plugins.into_iter());
            let choice = config.features.get::<UpscalerChoice>().unwrap();
            assert_eq!(
                [choice.asks_for("test.cards"), choice.asks_for("test.any")],
                on
            );
        }
        assert_eq!(
            config.features.get::<UpscalerChoice>(),
            Some(&UpscalerChoice::default())
        );
    }
}
