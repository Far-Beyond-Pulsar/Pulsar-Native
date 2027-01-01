//! Every installed plugin turned off in turn (RT-003, PLUG-003): a project whose `Pulsar.toml`
//! disables it activates, loads a level and plays a frame of it, and nothing it (or a plugin that
//! cannot do without it) registers is handed out.
//!
//! CPU only: it runs in CI, where `absent_plugins` (which also renders) does not.

use std::collections::BTreeSet;
use std::path::Path;

use engine_backend::scene::{level_rules, RuntimeLevel, SceneWorldExt, SpawnObject};
use engine_backend::subsystems::render::helio_renderer::render_features;
use pulsar_events::EventHub;
use pulsar_plugins::{Owner, Summary};
use pulsar_world_registry::pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_world_registry::{
    component_id_for_class, tick_live_components, ComponentPayload, Session, SessionKind,
};
use serde_json::{json, Value};

use installed_plugins as _;

use crate::common::session::session;

/// The id of the plugin that submitted `summary`, or `None` for the engine's.
fn plugin_id(summary: &Summary) -> Option<&'static str> {
    match pulsar_plugins::owner_of(summary.origin) {
        Owner::Plugin(plugin) => Some(plugin.id.as_str()),
        Owner::Engine(_) | Owner::Unknown(_) => None,
    }
}

/// The ids of `category` that only disabled plugins register: what no registry may hand out. An id
/// an enabled plugin or the engine registers too (a stand-in) stays.
fn only_disabled(all: &[&Summary], disabled: &BTreeSet<&str>, category: &str) -> BTreeSet<String> {
    let (gone, kept): (Vec<&&Summary>, Vec<&&Summary>) = all
        .iter()
        .filter(|summary| summary.category == category)
        .partition(|summary| plugin_id(summary).is_some_and(|id| disabled.contains(id)));
    let kept: BTreeSet<&str> = kept.iter().map(|summary| summary.id.as_str()).collect();
    gone.iter()
        .filter(|summary| !kept.contains(summary.id.as_str()))
        .map(|summary| summary.id.clone())
        .collect()
}

/// A level with one object holding a record of each of `classes`.
fn write_level(project: &Path, classes: &BTreeSet<String>) -> std::path::PathBuf {
    let records: Vec<Value> = classes
        .iter()
        .enumerate()
        .map(|(index, class)| {
            json!({ "index": index, "class_name": class, "enabled": true,
                    "data": { "kept": "verbatim" } })
        })
        .collect();
    let level = json!({
        "version": "2.1",
        "objects": [{
            "id": "thing", "name": "Thing", "object_type": "Empty",
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "parent": null, "visible": true, "locked": false, "props": {}
        }],
        "components": { "thing": records },
        "metadata": {}
    });
    let path = project.join("optional.level");
    std::fs::write(&path, level.to_string()).unwrap();
    path
}

