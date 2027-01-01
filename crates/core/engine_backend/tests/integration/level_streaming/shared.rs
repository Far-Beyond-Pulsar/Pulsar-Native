//! What play changed on one machine, in the same level on another.

use engine_backend::scene::level_streaming::{Shared, UnitNow};

use super::*;

/// One machine with a level.
struct Machine {
    world: World,
    streaming: LevelStreaming,
}

impl Machine {
    fn new(load: Load, level: &[Value]) -> Self {
        let (world, cells) = load(level.to_vec());
        let cells = cells.unwrap();
        layers::begin(&world, cells.layers(), &json!({}), Default::default());
        let mut streaming = LevelStreaming::new(cells);
        streaming.let_changed_leave();
        Self { world, streaming }
    }

    fn go(&mut self, x: f64) {
        go(&mut self.streaming, &mut self.world, x);
    }

    fn share(&mut self, anew: bool) -> Vec<Shared> {
        let is_told_of = |id: &str| id == "replicated";
        let mut shared = self
            .streaming
            .share(&self.world, anew, usize::MAX, &is_told_of);
        // A cell that is on disk is read without waiting for it.
        while self.streaming.has_more_to_share() {
            std::thread::yield_now();
            let more = self
                .streaming
                .share(&self.world, false, usize::MAX, &is_told_of);
            shared.extend(more);
        }
        shared.sort_by(|a, b| a.unit.cmp(&b.unit));
        shared
    }

    fn hear(&mut self, shared: &[Shared]) {
        for unit in shared {
            // As it is sent.
            let sent = serde_json::to_vec(&unit.now).unwrap();
            let now: Option<UnitNow> = serde_json::from_slice(&sent).unwrap();
            let mut hear = || {
                let world = &mut self.world;
                self.streaming.hear_shared(world, &unit.unit, now.as_ref())
            };
            let mut heard = hear();
            // Its cell is still to be read.
            while heard == Ok(false) {
                std::thread::yield_now();
                heard = hear();
            }
            assert_eq!(heard, Ok(true), "{}", unit.unit);
        }
    }

    fn at(&self, id: &str) -> pulsar_scenedb::Entity {
        self.world.entity_for(id).unwrap()
    }

    fn lift(&mut self, id: &str, to: f64) {
        lift(&mut self.world, id, to);
    }

    fn destroy(&mut self, id: &str) {
        let object = self.at(id);
        self.world.despawn_tree(object);
    }

    fn set_radius(&mut self, id: &str, radius: f32) {
        let block = blocks_of(&self.world, self.at(id))[0];
        self.world.get_mut::<StreamingBlock>(block).unwrap().radius = radius;
    }

    /// Everything of what is in the world: names, places, what is shown, and
    /// the blocks.
    fn all(&self) -> Vec<(String, TransformValue, bool, Vec<(bool, f32)>)> {
        let of = |id: String| {
            let object = self.at(&id);
            let place = self.world.get::<Transform>(object).unwrap().load();
            let shown = self.world.get::<Visibility>(object).unwrap().visible;
            let blocks = blocks_of(&self.world, object).into_iter().map(|block| {
                let radius = self.world.get::<StreamingBlock>(block).unwrap().radius;
                (attachments::is_enabled(&self.world, block), radius)
            });
            (id, place, shown, blocks.collect())
        };
        ids(&self.world).into_iter().map(of).collect()
    }
}

fn names(shared: &[Shared]) -> Vec<&str> {
    shared.iter().map(|unit| unit.unit.as_str()).collect()
}

fn level() -> Vec<Value> {
    vec![
        object("moved", 1.0, None, block(1.0)),
        object("hidden", 2.0, None, block(1.0)),
        object("given", 3.0, None, block(1.0)),
        object("gone", 4.0, None, block(1.0)),
        object("tree", 5.0, None, block(1.0)),
        object("leaf", 1.0, Some("tree"), block(1.0)),
        object("fruit", 1.0, Some("tree"), block(1.0)),
        object("carried", 6.0, None, block(1.0)),
        object("filled", 7.0, None, block(1.0)),
        object("replicated", 8.0, None, block(1.0)),
        object("same", 9.0, None, block(1.0)),
        in_layer(object("tent", 10.0, None, block(1.0)), "quest"),
        in_layer(object("fire", 11.0, None, block(1.0)), "quest"),
        object("elsewhere", 5000.0, None, block(1.0)),
    ]
}

