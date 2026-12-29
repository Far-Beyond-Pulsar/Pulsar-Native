//! A cable made of a mesh, from its file to the frame: the cable names a
//! `.mesh`, the meshes' host loads it into the shared pools for it, and the
//! editor's headless `HelioRenderer` draws copies of it along the cable. The
//! mesh is two blocks with a gap between them, so the picture tells it from
//! the round tube the cable is without one.
//!
//! Skipped without a GPU adapter; a software one will do.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins::cables_plugin::cables_component::{
    CableComponent, CableConnectorComponent, CableRenderMode, CableSurface,
};
use installed_plugins::meshes_plugin::helio_mesh_api::{MeshUpload, PackedVertex};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    content_id_for_bytes, encode_asset, ImportedSurfaceMaterial, MeshAssetUpload, MeshLocalBounds,
    MeshMaterialSlot, MeshSection,
};
use ui_level_editor::LevelEditorState;

#[path = "common/pictures.rs"]
mod pictures;
use pictures::{device, picture, SIDE};

/// Writes a mesh 4 long along z and 2 wide: a block in its first quarter and
/// one in its last.
fn write_blocks(path: &std::path::Path) {
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for start in [0.0, 3.0] {
        // The faces around the block, each a quad.
        for (from, to) in [
            ([-1.0, -1.0], [1.0, -1.0]),
            ([1.0, -1.0], [1.0, 1.0]),
            ([1.0, 1.0], [-1.0, 1.0]),
            ([-1.0, 1.0], [-1.0, -1.0]),
        ] {
            let base = vertices.len() as u32;
            for ([x, y], z) in [
                (from, start),
                (to, start),
                (to, start + 1.0),
                (from, start + 1.0),
            ] {
                vertices.push(PackedVertex::from_components(
                    [x, y, z],
                    [0.0, 1.0, 0.0],
                    [0.0; 2],
                    [1.0, 0.0, 0.0],
                    1.0,
                ));
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|corner| base + corner));
        }
    }
    let geometry = MeshUpload { vertices, indices };
    let asset = MeshAssetUpload {
        bounds: MeshLocalBounds::from_geometry(&geometry).expect("bounds"),
        sections: vec![MeshSection {
            first_index: 0,
            index_count: geometry.indices.len() as u32,
            material_slot: 0,
        }],
        material_slots: vec![MeshMaterialSlot {
            source_material: None,
            name: "blocks".into(),
            surface: ImportedSurfaceMaterial::default(),
            material_asset: String::new(),
        }],
        settings: Default::default(),
        geometry,
    };
    let id = content_id_for_bytes(&asset.geometry);
    std::fs::write(path, encode_asset(&asset, id)).expect("write the mesh");
}

/// A level with a red cable 4 m long, 0.2 m thick, along x at the origin.
fn level(mesh: &str) -> LevelEditorState {
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        let mut place = |name: &str, x: f64| {
            let object = world.spawn_object(SpawnObject::new(name)).expect("spawn");
            world
                .get_mut::<Transform>(object)
                .expect("a transform")
                .get_mut()
                .position = [x, 0.0, 0.0];
            object
        };
        let (cable, ends) = (place("cable", 0.0), [-2.0, 2.0].map(|x| place("end", x)));
        for end in ends {
            let connector = CableConnectorComponent {
                id: 1,
                enabled: true,
            };
            pulsar_world_registry::attach_value(&mut world, end, connector).expect("attach");
        }
        let component = CableComponent {
            render_mode: CableRenderMode::ThreeD,
            mesh: mesh.into(),
            surface: CableSurface::SolidColor,
            color: [1.0, 0.0, 0.0, 1.0],
            radius: 0.1,
            droop: 0.0,
            ..Default::default()
        };
        pulsar_world_registry::attach_value(&mut world, cable, component).expect("attach");
    }
    state
}

#[test]
fn a_cable_is_drawn_as_the_mesh_it_names() {
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let project = tempfile::tempdir().expect("a project folder");
    let root = project.path().canonicalize().expect("its path");
    write_blocks(&root.join("blocks.mesh"));
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());

    // How many separate stretches of the cable the picture shows.
    let stretches = |mesh: &str| {
        let picture = picture(&gpu, &level(mesh), [0.0, 0.0, 7.0]);
        let drawn: Vec<bool> = (0..SIDE as usize)
            .map(|x| {
                let column = picture.iter().skip(x).step_by(SIDE as usize);
                column.filter(|[r, g, _, _]| *r > 40 && *r > 2 * *g).count() > 0
            })
            .collect();
        println!(
            "{mesh:?}: {}",
            drawn
                .iter()
                .map(|&on| if on { '#' } else { '.' })
                .collect::<String>()
        );
        drawn.windows(2).filter(|pair| pair[1] && !pair[0]).count() + usize::from(drawn[0])
    };
    assert_eq!(stretches(""), 1, "the round tube is whole");
    // At a tenth of its size the mesh is 0.4 m long: ten copies, whose
    // neighbouring blocks touch, and the block each end begins and ends with.
    assert_eq!(stretches("blocks.mesh"), 11);
    assert_eq!(
        stretches("missing.mesh"),
        1,
        "a mesh that is not there leaves the tube"
    );
}
