//! Whose an object is when it stands deep under others, where what it says of
//! its own place and where it is in the world are in different zones.

use super::players::put_under;
use super::zones::{assert_stands, change_level, have, land_project, Land};
use super::*;

const NORTH: [bool; 3] = [true, false, false];
const WEST: [bool; 3] = [false, false, true];

/// The folders `a` in `b` in `c` in the level of `dir`, and `npc` in the
/// innermost. `a` stands at `x` in the north, turned about and four times as
/// large, so that what is in it at +x is at -x in the world.
fn three_folders(dir: &Project, x: f64, inner: f64, npc: f64) {
    change_level(dir, |level| {
        let folder = |id: &str, parent: Option<&str>, x: f64| {
            let mut folder = level["objects"][0].clone();
            folder["id"] = json!(id);
            folder["props"] = json!({});
            folder["transform"]["position"] = json!([x, 0.0, 0.0]);
            if let Some(parent) = parent {
                folder["parent"] = json!(parent);
            }
            folder
        };
        let mut a = folder("a", None, 0.0);
        a["transform"]["position"] = json!([x, 0.0, -30.0]);
        a["transform"]["rotation"] = json!([0.0, 180.0, 0.0]);
        a["transform"]["scale"] = json!([4.0, 4.0, 4.0]);
        let b = folder("b", Some("a"), inner);
        let c = folder("c", Some("b"), inner);
        let objects = level["objects"].as_array_mut().unwrap();
        let at = objects.iter().position(|it| it["id"] == "npc0").unwrap();
        let mut it = objects.remove(at);
        it["parent"] = json!("c");
        it["transform"]["position"] = json!([npc, 0.0, 0.0]);
        objects.extend([a, b, c, it]);
    });
}

/// Under folders only, where it is in the world says whose it is, however many
/// folders there are and whatever they do to what is in them.
#[test]
fn deep_in_folders_the_place_in_the_world_counts() {
    let dir = land_project(1);
    // 10 - 4 * (10 + 10 + 5): west, though every place it names is at +x.
    three_folders(&dir, 10.0, 10.0, 5.0);
    let mut land = Land::new(dir);
    land.until(|land| have(land, "npc0") == WEST);
    land.rest();
    assert_eq!(have(&mut land, "npc0"), WEST);
    assert_stands(&mut land, 2, "npc0", [-90.0, 0.0, -30.0]);
}

/// Moving the outermost folder takes what is deep in it to another zone.
#[test]
fn moving_an_outer_folder_hands_over_what_is_deep_in_it() {
    let dir = land_project(1);
    // 30 - 4 * (-1): north, though every place it names is at -x.
    three_folders(&dir, 30.0, -0.25, -0.5);
    let mut land = Land::new(dir);
    land.until(|land| have(land, "npc0") == NORTH);
    land.rest();
    assert_eq!(have(&mut land, "npc0"), NORTH);
    assert_stands(&mut land, 0, "npc0", [34.0, 0.0, -30.0]);

    land.put(0, "a", [-60.0, 0.0, -30.0]);
    land.until(|land| have(land, "npc0") == WEST);
    land.rest();
    assert_eq!(have(&mut land, "npc0"), WEST);
    assert_stands(&mut land, 2, "npc0", [-56.0, 0.0, -30.0]);
}

/// Under another thing, an object goes with that one, wherever it stands
/// itself. Taken out from under it, it goes by where it is.
#[test]
fn under_a_thing_its_own_place_does_not_count() {
    let dir = land_project(3);
    change_level(&dir, |level| {
        for object in level["objects"].as_array_mut().unwrap() {
            let (parent, x) = match object["id"].as_str() {
                Some("npc1") => ("npc0", 0.0),
                Some("npc2") => ("npc1", -70.0),
                _ => continue,
            };
            object["parent"] = json!(parent);
            object["transform"]["position"] = json!([x, 0.0, 0.0]);
        }
    });
    let mut land = Land::new(dir);
    land.rest();
    for id in ["npc0", "npc1", "npc2"] {
        assert_eq!(have(&mut land, id), NORTH, "{id} goes with npc0");
    }
    assert_stands(&mut land, 0, "npc2", [-40.0, 0.0, -30.0]);

    put_under(land.game(0), "npc2", None);
    land.until(|land| have(land, "npc2") == WEST);
    land.rest();
    assert_eq!(have(&mut land, "npc2"), WEST);
    assert_eq!(have(&mut land, "npc0"), NORTH);
    assert_eq!(have(&mut land, "npc1"), NORTH);
}