/// Play changes the level in all ways a unit can be changed.
fn change_everything(server: &mut Machine) {
    server.lift("moved", 0.5);
    let hidden = server.at("hidden");
    server.world.get_mut::<Visibility>(hidden).unwrap().visible = false;
    server.set_radius("given", 1.5);
    server.destroy("gone");
    server.set_radius("leaf", 1.25);
    server.destroy("fruit");
    server.lift("carried", 500.0);
    let filled = server.at("filled");
    let more = StreamingBlock {
        radius: 0.5,
        from_file: 0.0,
    };
    let more =
        pulsar_world_registry::instances::attach_value(&mut server.world, filled, more).unwrap();
    attachments::set_enabled(&mut server.world, more, false);
    server.lift("replicated", 0.5);
    server.lift("tent", 0.5);
    server.destroy("fire");
}

const CHANGED: [&str; 9] = [
    "carried", "filled", "fire", "given", "gone", "hidden", "moved", "tent", "tree",
];

/// A player who is there, one who comes there later and one who joins late have
/// what the server has, also when it has left the world of the server.
#[test]
fn players_have_what_play_changed_on_the_server() {
    for load in WAYS {
        let mut server = Machine::new(load, &level());
        let mut near = Machine::new(load, &level());
        let mut far = Machine::new(load, &level());
        server.go(0.0);
        near.go(0.0);
        far.go(9000.0);
        assert!(server.share(true).is_empty(), "nothing was changed yet");
        assert!(server.share(false).is_empty());

        change_everything(&mut server);
        let shared = server.share(false);
        assert_eq!(names(&shared), CHANGED);
        assert!(server.share(false).is_empty(), "each is told once");
        near.hear(&shared);
        far.hear(&shared);
        // It is not the level's scenery: the level has no word of its place.
        let own = |all: Vec<(String, TransformValue, bool, Vec<(bool, f32)>)>| {
            let mut all = all;
            all.retain(|it| it.0 != "replicated");
            all
        };
        assert_eq!(own(near.all()), own(server.all()));
        assert_eq!(ids(&far.world), ["carried"], "it is seen from where it is");
        far.go(0.0);
        assert_eq!(own(far.all()), own(server.all()));

        // The server's own view goes elsewhere, and a player joins.
        server.go(9000.0);
        assert_eq!(ids(&server.world), ["carried"]);
        let all = server.share(true);
        assert_eq!(names(&all), CHANGED);
        let mut late = Machine::new(load, &level());
        late.go(0.0);
        late.hear(&all);
        assert_eq!(own(late.all()), own(near.all()));
        // What a player has leaves and comes back with it.
        late.go(9000.0);
        late.go(0.0);
        assert_eq!(own(late.all()), own(near.all()));
    }
}

/// Only what is not the same any more is written: a gate that turns is the
/// same object, and its components are the same instances.
#[test]
fn what_is_there_is_changed_where_it_stands() {
    let mut server = Machine::new(load, &level());
    let mut player = Machine::new(load, &level());
    server.go(0.0);
    player.go(0.0);
    let before = player.at("tree");
    let block = blocks_of(&player.world, before);
    for height in [0.5, 1.0, 1.5] {
        server.lift("tree", height);
        let shared = server.share(false);
        assert_eq!(names(&shared), ["tree"]);
        player.hear(&shared);
        assert_eq!(player.at("tree"), before);
        assert_eq!(blocks_of(&player.world, before), block);
        let place = player.world.get::<Transform>(before).unwrap().load();
        assert_eq!(place.position[1], height);
    }
}

/// An unloaded layer is as the level has it, for the players too.
#[test]
fn what_is_forgotten_is_told_as_well() {
    for load in WAYS {
        let mut server = Machine::new(load, &level());
        let mut player = Machine::new(load, &level());
        server.go(0.0);
        player.go(0.0);
        server.lift("tent", 0.5);
        server.destroy("fire");
        player.hear(&server.share(false));
        assert!(player.world.entity_for("fire").is_none());

        assert!(layers::unload(&server.world, "quest"));
        layers::set_on(&server.world, "quest", true);
        server.go(0.0);
        let shared = server.share(false);
        assert_eq!(names(&shared), ["fire", "tent"]);
        assert!(shared.iter().all(|unit| unit.now.is_none()));
        player.hear(&shared);
        assert_eq!(player.all(), server.all());
        assert!(player.world.entity_for("fire").is_some());
        assert!(server.share(true).is_empty());
    }
}

/// Who has another level hears of it, and nothing is changed there.
#[test]
fn another_level_is_not_changed() {
    let mut server = Machine::new(load, &level());
    server.go(0.0);
    server.lift("tree", 0.5);
    let shared = server.share(false);
    let mut other = level();
    other.retain(|object| object["id"] != "leaf");
    let mut player = Machine::new(load, &other);
    player.go(0.0);
    let before = player.all();
    let mut hear = |unit: &str| {
        let now = shared[0].now.as_ref();
        player.streaming.hear_shared(&mut player.world, unit, now)
    };
    assert!(hear("tree").is_err());
    assert_eq!(hear("nowhere"), Ok(true), "there is nothing to change");
    assert_eq!(player.all(), before);
}
