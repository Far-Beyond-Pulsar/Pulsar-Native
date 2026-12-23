//! A widget with two parameters and a button, and the nodes its events and
//! calls make, for the widget script tests (each includes this file with
//! `#[path]`, beside `blueprint_game`).

#![allow(dead_code)]

use std::path::Path;

use engine_backend::scene::{attachments, SceneWorldExt};
use engine_backend::{component_events, AssetEvents, ComponentData};
use installed_plugins::ui_editor_plugin::model::{Asset, Kind, Node, ValueClass, WidgetAsset};
use installed_plugins::ui_editor_plugin::widget_component::WidgetComponent;
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use serde_json::json;

use crate::blueprint_game::{write, Graph};

pub const WIDGET: &str = "ui/Hud.widget";

/// A `Percent` number, a `Title` text and a `Play` button.
pub fn widget() -> WidgetAsset {
    let mut widget = WidgetAsset::new();
    widget.add_parameter("Percent", ValueClass::Float);
    widget.add_parameter("Title", ValueClass::Text);
    let id = widget.alloc_id();
    widget
        .root
        .children
        .push(Node::new(id, "Play", Kind::Button));
    widget
}

pub fn write_widget(root: &Path, widget: &WidgetAsset) {
    write(&root.join(WIDGET), &widget.to_text());
}

/// What the class's widget component offers, as the palette reads it.
pub fn offered(root: &Path) -> AssetEvents {
    let data = json!({ "widget_asset": WIDGET });
    component_events(
        root,
        &[ComponentData {
            slot_id: "widget",
            class_name: "WidgetComponent",
            enabled: true,
            data: &data,
        }],
    )
    .remove(0)
}

/// A call node as the palette makes it, for the call titled `label`.
pub fn call(
    graph: &mut Graph,
    id: &str,
    offered: &AssetEvents,
    label: &str,
    inputs: &[(&str, &str)],
    outputs: &[(&str, &str)],
) {
    let call = offered
        .calls
        .iter()
        .find(|call| call.label == label)
        .unwrap_or_else(|| panic!("no call {label}"));
    let mut properties = serde_json::Map::new();
    for (name, value) in call.bound.iter().chain(&call.view.properties) {
        properties.insert(name.clone(), json!(value));
    }
    properties.insert("title".into(), json!(label));
    properties.insert("component_type".into(), json!("WidgetComponent"));
    properties.insert("asset".into(), json!(WIDGET));
    graph.node(
        id,
        &format!("asset_call::WidgetComponent::{}::{}", call.method, call.key),
        properties.into(),
        inputs,
        outputs,
    );
}

/// The member name of the button's Clicked event.
pub fn clicked(offered: &AssetEvents) -> String {
    let event = offered
        .catalog
        .events
        .iter()
        .find(|event| event.label == "Play Clicked")
        .expect("the button's event");
    match &event.descriptor.namespace {
        Some(namespace) => format!("{namespace}::{}", event.descriptor.name),
        None => event.descriptor.name.to_string(),
    }
}

/// On Begin Play sets the title; a click sets the percent and reads both
/// parameters back into variables.
pub fn graph(offered: &AssetEvents) -> Graph {
    let exec_in = [("exec", "exec"), ("component_ref", "WidgetComponent")];
    let exec_out = [("exec_out", "exec")];
    let mut g = Graph::default();
    g.event("begin", "begin_play", &[]);
    let mut set_title = exec_in.to_vec();
    set_title.push(("value", "String"));
    call(&mut g, "title", offered, "Set Title", &set_title, &exec_out);
    g.property("title", "value", json!("begun"));
    g.then("begin", "Body", "title");

    g.component_event("clicked", "WidgetComponent", &clicked(offered));
    let mut set_percent = exec_in.to_vec();
    set_percent.push(("value", "f64"));
    call(
        &mut g,
        "percent",
        offered,
        "Set Percent",
        &set_percent,
        &exec_out,
    );
    g.property("percent", "value", json!(0.75));
    let read = [("component_ref", "WidgetComponent")];
    call(
        &mut g,
        "read_percent",
        offered,
        "Get Percent",
        &read,
        &[("return_value", "f64")],
    );
    call(
        &mut g,
        "read_title",
        offered,
        "Get Title",
        &read,
        &[("return_value", "String")],
    );
    g.set("seen", "seen", "f64", json!({}));
    g.set("heading", "heading", "String", json!({}));
    g.wire("read_percent", "return_value", "seen", "value");
    g.wire("read_title", "return_value", "heading", "value");
    g.then("clicked", "Body", "percent");
    g.then("percent", "exec_out", "seen");
    g.then("seen", "exec_out", "heading");
    g
}

pub const VARIABLES: [(&str, &str, &str); 2] = [("seen", "f64", "0.0"), ("heading", "String", "")];

/// `(Percent, Title)` of the widget on `object`, and the script's `(seen,
/// heading)`.
pub fn state(game: &TickLoop, object: &str) -> (f64, String, f64, String) {
    let store = game.scene_store.read();
    let owner = store.world.entity_for(object).expect("the object");
    let widget = attachments::instances(&store.world, owner)
        .into_iter()
        .find_map(|instance| store.world.get::<WidgetComponent>(instance))
        .expect("a widget component");
    let percent = widget
        .parameter_value("Percent", ValueClass::Float)
        .as_f64()
        .expect("a number");
    let title = widget.parameter_value("Title", ValueClass::Text);
    let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
    let id = driver.instance_of(owner).expect("its script runs");
    let seen = match driver.runtime().variable(id, "seen") {
        Some(Script::Float(value)) => *value,
        other => panic!("seen: {other:?}"),
    };
    let heading = match driver.runtime().variable(id, "heading") {
        Some(Script::Str(value)) => value.to_string(),
        other => panic!("heading: {other:?}"),
    };
    (
        percent,
        title.as_str().unwrap_or_default().to_owned(),
        seen,
        heading,
    )
}

/// Press the button of the widget on `object`, as the pointer would.
pub fn click(game: &mut TickLoop, object: &str, event: &str) {
    let mut store = game.scene_store.write();
    let owner = store.world.entity_for(object).expect("the object");
    let instance = attachments::instances(&store.world, owner)
        .into_iter()
        .find(|instance| store.world.get::<WidgetComponent>(*instance).is_some())
        .expect("a widget component");
    pulsar_world_registry::queue_component_event(&mut store.world, instance, event, Vec::new());
}
