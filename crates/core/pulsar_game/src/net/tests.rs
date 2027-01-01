//! What a change of level is to the players, with real level files.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt;
use pulsar_content::ContentRoot;
use pulsar_scene_model::Transform;
use pulsar_scenedb::Entity;

use crate::tick::TickLoop;

use crate::scripting::test_fixtures as fixtures;

/// A level with a door and a lamp, both at `x`.
pub(super) fn write_level(project: &std::path::Path, name: &str, x: f64) {
    let object = |id: &str| {
        serde_json::json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": {
                "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
            },
            "visible": true, "locked": false, "props": {}, "component_instances": [],
        })
    };
    let level = serde_json::json!({
        "version": "2.3", "objects": [object("door"), object("lamp")],
        "components": {}, "metadata": {},
    });
    engine_fs::virtual_fs::write_file(&project.join(name), level.to_string().as_bytes())
        .expect("a level file");
}

pub(super) fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game
}

fn entity(game: &TickLoop, id: &str) -> Option<Entity> {
    game.scene_store.read_traced().world.entity_for(id)
}

fn x(game: &TickLoop, id: &str) -> Option<f64> {
    let entity = entity(game, id)?;
    let store = game.scene_store.read_traced();
    let transform = store.world.get::<Transform>(entity)?;
    Some(pulsar_scenedb::SharedCell::load(transform).position[0])
}

fn replicate_all(game: &mut TickLoop) {
    for id in ["door", "lamp"] {
        let entity = entity(game, id).expect("the level has it");
        game.replicate(entity);
    }
}

pub(super) fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        for game in games.iter_mut() {
            game.tick_once();
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn players_follow_the_server_to_another_level() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 10.0);
    write_level(project.path(), "b.level", 20.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    replicate_all(&mut server);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let mut games = vec![server, join()];
    run_until(&mut games, "the player loads the level", |g| {
        g[1].current_level() == Some("a.level") && g[1].net_status().objects == 2
    });

    // Destroying a level's object removes the one the player loaded itself,
    // and the one of a player who joins later.
    let door = entity(&games[0], "door").expect("there");
    games[0].scene_store.write_traced().world.despawn_tree(door);
    run_until(&mut games, "the door goes", |g| x(&g[1], "door").is_none());
    games.push(join());
    run_until(&mut games, "a late player", |g| {
        g[2].net_status().objects == 1 && x(&g[2], "door").is_none()
    });

    // The next level has a door again, and it is that level's.
    games[0].request_level("b.level");
    games[0].tick_once();
    replicate_all(&mut games[0]);
    run_until(&mut games, "everyone is in the next level", |g| {
        g[1..].iter().all(|player| {
            player.current_level() == Some("b.level")
                && player.net_status().objects == 2
                && x(player, "door") == Some(20.0)
        })
    });
    {
        let door = entity(&games[0], "door").expect("there");
        let mut store = games[0].scene_store.write_traced();
        let mut transform = store.world.get_mut::<Transform>(door).expect("alive");
        transform.get_mut().position[0] = 24.0;
    }
    run_until(&mut games, "the door moves", |g| {
        g[1..].iter().all(|player| x(player, "door") == Some(24.0))
    });
    let decides = |game: &TickLoop| {
        pulsar_class::replication::has_authority(&game.scene_store.read_traced().world)
    };
    assert!(decides(&games[0]));
    assert!(!decides(&games[1]) && !decides(&games[2]));
    pulsar_content::set_current(before);
}

