//! Scripted objects that leave the world and come back, without ending or
//! beginning again (`driver::away`).

use std::sync::{Arc, Mutex};

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use pulsar_class::{ClassInstance, ClassRegistry};
use pulsar_events::gamma::{Channel, SubscribeOptions};
use pulsar_events::{entity_channel, EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{
    BinOp, Constant, EventDecl, EventRef, Instr, Module, ModuleBuilder, NativeFn, NativeRegistry,
    SubscriptionScope, Type, Value,
};
use tempfile::TempDir;

use super::test_fixtures::*;
use super::{instance_id_for, ScriptDriver, StaysLoaded};

const DOOR: &str = "door-guid";

/// `begin_play` sets `count = 7` and `me = self`; `on_return` keeps the
/// seconds in `away`. `Door.ping` (to everyone) and `Door.poke` (to it) add to
/// `pings`, and `arm` starts an engine timer of ten seconds.
fn door() -> Module {
    let mut natives = NativeRegistry::with_engine_natives();
    let log = NativeFn::builder("test::event")
        .params(["name"])
        .build(|_: &mut pulsar_script_vm::Host<'_>, _: String| {});
    natives.register(log).expect("new");
    let mut module = ModuleBuilder::new("Door", &natives);
    let mut variable = |name: &str, ty| module.add_variable(name, ty, None, None).expect("new");
    let count = variable("count", Type::Int);
    let me = variable("me", Type::Entity);
    let pings = variable("pings", Type::Int);
    let away = variable("away", Type::Float);

    let lifecycle = [
        ("begin_play", vec![], "begin"),
        ("end_play", vec![], "end"),
        ("on_return", vec![Type::Float], "return"),
    ];
    for (name, params, said) in lifecycle {
        let function = module
            .declare_function(name, params, Type::Unit, true)
            .expect("new");
        let mut f = module.begin_function(function);
        let (word, _) = module
            .load_constant(&mut f, Constant::Str(said.into()))
            .expect("a register");
        module
            .call_native(&mut f, "test::event", &[word])
            .expect("linked");
        if name == "begin_play" {
            let (seven, _) = module
                .load_constant(&mut f, Constant::Int(7))
                .expect("a register");
            module.store_var(&mut f, count, seven).expect("an int");
            let own = f.new_reg(Type::Entity).expect("a register");
            f.emit(Instr::SelfEntity { dst: own });
            module.store_var(&mut f, me, own).expect("an entity");
        }
        if name == "on_return" {
            let seconds = f.param_reg(0);
            module.store_var(&mut f, away, seconds).expect("a float");
        }
        f.ret(None);
        module.finish_function(function, f).expect("whole");
    }

    let heard = module
        .declare_function("heard", vec![], Type::Unit, false)
        .expect("new");
    let mut f = module.begin_function(heard);
    let before = module.load_var(&mut f, pings).expect("a register");
    let (one, _) = module
        .load_constant(&mut f, Constant::Int(1))
        .expect("a register");
    let sum = f.binary(BinOp::Add, before, one).expect("ok").expect("int");
    module.store_var(&mut f, pings, sum).expect("an int");
    f.ret(None);
    module.finish_function(heard, f).expect("whole");
    for (event, scope) in [
        ("Door.ping", SubscriptionScope::Global),
        ("Door.poke", SubscriptionScope::Self_),
    ] {
        let declared = EventDecl {
            name: event.into(),
            fields: Vec::new(),
        };
        module.declare_event(declared).expect("new");
        module.subscribe(EventRef::Name(event.into()), heard, scope);
    }

    let arm = module
        .declare_function("arm", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(arm);
    let (seconds, _) = module
        .load_constant(&mut f, Constant::Float(10.0))
        .expect("a register");
    let (looping, _) = module
        .load_constant(&mut f, Constant::Bool(false))
        .expect("a register");
    module
        .call_native(&mut f, "timer::set", &[seconds, looping])
        .expect("linked");
    f.ret(None);
    module.finish_function(arm, f).expect("whole");
    module.finish().expect("a module")
}

/// What a listener on the hub heard.
type Heard = Arc<Mutex<Vec<&'static str>>>;

struct Game {
    project: TempDir,
    driver: ScriptDriver,
    world: World,
    hub: EventHub,
    log: Log,
}

impl Game {
    fn new() -> Self {
        let project = tempfile::tempdir().expect("a folder");
        write_class(project.path(), "Door", DOOR, Some(door()), None);
        let (mut driver, log) = driver_over(project.path());
        let hub = EventHub::new();
        driver.attach_events(hub.clone());
        Self {
            project,
            driver,
            world: World::new(),
            hub,
            log,
        }
    }

    /// Put the door into the world, as a level or streaming would.
    fn hydrate(&mut self) -> Entity {
        self.hydrate_as("door")
    }

    fn hydrate_as(&mut self, id: &str) -> Entity {
        let registry = ClassRegistry::scan(self.project.path());
        let class = registry.by_name("Door").expect("written");
        let definition = class.load_definition().expect("readable");
        let object = SpawnObject::new("Door").with_id(id);
        pulsar_class::world::instantiate_class(
            &mut self.world,
            &definition,
            ClassInstance::default(),
            object,
        )
        .expect("it spawns")
        .root()
    }

    fn frame(&mut self, seconds: f64) {
        let report = self.driver.run_frame(&mut self.world, seconds);
        assert!(
            report.script_errors.is_empty(),
            "{:?}",
            report.script_errors
        );
        self.hub.flush(FlushPoint::AfterScripts);
    }

    fn publish(&self, channel: Channel, event: &str) {
        self.hub
            .publish_named(channel, event, Vec::new())
            .expect("declared");
        self.hub.flush(FlushPoint::EndOfFrame);
    }

    /// Note every lifecycle built-in published about `entity`.
    fn listen(&self, entity: Entity) -> (Heard, Vec<impl Sized>) {
        let heard = Heard::default();
        let channels = [
            ("BeginPlay", entity_channel(entity.bits())),
            ("EndPlay", entity_channel(entity.bits())),
            ("EntityDestroyed", Channel::Global),
        ];
        let subscriptions = channels
            .into_iter()
            .map(|(name, channel)| {
                let event = self.hub.descriptor_by_name(name).expect("built in").id;
                let heard = Arc::clone(&heard);
                self.hub
                    .bus()
                    .subscribe_dyn(event, SubscribeOptions::channel(channel), move |_| {
                        heard.lock().expect("not poisoned").push(name)
                    })
            })
            .collect();
        (heard, subscriptions)
    }

    fn id(&self) -> String {
        instance_id_for("door", &DOOR.into())
    }

    fn variable(&self, name: &str) -> Value {
        let value = self.driver.runtime().variable(&self.id(), name);
        value.expect("it runs").clone()
    }

    fn said(&self) -> Vec<String> {
        names(&self.log)
    }
}

#[test]
fn a_door_that_was_away_is_as_it_was_left() {
    let mut game = Game::new();
    let entity = game.hydrate();
    game.frame(1.0);
    game.publish(Channel::Global, "Door.ping");
    game.frame(1.0);
    assert_eq!(game.variable("pings"), Value::Int(1));
    let (heard, _listening) = game.listen(entity);

    let away = game
        .driver
        .put_away(&game.world, entity)
        .expect("nothing is pending");
    assert_eq!(away.saved().0, game.id());
    game.world.despawn_tree(entity);
    // Sent while it is away, to everyone: it does not hear it later either.
    game.publish(Channel::Global, "Door.ping");
    for _ in 0..3 {
        game.frame(2.0);
    }
    assert!(game.driver.runtime().instance_ids().is_empty());
    assert_eq!(game.said(), ["begin"], "nothing ended");
    assert!(heard.lock().expect("not poisoned").is_empty());

    let entity = game.hydrate();
    let (heard, _listening_again) = game.listen(entity);
    game.driver.expect_back(entity, away);
    game.frame(1.0);
    game.frame(1.0);
    assert_eq!(game.said(), ["begin", "return"]);
    assert!(heard.lock().expect("not poisoned").is_empty());
    assert_eq!(game.variable("count"), Value::Int(7));
    assert_eq!(game.variable("pings"), Value::Int(1));
    assert_eq!(game.variable("me"), Value::Entity(entity), "itself, anew");
    // Three frames of two seconds.
    assert_eq!(game.variable("away"), Value::Float(6.0));

    // What the class subscribes to reaches it again.
    game.publish(Channel::Global, "Door.ping");
    game.publish(entity_channel(entity.bits()), "Door.poke");
    game.frame(1.0);
    assert_eq!(game.variable("pings"), Value::Int(3));
}

#[test]
fn a_destroyed_door_still_ends() {
    let mut game = Game::new();
    let entity = game.hydrate();
    game.frame(1.0);
    let (heard, _listening) = game.listen(entity);
    game.world.despawn_tree(entity);
    game.frame(1.0);
    assert_eq!(game.said(), ["begin", "end"]);
    let heard = heard.lock().expect("not poisoned").clone();
    assert_eq!(heard, ["EndPlay", "EntityDestroyed"]);
}

#[test]
fn an_engine_timer_or_a_due_handler_keeps_a_door() {
    let mut game = Game::new();
    let entity = game.hydrate();
    assert_eq!(
        game.driver.may_be_put_away(&game.world, entity),
        Err(StaysLoaded::NotRunning)
    );
    game.frame(1.0);
    let may = |game: &Game| game.driver.may_be_put_away(&game.world, entity);
    assert_eq!(may(&game), Ok(()));

    game.publish(Channel::Global, "Door.ping");
    assert_eq!(may(&game), Err(StaysLoaded::HandlerDue));
    assert!(game.driver.put_away(&game.world, entity).is_err());
    game.frame(1.0);
    assert_eq!(may(&game), Ok(()));

    let id = game.id();
    game.driver
        .runtime_mut()
        .send_event(&id, "arm", &[], &mut game.world)
        .expect("it runs");
    assert_eq!(may(&game), Err(StaysLoaded::Timer));
    game.frame(11.0);
    assert_eq!(may(&game), Ok(()));
}

#[test]
fn a_script_that_does_not_fit_the_object_starts_over() {
    let mut game = Game::new();
    let entity = game.hydrate();
    game.frame(1.0);
    let away = game.driver.put_away(&game.world, entity).expect("idle");
    game.world.despawn_tree(entity);
    game.frame(1.0);

    // Handed to an object with another id.
    let entity = game.hydrate_as("other");
    game.driver.expect_back(entity, away);
    let report = game.driver.run_frame(&mut game.world, 1.0);
    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert_eq!(game.said(), ["begin", "begin"]);
}
