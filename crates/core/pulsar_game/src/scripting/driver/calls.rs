//! Calls between machines: what scripts called that runs elsewhere waits here
//! for the network, and what came from there for its script to run.

use engine_backend::scene::SceneWorldExt;
use pulsar_class::replication::{self, PlayerId};
use pulsar_scene_model::helm::Helm;
use pulsar_scene_model::past::{self, Past};
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{ValueReader, WireEntity};
use pulsar_script_vm::{FuncId, Module, Remote, RunsOn, Value};

use super::{DriverReport, ScriptDriver};
use crate::scripting::remote::{self, RemoteCall};

/// How long a call waits for its object's script to begin.
const PATIENCE_S: f64 = 2.0;
/// Calls that wait at most.
const MAX_WAITING: usize = 1024;

/// A call another machine made.
pub(crate) struct ArrivedCall {
    pub entity: Entity,
    /// The function's place in [`Module::remote`].
    pub function: u16,
    pub args: Vec<u8>,
    pub from: Caller,
    /// The moment of [`ScriptDriver::past`] that the player saw.
    pub seen: Option<f64>,
}

/// Who made a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caller {
    /// The server, of a player's machine.
    Server,
    Player(PlayerId),
    /// A script in another zone: as if it were called by one here.
    Zone,
}

#[derive(Default)]
pub(super) struct Calls {
    /// Whether anyone else plays.
    networked: bool,
    leaving: Vec<RemoteCall>,
    /// With the time each came.
    arrived: Vec<(f64, ArrivedCall)>,
    past: Past,
}