/// A game that hosts while it runs, one that joins it from a level of its
/// own, and both ways of the session ending.
#[test]
fn a_running_game_hosts_joins_and_leaves() {
    use super::{standing, SessionState};

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "menu.level", 1.0);
    write_level(project.path(), "arena.level", 2.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let state = |game: &TickLoop| standing(&game.scene_store.read_traced().world).state;
    let decides = |game: &TickLoop| {
        pulsar_class::replication::has_authority(&game.scene_store.read_traced().world)
    };
    let in_menu = || {
        let mut game = game();
        game.request_level("menu.level");
        game.tick_once();
        game
    };
    // A port nobody listens on, as far as this machine knows.
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .expect("a port")
        .port();

    let mut games = vec![in_menu(), in_menu()];
    games[0].host_session(port, "secret", "arena.level");
    games[1].join_session(&format!("127.0.0.1:{port}"), "secret", None);
    assert_eq!(state(&games[1]), SessionState::Joining);
    assert_eq!(games[1].current_level(), Some("menu.level"));
    run_until(&mut games, "the player is in the host's level", |g| {
        state(&g[1]) == SessionState::Joined && g[1].current_level() == Some("arena.level")
    });
    assert_eq!(state(&games[0]), SessionState::Hosting);
    assert!(!decides(&games[1]));

    games[1].leave_session("menu.level");
    assert_eq!(state(&games[1]), SessionState::Offline);
    assert!(decides(&games[1]));
    run_until(&mut games, "the player is back in the menu", |g| {
        g[1].current_level() == Some("menu.level")
    });

    // Joining again, and the host leaving.
    games[1].join_session(&format!("127.0.0.1:{port}"), "secret", None);
    run_until(&mut games, "joined again", |g| {
        state(&g[1]) == SessionState::Joined && g[1].current_level() == Some("arena.level")
    });
    games[0].leave_session("menu.level");
    assert_eq!(state(&games[0]), SessionState::Offline);
    run_until(&mut games, "the player hears the host is gone", |g| {
        state(&g[1]) == SessionState::Lost
    });
    games[1].leave_session("menu.level");
    assert_eq!(state(&games[1]), SessionState::Offline);
    pulsar_content::set_current(before);
}

mod values {
    //! What objects say of themselves: variables of their classes and
    //! properties of their components.

    use std::path::Path;

    use crate::roles::RoleEntity;
    use engine_backend::scene::SpawnObject;
    use pulsar_class::{ReplicationComponent, SeenBy};
    use pulsar_script_vm::{
        BinOp, Constant, Module, ModuleBuilder, NativeRegistry, ReplicateTo, Replicated, Type,
        Value, Variable,
    };
    use pulsar_traits::builtin::{GAME_STATE_ROLE, GAME_STATE_TRAIT_ID};
    use pulsar_traits::WorldRoles;

    use super::fixtures::{level, role_module, selection, standalone, store_module};
    use super::fixtures::{write_class, write_role_class};
    use super::*;
    use crate::test_probe::VmProbe;

    const DOOR: (&str, &str) = ("Door-guid", "Door");

    /// `heard` counts the changes of `open`, each side for itself.
    fn door() -> Module {
        let natives = NativeRegistry::new();
        let mut module = ModuleBuilder::new("Door", &natives);
        let mut add = |name: &str, ty: Type| {
            let added = module.add_variable(name, ty, None, None);
            added.expect("a new variable")
        };
        let heard = add("heard", Type::Int);
        let open = add("open", Type::Bool);
        let sign = add("sign", Type::Str);
        let friend = add("friend", Type::Entity);
        let secret = add("secret", Type::Int);
        for variable in [open, sign, friend] {
            module.replicate_variable(variable, ReplicateTo::Everyone);
        }
        module.replicate_variable(secret, ReplicateTo::Owner);
        let changed = module
            .declare_function("changed", vec![], Type::Unit, false)
            .expect("new");
        let mut f = module.begin_function(changed);
        let before = module.load_var(&mut f, heard).expect("a register");
        let (one, _) = module
            .load_constant(&mut f, Constant::Int(1))
            .expect("a register");
        let sum = f.binary(BinOp::Add, before, one).expect("ok").expect("int");
        module.store_var(&mut f, heard, sum).expect("an int");
        f.ret(None);
        module.finish_function(changed, f).expect("whole");
        module.watch_variable(open, changed);
        module.finish().expect("a module")
    }

    /// A project with doors and a game state that keeps the `score`.
    fn project() -> tempfile::TempDir {
        let project = tempfile::tempdir().expect("a folder");
        let root = project.path();
        write_class(root, DOOR.1, DOOR.0, Some(door()), None);
        let hooks = [("on_init", vec![], "state:init")];
        write_role_class(root, "State", &[GAME_STATE_TRAIT_ID], &hooks);
        let mut state = role_module("State", &hooks);
        state.variables.push(Variable {
            name: "score".into(),
            ty: Type::Int,
            default: None,
            id: None,
        });
        state.replicated.push(Replicated {
            variable: 0,
            to: ReplicateTo::Everyone,
        });
        let dir = root.join("src/classes/State");
        store_module(root, &dir, "State-guid", &state);
        pulsar_traits::TraitIndex::rebuild(root).expect("an index");
        project
    }

    fn start(root: &Path) -> TickLoop {
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        let level = level(root, &[("gate", None, Some(DOOR)), ("rock", None, None)]);
        let (mut game, _) = standalone(root, &level);
        let state = selection(&[(GAME_STATE_ROLE, "State")]);
        game.set_world_roles(WorldRoles::resolve(&state, None));
        game
    }

