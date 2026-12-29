//! The fixture of the Clade render regression case is the same every time: its files, and what the
//! Clade cook makes of them. A case whose plant changed between runs would measure the plant.

use crate::common::clade_plant;
use crate::common::session::session;

use helio_clade_build::cook::{cook_layered, CookOptions};
use helio_clade_build::layer::Layer;
use helio_clade_format::source::PlantSource;
use installed_plugins::meshes_plugin::meshes_component::clade_vg_cook;

/// The written files and the cooked `.clade` and composed plant.
fn run() -> Vec<(&'static str, Vec<u8>)> {
    let project = tempfile::tempdir().expect("a project folder");
    clade_plant::write(project.path()).expect("the fixture");
    let mut out: Vec<_> = [
        "plants/tree.plantsrc",
        clade_plant::MESH_FILE,
        clade_plant::STAND_FILE,
    ]
    .into_iter()
    .map(|file| {
        (
            file,
            engine_fs::virtual_fs::read_file(&project.path().join(file)).expect(file),
        )
    })
    .collect();
    let bytes = &out[0].1;
    let source = PlantSource::decode(bytes).expect("the source reads");
    // Small enough to generate and cook in every run of the case.
    let drawn = source.drawn_triangles();
    assert!((5_000..400_000).contains(&drawn), "{drawn} triangles drawn");
    let (plant, _, notes) = cook_layered(
        &source,
        helio_clade_format::fnv1a64(bytes),
        &Layer::default(),
        &CookOptions::DEFAULT,
    );
    assert!(notes.orphans.is_empty() && notes.unknown_materials.is_empty());
    let (composed, hierarchy) = clade_vg_cook::cook(&plant).expect("the composed plant");
    assert!(!composed.prototypes.is_empty() && !composed.placements.is_empty());
    for failure in hierarchy.failures() {
        println!("fidelity gate: {}", failure.title);
    }
    out.push(("clade", plant.encode().expect("the cooked plant")));
    out.push(("cladevg", composed.encode()));
    out
}

#[test]
fn the_fixture_cooks_to_the_same_bytes_twice() {
    let _session = session();
    let (first, second) = (run(), run());
    for ((name, a), (_, b)) in first.iter().zip(&second) {
        assert!(
            a == b,
            "{name} differs between two runs ({} and {} bytes)",
            a.len(),
            b.len()
        );
    }
}
