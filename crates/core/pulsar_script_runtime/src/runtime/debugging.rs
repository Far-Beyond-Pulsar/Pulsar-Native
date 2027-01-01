//! Breakpoints, paused calls and resuming them with debugger commands.

use std::collections::{BTreeMap, BTreeSet};

use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{
    Budget, Completion, DebugCommand, DebugSnapshot, Debugger, EventSink, Host,
};

use super::ScriptRuntime;
use crate::class::{Class, ScriptInstance};
use crate::latent;
use crate::RuntimeError;

/// Where a debugger wants one class to stop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassBreakpoints {
    /// The class name, with or without its `.class` extension.
    pub class: String,
    /// Graph node ids.
    pub nodes: Vec<String>,
    /// The one object to stop in; `None` for every object of the class.
    pub object: Option<String>,
    /// Record which nodes run ([`ScriptRuntime::take_ran_nodes`]).
    pub watch: bool,
}

fn bare(class: &str) -> &str {
    class.strip_suffix(".class").unwrap_or(class)
}

/// Give `instance` the breakpoints `config` asks for. A step in progress is
/// kept.
pub(crate) fn arm(
    config: &[ClassBreakpoints],
    object_id: &str,
    class: &Class,
    instance: &mut ScriptInstance,
) {
    instance.debugger.clear_breakpoints();
    let watched = config.iter().any(|wanted| {
        wanted.watch
            && bare(&wanted.class) == bare(&instance.class)
            && wanted.object.as_deref().is_none_or(|o| o == object_id)
    });
    instance.debugger.watch_nodes(watched);
    let module = class.program.module();
    for wanted in config {
        if bare(&wanted.class) != bare(&instance.class)
            || wanted.object.as_deref().is_some_and(|o| o != object_id)
        {
            continue;
        }
        for node in &wanted.nodes {
            instance.debugger.set_node_breakpoints(module, node);
        }
    }
}

impl ScriptRuntime {
    /// Replace the graph breakpoints of every instance, also of those spawned
    /// or reloaded later.
    pub fn set_class_breakpoints(&mut self, config: Vec<ClassBreakpoints>) {
        if config == self.class_breakpoints {
            return;
        }
        self.class_breakpoints = config;
        for (object_id, instance) in &mut self.instances {
            if let Some(class) = self.classes.get(&instance.class) {
                arm(&self.class_breakpoints, object_id, class, instance);
            }
        }
    }

    /// The nodes of watched classes that ran since the last call of this, by
    /// class name without `.class`.
    pub fn take_ran_nodes(&mut self) -> BTreeMap<String, BTreeSet<String>> {
        let mut ran: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for instance in self.instances.values_mut() {
            let nodes = instance.debugger.take_ran();
            if !nodes.is_empty() {
                let class = bare(&instance.class).to_owned();
                ran.entry(class).or_default().extend(nodes);
            }
        }
        ran
    }

    /// Drop one instance's breakpoints and its step in progress.
    pub fn reset_debugger(&mut self, object_id: &str) {
        if let Some(instance) = self.instances.get_mut(object_id) {
            instance.debugger = Debugger::new();
        }
    }

    /// Detach the debugger: no breakpoints or steps remain, and stopped calls
    /// are returned by id so the host can resume them.
    pub fn clear_debugging(&mut self) -> Vec<String> {
        self.class_breakpoints.clear();
        self.debug_events.clear();
        let mut stopped = Vec::new();
        for (object_id, instance) in &mut self.instances {
            instance.debugger = Debugger::new();
            stopped.extend(instance.paused.iter().map(|_| object_id.clone()));
        }
        stopped
    }