/// The project that disables plugin `id` starts, loads and plays, without what is disabled.
fn without(id: &str) {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::write(
        root.join("Pulsar.toml"),
        format!("[plugins]\n\"{id}\" = false\n"),
    )
    .unwrap();
    pulsar_plugins::activate_project(root, engine_state::project_plugins(root));
    engine_state::plugin_settings::activate(Some(root));

    let disabled: BTreeSet<&str> = pulsar_plugins::installed()
        .iter()
        .map(|plugin| plugin.id.as_str())
        .filter(|plugin| !pulsar_plugins::is_enabled(plugin))
        .collect();
    assert!(disabled.contains(id), "{id} is still enabled");

    // Nothing a disabled plugin registers is handed out, of any kind.
    let leaked: Vec<Summary> = pulsar_plugins::active_contributions()
        .into_iter()
        .filter(|summary| plugin_id(summary).is_some_and(|owner| disabled.contains(owner)))
        .collect();
    assert!(leaked.is_empty(), "without {id}: {leaked:#?}");

    // Nor by the registries the engine and the editor read.
    let contributions = pulsar_plugins::contributions();
    let all: Vec<&Summary> = contributions.iter().flat_map(Summary::flatten).collect();
    let classes = only_disabled(&all, &disabled, "component.class");
    for class in &classes {
        assert!(
            component_id_for_class(class).is_none(),
            "without {id}: the class {class} is registered"
        );
    }
    // A render feature's summary holds each feature (its passes) as a child.
    let features = render_features::plugin_features().ids();
    let gone_features: BTreeSet<&str> = contributions
        .iter()
        .filter(|s| {
            s.category == "render.features" && plugin_id(s).is_some_and(|p| disabled.contains(p))
        })
        .flat_map(|s| s.children.iter().map(|feature| feature.id.as_str()))
        .collect();
    let kept_features: BTreeSet<&str> = contributions
        .iter()
        .filter(|s| {
            s.category == "render.features" && !plugin_id(s).is_some_and(|p| disabled.contains(p))
        })
        .flat_map(|s| s.children.iter().map(|feature| feature.id.as_str()))
        .collect();
    for feature in gone_features.difference(&kept_features) {
        assert!(
            !features.contains(feature),
            "without {id}: the feature {feature} is in the renderer's set"
        );
    }
    let groups: BTreeSet<&str> = pulsar_settings::project::rendering::groups()
        .iter()
        .map(|group| group.key)
        .collect();
    for group in only_disabled(&all, &disabled, "settings.group") {
        assert!(
            !groups.contains(group.as_str()),
            "without {id}: the settings group {group} is listed"
        );
    }
    let entries: BTreeSet<&str> = ui_level_editor::extend::create_entries()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    for entry in only_disabled(&all, &disabled, "editor.create_entry") {
        assert!(
            !entries.contains(entry.as_str()),
            "without {id}: the Create entry {entry} is offered"
        );
    }

    // A level holding what is gone loads, keeps it as written and takes no more of it.
    let level = write_level(root, &classes);
    let scene = RuntimeLevel::load(&level)
        .unwrap_or_else(|error| panic!("without {id}: {error}"))
        .scene();
    let mut scene = scene.write();
    let thing = scene.world.entity_for("thing").unwrap();
    let records = pulsar_world_registry::component_records(&scene.world, thing);
    assert_eq!(records.len(), classes.len(), "without {id}: {records:?}");
    for record in &records {
        assert_eq!(record.data["kept"], json!("verbatim"), "without {id}");
    }
    for instance in attachments::instances(&scene.world, thing) {
        assert!(
            scene
                .world
                .get::<attachments::UnresolvedComponent>(instance)
                .is_some(),
            "without {id}: a disabled class was resolved"
        );
    }
    for class in &classes {
        assert_eq!(
            level_rules::check_new_component(&scene.world, class, None, true),
            Err(level_rules::NOT_REGISTERED),
            "without {id}: {class}"
        );
    }

    // What stays plays a frame without it: a consumer of an absent contract takes its stand-in.
    let enabled_classes: Vec<String> = pulsar_plugins::active_contributions()
        .into_iter()
        .filter(|s| s.category == "component.class")
        .map(|s| s.id)
        .collect();
    let world = &mut scene.world;
    for (n, class) in enabled_classes.iter().enumerate() {
        let owner = world
            .spawn_object(SpawnObject::new("Played").with_id(format!("played{n}")))
            .unwrap();
        // A class that refuses to stand on a bare object is not placed; the rest play.
        let _ = pulsar_world_registry::place_component(
            world,
            owner,
            NewInstance::new(class.as_str()),
            ComponentPayload::Default,
        );
    }
    let events = EventHub::new();
    let mut state = Session::new(SessionKind::Headless);
    tick_live_components(world, &events, 1.0 / 60.0, 1, &mut state);
    pulsar_world_registry::end_session(world, &events, &mut state);
}

#[test]
fn every_plugin_can_be_turned_off() {
    let _session = session();
    engine_state::EngineContext::new().set_global();
    let plugins: Vec<&str> = pulsar_plugins::installed()
        .iter()
        .map(|plugin| plugin.id.as_str())
        .collect();
    assert!(plugins.len() > 40, "{plugins:?}");
    for id in plugins {
        // Named first, so a panic below says which plugin was off.
        println!("without {id}");
        without(id);
    }
    pulsar_plugins::deactivate();
    engine_state::plugin_settings::activate(None);
}
