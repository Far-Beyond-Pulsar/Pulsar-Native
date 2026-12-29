//! What an NPC level is made of beside its NPCs, played as the game plays it:
//! spawners, squads, schedules with the day clock, spot searches, and a crowd at
//! a door. Each test writes a project with a level and behaviors and ticks its
//! game.

#![expect(clippy::disallowed_methods)]

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use glam::DVec3;
use installed_plugins as _;
use npcs_plugin::npcs_component::agent::{self, Goal};
use npcs_plugin::npcs_component::controller::{remember, Brain};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value as Tree;
use npcs_plugin::npcs_component::{
    budget, navigation, AiControllerComponent, DayClockComponent, NavAgentComponent,
    ScheduleComponent, SensesComponent, SpawnerComponent, SquadComponent,
};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Component, Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::pulsar_scene_model::{attachments, Transform};
use pulsar_world_registry::{component_id_for_class, place_component, ComponentPayload};
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, write};

/// The open project is one for the whole process.
static PROJECT: Mutex<()> = Mutex::new(());

/// A project with one level: a floor 80 m a side with its navmesh, and what a
/// test puts on it.
struct Level {
    objects: Vec<Value>,
    components: Value,
    behaviors: Vec<(&'static str, Value)>,
}

impl Level {
    fn new() -> Self {
        let mut level = Self {
            objects: Vec::new(),
            components: json!({}),
            behaviors: Vec::new(),
        };
        level.block("floor", [0.0, -0.5, 0.0], [40.0, 0.5, 40.0]);
        let navmesh = json!({ "fits_level": false, "size": [80.0, 10.0, 80.0] });
        level.object("navmesh", [0.0; 3], &[("NavmeshComponent", navmesh)]);
        level
    }

    fn object(&mut self, id: &str, at: [f64; 3], components: &[(&str, Value)]) {
        let mut object = blueprint_game::object(id, 0.0);
        object["transform"]["position"] = json!(at);
        self.objects.push(object);
        let all = components.iter().cloned();
        let all: Vec<Value> = all.map(|(class, data)| component(class, data)).collect();
        self.components[id] = all.into();
    }

    fn block(&mut self, id: &str, at: [f64; 3], half: [f64; 3]) {
        let shape = json!({ "half_extents": half });
        self.object(id, at, &[("ColliderComponent", shape)]);
    }

    /// An NPC that runs `behavior`, with `more` on it.
    fn npc(&mut self, id: &str, at: [f64; 3], behavior: &str, more: &[(&str, Value)]) {
        let mind = json!({ "behavior_asset": format!("{behavior}.behavior") });
        let mut all = vec![
            ("NavAgentComponent", json!({})),
            ("AiControllerComponent", mind),
        ];
        all.extend_from_slice(more);
        self.object(id, at, &all);
    }

    /// The behavior `name`: what it remembers and its cards, of which `top` is
    /// the first.
    fn behavior(&mut self, name: &'static str, memory: Value, nodes: Value) {
        let behavior = json!({ "version": 1, "root": "top", "memory": memory, "nodes": nodes });
        self.behaviors.push((name, behavior));
    }

    fn play(self) -> Game {
        let one = PROJECT.lock().unwrap_or_else(|held| held.into_inner());
        // An unoptimized build gets too little done in a frame's share.
        budget::take_the_time_it_needs();
        let project = tempfile::tempdir().expect("a folder");
        let root = project.path();
        write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
        for (name, behavior) in &self.behaviors {
            let file = root.join(format!("{name}.behavior"));
            write(&file, &behavior.to_string());
        }
        let text = level(self.objects, self.components, json!({}));
        write(&root.join("scene/a.level"), &text);
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(root.to_string_lossy().into_owned());
        engine_fs::virtual_fs::mount_project(root);
        pulsar_content::set_current(Some(ContentRoot::project(root)));

        let mut ticks = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
        ticks.enable_project_scripting().expect("scripting starts");
        ticks.set_blocking_level_loads(true);
        ticks.request_level("scene/a.level");
        ticks.process_level_requests().expect("the level loads");
        let mut game = Game {
            ticks,
            project,
            _one: one,
        };
        // The navmesh is built and the behaviors are read in real time.
        let end = Instant::now() + Duration::from_secs(40);
        while !game.see(has_begun) {
            assert!(Instant::now() < end, "the level never got going");
            game.ticks.tick_once();
            std::thread::sleep(Duration::from_millis(1));
        }
        game
    }
}

/// Whether the ground is there and every NPC that is awake decides.
fn has_begun(world: &World) -> bool {
    let ground = navigation::of(world);
    ground.is_some_and(|ground| !ground.read().is_arriving())
        && attachments::enabled_components::<AiControllerComponent>(world).all(|(mind, ..)| {
            let brain = world.get::<Brain>(mind);
            brain.is_some_and(|brain| brain.runner.is_some())
        })
}

struct Game {
    ticks: TickLoop,
    project: tempfile::TempDir,
    _one: MutexGuard<'static, ()>,
}

impl Drop for Game {
    fn drop(&mut self) {
        engine_fs::virtual_fs::unmount_project(self.project.path());
    }
}

impl Game {
    fn see<R>(&self, look: impl FnOnce(&World) -> R) -> R {
        look(&self.ticks.scene_store.read_traced().world)
    }

