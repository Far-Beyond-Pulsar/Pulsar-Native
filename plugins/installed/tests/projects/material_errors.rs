//! The mistakes the material guide explains, and the message the compiler gives
//! for each. `--nocapture` prints the messages.

use std::collections::HashMap;

use installed_plugins::materials_plugin::materials_component::graph::compile_material_graph;
use installed_plugins::materials_plugin::materials_component::graph_preview::compile_graph;
use installed_plugins::materials_plugin::materials_component::preview_program::program_source;
use psgc::{Connection, ConnectionType, GraphDescription, NodeInstance, Position};

fn node(graph: &mut GraphDescription, id: &str, kind: &str) {
    graph.add_node(NodeInstance::new(id, kind, Position { x: 0.0, y: 0.0 }));
}

fn connect(graph: &mut GraphDescription, from: &str, to: &str, pin: &str) {
    graph.add_connection(Connection::new(
        from,
        "result",
        to,
        pin,
        ConnectionType::Data,
    ));
}

fn error_of(graph: &GraphDescription) -> String {
    let error = compile_material_graph(graph, &HashMap::new()).expect_err("the mistake is refused");
    println!("{}: {error}\n", graph.metadata.name);
    error
}

#[test]
fn a_texture_read_without_a_texture_is_named() {
    let mut graph = GraphDescription::new("no texture");
    node(&mut graph, "out", "fragment_output");
    node(&mut graph, "albedo", "sample_texture");
    connect(&mut graph, "albedo", "out", "base_color");
    let error = error_of(&graph);
    assert_eq!(
        error,
        "Texture read 'albedo' has no texture asset selected for `texture`"
    );
}

#[test]
fn nodes_that_feed_each_other_are_refused() {
    let mut graph = GraphDescription::new("loop");
    node(&mut graph, "out", "fragment_output");
    node(&mut graph, "first", "color_multiply");
    node(&mut graph, "second", "color_multiply");
    connect(&mut graph, "first", "second", "a");
    connect(&mut graph, "second", "first", "a");
    connect(&mut graph, "first", "out", "base_color");
    let error = error_of(&graph);
    assert!(error.starts_with("shader graph compile failed:"), "{error}");
}

/// The compiler writes a name for a node it does not know and nothing defines
/// it, so the editor's check of the finished shader is what refuses the graph.
#[test]
fn a_node_the_compiler_does_not_know_fails_the_shader_check() {
    let mut graph = GraphDescription::new("unknown node");
    node(&mut graph, "out", "fragment_output");
    node(&mut graph, "mystery", "color_of_the_week");
    connect(&mut graph, "mystery", "out", "base_color");
    let root = tempfile::tempdir().unwrap();
    let preview = compile_graph(&graph, root.path()).expect("the graph itself compiles");
    let source = program_source(&preview).unwrap();
    let error = naga::front::wgsl::parse_str(&source)
        .expect_err("the shader is refused")
        .emit_to_string(&source);
    println!("unknown node: {error}");
    assert!(
        error.contains("no definition in scope for identifier: `node_mystery_result`"),
        "{error}"
    );
}