/// The arguments in `reader`, for the function `remote` of `module`.
fn read_args(
    module: &Module,
    remote: &Remote,
    mut reader: ValueReader<'_>,
    entity: &mut dyn FnMut(WireEntity<'_>) -> Entity,
) -> Result<Vec<Value>, String> {
    let function = module.functions.get(remote.function as usize);
    let function = function.ok_or("no such function")?;
    let params = function.params.iter();
    let args: Result<Vec<Value>, String> = params.map(|ty| reader.read(ty, entity)).collect();
    if !reader.is_done() {
        return Err("there are more arguments than the function has".to_owned());
    }
    args
}

impl ScriptDriver {
    /// Keep the calls that run elsewhere for the network from now on.
    pub(crate) fn set_networked(&mut self) {
        self.calls.networked = true;
    }

    /// No other machine hears of what happens here any more.
    pub(crate) fn set_alone(&mut self) {
        self.calls.networked = false;
        self.calls.leaving.clear();
    }

    /// Where objects were in the last moments: what a player calls for is
    /// done to what they saw.
    pub(crate) fn past(&mut self) -> &mut Past {
        &mut self.calls.past
    }

    /// Whether other machines hear of what happens here.
    pub(super) fn is_networked(&self) -> bool {
        self.calls.networked
    }

    pub(super) fn pass_on(&mut self, call: RemoteCall) {
        if self.calls.networked {
            self.calls.leaving.push(call);
        }
    }

    /// The calls to pass on since the last time, in order, each with its
    /// function's place in [`Module::remote`].
    pub(crate) fn take_calls(&mut self) -> Vec<(u16, RemoteCall)> {
        let calls = std::mem::take(&mut self.calls.leaving);
        let known = calls.into_iter();
        let known = known.filter(|call| !self.mirror.refuses(call.entity));
        let numbered = known.filter_map(|call| {
            let module = self.runtime.module_of(self.instance_of(call.entity)?)?;
            let place = module.remote.iter().position(|remote| {
                let function = module.functions.get(remote.function as usize);
                function.is_some_and(|function| function.name == call.function)
            })?;
            Some((place as u16, call))
        });
        numbered.collect()
    }

    /// Run `call` when its object's script runs.
    pub(crate) fn hear_call(&mut self, call: ArrivedCall) {
        if self.calls.arrived.len() < MAX_WAITING {
            self.calls.arrived.push((self.runtime.time(), call));
        } else {
            tracing::warn!("Too many calls wait for their objects; one is dropped");
        }
    }

    /// Run the calls that came. After `begin_play`, and after the values that
    /// came with them.
    pub(super) fn run_arrived(&mut self, world: &mut World, report: &mut DriverReport) {
        let now = self.runtime.time();
        for (since, call) in std::mem::take(&mut self.calls.arrived) {
            let instance = self.instance_of(call.entity).map(str::to_owned);
            let begun = instance.filter(|instance| self.runtime.has_begun(instance));
            let Some(instance) = begun else {
                if world.is_alive(call.entity) && now - since < PATIENCE_S {
                    self.calls.arrived.push((since, call));
                }
                continue;
            };
            if let Err(reason) = self.run_call(world, &instance, &call, report) {
                tracing::warn!(from = ?call.from, "A call from another machine is refused: {reason}");
            }
        }
    }

    /// Call `function` of `entity`'s script, as another script would.
    #[cfg(test)]
    pub(crate) fn call_now(
        &mut self,
        world: &mut World,
        entity: Entity,
        function: &str,
        args: &[Value],
    ) {
        let mut scope = self.command_scope();
        let instance = self.instance_of(entity).expect("it runs").to_owned();
        let result = self.runtime.send_event(&instance, function, args, world);
        result.expect("no error");
        let commands = scope.take();
        self.apply_commands(world, commands, &mut DriverReport::default());
    }

    fn run_call(
        &mut self,
        world: &mut World,
        instance: &str,
        call: &ArrivedCall,
        report: &mut DriverReport,
    ) -> Result<(), String> {
        let module = self.runtime.module_of(instance).cloned();
        let module = module.ok_or("the object has no script")?;
        let remote = module.remote.get(usize::from(call.function));
        let remote = remote.ok_or("the class has no such event")?;
        if self.mirror.refuses(call.entity) {
            return Err("the server has another version of the class".to_owned());
        }
        if let Caller::Player(player) = call.from {
            if remote.runs_on != RunsOn::Server {
                return Err("players do not call this event on the server".to_owned());
            }
            if replication::owner_of(world, call.entity) != Some(player) {
                return Err("the object is not theirs".to_owned());
            }
        }
        let names = self.mirror.names();
        let mut find = |named: WireEntity<'_>| match named {
            WireEntity::Nothing => Entity::DANGLING,
            WireEntity::Numbered(net) => names.get(&net).copied().unwrap_or(Entity::DANGLING),
            WireEntity::Named(id) => world.entity_for(id).unwrap_or(Entity::DANGLING),
        };
        let reader = match call.from {
            Caller::Player(_) => ValueReader::of_a_player(&call.args),
            Caller::Server | Caller::Zone => ValueReader::new(&call.args),
        };
        let args = read_args(&module, remote, reader, &mut find)?;
        let function = FuncId(remote.function);
        let own = match call.from {
            Caller::Player(player) => {
                let steered = world.query::<&Helm>();
                // Of one that nothing answers for, they see what is sent.
                let steered = steered.filter(|(object, helm)| {
                    !helm.answers().is_empty()
                        && replication::owner_of(world, *object) == Some(player)
                });
                let steered = steered.map(|(object, _)| object);
                self.character_of(player)
                    .into_iter()
                    .chain(steered)
                    .collect()
            }
            Caller::Server | Caller::Zone => Vec::new(),
        };
        let mut run = |world: &mut World| {
            let runtime = &mut self.runtime;
            runtime.call_function(instance, function, &args, world)
        };
        let seen = call.seen.filter(|seen| seen.is_finite());
        let result = match (call.from, seen) {
            (Caller::Zone, _) => run(world),
            (Caller::Player(_), Some(seen)) => {
                past::look_back(world, std::mem::take(&mut self.calls.past), seen, own);
                let result = remote::arrived(|| run(world));
                self.calls.past = past::look_ahead(world);
                result
            }
            (Caller::Server | Caller::Player(_), _) => remote::arrived(|| run(world)),
        };
        report.script_errors.extend(result.err());
        Ok(())
    }
}
