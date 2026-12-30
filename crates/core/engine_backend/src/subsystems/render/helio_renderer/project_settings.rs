//! The project's renderer settings, read through Helio's description of
//! them (`helio_settings`, and the groups plugins register for their
//! features; `pulsar_settings::project::rendering` registers the same
//! descriptions). The editor viewport and the game build their renderers
//! from these.

use helio::helio_settings::{self, Group, Resolved};

/// `group`'s values in effect in the project settings: the stored ones
/// (defaults where unset or invalid), and what the choices they follow give. Resolved again only after a project setting changed
/// (`rendering.skip_unchanged_work`): passes and host parts ask every frame.
pub fn resolved(group: &'static Group) -> Resolved {
    let config = engine_state::settings::global_config();
    let mut cache = cache().lock().unwrap_or_else(|p| p.into_inner());
    cache.follow(config);
    if !cache.reuse {
        return resolved_from(config, group);
    }
    cache
        .groups
        .entry(group.key)
        .or_insert_with(|| resolved_from(config, group))
        .clone()
}

/// Whether per-frame state may be kept while what it is made of has not
/// changed (`rendering.skip_unchanged_work`). The host parts ask.
pub fn skip_unchanged_work() -> bool {
    let mut cache = cache().lock().unwrap_or_else(|p| p.into_inner());
    cache.follow(engine_state::settings::global_config());
    cache.reuse
}

/// The groups [`resolved`] has read from the process's project settings.
struct ResolvedCache {
    /// Counts project setting changes (the listener's).
    changes: Arc<AtomicU64>,
    /// The count `groups` and `reuse` were read at.
    seen: Option<u64>,
    reuse: bool,
    groups: std::collections::HashMap<&'static str, Resolved>,
    _listener: engine_state::settings::ListenerId,
}

impl ResolvedCache {
    /// Forget what was resolved before the last change.
    fn follow(&mut self, config: &engine_state::settings::ConfigManager) {
        let changes = self.changes.load(Ordering::Acquire);
        if self.seen == Some(changes) {
            return;
        }
        self.seen = Some(changes);
        self.groups.clear();
        self.reuse = resolved_from(config, &helio_settings::RENDERER).bool("skip_unchanged_work");
    }
}

fn cache() -> &'static std::sync::Mutex<ResolvedCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<ResolvedCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let changes = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&changes);
        // Listening before anything is read, so no change is missed.
        let listener = engine_state::settings::global_config().on_any_change(move |event| {
            if event.namespace == engine_state::settings::NS_PROJECT {
                counted.fetch_add(1, Ordering::AcqRel);
            }
        });
        std::sync::Mutex::new(ResolvedCache {
            changes,
            seen: None,
            reuse: true,
            groups: Default::default(),
            _listener: listener,
        })
    })
}

fn resolved_from(
    config: &engine_state::settings::ConfigManager,
    group: &'static Group,
) -> Resolved {
    pulsar_settings::project::rendering::resolve(config, group)
}

/// The renderer's settings.
pub fn renderer() -> Resolved {
    resolved(&helio_settings::RENDERER)
}

/// A renderer config with the project's renderer settings (`settings`);
/// plugins add their features' ([`super::render_features::configure`]).
pub fn renderer_config(
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    settings: &Resolved,
) -> helio::RendererConfig {
    configure(helio::RendererConfig::new(width, height, format), settings)
}

/// `config` with the project's renderer settings, the temporal resolve's preset
/// included.
pub fn configure(config: helio::RendererConfig, settings: &Resolved) -> helio::RendererConfig {
    let config = config.with_settings(settings);
    match helio::TsrQuality::of(settings) {
        Some(quality) => config.with_tsr_quality(quality),
        None => config.without_tsr(),
    }
}

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

/// The project settings the renderer's graph is built from: a change to
/// any of them rebuilds the graph, off the frame, while the old one draws
/// (live ones apply per frame).
#[derive(Clone)]
pub(super) struct ProjectGraphSettings {
    pub renderer: helio::helio_settings::Resolved,
    /// Every other group's (Helio's and the plugins' features'), in
    /// `pulsar_settings::project::rendering::groups` order.
    pub features: Vec<helio::helio_settings::Resolved>,
    /// Counts changes of the other project owners a plugin's renderer config
    /// is built from (`RendererOwnerRegistration`).
    owner_changes: u64,
}

/// The settings groups other than the renderer's own.
fn feature_groups() -> impl Iterator<Item = &'static Group> {
    pulsar_settings::project::rendering::groups()
        .into_iter()
        .filter(|group| !std::ptr::eq(*group, &helio_settings::RENDERER))
}

/// Resolve settings only when a relevant project value changes. Subscribe
/// before the first load, and clear the dirty bit before reading values so a
/// concurrent edit requests another refresh on the next frame.
pub(super) struct ProjectGraphSettingsCache {
    config: engine_state::settings::ConfigManager,
    dirty: Arc<AtomicBool>,
    owner_changes: Arc<AtomicU64>,
    _listener: engine_state::settings::ListenerId,
    current: Option<Arc<ProjectGraphSettings>>,
}