    /// Stop snapshots for `object_id`, in the order the calls paused.
    pub fn paused_calls(&self, object_id: &str) -> Vec<DebugSnapshot> {
        self.instances
            .get(object_id)
            .map(|instance| {
                instance
                    .paused
                    .iter()
                    .map(|(snapshot, _)| snapshot.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Set a bytecode breakpoint for one instance.
    pub fn set_breakpoint(
        &mut self,
        object_id: &str,
        function: impl Into<String>,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        self.instance_mut(object_id)?
            .debugger
            .set_breakpoint(function, pc);
        Ok(())
    }

    /// Set breakpoints on all bytecode instructions emitted from a graph node.
    pub fn set_node_breakpoint(
        &mut self,
        object_id: &str,
        function: &str,
        file: &str,
        node: &str,
    ) -> Result<usize, RuntimeError> {
        let instance = self
            .instances
            .get(object_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(object_id.to_owned()))?;
        let class = self
            .classes
            .get(&instance.class)
            .ok_or_else(|| RuntimeError::UnknownClass(instance.class.clone()))?;
        let module = class.program.module();
        Ok(self
            .instances
            .get_mut(object_id)
            .expect("instance checked")
            .debugger
            .set_node_breakpoint(module, function, file, node))
    }

    /// Remove a bytecode breakpoint for one instance.
    pub fn remove_breakpoint(
        &mut self,
        object_id: &str,
        function: &str,
        pc: usize,
    ) -> Result<bool, RuntimeError> {
        Ok(self
            .instance_mut(object_id)?
            .debugger
            .remove_breakpoint(function, pc))
    }

    /// Drain debugger stop notifications in the order the runtime observed them.
    pub fn take_debug_events(&mut self) -> Vec<(String, DebugSnapshot)> {
        std::mem::take(&mut self.debug_events)
    }

    /// The current stop snapshot for one paused call.
    pub fn debug_snapshot(&self, object_id: &str, index: usize) -> Option<&DebugSnapshot> {
        self.instances
            .get(object_id)?
            .paused
            .get(index)
            .map(|(snapshot, _)| snapshot)
    }

    /// Continue one paused call with a debugger command. A paused call is
    /// removed from the queue only when resumed; a new stop is available
    /// through [`debug_snapshot`](Self::debug_snapshot) and
    /// [`take_debug_events`](Self::take_debug_events).
    pub fn resume_paused(
        &mut self,
        object_id: &str,
        index: usize,
        command: DebugCommand,
        world: &mut World,
    ) -> Result<(), RuntimeError> {
        let instance = self
            .instances
            .get_mut(object_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(object_id.to_owned()))?;
        if index >= instance.paused.len() {
            return Err(RuntimeError::State {
                object_id: object_id.to_owned(),
                reason: format!("no paused call at index {index}"),
            });
        }
        let (snapshot, continuation) = instance.paused.remove(index);
        let class_name = instance.class.clone();
        let class = self
            .classes
            .get(&class_name)
            .ok_or_else(|| RuntimeError::UnknownClass(class_name.clone()))?;
        instance.debugger.command(command, &snapshot);
        let mut host = Host::at_time(
            world,
            instance.entity.unwrap_or(Entity::DANGLING),
            self.time,
        )
        .with_events(self.events.as_deref().map(|e| e as &dyn EventSink))
        .with_latent(Some(&mut instance.latent));
        let mut budget = Budget::new(
            self.class_budgets
                .get(&class_name)
                .copied()
                .unwrap_or(self.budget),
        );
        let starting_budget = budget.remaining;
        let function = continuation.functions().last().copied().unwrap_or("resume");
        let _profile_scope = profiling::is_profiling_enabled()
            .then(|| profiling::ProfileScope::new(format!("script:{class_name}::{function}")));
        let prior_debugger = self.vm.debugger.take();
        self.vm.debugger = Some(std::mem::replace(&mut instance.debugger, Debugger::new()));
        let outcome = self.vm.resume(
            &class.program,
            &mut instance.state,
            continuation,
            &mut host,
            &mut budget,
        );
        instance.debugger = self.vm.debugger.take().unwrap_or_default();
        self.vm.debugger = prior_debugger;
        instance.instructions_executed = instance
            .instructions_executed
            .saturating_add(starting_budget - budget.remaining);
        match outcome {
            Ok(Completion::Returned(_)) => Ok(()),
            Ok(Completion::Waiting {
                seconds,
                continuation,
            }) => {
                latent::park(instance, self.time, seconds, continuation);
                Ok(())
            }
            Ok(Completion::Paused {
                snapshot,
                continuation,
            }) => {
                self.debug_events
                    .push((object_id.to_owned(), snapshot.clone()));
                // Before the object's other stopped calls: a step stays with
                // the call being stepped.
                instance.paused.insert(index, (snapshot, continuation));
                Ok(())
            }
            Err(source) => Err(RuntimeError::Script {
                object_id: object_id.to_owned(),
                class: class_name,
                source,
            }),
        }
    }
}
