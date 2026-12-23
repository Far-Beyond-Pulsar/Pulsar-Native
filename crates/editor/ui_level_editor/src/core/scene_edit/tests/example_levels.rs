//! The example projects' levels open.

use std::path::Path;

use engine_backend::scene::new_scene;
use installed_plugins as _;

use super::super::level_io;

#[test]
fn every_example_level_opens() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/examples");
    let mut opened = 0;
    for project in std::fs::read_dir(examples).unwrap() {
        let level = project.unwrap().path().join("scene/default.level");
        if !level.is_file() {
            continue;
        }
        let mut scene = new_scene();
        level_io::load_from_file(&mut scene.world, &level)
            .unwrap_or_else(|error| panic!("{}: {error}", level.display()));
        opened += 1;
    }
    assert!(opened > 0, "no example has a level");
}
