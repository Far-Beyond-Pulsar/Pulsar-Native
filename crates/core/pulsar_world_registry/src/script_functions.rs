//! Functions a plugin gives to scripts that belong to no component: its
//! namespaces (`physics::raycast`), beside the class methods and properties
//! every world component already has ([`crate::script_natives`]).

use pulsar_script_vm::{NativeFn, NativeProvider};

/// A plugin's functions for scripts and Blueprints, listed in every
/// [`NativeRegistry`](pulsar_script_vm::NativeRegistry) made while the plugin
/// is enabled.
pub struct ScriptFunctionsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// What the functions' names start with, before the `::`.
    pub namespace: &'static str,
    pub functions: fn() -> Vec<NativeFn>,
}

impl pulsar_plugins::Contribution for ScriptFunctionsRegistration {
    const CATEGORY: &'static str = "script.functions";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.namespace.to_string()
    }
}

pulsar_plugins::registration!(ScriptFunctionsRegistration);

inventory::submit! {
    NativeProvider { natives: registered_functions }
}

fn registered_functions() -> Vec<NativeFn> {
    pulsar_plugins::registered::<ScriptFunctionsRegistration>()
        .flat_map(|registration| (registration.functions)())
        .collect()
}
