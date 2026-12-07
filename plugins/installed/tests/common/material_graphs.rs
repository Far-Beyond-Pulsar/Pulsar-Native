//! Material graph assets the acceptance tests draw with.

use std::path::Path;

pub fn write_png(path: &Path, size: u32, texel: impl Fn(u32, u32) -> [u8; 4]) {
    let pixels: Vec<u8> = (0..size * size)
        .flat_map(|i| texel(i % size, i / size))
        .collect();
    image::save_buffer(path, &pixels, size, size, image::ColorType::Rgba8).unwrap();
}

pub fn graph_node(id: &str, kind: &str) -> psgc::NodeInstance {
    use psgc::*;
    let meta = get_shader_nodes()
        .into_iter()
        .find(|m| m.name == kind)
        .unwrap_or_else(|| panic!("no shader node {kind}"));
    let mut node = NodeInstance::new(id, kind, Position { x: 0.0, y: 0.0 });
    for p in meta.params {
        node.inputs.push(PinInstance::new(
            &p.name,
            Pin::new(
                &p.name,
                &p.name,
                DataType::Data(TypeInfo::new(&p.param_type)),
                PinType::Input,
            ),
        ));
    }
    node
}

pub fn connect(graph: &mut psgc::GraphDescription, from: &str, to: &str, pin: &str) {
    graph.add_connection(psgc::Connection::new(
        from,
        "result",
        to,
        pin,
        psgc::ConnectionType::Data,
    ));
}

pub fn save_graph(folder: &Path, graph: &psgc::GraphDescription) -> String {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(
        folder.join("shader_graph_save.json"),
        serde_json::json!({ "main_graph": graph }).to_string(),
    )
    .unwrap();
    folder.to_string_lossy().replace('\\', "/")
}

/// A graph whose base colour is `texture` at the mesh UV (and, `masked`,
/// cut out by its alpha).
pub fn textured_graph(folder: &Path, texture: &Path, masked: bool) -> String {
    let mut graph = psgc::GraphDescription::new("ray tier textured");
    graph.add_node(graph_node("output", "fragment_output"));
    graph.add_node(graph_node("uv", "frag_uv"));
    let mut sample = graph_node("texture", "sample_texture");
    sample.properties.insert(
        "texture".into(),
        serde_json::json!(texture.to_string_lossy().replace('\\', "/")),
    );
    graph.add_node(sample);
    connect(&mut graph, "uv", "texture", "uv");
    connect(&mut graph, "texture", "output", "base_color");
    if masked {
        graph.add_node(graph_node("alpha", "component_a"));
        connect(&mut graph, "texture", "alpha", "vec");
        connect(&mut graph, "alpha", "output", "opacity_mask");
    }
    save_graph(folder, &graph)
}
