//! A [`NativeManifest`]: what one program offers to scripts, written down so
//! that another process which does not link that program's code can compile
//! and link scripts against it.
//!
//! The packager is such a process: a project's own natives and component
//! types are in the game it builds, not in the packager. The game lists them
//! (`--export-natives`), and the packager [`declare`](NativeManifest::declare)s
//! them: stubs with the same names and signatures, which verify and link but
//! cannot be called. A name neither side has stays unknown.

use pulsar_reflection::methods::MethodFlags;
use serde::{Deserialize, Serialize};

use crate::error::ScriptError;
use crate::module::Signature;
use crate::native::{NativeFn, NativeRegistry};
use crate::types::{Type, TypeRegistry};

/// The natives and script types of one program.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeManifest {
    pub natives: Vec<ManifestNative>,
    /// Component types, by script name.
    pub components: Vec<String>,
    pub values: Vec<ManifestValue>,
}

/// One native, without its code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestNative {
    pub name: String,
    pub sig: Signature,
    #[serde(default)]
    pub receiver: Option<Type>,
    pub param_names: Vec<String>,
    #[serde(default)]
    pub doc: String,
    pub side_effect_free: bool,
    pub deterministic: bool,
    #[serde(default)]
    pub attrs: Vec<(String, String)>,
}

/// One value type, and what scripts can do with its values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestValue {
    pub name: String,
    pub eq: bool,
    pub display: bool,
}

impl NativeManifest {
    /// The natives of `registry` and every script type this program has,
    /// sorted by name. Polymorphic and generic natives are the engine's and
    /// are not listed.
    pub fn collect(registry: &NativeRegistry) -> Self {
        let types = TypeRegistry::global();
        let mut natives: Vec<ManifestNative> = registry
            .functions()
            .map(|native| ManifestNative {
                name: native.name.clone(),
                sig: native.sig.clone(),
                receiver: native.receiver.clone(),
                param_names: native.param_names.clone(),
                doc: native.doc.clone(),
                side_effect_free: native.flags.side_effect_free,
                deterministic: native.flags.deterministic,
                attrs: native.attrs.clone(),
            })
            .collect();
        natives.sort_by(|a, b| a.name.cmp(&b.name));
        let mut components: Vec<String> = types
            .components()
            .map(|component| component.name.to_owned())
            .collect();
        components.sort();
        let mut values: Vec<ManifestValue> = types
            .value_types()
            .map(|name| {
                let ty = Type::object(name);
                ManifestValue {
                    name: name.to_owned(),
                    eq: types.supports_eq(&ty),
                    display: types.supports_display(&ty),
                }
            })
            .collect();
        values.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            natives,
            components,
            values,
        }
    }

    /// Make the types known to this process's [`TypeRegistry`] (those it
    /// lacks), and return a stub for every native `have` lacks, to register
    /// beside its own.
    pub fn declare(&self, have: &NativeRegistry) -> Vec<NativeFn> {
        TypeRegistry::declare_external(&self.components, &self.values);
        self.natives
            .iter()
            .filter(|native| have.get(&native.name).is_none())
            .map(ManifestNative::stub)
            .collect()
    }
}

impl ManifestNative {
    fn stub(&self) -> NativeFn {
        let mut builder = NativeFn::builder(self.name.clone())
            .doc(self.doc.clone())
            .params(self.param_names.clone())
            .flags(MethodFlags {
                side_effect_free: self.side_effect_free,
                deterministic: self.deterministic,
            });
        for (key, value) in &self.attrs {
            builder = builder.attr(key.clone(), value.clone());
        }
        if let Some(receiver) = &self.receiver {
            builder = builder.method_of(receiver.clone());
        }
        let name = self.name.clone();
        builder.build_raw(
            self.sig.clone(),
            Box::new(move |_, _| {
                Err(ScriptError::native(format!(
                    "`{name}` is only declared here: it is part of the project's game"
                )))
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::module::{Import, Module, Param};
    use crate::Program;

    fn manifest() -> NativeManifest {
        NativeManifest {
            natives: vec![ManifestNative {
                name: "ManifestProbe::ping".into(),
                sig: Signature::new([Param::new(Type::component("ManifestProbe"))], Type::Unit),
                receiver: Some(Type::component("ManifestProbe")),
                param_names: vec!["self".into()],
                doc: String::new(),
                side_effect_free: false,
                deterministic: false,
                attrs: Vec::new(),
            }],
            components: vec!["ManifestProbe".into()],
            values: vec![ManifestValue {
                name: "ManifestValueProbe".into(),
                eq: true,
                display: false,
            }],
        }
    }

    #[test]
    fn a_declared_native_and_its_types_link() {
        let text = serde_json::to_string(&manifest()).unwrap();
        let read: NativeManifest = serde_json::from_str(&text).unwrap();
        assert_eq!(read, manifest());

        let mut registry = NativeRegistry::new();
        for native in read.declare(&registry) {
            registry.register(native).unwrap();
        }
        let mut module = Module::new("Probe");
        module.imports.push(Import {
            name: "ManifestProbe::ping".into(),
            sig: registry.get("ManifestProbe::ping").unwrap().sig.clone(),
        });
        Program::link(Arc::new(module.clone()), &registry).expect("a declared native links");

        module.imports[0].name = "ManifestProbe::pnig".into();
        assert!(Program::link(Arc::new(module), &registry).is_err());

        let types = TypeRegistry::global();
        let value = Type::object("ManifestValueProbe");
        assert!(types.is_known(&value) && types.default_value(&value).is_some());
        assert!(types.supports_eq(&value) && !types.supports_display(&value));
    }
}
