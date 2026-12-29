//! The plant and the stored volume of the Clade regression case (`examples/clade_regress.rs`,
//! `plugins/vendor/meshes/regression/cases.toml`), checked on the CPU by `integration/clade_regress_fixture.rs`.
//!
//! Nothing is committed and nothing scanned is used: a small tree of the plant species generator
//! (the birch preset made smaller and sparser, a fixed seed) written into the run's project the way
//! the species panel saves it (`.plantsrc` and the `.mesh` beside it), with a stored foliage file
//! (`.foliage`) that stands three of it. No wind component: the stand is still.
#![allow(dead_code)]

use std::path::Path;

use installed_plugins::meshes_plugin::meshes_component::mesh_cache;
use installed_plugins::plant_species_plugin::plant_species_editor::utils::save;
use plant_species_gen::{Colonised, Foliage, Growth, Species};

pub const SEED: u64 = 28;
/// The frame, square.
pub const SIZE: u32 = 512;
/// `impostors.switch_size` of the case, display pixels.
pub const SWITCH_SIZE: i64 = 256;
/// `impostors.dissolve_band` of the case.
pub const DISSOLVE_BAND: f64 = 0.25;

/// The stored layer's file and its type's mesh, relative to the project.
pub const STAND_FILE: &str = "plants/stand.foliage";
pub const MESH_FILE: &str = "plants/tree.mesh";

pub fn species() -> Species {
    let mut species = plant_species_gen::species::birch();
    species.height = 6.0;
    species.crown_radius = 1.6;
    species.trunk_radius = 0.08;
    species.growth = Growth::Colonised(Colonised {
        attractors: 300,
        step: 0.18,
        influence: 8.0,
        kill: 2.0,
        gravity: 0.15,
        phototropism: 0.12,
        stems: 1,
    });
    species.twig_length = (0.25, 0.4);
    species.twig_spacing = 0.06;
    // Larger leaves than a birch's: fewer triangles, and visible at the case's frame.
    species.foliage = Foliage::Leaves {
        per_twig: (6, 9),
        length: (0.09, 0.14),
        width: 0.35,
        lobes: 0.0,
        rhombic: true,
        petiole: 0.02,
        tip_cluster: 0.1,
    };
    species.leaf_area_index = 2.0;
    species.twig_prototypes = 3;
    species
}

/// The stand as written into a project.
pub struct Stand {
    /// The type's reach at scale 1, metres (the stored file's).
    pub radius: f32,
    pub height: f32,
}

impl Stand {
    /// The distance at which the tree at scale 1 hands over to its impostor, for a frame [`SIZE`]
    /// high and a vertical field of view of `fov_y` radians (`representation.wgsl`; the render
    /// scale cancels: the switch size is scaled with the frame).
    pub fn handover(&self, fov_y: f32) -> f64 {
        let reach = f64::from(self.radius.max(self.height * 0.5));
        reach.max(4.0) / (f64::from(fov_y) * 0.5).tan() * f64::from(SIZE) / SWITCH_SIZE as f64
    }
}

/// Writes the plant into `project`.
pub fn write_plant(project: &Path) -> Result<Stand, String> {
    let source = plant_species_gen::generate(&species(), SEED);
    let path = save::plant_path(project, "plants", "tree").map_err(|e| format!("{e:?}"))?;
    match save::write(&source, &path, true)? {
        save::Saved::Written(_) => {}
        other => return Err(format!("the plant was not written: {other:?}")),
    }
    let mesh =
        engine_fs::virtual_fs::read_file(&save::mesh_path(&path)).map_err(|e| e.to_string())?;
    let bounds = mesh_cache::decode_asset(&mesh)
        .ok_or("the written mesh does not read")?
        .0
        .bounds;
    let radius = [bounds.min[0], bounds.max[0], bounds.min[2], bounds.max[2]]
        .into_iter()
        .fold(0.0f32, |reach, v| reach.max(v.abs()));
    Ok(Stand {
        radius,
        height: bounds.max[1],
    })
}

/// Writes a stored volume of `placed` trees into `project`.
pub fn write_stand(
    project: &Path,
    stand: &Stand,
    placed: impl IntoIterator<Item = helio_foliage_api::PlacedInstance>,
) -> Result<(), String> {
    let layer = helio_foliage_api::StoredFoliage::build(
        helio_foliage_api::DEFAULT_CELL_EDGE,
        vec![helio_foliage_api::StoredType {
            mesh: MESH_FILE.into(),
            materials: String::new(),
            radius: stand.radius,
            height: stand.height,
        }],
        placed,
    );
    engine_fs::virtual_fs::write_file(&project.join(STAND_FILE), &layer.encode())
        .map_err(|e| e.to_string())
}

/// Writes the plant and its stored volume into `project`. The two trees behind the subject stand
/// past the hand-over of every camera of the case, so they are always impostors.
pub fn write(project: &Path) -> Result<Stand, String> {
    let stand = write_plant(project)?;
    // The editor's default field of view places the two neighbours.
    let back = -1.3 * stand.handover(std::f32::consts::FRAC_PI_4);
    let plant = |x: f64, z: f64, yaw_degrees: f32| {
        helio_foliage_api::PlacedInstance::upright(0, [x, 0.0, z], yaw_degrees, 1.0)
    };
    write_stand(
        project,
        &stand,
        [
            plant(0.0, 0.0, 0.0),
            plant(-8.0, back, 110.0),
            plant(8.0, back, 230.0),
        ],
    )?;
    Ok(stand)
}
