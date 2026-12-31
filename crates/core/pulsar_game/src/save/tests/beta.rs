//! A save that the first beta made, as a player still has it. The file stays as
//! it is: a later version that cannot load it any more fails here.

use std::path::PathBuf;

use serde_json::Value;

use super::{change_everything, describe, load, play, project, save, variable, HERO};

fn fixture(name: &str) -> PathBuf {
    let folder = "tests/fixtures/saves";
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(folder)
        .join(name)
}

/// The objects of a run with the save loaded, as they read in the fixture.
fn objects(game: &crate::tick::TickLoop) -> Value {
    let objects = describe(&game.scene_store.read().world);
    serde_json::from_str(&serde_json::to_string(&objects).unwrap()).unwrap()
}

#[test]
fn a_save_of_the_beta_loads_as_it_did_then() {
    let dir = project();
    let saves = super::new_game(dir.path()).save_store().unwrap();
    std::fs::create_dir_all(saves.dir()).unwrap();
    std::fs::copy(fixture("beta.save"), saves.dir().join("beta.save")).unwrap();

    let game = load(dir.path(), "beta");
    let then = std::fs::read_to_string(fixture("beta.json")).unwrap();
    let then: Value = serde_json::from_str(&then).unwrap();
    let now = objects(&game);
    // One by one: a component of today may have fields the beta did not know.
    for (id, object) in then.as_object().unwrap() {
        assert_eq!(now.get(id), Some(object), "{id}");
    }
    assert_eq!(
        now.as_object().unwrap().len(),
        then.as_object().unwrap().len()
    );
    use pulsar_script_vm::Value::Int;
    assert_eq!(variable(&game, "hero", HERO, "hits"), Int(12));
    assert_eq!(variable(&game, "Hero_rt1", HERO, "hits"), Int(3));
}

/// Makes the fixture of a release: check out the release, run it there and give
/// its files the release's name.
#[test]
#[ignore = "writes the fixture"]
fn write_the_fixture() {
    let dir = project();
    let mut game = play(dir.path());
    change_everything(&game);
    save(&mut game, "beta");
    let saves = game.save_store().unwrap();
    std::fs::create_dir_all(fixture("")).unwrap();
    std::fs::copy(saves.dir().join("beta.save"), fixture("beta.save")).unwrap();
    drop(game);
    let objects = objects(&load(dir.path(), "beta"));
    let text = serde_json::to_string_pretty(&objects).unwrap();
    std::fs::write(fixture("beta.json"), text + "\n").unwrap();
}
