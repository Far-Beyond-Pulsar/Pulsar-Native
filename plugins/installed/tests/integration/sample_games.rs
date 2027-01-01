//! The `first_person`, `platformer_2d` and `portal_walk` samples in `assets/examples`, each
//! packaged and played headless: the switches open the door and the way out
//! wins, and the 2D hero walks, takes a gem and jumps.

use installed_plugins as _;

use crate::common::sample_play::{play, play_first_person, step, Do, Seen};

#[test]
fn first_person_sample_is_played_to_the_end() {
    play_first_person("first_person", |_| {});
}

/// The same game with its four classes as Blueprints.
#[test]
fn first_person_blueprint_sample_is_played_to_the_end() {
    play_first_person("first_person_blueprint", |_| {});
}

#[test]
fn platformer_2d_sample_hero_walks_takes_a_gem_and_jumps() {
    let at = |seen: &Seen| seen.position.expect("the hero");
    let steps = vec![
        step("the hero stands", Do::Nothing, 60, |now, _| {
            now.position.is_some_and(|p| (p[1] - 0.5).abs() < 0.1) && now.counter == "Gems 0 / 4"
        }),
        step(
            "walking takes the first gem",
            Do::Press("Keyboard.KeyD"),
            1,
            |now, _| now.counter == "Gems 1 / 4",
        ),
        step(
            "the hero stops",
            Do::Release("Keyboard.KeyD"),
            10,
            |_, _| true,
        ),
        step("and stays", Do::Nothing, 20, move |now, before| {
            (at(now)[0] - at(before)[0]).abs() < 0.05
        }),
        step(
            "the hero jumps",
            Do::Press("Keyboard.Space"),
            1,
            move |now, _| at(now)[1] > 1.5,
        ),
        step(
            "and lands",
            Do::Release("Keyboard.Space"),
            30,
            move |now, _| (at(now)[1] - 0.5).abs() < 0.1,
        ),
    ];
    let report = play("platformer_2d", |_| {}, steps);
    assert_eq!(report.levels_loaded, ["scene/default.level2d"]);
}

#[test]
fn portal_walk_sample_is_walked_through_to_the_end() {
    let steps = vec![
        step("the character stands", Do::Nothing, 60, |now, _| {
            now.position.is_some_and(|p| p[0].abs() < 1.0)
        }),
        step(
            "through the portal, into the second room",
            Do::Press("Keyboard.KeyW"),
            5,
            |now, _| now.position.is_some_and(|p| p[0] > 90.0),
        ),
        step("onto the pad", Do::Nothing, 1, |now, _| {
            now.won == Some(true)
        }),
        step(
            "the key is let go",
            Do::Release("Keyboard.KeyW"),
            1,
            |_, _| true,
        ),
    ];
    play("portal_walk", |_| {}, steps);
}