    fn variable(game: &TickLoop, entity: Entity, name: &str) -> Option<Value> {
        let driver = game.scripts.as_ref()?.lock().ok()?;
        let instance = driver.instance_of(entity)?;
        driver.runtime().variable(instance, name).cloned()
    }

    fn of(game: &TickLoop, id: &str, name: &str) -> Option<Value> {
        variable(game, entity(game, id)?, name)
    }

    fn set(game: &TickLoop, entity: Entity, name: &str, value: Value) {
        let mut driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
        let instance = driver.instance_of(entity).expect("it runs").to_owned();
        let runtime = driver.runtime_mut();
        runtime
            .set_variable(&instance, name, value)
            .expect("its type");
    }

    fn state(game: &TickLoop) -> Option<Entity> {
        let driver = game.scripts.as_ref()?.lock().ok()?;
        driver.role_entity(GAME_STATE_ROLE)
    }

    fn score(game: &TickLoop) -> Option<i64> {
        variable(game, state(game)?, "score")?.as_int()
    }

    fn charges(game: &TickLoop, id: &str) -> Option<i32> {
        let entity = entity(game, id)?;
        let store = game.scene_store.read_traced();
        let probes =
            pulsar_scene_model::attachments::enabled_components_of::<VmProbe>(&store.world, entity);
        Some(probes.first()?.1.charges)
    }

    fn attach_probe(game: &TickLoop, id: &str) -> Entity {
        let entity = entity(game, id).expect("the level has it");
        let world = &mut game.scene_store.write_traced().world;
        pulsar_world_registry::attach_value(world, entity, VmProbe::default()).expect("attached")
    }

    #[test]
    fn what_objects_say_reaches_every_player() {
        let project = project();
        let mut server = start(project.path());
        let probe = attach_probe(&server, "rock");
        let rock = entity(&server, "rock").expect("there");
        server.replicate(rock);
        server.tick_once();
        let gate = entity(&server, "gate").expect("there");
        let address = server
            .host(([127, 0, 0, 1], 0).into(), None)
            .expect("listens")
            .to_string();
        let join = || {
            let mut client = start(project.path());
            attach_probe(&client, "rock");
            client.connect(&address, None).expect("connects");
            client
        };
        let sign = Value::Str("x".repeat(6000).into());
        set(&server, gate, "open", Value::Bool(true));
        set(&server, gate, "sign", sign.clone());
        set(&server, gate, "secret", Value::Int(7));
        set(
            &server,
            state(&server).expect("there"),
            "score",
            Value::Int(3),
        );
        let mut games = vec![server, join(), join()];
        let all =
            |games: &[TickLoop], done: &dyn Fn(&TickLoop) -> bool| games[1..].iter().all(done);
        run_until(&mut games, "the first values", |g| {
            all(g, &|player| {
                of(player, "gate", "open") == Some(Value::Bool(true))
                    && of(player, "gate", "sign") == Some(sign.clone())
                    && score(player) == Some(3)
            })
        });
        for player in &games[1..] {
            assert_eq!(of(player, "gate", "secret"), Some(Value::Int(0)));
            assert!(state(player).is_some_and(|e| player
                .scene_store
                .read_traced()
                .world
                .stable_id_of(e)
                .is_some()));
        }

        // Later changes, a value that names an object, and a property.
        set(&games[0], gate, "open", Value::Bool(false));
        set(&games[0], gate, "friend", Value::Entity(rock));
        set(
            &games[0],
            state(&games[0]).expect("there"),
            "score",
            Value::Int(4),
        );
        {
            let world = &mut games[0].scene_store.write_traced().world;
            world.get_mut::<VmProbe>(probe).expect("there").charges = 9;
        }
        run_until(&mut games, "the changes", |g| {
            all(g, &|player| {
                let rock = entity(player, "rock").expect("there");
                of(player, "gate", "open") == Some(Value::Bool(false))
                    && of(player, "gate", "friend") == Some(Value::Entity(rock))
                    && of(player, "gate", "heard") == Some(Value::Int(2))
                    && score(player) == Some(4)
                    && charges(player, "rock") == Some(9)
            })
        });

        // Who joins later is told the same.
        games.push(join());
        run_until(&mut games, "a late player", |g| {
            of(&g[3], "gate", "sign") == Some(sign.clone())
                && score(&g[3]) == Some(4)
                && charges(&g[3], "rock") == Some(9)
        });

        // What a player's own script sets stays a moment; the server's is back.
        let theirs = entity(&games[1], "gate").expect("there");
        set(&games[1], theirs, "open", Value::Bool(true));
        for game in &mut games {
            game.tick_once();
        }
        assert_eq!(of(&games[1], "gate", "open"), Some(Value::Bool(true)));
        run_until(&mut games, "the server's value is back", |g| {
            of(&g[1], "gate", "open") == Some(Value::Bool(false))
        });
        assert_eq!(of(&games[0], "gate", "open"), Some(Value::Bool(false)));
    }

