//! Events and functions that run on another machine
//! ([`pulsar_script_vm::Remote`]): the native their code begins with, which
//! decides where a call runs.
//!
//! | runs on | called on the server | called on a player's machine |
//! |---|---|---|
//! | server | here | sent to the server, if the object is theirs |
//! | owner | sent to the owner; here if that is who plays here, or nobody | here, if the object is theirs |
//! | everyone | here, and sent to everyone who has the object | here alone |
//!
//! In a world on several servers, a call of an object that another server has
//! goes there, and is a call on the server there.
//!
//! A game without a network is the server and its player at once, so all of
//! them run here. What is sent goes out with the network's next send
//! (`crate::net`).

use std::cell::Cell;

use pulsar_class::replication::{self, Copied, PlayerId};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{
    Host, PolyNative, PolyProvider, Remote, RunsOn, ScriptError, Type, Value, REMOTE_NATIVE,
};

use super::commands::{queue, WorldCommand};

/// Whose machine a call is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallTo {
    Server,
    Player(PlayerId),
    /// Everyone who has the object, but not the caller.
    Everyone,
}

/// A call to pass on.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteCall {
    /// The object whose script it is.
    pub entity: Entity,
    pub function: String,
    pub to: CallTo,
    /// Whether it is sent again when it got lost.
    pub reliable: bool,
    pub args: Vec<Value>,
}

/// Where a call goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Route {
    here: bool,
    away: Option<CallTo>,
}

const HERE: Route = Route {
    here: true,
    away: None,
};
const NOWHERE: Route = Route {
    here: false,
    away: None,
};

fn away(to: CallTo) -> Route {
    Route {
        here: false,
        away: Some(to),
    }
}

/// Where a call of a function of `entity` that runs on `runs_on` goes.
fn route(world: &World, entity: Entity, runs_on: RunsOn) -> Route {
    if world.get::<Copied>(entity).is_some() {
        // The server that has the object decides where it goes from there.
        return away(CallTo::Server);
    }
    let owner = replication::owner_of(world, entity);
    let mine = owner == Some(replication::local_player(world));
    match (replication::has_authority(world), runs_on) {
        (true, RunsOn::Server) | (false, RunsOn::Everyone) => HERE,
        (true, RunsOn::Everyone) => Route {
            here: true,
            away: Some(CallTo::Everyone),
        },
        (true, RunsOn::Owner) => match owner {
            Some(player) if !mine => away(CallTo::Player(player)),
            _ => HERE,
        },
        (false, RunsOn::Owner) if mine => HERE,
        (false, RunsOn::Server) if mine => away(CallTo::Server),
        (false, RunsOn::Owner | RunsOn::Server) => NOWHERE,
    }
}

thread_local! {
    /// The function being entered was called from another machine: it runs.
    static ARRIVED: Cell<bool> = const { Cell::new(false) };
}

/// Run `call`, the call of a remote function that came from another machine.
pub(super) fn arrived<R>(call: impl FnOnce() -> R) -> R {
    ARRIVED.set(true);
    let result = call();
    // It did not get to its first instruction.
    ARRIVED.set(false);
    result
}

fn here(host: &mut Host<'_>, args: &mut [Value]) -> Result<Value, ScriptError> {
    if ARRIVED.take() {
        return Ok(Value::Bool(true));
    }
    let rule = args.get(1).and_then(Value::as_int);
    let (Some(function), Some((runs_on, reliable))) = (
        args.first().and_then(Value::as_str),
        rule.and_then(Remote::read_how),
    ) else {
        return Err(ScriptError::native(
            "remote::here: expected a function and where it runs",
        ));
    };
    // A script on no object is each machine's own.
    let Some(entity) = host.bound_entity() else {
        return Ok(Value::Bool(true));
    };
    let route = route(host.world(), entity, runs_on);
    if route == NOWHERE {
        tracing::warn!(
            function,
            "Not run: the object does not belong to the player at this machine"
        );
    }
    if let Some(to) = route.away {
        queue(WorldCommand::Remote(RemoteCall {
            entity,
            function: function.to_owned(),
            to,
            reliable,
            args: args[2..].to_vec(),
        }));
    }
    Ok(Value::Bool(route.here))
}

fn natives() -> Vec<PolyNative> {
    let params = vec![("function", Type::Str), ("how", Type::Int)];
    let native = PolyNative::new(REMOTE_NATIVE, params, Type::Bool, here)
        .doc("Whether a call of an event that may run elsewhere runs here. Compilers emit it.")
        .attr("hidden", "true");
    vec![native]
}

inventory::submit! {
    PolyProvider { natives }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_class::replication::{mirror_server, set_owner};

    #[test]
    fn a_call_goes_where_it_belongs() {
        let mut world = World::new();
        let object = world.spawn();
        let all = [RunsOn::Server, RunsOn::Owner, RunsOn::Everyone];
        let routes = |world: &World| all.map(|runs_on| route(world, object, runs_on));
        let shout = Route {
            here: true,
            away: Some(CallTo::Everyone),
        };
        // The server, or a game alone: an object of nobody, and its own.
        assert_eq!(routes(&world), [HERE, HERE, shout]);
        set_owner(&mut world, object, Some(0));
        assert_eq!(routes(&world), [HERE, HERE, shout]);
        set_owner(&mut world, object, Some(3));
        assert_eq!(routes(&world), [HERE, away(CallTo::Player(3)), shout]);
        // The owner's machine, and another's.
        mirror_server(&mut world, 3);
        assert_eq!(routes(&world), [away(CallTo::Server), HERE, HERE]);
        mirror_server(&mut world, 4);
        assert_eq!(routes(&world), [NOWHERE, NOWHERE, HERE]);
        // A copy of what another server has, whoever owns it.
        let mut world = World::new();
        let object = world.spawn();
        world.insert(object, Copied);
        set_owner(&mut world, object, Some(3));
        let theirs = all.map(|runs_on| route(&world, object, runs_on));
        assert_eq!(theirs, [(); 3].map(|()| away(CallTo::Server)));
    }
}
