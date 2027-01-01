//! Reading another object's Blueprint variables: `object::get_bool`,
//! `get_int`, `get_float`, `get_string`, `get_entity` and `has_variable`.
//!
//! A native cannot reach another instance's variables while scripts run (the
//! runtime is being used), so the driver copies them for the frame
//! ([`Snapshot`]) before the scripts run, and only when some loaded class
//! reads them. A read therefore sees the value the object had at that point
//! of the frame, not one another script wrote a moment ago. Only `bool`,
//! `int`, `float`, `string` and `entity` variables are readable.

use std::cell::RefCell;
use std::collections::HashMap;

use pulsar_scenedb::Entity;
use pulsar_script_vm::{Host, NativeFn, NativeRegistration, Value};

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

/// The prefix of the natives below; a class importing one needs a snapshot.
pub(crate) const PREFIX: &str = "object::";

/// The readable variables of each scripted object, by name.
pub(crate) type Snapshot = HashMap<Entity, HashMap<String, Value>>;

/// Whether a variable of this value is readable from another object. Hidden
/// ones (`__slot:`) are not.
pub(crate) fn readable(name: &str, value: &Value) -> bool {
    !name.starts_with("__")
        && matches!(
            value,
            Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) | Value::Entity(_)
        )
}

thread_local! {
    /// The snapshot of the driver frame running on this thread.
    static SNAPSHOT: RefCell<Option<Snapshot>> = const { RefCell::new(None) };
}

/// Keeps a snapshot installed for this thread while it lives; the previous
/// one comes back on drop.
pub(crate) struct SnapshotGuard(Option<Snapshot>);

impl SnapshotGuard {
    pub(crate) fn install(snapshot: Snapshot) -> Self {
        Self(SNAPSHOT.with(|s| s.borrow_mut().replace(snapshot)))
    }

    /// Replace what this guard installed with a newer copy.
    pub(crate) fn refresh(&self, snapshot: Snapshot) {
        SNAPSHOT.with(|s| *s.borrow_mut() = Some(snapshot));
    }
}

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        SNAPSHOT.with(|s| *s.borrow_mut() = previous);
    }
}

fn read(target: Entity, name: &str) -> Option<Value> {
    SNAPSHOT.with(|s| s.borrow().as_ref()?.get(&target)?.get(name).cloned())
}

fn get_bool(target: Entity, name: &str) -> bool {
    matches!(read(target, name), Some(Value::Bool(true)))
}

fn get_int(target: Entity, name: &str) -> i64 {
    match read(target, name) {
        Some(Value::Int(value)) => value,
        _ => 0,
    }
}

/// An `int` variable reads as a number too.
fn get_float(target: Entity, name: &str) -> f64 {
    match read(target, name) {
        Some(Value::Float(value)) => value,
        Some(Value::Int(value)) => value as f64,
        _ => 0.0,
    }
}

fn get_string(target: Entity, name: &str) -> String {
    match read(target, name) {
        Some(Value::Str(value)) => value.to_string(),
        _ => String::new(),
    }
}

fn get_entity(target: Entity, name: &str) -> Entity {
    match read(target, name) {
        Some(Value::Entity(value)) => value,
        _ => Entity::DANGLING,
    }
}

macro_rules! getter {
    ($native:literal, $label:literal, $doc:literal, $result:ty, $read:path) => {
        inventory::submit! {
            NativeRegistration {
                build: || {
                    NativeFn::builder($native)
                        .doc($doc)
                        // A pure node, but it reads this thread's frame, so it
                        // must not run in the parallel read stage.
                        .side_effect_free()
                        .attr("access", "write")
                        .attr("category", "Objects")
                        .attr("display_name", $label)
                        .params(["target", "name"])
                        .build(|_: &mut Host<'_>, target: Entity, name: String| -> $result {
                            $read(target, &name)
                        })
                },
            }
        }
    };
}

getter!(
    "object::get_bool",
    "Get Object Bool",
    "A bool variable of another object's Blueprint, by name; false when it has none.",
    bool,
    get_bool
);
getter!(
    "object::get_int",
    "Get Object Integer",
    "An integer variable of another object's Blueprint, by name; 0 when it has none.",
    i64,
    get_int
);
getter!(
    "object::get_float",
    "Get Object Float",
    "A float (or integer) variable of another object's Blueprint, by name; 0 when it has none.",
    f64,
    get_float
);
getter!(
    "object::get_string",
    "Get Object String",
    "A string variable of another object's Blueprint, by name; empty when it has none.",
    String,
    get_string
);
getter!(
    "object::get_entity",
    "Get Object Entity",
    "An object variable of another object's Blueprint, by name; no object when it has none.",
    Entity,
    get_entity
);

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("object::has_variable")
                .doc("Whether another object's Blueprint has a readable variable of this name.")
                .side_effect_free()
                .attr("access", "write")
                .attr("category", "Objects")
                .attr("display_name", "Has Object Variable")
                .params(["target", "name"])
                .build(|_: &mut Host<'_>, target: Entity, name: String| -> bool {
                    read(target, &name).is_some()
                })
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a script reads and queues belongs to the driver frame that is
    /// running. When the frame ends, by a panic too, nothing of it is left.
    #[test]
    fn nothing_of_a_script_frame_is_left_after_it_ends() {
        use super::super::commands::{queue, CommandScope, WorldCommand};
        let object = Entity::DANGLING;
        let command = || WorldCommand::Destroy { entity: object };
        let frame = std::panic::catch_unwind(|| {
            let mut scope = CommandScope::begin();
            let variables = HashMap::from([("count".to_owned(), Value::Int(3))]);
            scope.set_variables(Snapshot::from([(object, variables)]));
            assert!(queue(command()));
            assert_eq!(get_int(object, "count"), 3);
            panic!("a script frame panicked");
        });
        assert!(frame.is_err());
        assert!(!queue(command()), "no frame takes commands");
        assert_eq!(read(object, "count"), None);
    }

    #[test]
    fn reads_come_from_the_installed_snapshot_and_default_otherwise() {
        let object = Entity::DANGLING;
        let mut variables = HashMap::new();
        variables.insert("open".to_owned(), Value::Bool(true));
        variables.insert("count".to_owned(), Value::Int(3));
        let mut snapshot = Snapshot::new();
        snapshot.insert(object, variables);

        let outer = SnapshotGuard::install(snapshot);
        assert!(get_bool(object, "open"));
        assert_eq!(
            (get_int(object, "count"), get_float(object, "count")),
            (3, 3.0)
        );
        assert_eq!(get_int(object, "open"), 0, "another type");
        assert_eq!(get_string(object, "missing"), "");
        {
            let _inner = SnapshotGuard::install(Snapshot::new());
            assert!(!get_bool(object, "open"));
        }
        assert!(get_bool(object, "open"), "the outer one is back");
        drop(outer);
        assert_eq!(get_entity(object, "open"), Entity::DANGLING);
        assert!(!get_bool(object, "open"));
    }

    #[test]
    fn hidden_and_compound_variables_are_not_readable() {
        assert!(readable("score", &Value::Int(1)));
        assert!(!readable("__slot:1", &Value::Int(1)));
        assert!(!readable("items", &Value::List(Default::default())));
    }
}