    #[test]
    fn a_component_says_which_players_have_an_object() {
        let project = project();
        let mut server = start(project.path());
        let spawn = |game: &mut TickLoop, id: &str, x: f64| {
            let at = pulsar_scene_model::TransformValue {
                position: [x, 0.0, 0.0],
                ..Default::default()
            };
            let object = SpawnObject::new(id).with_id(id).with_transform(at);
            let world = &mut game.scene_store.write_traced().world;
            world.spawn_object(object).expect("a new id")
        };
        let rule = |game: &TickLoop, object: Entity, rule: ReplicationComponent| {
            let world = &mut game.scene_store.write_traced().world;
            pulsar_world_registry::attach_value(world, object, rule).expect("attached")
        };
        let hidden = ReplicationComponent {
            replicated: false,
            ..Default::default()
        };
        let everywhere = ReplicationComponent {
            seen_by: SeenBy::Everyone,
            ..Default::default()
        };
        // Its class replicates, it does not.
        let gate = entity(&server, "gate").expect("there");
        let hides = rule(&server, gate, hidden);
        // No player is near these two.
        let far = spawn(&mut server, "far", 90_000.0);
        server.replicate(far);
        let sun = spawn(&mut server, "sun", 90_000.0);
        rule(&server, sun, everywhere);
        server.tick_once();
        let address = server
            .host(([127, 0, 0, 1], 0).into(), None)
            .expect("listens")
            .to_string();
        let mut client = start(project.path());
        client.connect(&address, None).expect("connects");
        set(&server, gate, "open", Value::Bool(true));
        let mut games = vec![server, client];
        run_until(&mut games, "the sun is seen", |g| {
            x(&g[1], "sun") == Some(90_000.0) && score(&g[1]) == Some(0)
        });
        // A moment for what must not come.
        let until = Instant::now() + Duration::from_millis(300);
        run_until(&mut games, "a moment", |_| Instant::now() > until);
        assert_eq!(x(&games[1], "far"), None);
        assert_eq!(of(&games[1], "gate", "open"), Some(Value::Bool(false)));

        // It moves, and is destroyed.
        {
            let mut store = games[0].scene_store.write_traced();
            let mut transform = store.world.get_mut::<Transform>(sun).expect("alive");
            transform.get_mut().position[0] = -90_000.0;
        }
        run_until(&mut games, "the sun moves", |g| {
            x(&g[1], "sun") == Some(-90_000.0)
        });
        games[0].scene_store.write_traced().world.despawn_tree(sun);
        run_until(&mut games, "the sun goes", |g| x(&g[1], "sun").is_none());

        // The component changes, and goes.
        {
            let world = &mut games[0].scene_store.write_traced().world;
            let mut rule = world.get_mut::<ReplicationComponent>(hides).expect("there");
            rule.replicated = true;
        }
        run_until(&mut games, "the gate is told of", |g| {
            of(&g[1], "gate", "open") == Some(Value::Bool(true))
        });
        assert_eq!(games[0].net_status().objects, 3, "far, state and gate");
    }

    #[test]
    fn an_object_out_of_reach_leaves_its_players_and_comes_back() {
        let project = project();
        let mut server = start(project.path());
        let object = SpawnObject::new("ship").with_id("ship");
        let ship = {
            let world = &mut server.scene_store.write_traced().world;
            world.spawn_object(object).expect("a new id")
        };
        server.replicate(ship);
        server.tick_once();
        let address = server
            .host(([127, 0, 0, 1], 0).into(), None)
            .expect("listens")
            .to_string();
        let mut client = start(project.path());
        client.connect(&address, None).expect("connects");
        let mut games = vec![server, client];
        let go = |games: &[TickLoop], x: f64| {
            let mut store = games[0].scene_store.write_traced();
            let mut transform = store.world.get_mut::<Transform>(ship).expect("alive");
            transform.get_mut().position[0] = x;
        };
        run_until(&mut games, "the ship is seen", |g| {
            x(&g[1], "ship") == Some(0.0)
        });
        // No cells are so large that they reach there.
        go(&games, 1e13);
        run_until(&mut games, "it leaves", |g| x(&g[1], "ship").is_none());
        go(&games, 20.0);
        run_until(&mut games, "it is back", |g| x(&g[1], "ship") == Some(20.0));
    }

