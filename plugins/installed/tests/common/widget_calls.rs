//! A widget with two parameters and a button, and the nodes its events and
//! calls make, for the widget script tests (each includes this file with
//! `#[path]`, beside `blueprint_game`).

#![allow(dead_code)]

use std::path::Path;

use engine_backend::{component_events, AssetEvents, ComponentData};
use installed_plugins::ui_editor_plugin::model::{Kind, Node, ValueClass, WidgetAsset};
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