impl ProjectGraphSettingsCache {
    pub fn new() -> Self {
        // [`resolved`]'s cache must hear a change before this one does (listeners
        // run in the order they registered): a rebuild started for the change
        // this one saw reads its values from there.
        cache();
        Self::with_config(
            engine_state::settings::global_config().clone(),
            pulsar_settings::project::rendering::renderer_owners(),
        )
    }

    /// Watching the rendering groups of `config`, and `owners`: project
    /// owners a renderer config is also built from.
    fn with_config(
        config: engine_state::settings::ConfigManager,
        owners: Vec<&'static str>,
    ) -> Self {
        let dirty = Arc::new(AtomicBool::new(true));
        let changed = Arc::clone(&dirty);
        let owner_changes = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&owner_changes);
        let keys: Vec<&'static str> = pulsar_settings::project::rendering::groups()
            .into_iter()
            .map(|group| group.key)
            .collect();
        let listener = config.on_any_change(move |event| {
            if event.namespace != engine_state::settings::NS_PROJECT || event.owner.len() != 1 {
                return;
            }
            let owner = event.owner[0].as_str();
            let rebuilds = owners.contains(&owner);
            if rebuilds {
                counted.fetch_add(1, Ordering::AcqRel);
            }
            if rebuilds || keys.contains(&owner) {
                changed.store(true, Ordering::Release);
            }
        });
        Self {
            config,
            dirty,
            owner_changes,
            _listener: listener,
            current: None,
        }
    }

    pub fn load(&mut self) -> Arc<ProjectGraphSettings> {
        if self.dirty.load(Ordering::Acquire) || self.current.is_none() {
            self.dirty.store(false, Ordering::Release);
            self.current = Some(Arc::new(ProjectGraphSettings {
                renderer: resolved_from(&self.config, &helio_settings::RENDERER),
                features: feature_groups()
                    .map(|group| resolved_from(&self.config, group))
                    .collect(),
                owner_changes: self.owner_changes.load(Ordering::Acquire),
            }));
        }
        Arc::clone(self.current.as_ref().expect("settings loaded"))
    }
}

/// The project settings one renderer's graph was built from, beside those in
/// effect now: each renderer keeps its own, whatever hosts it, and asks at the
/// start of a frame whether it must rebuild.
pub(super) struct GraphSettingsRecord {
    cache: ProjectGraphSettingsCache,
    built_from: Arc<ProjectGraphSettings>,
    /// Those the newest frame was drawn with.
    drawn_with: Arc<ProjectGraphSettings>,
}

impl GraphSettingsRecord {
    /// Make it before the renderer reads the settings it is built from, so that
    /// a change made while it is built is not missed.
    pub fn new() -> Self {
        Self::over(ProjectGraphSettingsCache::new())
    }

    fn over(mut cache: ProjectGraphSettingsCache) -> Self {
        let built_from = cache.load();
        Self {
            cache,
            drawn_with: Arc::clone(&built_from),
            built_from,
        }
    }

    /// The settings in effect now.
    pub fn load(&mut self) -> Arc<ProjectGraphSettings> {
        self.cache.load()
    }

    /// The same, for the frame about to be drawn, which applies some itself.
    pub fn load_for_frame(&mut self) -> Arc<ProjectGraphSettings> {
        self.drawn_with = self.load();
        Arc::clone(&self.drawn_with)
    }

    /// Whether a setting changed since the newest frame: a host that draws on
    /// demand owes it one.
    pub fn needs_frame(&self) -> bool {
        self.cache.dirty.load(Ordering::Acquire)
            || !self
                .cache
                .current
                .as_ref()
                .is_some_and(|now| Arc::ptr_eq(now, &self.drawn_with))
    }

    /// What changed since the graph was built that only a rebuild applies, as
    /// `group.key` names, once: the caller rebuilds from the settings in effect
    /// now.
    pub fn take_rebuild(&mut self) -> Option<Vec<String>> {
        let now = self.cache.load();
        if Arc::ptr_eq(&self.built_from, &now) {
            return None;
        }
        let reasons =
            (!self.built_from.same_graph(&now)).then(|| self.built_from.rebuild_reasons(&now));
        self.built_from = now;
        reasons
    }
}

impl ProjectGraphSettings {
    pub fn same_graph(&self, other: &Self) -> bool {
        self.owner_changes == other.owner_changes
            && self.renderer.same_graph(&other.renderer)
            && self.features.len() == other.features.len()
            && self
                .features
                .iter()
                .zip(&other.features)
                .all(|(a, b)| a.same_graph(b))
    }

