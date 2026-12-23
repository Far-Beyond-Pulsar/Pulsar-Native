//! Blueprints written node by node and the projects around them, for the end-to-end tests (each includes
//! this file with `#[path]`).

#![allow(dead_code)]

use std::path::Path;

use serde_json::{json, Map, Value};

fn data(base: &str) -> Value {
    json!({ "Data": { "base_type": base, "wrappers": [], "is_wildcard": false } })
}

#[derive(Default)]
pub struct Graph {
    nodes: Vec<(
        String,
        String,
        Value,
        Vec<(String, Value)>,
        Vec<(String, Value)>,
    )>,
    edges: Vec<(String, String, String, String, bool)>,
}

impl Graph {
    pub fn node(
        &mut self,
        id: &str,
        node_type: &str,
        props: Value,
        inputs: &[(&str, &str)],
        outputs: &[(&str, &str)],
    ) {
        let pins = |pins: &[(&str, &str)]| {
            pins.iter()
                .map(|(name, ty)| {
                    let ty = match *ty {
                        "exec" => json!("Execution"),
                        base => data(base),
                    };
                    (name.to_string(), ty)
                })
                .collect()
        };
        self.nodes.push((
            id.into(),
            node_type.into(),
            props,
            pins(inputs),
            pins(outputs),
        ));
    }

    /// A literal on an unconnected input pin of the node `id`.
    pub fn property(&mut self, id: &str, pin: &str, value: Value) {
        let node = self
            .nodes
            .iter_mut()
            .find(|node| node.0 == id)
            .expect("the node was added");
        node.2[pin] = value;
    }

    pub fn then(&mut self, from: &str, pin: &str, to: &str) {
        self.edges
            .push((from.into(), pin.into(), to.into(), "exec".into(), true));
    }

    pub fn wire(&mut self, from: &str, pin: &str, to: &str, to_pin: &str) {
        self.edges
            .push((from.into(), pin.into(), to.into(), to_pin.into(), false));
    }

    // Recipes.

    pub fn event(&mut self, id: &str, node_type: &str, outputs: &[(&str, &str)]) {
        let mut all = vec![("Body", "exec")];
        all.extend_from_slice(outputs);
        self.node(id, node_type, json!({ "scope": "self" }), &[], &all);
    }

    /// An event of the whole game, not of this object.
    pub fn global_event(&mut self, id: &str, node_type: &str, outputs: &[(&str, &str)]) {
        let mut all = vec![("Body", "exec")];
        all.extend_from_slice(outputs);
        self.node(id, node_type, json!({ "scope": "global" }), &[], &all);
    }

    pub fn component_event(&mut self, id: &str, class: &str, member: &str) {
        self.node(
            id,
            &format!("event::on_component::{class}.{member}"),
            json!({ "component_type": class }),
            &[],
            &[("Body", "exec")],
        );
    }

    pub fn get(&mut self, id: &str, variable: &str, ty: &str) {
        self.node(
            id,
            &format!("get_{variable}"),
            json!({}),
            &[],
            &[("value", ty)],
        );
    }

    pub fn set(&mut self, id: &str, variable: &str, ty: &str, props: Value) {
        self.node(
            id,
            &format!("set_{variable}"),
            props,
            &[("exec", "exec"), ("value", ty)],
            &[("exec_out", "exec")],
        );
    }

    /// `variable += 1`, as nodes `<id>_get`, `<id>_add` and `<id>` (the set).
    pub fn increment(&mut self, id: &str, variable: &str) {
        self.get(&format!("{id}_get"), variable, "i64");
        self.node(
            &format!("{id}_add"),
            "add",
            json!({ "b": 1 }),
            &[("a", "i64"), ("b", "i64")],
            &[("result", "i64")],
        );
        self.set(id, variable, "i64", json!({}));
        self.wire(&format!("{id}_get"), "value", &format!("{id}_add"), "a");
        self.wire(&format!("{id}_add"), "result", id, "value");
    }

    pub fn concat(&mut self, id: &str, props: Value) {
        self.node(
            id,
            "string_concat",
            props,
            &[("a", "String"), ("b", "String")],
            &[("result", "String")],
        );
    }

    /// `order = order + text` (a literal), as `<id>_get`, `<id>_cat` and `<id>`.
    pub fn note(&mut self, id: &str, text: &str) {
        self.get(&format!("{id}_get"), "order", "String");
        self.concat(&format!("{id}_cat"), json!({ "b": text }));
        self.set(id, "order", "String", json!({}));
        self.wire(&format!("{id}_get"), "value", &format!("{id}_cat"), "a");
        self.wire(&format!("{id}_cat"), "result", id, "value");
    }

    pub fn native(&mut self, id: &str, name: &str, props: Value, params: &[(&str, &str)]) {
        let mut inputs = vec![("exec", "exec")];
        inputs.extend_from_slice(params);
        self.node(
            id,
            &format!("native::{name}"),
            props,
            &inputs,
            &[("exec_out", "exec")],
        );
    }

