//! What stands for the far places of a level is nothing of the game's.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::content::{Content, ContentRegistration};
use engine_backend::scene::level_streaming::squares::bake::{
    bake_level, BakedSquare, SquareBaker, SquareBakerRegistration, SquareJob,
};
use engine_backend::scene::level_streaming::squares::FarSquares;
use engine_backend::scene::level_streaming::{cook, cooked_path};
use engine_backend::scene::Transient;
use helio_component::asset_component::{AssetComponentRegistration, AssetKind};
use pulsar_class::ClassRegistry;
use pulsar_scene_model::ComponentInstance;

use super::streaming::{despawn, go_to, present, streaming_project};
use super::*;

/// The file of a project whose vaults are to be seen from far away. A game that is
/// played in one makes what is missing, so the projects of other tests have none.
const HAS_SQUARES: &str = "has_squares";

struct Baker {
    is_on: bool,
}

impl SquareBaker for Baker {
    fn assets(&self, component: &ComponentInstance) -> Option<Vec<PathBuf>> {
        (self.is_on && component.class_name == "VaultComponent").then(Vec::new)
    }

    fn bake(&self, job: &SquareJob) -> Result<BakedSquare, String> {
        std::fs::write(job.folder.join("square.mesh"), "").map_err(|e| e.to_string())?;
        Ok(BakedSquare {
            asset: Some("square.mesh".into()),
            owners: None,
            problems: Vec::new(),
        })
    }
}

pulsar_plugins::inventory::submit! {
    SquareBakerRegistration {
        origin: "engine:save_test",
        name: "test.vaults",
        version: 1,
        quality: || serde_json::Value::Null,
        open: |project| Box::new(Baker { is_on: project.join(HAS_SQUARES).exists() }),
    }
}

pulsar_plugins::inventory::submit! {
    AssetComponentRegistration {
        origin: "engine:save_test",
        asset_kind: AssetKind::Mesh,
        class_name: "VaultComponent",
        value_for: |_| Box::new(VaultComponent::default()),
    }
}

pulsar_plugins::inventory::submit! {
    ContentRegistration {
        origin: "engine:save_test",
        name: "test.vaults",
        of: |_, _| Content::There(vec![Arc::new(|_| {})]),
    }
}

/// Make the squares of the level, and if it is `packaged` list them beside it and
/// split it, as packaging does.
fn bake(project: &Path, packaged: bool) {
    std::fs::write(project.join(HAS_SQUARES), "").unwrap();
    let level = project.join("test.level");
    let bytes = std::fs::read(&level).unwrap();
    let made = bake_level(&bytes, &ClassRegistry::default(), project, &|| false);
    let made = made.unwrap().expect("it has squares");
    assert!(made.baked > 3);
    if packaged {
        let list = serde_json::to_vec(&made.squares).unwrap();
        std::fs::write(FarSquares::path(&level), list).unwrap();
        let cells = cook(&bytes, &ClassRegistry::default()).unwrap().unwrap();
        std::fs::write(cooked_path(&level), cells).unwrap();
        // A package has no caches.
        let cache = project.join(".pulsar/cache/derived/squares");
        std::fs::rename(cache, project.join("elsewhere")).unwrap();
    }
}

fn stand_ins(game: &TickLoop) -> usize {
    let store = game.scene_store.read();
    let all = store.world.query::<&Transient>().map(|(entity, _)| entity);
    let nameless = all.filter(|it| store.world.stable_id_of(*it).is_none());
    nameless.count()
}

/// The same game with squares and without: the same things come and go, and the
/// same is saved.
#[test]
fn a_game_with_far_squares_plays_and_saves_as_one_without() {
    let play_through = |squares: Option<bool>| {
        let project = streaming_project();
        if let Some(packaged) = squares {
            bake(project.path(), packaged);
        }
        let mut game = play(project.path());
        for x in [0.0, 400.0, 900.0] {
            for _ in 0..4 {
                go_to(&mut game, x);
            }
            assert_eq!(stand_ins(&game) > 0, squares.is_some(), "from {x}");
        }
        assert!(present(&game, "n90") && !present(&game, "n0"));
        despawn(&game, "n90");
        let saved = save(&mut game, "there");
        assert!(!present(&game, "n90"));

        game.end_level();
        assert_eq!(stand_ins(&game), 0, "they end with the level");
        (saved.objects, saved.destroyed)
    };
    let without = play_through(None);
    assert_eq!(play_through(Some(true)), without, "packaged");
    assert_eq!(play_through(Some(false)), without, "played in the project");
}

/// The sweep removes the squares that were written longest ago, so those a game
/// only shows are written too.
#[test]
fn playing_marks_the_squares_it_shows_as_used() {
    let project = streaming_project();
    bake(project.path(), false);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 60 * 60);
    let cache = project.path().join(".pulsar/cache/derived/squares");
    let records: Vec<PathBuf> = std::fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("square.json"))
        .filter(|record| record.is_file())
        .collect();
    assert!(!records.is_empty());
    for record in &records {
        let file = std::fs::File::options().write(true).open(record).unwrap();
        file.set_modified(old).unwrap();
    }
    let _game = play(project.path());
    for record in &records {
        let modified = std::fs::metadata(record).unwrap().modified().unwrap();
        assert!(modified > old, "{}", record.display());
    }
}