    fn change<R>(&self, change: impl FnOnce(&mut World) -> R) -> R {
        change(&mut self.ticks.scene_store.write_traced().world)
    }

    fn pass(&mut self, seconds: f64) {
        for _ in 0..(seconds / HEADLESS_STEP.as_secs_f64()).ceil() as u32 {
            self.ticks.tick_once();
        }
    }

    /// Plays until `holds`, `seconds` of the game at most; how long it took.
    #[track_caller]
    fn until(&mut self, what: &str, seconds: f64, holds: impl Fn(&World) -> bool) -> f64 {
        let mut passed = 0.0;
        while !self.see(&holds) {
            assert!(passed < seconds, "{what}: not within {seconds} s");
            self.ticks.tick_once();
            passed += HEADLESS_STEP.as_secs_f64();
        }
        passed
    }

    fn call(&self, id: &str, class: &str, method: &str, args: Vec<Box<dyn std::any::Any>>) {
        self.change(|world| {
            let class_id = component_id_for_class(class).expect("a class");
            let object = object(world, id);
            let instance = attachments::instances(world, object)
                .into_iter()
                .find(|&one| attachments::meta(world, one).is_some_and(|m| m.class_name == class))
                .expect("it has one");
            let mut args = args;
            world
                .call_component_method(instance, class_id, method, &mut args)
                .expect("it can be called");
        });
    }

    /// Write a memory value of the NPC `id`, as a script does.
    fn tell(&self, id: &str, name: &str, value: Tree) {
        self.change(|world| {
            let (mind, _) = on::<AiControllerComponent>(world, id);
            remember(world, mind, name.into(), value).expect("it remembers that");
        });
    }