    /// `if variable == value`, as `<id>_get`, `<id>_eq` and `<id>` (a branch).
    pub fn when_equals(&mut self, id: &str, variable: &str, value: i64) {
        self.get(&format!("{id}_get"), variable, "i64");
        self.node(
            &format!("{id}_eq"),
            "equals",
            json!({ "b": value }),
            &[("a", "i64"), ("b", "i64")],
            &[("result", "bool")],
        );
        self.node(
            id,
            "branch",
            json!({}),
            &[("exec", "exec"), ("condition", "bool")],
            &[("True", "exec"), ("False", "exec")],
        );
        self.wire(&format!("{id}_get"), "value", &format!("{id}_eq"), "a");
        self.wire(&format!("{id}_eq"), "result", id, "condition");
    }

    pub fn blueprint(&self, variables: &[(&str, &str, &str)], traits: &[&str]) -> Value {
        let ids: Vec<String> = (0..self.edges.len()).map(|i| format!("c{i}")).collect();
        let wires = |node: &str, pin: &str, output: bool| -> Vec<&String> {
            self.edges
                .iter()
                .zip(&ids)
                .filter(|((from, from_pin, to, to_pin, _), _)| {
                    if output {
                        from == node && from_pin == pin
                    } else {
                        to == node && to_pin == pin
                    }
                })
                .map(|(_, id)| id)
                .collect()
        };
        let mut nodes = Map::new();
        for (index, (id, node_type, props, inputs, outputs)) in self.nodes.iter().enumerate() {
            let pins = |pins: &[(String, Value)], output: bool| -> Vec<Value> {
                pins.iter()
                    .map(|(name, ty)| {
                        json!({
                            "id": name, "name": name,
                            "pin_type": if output { "Output" } else { "Input" },
                            "data_type": ty,
                            "connected_to": wires(id, name, output),
                        })
                    })
                    .collect()
            };
            nodes.insert(
                id.clone(),
                json!({
                    "id": id, "node_type": node_type,
                    "position": { "x": (index % 8) * 260, "y": (index / 8) * 180 },
                    "properties": props,
                    "inputs": pins(inputs, false),
                    "outputs": pins(outputs, true),
                }),
            );
        }
        let connections: Vec<Value> = self
            .edges
            .iter()
            .zip(&ids)
            .map(|((from, pin, to, to_pin, exec), id)| {
                json!({
                    "id": id, "source_node": from, "source_pin": pin,
                    "target_node": to, "target_pin": to_pin,
                    "connection_type": if *exec { "Execution" } else { "Data" },
                })
            })
            .collect();
        let variables: Vec<Value> = variables
            .iter()
            .map(|(name, ty, default)| {
                json!({
                    "id": format!("var_{name}"), "name": name, "data_type": data(ty),
                    "default_value": default, "description": "",
                })
            })
            .collect();
        json!({
            "format_version": 2,
            "main_graph": {
                "nodes": nodes,
                "connections": connections,
                "metadata": { "name": "EventGraph", "description": "", "version": "1.0.0",
                    "created_at": "2026-11-26T00:00:00Z", "modified_at": "2026-11-26T00:00:00Z" },
                "comments": [],
                "custom_event_defs": {}
            },
            "subgraphs": [], "local_events": [], "variables": variables,
            "blueprint_metadata": {
                "blueprint_type": "Generic", "description": "", "category": "Test",
                "tags": [], "implemented_trait_ids": traits
            }
        })
    }
}

// ── A project and its package ───────────────────────────────────────────────

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn write_class(root: &Path, name: &str, id: &str, graph: &Value, components: Value) {
    let dir = root.join(format!("classes/{name}.class"));
    write(
        &dir.join("class.json"),
        &json!({ "class_id": id }).to_string(),
    );
    write(&dir.join("graph_save.json"), &graph.to_string());
    if components.as_array().is_some_and(|c| !c.is_empty()) {
        write(
            &dir.join("prefab.json"),
            &json!({ "prefab_version": 1, "name": name, "components": components }).to_string(),
        );
    }
}

pub fn object(id: &str, y: f64) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty",
        "transform": { "position": [0.0, y, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
        "parent": null, "visible": true, "locked": false, "props": {}
    })
}

pub fn component(class: &str, data: Value) -> Value {
    json!({ "class_name": class, "enabled": true, "data": data })
}

pub fn level(objects: Vec<Value>, components: Value, settings: Value) -> String {
    let mut world_settings = json!({ "pipeline_version": 1 });
    for (key, value) in settings.as_object().unwrap() {
        world_settings[key] = value.clone();
    }
    json!({
        "version": "2.2", "objects": objects, "components": components,
        "metadata": {}, "world_settings": world_settings
    })
    .to_string()
}

pub fn package_loose(project: &Path, out: &Path) -> pulsar_package::PackageReport {
    let mut options = pulsar_package::PackageOptions::new(project, out);
    options.loose = true;
    options.skip_build = true;
    pulsar_package::package(&options).unwrap_or_else(|e| panic!("packaging failed: {e}"))
}
