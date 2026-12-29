//! The behavior editor watches an NPC of a game it started: it asks over the
//! game's line, and the game answers between its ticks, also while paused.

#![expect(clippy::disallowed_methods)]

use std::time::{Duration, Instant};

use engine_backend::services::game_line;
use installed_plugins as _;
use npcs_plugin::npcs_component::watch::{Question, Thoughts, QUESTION};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use serde::de::DeserializeOwned;
use serde_json::json;

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const LIMIT: Duration = Duration::from_secs(30);

struct Asked {
    game: TickLoop,
    id: u64,
}

impl Asked {
    /// What the game says, which goes on meanwhile.
    fn ask<T: DeserializeOwned>(&mut self, question: &Question) -> T {
        let (tell, told) = std::sync::mpsc::channel();
        let question = serde_json::to_value(question).unwrap();
        game_line::ask(self.id, QUESTION, question, move |answer| {
            tell.send(answer).unwrap()
        });
        let end = Instant::now() + LIMIT;
        loop {
            self.game.tick_once();
            if let Ok(answer) = told.recv_timeout(Duration::from_millis(1)) {
                return serde_json::from_value(answer.unwrap()).unwrap();
            }
            assert!(Instant::now() < end, "the game does not answer");
        }
    }

    fn look(&mut self, id: &str) -> Option<Thoughts> {
        self.ask(&Question::Look(id.into()))
    }
}

#[test]
fn an_npc_of_a_running_game_is_watched() {
    const BEHAVIOR: &str = "behaviors/pace.behavior";
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
    let behavior = json!({
        "version": 1, "root": "top",
        "nodes": {
            "top": {"kind": "sequence", "children": ["rest", "again"]},
            "rest": {"kind": "wait", "settings": {"seconds": 0.2}},
            "again": {"kind": "wait", "settings": {"seconds": 0.3}}
        }
    });
    write(&root.join(BEHAVIOR), &behavior.to_string());
    let mind = json!({ "behavior_asset": BEHAVIOR });
    let text = level(
        vec![object("camera", 5.0), object("guard", 0.0)],
        json!({
            "camera": [component("CameraComponent", json!({}))],
            "guard": [component("AiControllerComponent", mind)],
        }),
        json!({}),
    );
    write(&root.join("scene/a.level"), &text);

    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(root);
    let content = ContentRoot::project(root);
    pulsar_content::set_current(Some(content.clone()));
    let line = game_line::open("Maze").unwrap();
    let (variable, address) = line.variable();
    std::env::set_var(variable, address);
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().unwrap();
    game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
    game.set_blocking_level_loads(true);
    standalone::start_game(&mut game, &content);
    game.request_level("scene/a.level");
    game.process_level_requests().unwrap();

    let end = Instant::now() + LIMIT;
    let id = loop {
        if let Some(game) = game_line::games().first() {
            assert_eq!(game.name, "Maze");
            break game.id;
        }
        assert!(Instant::now() < end, "the game is not connected");
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut asked = Asked { game, id };

    let who = Question::WhoRuns {
        file: BEHAVIOR.into(),
        most: 10,
    };
    let end = Instant::now() + LIMIT;
    while asked.ask::<Vec<(String, String)>>(&who) != [("guard".into(), "guard".into())] {
        assert!(Instant::now() < end, "nobody runs the behavior");
    }
    assert_eq!(asked.look("nobody"), None);

    // Decisions are kept from the first look on.
    let thinks = loop {
        let thinks = asked.look("guard");
        let decided = thinks.filter(|thinks| thinks.decided.len() > 4);
        if let Some(thinks) = decided {
            break thinks;
        }
        assert!(Instant::now() < end, "it decides nothing");
    };
    assert!(thinks.cards.contains(&"top".to_owned()), "{thinks:?}");
    assert_eq!(thinks.problem, None);

    // Paused, it answers, and thinks nothing new.
    asked.game.set_paused(true);
    let paused = asked.look("guard").unwrap();
    assert_eq!(asked.look("guard"), Some(paused));
}