    /// A child's own transform is relative to its parent: what players are near
    /// is where it is in the world.
    #[test]
    fn a_child_is_near_where_it_is_in_the_world() {
        let project = project();
        let mut server = start(project.path());
        let spawn = |game: &mut TickLoop, id: &str, x: f64| {
            let at = pulsar_scene_model::TransformValue {
                position: [x, 0.0, 0.0],
                ..Default::default()
            };
            let object = SpawnObject::new(id).with_id(id).with_transform(at);
            let world = &mut game.scene_store.write_traced().world;
            world.spawn_object(object).expect("a new id")
        };
        let address = server
            .host(([127, 0, 0, 1], 0).into(), None)
            .expect("listens")
            .to_string();
        let mut client = start(project.path());
        client.connect(&address, None).expect("connects");
        let mut games = vec![server, client];
        // Both made in play: what is there at the first tick counts as the level.
        games[0].tick_once();
        // A group the players are not told of, far from them.
        let group = spawn(&mut games[0], "group", -90_000.0);
        // Under it, and back beside them.
        let child = spawn(&mut games[0], "child", 90_000.0);
        {
            let world = &mut games[0].scene_store.write_traced().world;
            world.reparent(child, Some(group)).expect("no cycle");
        }
        games[0].replicate(child);
        run_until(&mut games, "the child is seen", |g| {
            x(&g[1], "child").is_some()
        });

        // Its own transform stays, and its group takes it out of reach.
        {
            let mut store = games[0].scene_store.write_traced();
            let mut transform = store.world.get_mut::<Transform>(group).expect("alive");
            transform.get_mut().position[0] = 0.0;
        }
        run_until(&mut games, "the child goes", |g| {
            x(&g[1], "child").is_none()
        });
    }

    #[test]
    fn an_object_a_script_makes_arrives_with_its_values() {
        let project = project();
        let mut server = start(project.path());
        server.tick_once();
        // The gate plays the host's own character: not the joining player's.
        let host = entity(&server, "gate").expect("there");
        let role = RoleEntity {
            role: pulsar_traits::builtin::PLAYER_CHARACTER_ROLE,
        };
        server.scene_store.write_traced().world.insert(host, role);
        let address = server
            .host(([127, 0, 0, 1], 0).into(), None)
            .expect("listens")
            .to_string();
        let mut client = start(project.path());
        client.connect(&address, None).expect("connects");
        let mut games = vec![server, client];
        run_until(&mut games, "joined", |g| g[1].net_status().objects == 2);
        let gate = entity(&games[1], "gate").expect("there");
        let store = games[1].scene_store.clone();
        assert!(store.read_traced().world.get::<RoleEntity>(gate).is_none());
        let door = {
            let mut driver = games[0].scripts.as_ref().expect("scripts").lock();
            let driver = driver.as_mut().expect("ok");
            let world = &mut games[0].scene_store.write_traced().world;
            let door = world.spawn();
            driver.spawn_mirrored(world, door, DOOR.1, "new".into(), [1.0, 2.0, 3.0]);
            door
        };
        // It is named by another object before players have it.
        let gate = entity(&games[0], "gate").expect("there");
        set(&games[0], gate, "friend", Value::Entity(door));
        games[0].tick_once();
        set(&games[0], door, "open", Value::Bool(true));
        run_until(&mut games, "the door is there", |g| {
            let Some(door) = entity(&g[1], "new") else {
                return false;
            };
            x(&g[1], "new") == Some(1.0)
                && of(&g[1], "new", "open") == Some(Value::Bool(true))
                && of(&g[1], "gate", "friend") == Some(Value::Entity(door))
        });
    }
}

/// A player whose level file holds something else than the server's is not let
/// play in it.
#[test]
fn a_player_with_another_version_of_the_level_leaves() {
    use super::{standing, SessionState};

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 10.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    write_level(project.path(), "a.level", 11.0);
    let mut client = game();
    client.connect(&address, None).expect("connects");
    let mut games = vec![server, client];
    run_until(&mut games, "the player leaves", |g| {
        standing(&g[1].scene_store.read_traced().world).state == SessionState::Lost
    });
    pulsar_content::set_current(before);
}
