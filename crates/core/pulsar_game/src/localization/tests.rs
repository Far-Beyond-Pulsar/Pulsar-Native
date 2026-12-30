//! A game in two languages end to end over the tick loop: a script changes the
//! language, translates, and hears of the change.

use std::path::Path;

use pulsar_core::TickMode;
use pulsar_script_vm::{
    Constant, EventRef, Instr, Module, Subscription, SubscriptionScope, Type, Value, Variable,
};
use serde_json::json;

use crate::scripting::instance_id_for;
use crate::scripting::test_fixtures::*;
use crate::tick::TickLoop;

/// `begin_play`: `before = translate("Play")`, then Set Language `de_AT`,
/// `after = translate("Play")` and `coins = translate_count("%{count} coins", 2)`.
/// On `LanguageChanged`: `heard = language`.
fn module() -> Module {
    let mut m = Module::new("Menu");
    let text = |name: &str| Variable {
        name: name.into(),
        ty: Type::Str,
        default: None,
        id: None,
    };
    m.variables = ["before", "after", "coins", "heard"].map(text).to_vec();
    m.constants = vec![
        Constant::Str("Play".into()),
        Constant::Str("de_AT".into()),
        Constant::Str("%{count} coins".into()),
        Constant::Int(2),
    ];
    m.imports = vec![
        import("language::translate", vec![Type::Str], Type::Str),
        import("language::set", vec![Type::Str], Type::Unit),
        import(
            "language::translate_count",
            vec![Type::Str, Type::Int],
            Type::Str,
        ),
    ];
    let call = |import, args: Vec<u16>, dst| Instr::CallNative { import, args, dst };
    m.functions = vec![
        function(
            "begin_play",
            vec![],
            vec![Type::Str, Type::Str, Type::Str, Type::Int, Type::Str],
            vec![
                Instr::Const { dst: 0, index: 0 },
                Instr::Const { dst: 1, index: 1 },
                Instr::Const { dst: 2, index: 2 },
                Instr::Const { dst: 3, index: 3 },
                call(0, vec![0], Some(4)),
                Instr::StoreVar { var: 0, src: 4 },
                call(1, vec![1], None),
                call(0, vec![0], Some(4)),
                Instr::StoreVar { var: 1, src: 4 },
                call(2, vec![2, 3], Some(4)),
                Instr::StoreVar { var: 2, src: 4 },
                Instr::Return { value: None },
            ],
        ),
        function(
            "on_language",
            vec![Type::Str],
            vec![],
            vec![
                Instr::StoreVar { var: 3, src: 0 },
                Instr::Return { value: None },
            ],
        ),
    ];
    m.subscriptions = vec![Subscription {
        event: EventRef::Name("LanguageChanged".into()),
        handler: 1,
        scope: SubscriptionScope::Global,
    }];
    m
}

fn play(root: &Path, saves: &Path) -> TickLoop {
    let mut game = TickLoop::new(TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.set_save_dir(saves);
    game.enable_scripting(root);
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    for _ in 0..3 {
        game.tick_once();
    }
    game
}

#[test]
fn a_script_changes_the_language_and_the_next_game_starts_in_it() {
    let _no_content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let folder = root.join(pulsar_localization::FOLDER);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("de.json"),
        r#"{"Play": "Spielen", "%{count} coins": {"one": "%{count} Münze", "other": "%{count} Münzen"}}"#,
    )
    .unwrap();
    // What the system is set to must not decide the first run.
    std::fs::write(folder.join("en.json"), r#"{"Play": "Play"}"#).unwrap();
    let saves = root.join("kept");
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(saves.join("language.txt"), "en").unwrap();

    write_class(root, "Menu", "menu-guid", Some(module()), None);
    std::fs::write(
        root.join("test.level"),
        json!({ "version": "2.1",
            "objects": [{ "id": "menu", "name": "menu", "object_type": "Empty", "parent": null,
                "visible": true, "locked": false, "props": {},
                "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                               "scale": [1.0, 1.0, 1.0] } }],
            "components": { "menu": [{ "class_name": "ClassInstance", "enabled": true,
                "data": { "class": "menu-guid", "class_name": "Menu" } }] } })
        .to_string(),
    )
    .unwrap();

    let read = |game: &TickLoop, name: &str| {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        let menu = instance_id_for("menu", &"menu-guid".into());
        match driver.runtime().variable(&menu, name) {
            Some(Value::Str(text)) => text.to_string(),
            other => panic!("{name}: {other:?}"),
        }
    };
    let game = play(root, &saves);
    assert_eq!(read(&game, "before"), "Play");
    assert_eq!(read(&game, "after"), "Spielen", "at once");
    assert_eq!(read(&game, "coins"), "2 Münzen");
    assert_eq!(read(&game, "heard"), "de");
    drop(game);

    assert_eq!(
        std::fs::read_to_string(saves.join("language.txt")).unwrap(),
        "de"
    );
    let game = play(root, &saves);
    assert_eq!(read(&game, "before"), "Spielen", "the choice was kept");
    assert_eq!(read(&game, "heard"), "", "nothing changed");
}