    /// What differs and rebuilds the graph, as `group.key` names, for the
    /// log line that says why a rebuild happened (each is a candidate to
    /// become `Applies::Live` when its pass can read it each frame).
    pub fn rebuild_reasons(&self, other: &Self) -> Vec<String> {
        let mut reasons: Vec<String> = Vec::new();
        if self.owner_changes != other.owner_changes {
            reasons.push("a renderer-config owner".to_string());
        }
        for (a, b) in std::iter::once((&self.renderer, &other.renderer))
            .chain(self.features.iter().zip(&other.features))
        {
            reasons.extend(
                a.rebuild_changes(b)
                    .map(|key| format!("{}.{key}", a.group().key)),
            );
        }
        reasons
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_state::settings::{ConfigManager, NamespaceSchema, SchemaEntry};

    #[test]
    fn settings_are_reused_until_a_relevant_value_changes() {
        let config = ConfigManager::new();
        let rendering = config
            .register(
                "project",
                "rendering",
                NamespaceSchema::new("Rendering", "test")
                    .setting("render_scale", SchemaEntry::new("Scale", 1.0)),
            )
            .unwrap();
        let unrelated = config
            .register(
                "editor",
                "rendering",
                NamespaceSchema::new("Editor", "test")
                    .setting("enabled", SchemaEntry::new("Enabled", true)),
            )
            .unwrap();
        let mut cache = ProjectGraphSettingsCache::with_config(config, vec![]);
        let first = cache.load();
        assert!(Arc::ptr_eq(&first, &cache.load()));
        unrelated.set("enabled", false).unwrap();
        assert!(Arc::ptr_eq(&first, &cache.load()));
        rendering.set("render_scale", 0.5).unwrap();
        let changed = cache.load();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(changed.renderer.number("render_scale"), 0.5);
        assert!(Arc::ptr_eq(&changed, &cache.load()));
    }

    /// Every host draws through a `SceneRenderer`, so the rebuild is asked for
    /// there and not only by the editor's viewport (#2856).
    #[test]
    fn a_renderer_is_told_to_rebuild_once_and_only_for_its_graph() {
        let config = ConfigManager::new();
        let rendering = config
            .register(
                "project",
                "rendering",
                NamespaceSchema::new("Rendering", "test")
                    .setting("render_scale", SchemaEntry::new("Scale", 1.0)),
            )
            .unwrap();
        let sampler = config
            .register(
                "project",
                "sampler",
                NamespaceSchema::new("Sampler", "test")
                    .setting("anisotropy", SchemaEntry::new("Anisotropy", 8_i64)),
            )
            .unwrap();
        let record = || {
            GraphSettingsRecord::over(ProjectGraphSettingsCache::with_config(
                config.clone(),
                vec!["sampler"],
            ))
        };
        let (mut window, mut eye) = (record(), record());
        assert_eq!(window.take_rebuild(), None);
        assert!(!window.needs_frame());

        rendering.set("render_scale", 0.5).unwrap();
        assert!(window.needs_frame());
        assert_eq!(window.take_rebuild(), None, "applied each frame");
        assert!(window.needs_frame(), "asking is not drawing");
        window.load_for_frame();
        assert!(!window.needs_frame(), "once");

        sampler.set("anisotropy", 16_i64).unwrap();
        // A frame reading the live settings first does not take the rebuild.
        window.load_for_frame();
        assert!(window.take_rebuild().is_some());
        assert_eq!(window.take_rebuild(), None);
        assert!(
            eye.take_rebuild().is_some(),
            "each renderer has its own record"
        );
    }

    #[test]
    fn the_viewport_field_of_view_changes_live() {
        assert_eq!(
            helio_settings::RENDERER
                .defaults()
                .number("camera_fov_y_degrees"),
            45.0
        );
        let config = ConfigManager::new();
        let rendering = config
            .register(
                "project",
                "rendering",
                NamespaceSchema::new("Rendering", "test")
                    .setting("camera_fov_y_degrees", SchemaEntry::new("FOV", 45.0)),
            )
            .unwrap();
        let mut cache = ProjectGraphSettingsCache::with_config(config, vec![]);
        let first = cache.load();
        rendering.set("camera_fov_y_degrees", 60.0).unwrap();
        let changed = cache.load();
        assert_eq!(changed.renderer.number("camera_fov_y_degrees"), 60.0);
        // Read each frame: no renderer rebuild.
        assert!(first.same_graph(&changed));
    }

    #[test]
    fn a_declared_owners_change_rebuilds_the_renderer() {
        let config = ConfigManager::new();
        let sampler = config
            .register(
                "project",
                "sampler",
                NamespaceSchema::new("Sampler", "test")
                    .setting("anisotropy", SchemaEntry::new("Anisotropy", 8_i64)),
            )
            .unwrap();
        let mut cache = ProjectGraphSettingsCache::with_config(config, vec!["sampler"]);
        let first = cache.load();
        sampler.set("anisotropy", 16_i64).unwrap();
        let changed = cache.load();
        assert!(!first.same_graph(&changed));
        assert!(changed.same_graph(&cache.load()));
        assert_eq!(first.rebuild_reasons(&changed), ["a renderer-config owner"]);
        assert!(first.rebuild_reasons(&first).is_empty());
    }
}
