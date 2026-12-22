//! The editor markers pass (`helio-pass-editor-markers`): its program is valid
//! WGSL, and the row it uploads is the row the program reads.

use helio_pass_editor_markers::GpuMarker;

fn module() -> naga::Module {
    let resolved = helio_core::shader::resolve(include_str!(
        "../../../../crates/renderer/helio/crates/passes/3d/helio-pass-editor-markers/shaders/editor_markers.wgsl"
    ));
    let module = naga::front::wgsl::parse_str(&resolved)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&resolved)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|error| panic!("{error:?}"));
    module
}

#[test]
fn the_editor_markers_program_validates() {
    let module = module();
    for entry in [
        "vs_head", "fs_head", "vs_plane", "fs_plane", "vs_laser", "fs_laser", "vs_tag", "fs_tag",
    ] {
        assert!(
            module.entry_points.iter().any(|point| point.name == entry),
            "the program has no entry point {entry}"
        );
    }
}

#[test]
fn the_uploaded_row_is_the_programs_marker() {
    let module = module();
    let (_, marker) = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("Marker"))
        .expect("the program declares Marker");
    let naga::TypeInner::Struct { span, members } = &marker.inner else {
        panic!("Marker is a struct");
    };
    assert_eq!(*span as usize, std::mem::size_of::<GpuMarker>());
    assert_eq!(members.len(), 9);
    let last = members.last().unwrap();
    assert_eq!(last.name.as_deref(), Some("label"));
    assert_eq!(last.offset as usize, std::mem::offset_of!(GpuMarker, label));
}

/// The node is the editor's: a packaged game's graphs lose it
/// (`helio_graph_asset::without_editor_only`), and the pass records nothing
/// outside the editor besides.
#[test]
fn the_editor_markers_node_is_editor_only() {
    let mut nodes = helio_feature_api::NodeRegistry::new();
    helio_feature_api::FeatureSet::new()
        .with(helio_pass_editor_markers::EditorMarkersFeature)
        .register_into(&mut nodes);
    let node = nodes
        .get(&helio_feature_api::pass_kind("editor_markers"))
        .expect("the feature registers its node");
    assert!(
        node.editor_only,
        "the editor markers node is not editor only"
    );
}