    fn destroy(&self, ids: &[String]) {
        self.change(|world| {
            for id in ids {
                let object = object(world, id);
                world.despawn_tree(object);
            }
        });
    }
}

fn object(world: &World, id: &str) -> Entity {
    let found = world.entity_for(id);
    found.unwrap_or_else(|| panic!("the level has no {id}"))
}

/// The component of the object `id`, enabled or not: its entity and itself.
fn on<T: Component + Clone>(world: &World, id: &str) -> (Entity, T) {
    let all = attachments::instances(world, object(world, id));
    let mut all = all.into_iter();
    all.find_map(|instance| Some((instance, (*world.get::<T>(instance)?).clone())))
        .expect("it has one")
}

fn at(world: &World, id: &str) -> DVec3 {
    let transform = world.get::<Transform>(object(world, id)).unwrap().load();
    transform.position.into()
}

/// What the NPC `id` holds in its memory value `name`.
fn holds(world: &World, id: &str, name: &str) -> Tree {
    let (mind, _) = on::<AiControllerComponent>(world, id);
    let brain = world.get::<Brain>(mind).expect("it has begun");
    let runner = brain.runner.as_ref().expect("it has begun");
    runner.memory()[runner.slot(name).expect("it remembers that")].clone()
}

/// The object `id` as a memory value.
fn whom(world: &World, id: &str) -> Tree {
    Tree::Object(object(world, id).bits())
}

/// A card that does nothing for as long as a test lasts.
fn rest() -> Value {
    json!({ "kind": "wait", "settings": { "seconds": 10000.0 } })
}

fn is_near(world: &World, id: &str, place: [f64; 3], within: f64) -> bool {
    at(world, id).distance(place.into()) < within
}

// ── Spawners ────────────────────────────────────────────────────────────────

const CAMP: [f64; 3] = [-20.0, 0.0, -20.0];

/// A level with a villager to copy, and a camp that does so as `spawner` says.
fn camp(spawner: Value) -> Game {
    let mut level = Level::new();
    let top = json!({ "top": { "kind": "selector", "children": ["rest"] }, "rest": rest() });
    level.behavior("rest", json!([]), top);
    let team = json!({ "team": "villagers" });
    level.npc(
        "villager",
        [20.0, 0.0, 20.0],
        "rest",
        &[
            ("NoticeableComponent", team),
            ("SensesComponent", json!({})),
        ],
    );
    // Its author turned the senses off: they stay so on every copy.
    let senses = &mut level.components["villager"][3];
    assert_eq!(senses["class_name"], "SensesComponent");
    senses["enabled"] = false.into();
    level.object("camp", CAMP, &[("SpawnerComponent", spawner)]);
    level.play()
}

/// The ids of the NPCs the camp made that are there.
fn made(world: &World) -> Vec<String> {
    let (_, spawner) = on::<SpawnerComponent>(world, "camp");
    let there = spawner.out.into_iter();
    there.filter(|id| world.entity_for(id).is_some()).collect()
}

/// Those that decide: all of the camp's, as the villager they copy sleeps.
fn awake(world: &World) -> usize {
    attachments::enabled_components::<AiControllerComponent>(world).count()
}

#[test]
fn a_spawner_keeps_so_many_alive_and_copies_one_that_sleeps() {
    let mut game = camp(json!({
        "template": "villager", "alive": 12, "at_once": 12, "delay": 4.0, "radius": 8.0
    }));
    // More than are made in one frame, and yet at once.
    game.until("twelve at once", 1.0, |world| made(world).len() == 12);
    game.until("they decide", 5.0, has_begun);
    game.see(|world| {
        assert_eq!(awake(world), 12, "the one they are copies of sleeps");
        let villager = attachments::instances(world, object(world, "villager"));
        for id in made(world) {
            assert!(is_near(world, &id, CAMP, 9.0), "{id} at {}", at(world, &id));
            let its = attachments::instances(world, object(world, &id));
            assert_eq!(its.len(), villager.len());
            let (senses, _) = on::<SensesComponent>(world, &id);
            for instance in its {
                let is_on = attachments::is_enabled(world, instance);
                assert_eq!(is_on, instance != senses, "only its senses are off");
            }
        }
    });

    // Two are lost: another two, after the delay.
    let lost = game.see(made);
    game.destroy(&lost[..2]);
    game.pass(3.5);
    assert_eq!(game.see(made).len(), 10, "the delay is not over");
    game.until("twelve again", 1.0, |world| made(world).len() == 12);

    // Stopped, it makes none; those there stay.
    game.call(
        "camp",
        "SpawnerComponent",
        "set_active",
        vec![Box::new(false)],
    );
    game.destroy(&game.see(made)[..3]);
    game.pass(6.0);
    assert_eq!(game.see(made).len(), 9);
    game.call(
        "camp",
        "SpawnerComponent",
        "set_active",
        vec![Box::new(true)],
    );
    let took = game.until("twelve once more", 5.0, |world| made(world).len() == 12);
    assert!(took > 3.5, "the delay was {took} s");
    assert_eq!(game.see(awake), 12);
}

#[test]
fn a_wave_comes_when_the_last_is_gone_until_all_are_made() {
    let mut game = camp(json!({
        "template": "villager", "alive": 10, "in_waves": true, "delay": 2.0, "total": 20
    }));
    game.until("a wave of ten", 1.0, |world| made(world).len() == 10);
    game.destroy(&game.see(made)[1..]);
    game.pass(5.0);
    assert_eq!(game.see(made).len(), 1, "one is still there");
    game.destroy(&game.see(made));
    game.pass(1.5);
    assert_eq!(game.see(made).len(), 0, "the delay is not over");
    game.until("the second wave", 1.0, |world| made(world).len() == 10);
    game.destroy(&game.see(made));
    game.pass(6.0);
    assert_eq!(game.see(made).len(), 0, "all twenty were made");
}

#[test]
fn those_far_from_every_player_are_taken_away_and_come_back() {
    let mut game = camp(json!({
        "template": "villager", "alive": 3, "at_once": 3, "delay": 1.0, "total": 3,
        "radius": 3.0, "remove_beyond": 30.0
    }));
    // Without a player nobody is far from one.
    game.until("three", 1.0, |world| made(world).len() == 3);
    let player = game.change(|world| {
        let spawn = engine_backend::scene::SpawnObject::new("player").with_id("player");
        let player = world.spawn_object(spawn).expect("a player");
        let team = npcs_plugin::npcs_component::NoticeableComponent {
            team: "Player".into(),
            ..Default::default()
        };
        pulsar_world_registry::attach_value(world, player, team).expect("it is noticed");
        player
    });
    let stand = |world: &mut World, at: [f64; 3]| {
        let mut transform = world.get::<Transform>(player).unwrap().load();
        transform.position = at;
        world.insert(player, Transform::new(transform));
    };
    game.change(|world| stand(world, CAMP));
    game.pass(2.0);
    assert_eq!(game.see(made).len(), 3, "the player is beside them");
    game.change(|world| stand(world, [30.0, 0.0, 30.0]));
    game.pass(2.0);
    assert_eq!(game.see(made).len(), 0, "nobody would see them");
    // Taken away is not used up: the three come back, and no more.
    game.change(|world| stand(world, CAMP));
    game.until("three again", 3.0, |world| made(world).len() == 3);
    game.destroy(&game.see(made));
    game.pass(4.0);
    assert_eq!(game.see(made).len(), 0, "three is all it makes");
}

// ── Squads ──────────────────────────────────────────────────────────────────

/// Two guards of a squad, back to back 30 m apart, so that each sees only what
/// is on its own side; `thieves` stand where it says.
fn watch(thieves: &[(&str, [f64; 3])]) -> Game {
    let mut level = Level::new();
    let memory = json!([
        { "id": "e", "name": "Enemy", "type": "object", "filled_by": { "sense": "seen" } },
        { "id": "m", "name": "Mine", "type": "object" },
        { "id": "r", "name": "Role", "type": "text", "default": "none" },
        { "id": "p", "name": "Password", "type": "text" },
        { "id": "h", "name": "Hunts", "type": "yes_no", "default": false }
    ]);
    let role = |name: &str| json!({ "kind": "take_role", "settings": { "role": name } });
    let note =
        |name: &str| json!({ "kind": "set_value", "settings": { "value": "r", "to": name } });
    let nodes = json!({
        "top": { "kind": "selector", "children": ["begin", "hunt", "rest"] },
        "begin": { "kind": "sequence", "children": ["part"],
            "conditions": [{ "value": "r", "is": "equal", "than": "none" }] },
        "part": { "kind": "selector", "children": ["first", "second"] },
        "first": { "kind": "sequence", "children": ["lead", "leads"] },
        "lead": role("leader"), "leads": note("leader"),
        "second": { "kind": "sequence", "children": ["flank", "flanks"] },
        "flank": role("flanker"), "flanks": note("flanker"),
        "hunt": { "kind": "sequence", "children": ["take", "go", "stay"], "conditions": [
            { "value": "h", "is": "equal", "than": true, "on_change": "both" },
            { "value": "e", "is": "set", "on_change": "both" }] },
        "take": { "kind": "take_target", "settings": { "into": "Mine" } },
        "go": { "kind": "move_to",
            "settings": { "to": { "memory": "m" }, "within": 1.5, "speed": "run" } },
        "stay": rest(), "rest": rest()
    });
    level.behavior("guard", memory, nodes);
    let squad = json!({ "squad": "watch", "shares": "Enemy, Password" });
    let team = |team: &str| ("NoticeableComponent", json!({ "team": team }));
    let senses = json!({ "sight": 20.0, "angle": 120.0, "hearing": 0.0, "forgets_after": 1.0 });
    for (id, z, turned) in [("ann", -15.0, 0.0), ("bob", 15.0, 180.0)] {
        level.npc(
            id,
            [0.0, 0.0, z],
            "guard",
            &[
                team("guards"),
                ("SensesComponent", senses.clone()),
                ("SquadComponent", squad.clone()),
            ],
        );
        let last = level.objects.last_mut().expect("the guard");
        last["transform"]["rotation"] = json!([0.0, turned, 0.0]);
    }
    for &(id, at) in thieves {
        level.object(id, at, &[team("thieves")]);
    }
    level.play()
}

/// Whether the senses of the NPC `id` itself have found `other`.
fn sees(world: &World, id: &str, other: &str) -> bool {
    let known = npcs_plugin::npcs_component::senses::known(world, object(world, id));
    known
        .seen
        .iter()
        .any(|(who, ..)| *who == object(world, other))
}

#[test]
fn a_squad_knows_what_one_of_it_does_for_as_long_as_that_one_does() {
    // An NPC looks along -Z, so only Ann has the thief before her.
    let mut game = watch(&[("thief", [0.0, 0.0, -25.0])]);
    let enemy = |world: &World, id: &str| holds(world, id, "Enemy");
    game.until("Bob knows of the thief", 2.0, |world| {
        enemy(world, "bob") == whom(world, "thief")
    });
    game.see(|world| {
        assert!(sees(world, "ann", "thief"));
        assert!(!sees(world, "bob", "thief"), "he knows it from Ann");
        // Each took a role, and not the same.
        let mut roles = ["ann", "bob"].map(|id| holds(world, id, "Role"));
        roles.sort_by_key(|role| format!("{role:?}"));
        let wanted = ["flanker", "leader"].map(|role| Tree::Text(role.into()));
        assert_eq!(roles, wanted);
    });

    // What a script tells one, until it is taken back.
    game.tell("ann", "Password", Tree::Text("swordfish".into()));
    game.until("Bob has the password", 1.0, |world| {
        holds(world, "bob", "Password") == Tree::Text("swordfish".into())
    });
    game.tell("ann", "Password", Tree::None);
    game.until("Bob lost the password", 1.0, |world| {
        holds(world, "bob", "Password") == Tree::None
    });

    // Ann falls: what only she knew, nobody does.
    game.tell("ann", "Password", Tree::Text("herring".into()));
    game.until("Bob has the new one", 1.0, |world| {
        holds(world, "bob", "Password") == Tree::Text("herring".into())
    });
    game.destroy(&["ann".into()]);
    game.until("Bob knows of nobody", 1.0, |world| {
        enemy(world, "bob") == Tree::None && holds(world, "bob", "Password") == Tree::None
    });
}

#[test]
fn one_that_leaves_its_squad_takes_what_it_knows_with_it() {
    let mut game = watch(&[("thief", [0.0, 0.0, -25.0])]);
    let enemy = |world: &World, id: &str| holds(world, id, "Enemy");
    game.until("Bob knows of the thief", 2.0, |world| {
        enemy(world, "bob") == whom(world, "thief")
    });
    game.change(|world| {
        let (on_ann, _) = on::<SquadComponent>(world, "ann");
        let mut member = world.get_mut::<SquadComponent>(on_ann).unwrap();
        member.squad = "another".into();
    });
    game.until("Bob knows of nobody", 2.0, |world| {
        enemy(world, "bob") == Tree::None
    });
    assert!(game.see(|world| enemy(world, "ann") == whom(world, "thief")));

    // Back, and then Bob leaves for none at all.
    game.change(|world| {
        let (on_ann, _) = on::<SquadComponent>(world, "ann");
        let mut member = world.get_mut::<SquadComponent>(on_ann).unwrap();
        member.squad = "watch".into();
    });
    game.until("Bob knows again", 2.0, |world| {
        enemy(world, "bob") == whom(world, "thief")
    });
    game.tell("ann", "Password", Tree::Text("swordfish".into()));
    game.pass(0.5);
    game.change(|world| {
        let (on_bob, _) = on::<SquadComponent>(world, "bob");
        attachments::set_enabled(world, on_bob, false);
    });
    game.until("Bob knows nothing of his own", 3.0, |world| {
        enemy(world, "bob") == Tree::None && holds(world, "bob", "Password") == Tree::None
    });
}

#[test]
fn a_squad_parts_its_enemies_among_it() {
    // Both before Ann; the near one is also the nearer to Bob.
    let thieves = [("near", [2.0, 0.0, -21.0]), ("far", [-3.0, 0.0, -28.0])];
    let mut game = watch(&thieves);
    game.until("Ann sees both", 3.0, |world| {
        sees(world, "ann", "near") && sees(world, "ann", "far")
    });
    for id in ["ann", "bob"] {
        game.tell(id, "Hunts", Tree::YesNo(true));
    }
    game.until("one at each", 15.0, |world| {
        thieves.iter().all(|&(_, there)| {
            let mut guards = ["ann", "bob"].into_iter();
            guards.any(|id| is_near(world, id, there, 2.0))
        })
    });
    let targets = game.see(|world| ["ann", "bob"].map(|id| holds(world, id, "Mine")));
    assert_ne!(targets[0], targets[1]);
}

// ── Schedules and the day clock ─────────────────────────────────────────────

const MILL: [f64; 3] = [10.0, 0.0, 0.0];
const INN: [f64; 3] = [-10.0, 0.0, 0.0];
const HOME: [f64; 3] = [0.0, 0.0, 10.0];

/// A miller with a day, in a level with `clock` if there is one.
fn day(clock: Option<Value>) -> Game {
    let mut level = Level::new();
    let memory = json!([
        { "id": "a", "name": "Activity", "type": "text" },
        { "id": "p", "name": "Place", "type": "object" },
        { "id": "s", "name": "Slept", "type": "yes_no", "default": false }
    ]);
    let when = |activity: &str, children: Value| {
        json!({ "kind": "sequence", "children": children, "conditions": [
            { "value": "a", "is": "equal", "than": activity, "on_change": "both" }] })
    };
    let go = json!({ "kind": "move_to",
        "settings": { "to": { "memory": "p" }, "within": 0.5, "speed": "run" } });
    let nodes = json!({
        "top": { "kind": "selector", "children": ["work", "eat", "sleep", "rest"] },
        "work": when("work", json!(["to_work", "works"])), "to_work": go, "works": rest(),
        "eat": when("eat", json!(["to_eat", "eats"])), "to_eat": go, "eats": rest(),
        "sleep": when("sleep", json!(["to_bed", "slept", "sleeps"])), "to_bed": go,
        "slept": { "kind": "set_value", "settings": { "value": "s", "to": true } },
        "sleeps": rest(), "rest": rest()
    });
    level.behavior("miller", memory, nodes);
    let entry = |at: f64, activity: &str, place: &str| json!({ "at": at, "activity": activity, "place": place });
    let entries = [
        entry(20.0, "sleep", "home"),
        entry(8.0, "work", "mill"),
        entry(12.0, "eat", "inn"),
    ];
    level.npc(
        "miller",
        [0.0; 3],
        "miller",
        &[("ScheduleComponent", json!({ "entries": entries }))],
    );
    for (id, place) in [("mill", MILL), ("inn", INN), ("home", HOME)] {
        level.object(id, place, &[]);
    }
    if let Some(clock) = clock {
        level.object("clock", [0.0; 3], &[("DayClockComponent", clock)]);
    }
    level.play()
}

fn hour(world: &World) -> f32 {
    let mut clocks = attachments::enabled_components::<DayClockComponent>(world);
    let (_, _, clock) = clocks.next().expect("the level has a clock");
    clock.hour
}

#[test]
fn an_npc_goes_where_the_hour_has_it_go() {
    // An hour of its day is a minute of play.
    let mut game = day(Some(json!({ "hour": 9.0, "minutes_per_day": 24.0 })));
    game.until("at the mill", 10.0, |world| {
        is_near(world, "miller", MILL, 1.0)
    });
    let before = game.see(hour);
    game.pass(6.0);
    let passed = game.see(hour) - before;
    assert!((passed - 0.1).abs() < 0.002, "{passed} hours in 6 s");
    assert!(game.see(|world| is_near(world, "miller", MILL, 1.0)));

    // The hour comes by itself.
    let set_hour = |game: &Game, hour: f64| {
        game.call(
            "clock",
            "DayClockComponent",
            "set_hour",
            vec![Box::new(hour)],
        );
    };
    set_hour(&game, 11.95);
    game.pass(2.0);
    assert!(
        game.see(|world| is_near(world, "miller", MILL, 1.0)),
        "not yet noon"
    );
    game.until("at the inn", 12.0, |world| {
        is_near(world, "miller", INN, 1.0)
    });
    assert_eq!(
        game.see(|world| holds(world, "miller", "Slept")),
        Tree::YesNo(false)
    );

    // Night, and past midnight it is still the same.
    set_hour(&game, 23.95);
    game.until("in bed", 10.0, |world| {
        holds(world, "miller", "Slept") == Tree::YesNo(true)
    });
    game.until("past midnight", 10.0, |world| hour(world) < 1.0);
    game.pass(1.0);
    game.see(|world| {
        assert!(is_near(world, "miller", HOME, 1.0));
        assert_eq!(
            holds(world, "miller", "Activity"),
            Tree::Text("sleep".into())
        );
        assert_eq!(holds(world, "miller", "Place"), whom(world, "home"));
    });

    // Another day of its own, as a script would give it.
    game.change(|world| {
        let (on_miller, _) = on::<ScheduleComponent>(world, "miller");
        let mut day = world.get_mut::<ScheduleComponent>(on_miller).unwrap();
        for entry in &mut day.entries {
            entry.activity = "work".into();
            entry.place = "mill".into();
        }
    });
    game.until("at the mill by night", 10.0, |world| {
        is_near(world, "miller", MILL, 1.0)
    });
}

#[test]
fn a_level_without_a_clock_gets_one_and_a_clock_can_stand_still() {
    let mut game = day(None);
    game.until("at work from eight", 10.0, |world| {
        is_near(world, "miller", MILL, 1.0)
    });
    let clocks =
        |world: &World| attachments::enabled_components::<DayClockComponent>(world).count();
    assert_eq!(game.see(clocks), 1);
    drop(game);

    let mut game = day(Some(json!({ "hour": 13.0, "minutes_per_day": 0.0 })));
    game.until("at the inn", 10.0, |world| {
        is_near(world, "miller", INN, 1.0)
    });
    game.pass(5.0);
    assert_eq!(game.see(hour), 13.0);
    assert_eq!(game.see(clocks), 1);
}

// ── Spot searches ───────────────────────────────────────────────────────────

/// The middle of the wall and half its size.
const WALL: ([f64; 3], [f64; 3]) = ([0.0, 1.5, -6.0], [4.0, 1.5, 0.3]);
const THIEF: [f64; 3] = [0.0, 0.0, -16.0];

/// An archer that goes to the best spot against the thief by `search`, which
/// the object `post` has, with or without a wall between them.
fn archer(search: Value, wall: bool) -> Game {
    let mut level = Level::new();
    let memory = json!([
        { "id": "t", "name": "Thief", "type": "object" },
        { "id": "s", "name": "Search", "type": "object" },
        { "id": "d", "name": "Did", "type": "text" }
    ]);
    let note = |did: &str| json!({ "kind": "set_value", "settings": { "value": "d", "to": did } });
    let nodes = json!({
        "top": { "kind": "selector", "children": ["go", "wait"] },
        "go": { "kind": "sequence", "children": ["try", "stay"],
            "conditions": [{ "value": "t", "is": "set", "on_change": "both" }] },
        "try": { "kind": "selector", "children": ["found", "failed"] },
        "found": { "kind": "sequence", "children": ["find", "there"] },
        "find": { "kind": "find_spot", "settings": {
            "search": { "memory": "s" }, "of": { "memory": "t" }, "speed": "run" } },
        "there": note("there"), "failed": note("found none"),
        "stay": rest(), "wait": rest()
    });
    level.behavior("archer", memory, nodes);
    level.npc("archer", [6.0, 0.0, -2.0], "archer", &[]);
    level.object(
        "post",
        [30.0, 0.0, 30.0],
        &[("SpotSearchComponent", search)],
    );
    level.object(
        "thief",
        THIEF,
        &[("NoticeableComponent", json!({ "team": "thieves" }))],
    );
    if wall {
        level.block("wall", WALL.0, WALL.1);
    }
    let game = level.play();
    let [post, thief] = game.see(|world| ["post", "thief"].map(|id| whom(world, id)));
    game.tell("archer", "Search", post);
    game.tell("archer", "Thief", thief);
    game
}

fn did(world: &World, what: &str) -> bool {
    holds(world, "archer", "Did") == Tree::Text(what.into())
}

/// Whether the wall is between the thief and one who stands at `place`.
fn is_behind_the_wall(place: DVec3) -> bool {
    let (middle, half) = WALL;
    let thief = DVec3::from(THIEF);
    let along = (middle[2] - thief.z) / (place.z - thief.z);
    let crosses = thief.x + (place.x - thief.x) * along;
    place.z > middle[2] && (crosses - middle[0]).abs() < half[0]
}

#[test]
fn an_npc_walks_to_the_best_place_of_a_search() {
    // Out of the thief's sight, and no further than it has to be.
    let hidden = json!({ "range": 15.0, "points": 64, "near": 1.0, "sight": -3.0, "must": true });
    let mut game = archer(hidden.clone(), true);
    assert!(!is_behind_the_wall(game.see(|world| at(world, "archer"))));
    game.until("it hides", 15.0, |world| did(world, "there"));
    let place = game.see(|world| at(world, "archer"));
    assert!(is_behind_the_wall(place), "in sight at {place}");
    let walked = place.distance(DVec3::new(6.0, 0.0, -2.0));
    assert!(walked < 8.0, "{walked} m to hide, and the wall is 3 m off");
    drop(game);

    // 8 m from the thief and in its sight.
    let shoots = json!({
        "range": 20.0, "points": 128, "near": 0.0, "at_distance": 4.0, "distance": 8.0,
        "sight": 1.0, "must": true
    });
    let mut game = archer(shoots, true);
    game.until("it stands to shoot", 15.0, |world| did(world, "there"));
    let place = game.see(|world| at(world, "archer"));
    let away = place.distance(THIEF.into());
    assert!((away - 8.0).abs() < 1.5, "{away} m from the thief");
    assert!(!is_behind_the_wall(place));
    drop(game);

    // Nothing to hide behind: it says so, and stays.
    let mut game = archer(hidden, false);
    game.until("it finds none", 3.0, |world| did(world, "found none"));
    assert!(game.see(|world| is_near(world, "archer", [6.0, 0.0, -2.0], 0.2)));
}

/// 25 people on each side of a 2.4 m door, each to its place on the other
/// side: how many are through after `seconds`.
fn through_a_door(with_bodies: bool, seconds: f64) -> usize {
    let mut level = Level::new();
    for (id, z) in [("north", -10.6), ("south", 10.6)] {
        level.block(id, [0.0, 1.5, z], [0.25, 1.5, 9.4]);
    }
    let mut all = Vec::new();
    for (n, side) in (0..25).flat_map(|n| [(n, -1.0), (n, 1.0)]) {
        let (x, z) = (4.0 + f64::from(n / 5), f64::from(n % 5) - 2.0);
        let (id, y) = (format!("{n}/{side}"), if with_bodies { 0.95 } else { 0.0 });
        level.object(&id, [side * x, y, z], &[("NavAgentComponent", json!({}))]);
        all.push((id, side, DVec3::new(-side * x, 0.0, z)));
    }
    let mut game = level.play();
    game.change(|world| {
        for (id, _, to) in &all {
            if with_bodies {
                let who = object(world, id);
                let body = NewInstance::new("CharacterComponent");
                place_component(world, who, body, ComponentPayload::Default).expect("a body");
            }
            let (agent, _) = on::<NavAgentComponent>(world, id);
            agent::move_to(world, agent, Goal::Point(*to)).expect("it can be sent");
        }
    });
    game.pass(seconds);
    let is_through = |(id, side, _): &&(String, f64, DVec3)| {
        // A step into the other room.
        game.see(|world| at(world, id).x) * side < -0.5
    };
    all.iter().filter(is_through).count()
}

#[test]
fn a_crowd_does_not_jam_at_a_door() {
    for with_bodies in [false, true] {
        let count = through_a_door(with_bodies, 40.0);
        assert_eq!(count, 50, "through after 40 s, with bodies: {with_bodies}");
    }
}
