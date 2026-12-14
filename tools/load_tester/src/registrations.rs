//! Does what a plugin library registers reach the host's registries?
//!
//! The shared libraries hold one `inventory` list per registration type, and
//! a plugin library's initializers add to it as the OS loads it. The lists
//! are the truth. The registries a host reads are built from them, and one
//! built before a library loaded has to be told what the library added.
//!
//! The check takes the lists before any library loads, builds every registry
//! (the worst case: an editor has read them before its plugins load), loads
//! the libraries, and then asks each public registry for everything the
//! lists gained.
//!
//! Not checked: SceneDB's GPU dispatch, clear and release tables and its
//! handle ledger have no public reader (and are not refreshed after a load,
//! see `pulsar_scenedb::runtime::refresh`).

use std::any::TypeId;
use std::collections::{BTreeMap, HashSet};

use reflection_dylib::pulsar_reflection as reflection;
use scenedb_api as scenedb;
use serde::{Deserialize, Serialize};

use reflection::{
    asset_refs::{AssetRefKindHint, PropertyEventsOptOut},
    conversions::ConversionRegistration,
    dyn_registry::DynMethodRegistration,
    inventory,
    methods::TypeMethodRegistration,
    registry::{ComponentMethodRegistration, EngineClassRegistration},
    runtime_registry::RuntimeTypeRegistration,
    type_renderer::TypeRendererRegistration,
    EnumVariantDocs, ScenePropsApplierRegistration, UiPropertyEditorHint,
};
use scenedb::component_methods::WorldMethodRegistration;

/// A line of a test process's output that carries a [`Report`].
pub const PREFIX: &str = "LOAD_TESTER_REGISTRATIONS ";

/// What the libraries of one process added, and what of it the host's
/// registries do not answer for.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Report {
    /// Registrations the libraries added, by kind.
    pub added: BTreeMap<String, usize>,
    /// How many of those no registry answers for, by kind.
    pub missing: BTreeMap<String, usize>,
    /// The first few missing ones, by name.
    pub examples: Vec<String>,
}

impl Report {
    pub fn added_total(&self) -> usize {
        self.added.values().sum()
    }

    pub fn missing_total(&self) -> usize {
        self.missing.values().sum()
    }

    pub fn line(&self) -> String {
        // Maps of strings to numbers and a list of strings always serialize.
        format!(
            "{PREFIX}{}",
            serde_json::to_string(self).unwrap_or_default()
        )
    }

    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line.strip_prefix(PREFIX)?).ok()
    }

    pub fn summary(&self) -> String {
        let counts = |map: &BTreeMap<String, usize>| {
            map.iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if self.missing.is_empty() {
            format!("{} added ({})", self.added_total(), counts(&self.added))
        } else {
            format!(
                "{} added, {} MISSING ({}), e.g. {}",
                self.added_total(),
                self.missing_total(),
                counts(&self.missing),
                self.examples.join("; ")
            )
        }
    }

    fn add<T>(
        &mut self,
        kind: &str,
        before: &HashSet<usize>,
        live: impl Iterator<Item = &'static T>,
        // The name of what is missing, or `None` when the host answers for it.
        missing: impl Fn(&'static T) -> Option<String>,
    ) where
        T: 'static,
    {
        for registration in live.filter(|r| !before.contains(&address(*r))) {
            *self.added.entry(kind.to_owned()).or_default() += 1;
            if let Some(name) = missing(registration) {
                let count = self.missing.entry(kind.to_owned()).or_default();
                *count += 1;
                if *count <= 2 {
                    self.examples.push(format!("{kind} {name}"));
                }
            }
        }
    }
}

fn address<T>(registration: &T) -> usize {
    registration as *const T as usize
}

fn live<T: inventory::Collect>() -> impl Iterator<Item = &'static T> {
    inventory::iter::<T>.into_iter()
}

/// Every registration the lists hold now. Reads the lists only, so no
/// registry is built by it.
pub fn snapshot() -> HashSet<usize> {
    fn into<T: inventory::Collect>(set: &mut HashSet<usize>) {
        set.extend(live::<T>().map(address));
    }
    let mut set = HashSet::new();
    into::<EngineClassRegistration>(&mut set);
    into::<ComponentMethodRegistration>(&mut set);
    into::<TypeMethodRegistration>(&mut set);
    into::<ConversionRegistration>(&mut set);
    into::<RuntimeTypeRegistration>(&mut set);
    into::<DynMethodRegistration>(&mut set);
    into::<TypeRendererRegistration>(&mut set);
    into::<UiPropertyEditorHint>(&mut set);
    into::<EnumVariantDocs>(&mut set);
    into::<ScenePropsApplierRegistration>(&mut set);
    into::<AssetRefKindHint>(&mut set);
    into::<PropertyEventsOptOut>(&mut set);
    into::<WorldMethodRegistration>(&mut set);
    set
}

/// Reads every registry once, so each is built from what the lists hold now.
pub fn build_registries() {
    let class = reflection::REGISTRY.get_class_names().first().copied();
    if let Some(class) = class {
        // The component method list.
        let _ = reflection::REGISTRY.get_methods(class);
    }
    let _ = reflection::METHOD_REGISTRY.types().count();
    let _ = reflection::CONVERSION_REGISTRY.iter().count();
    if let Some(info) = reflection::RUNTIME_TYPE_REGISTRY.iter().next() {
        // The asset reference kinds.
        let _ = reflection::asset_refs::asset_kind_of(info);
    }
    let _ = reflection::DYN_METHOD_REGISTRY.receiver_names();
    let _ = reflection::TYPE_RENDERER_REGISTRY
        .lock()
        .map(|renderers| renderers.len());
    let _ = reflection::runtime::editor_hints();
    let _ = reflection::enum_variant_docs(TypeId::of::<()>());
    let _ = reflection::registered_scene_props_classes();
    let _ = reflection::asset_refs::property_declares_events("", "");
    let _ = scenedb::component_methods::component_methods_of_type(TypeId::of::<()>());
}

/// What the lists gained since `before`, and whether the registries have it.
pub fn check(before: &HashSet<usize>) -> Report {
    let mut report = Report::default();
    report.add("class", before, live::<EngineClassRegistration>(), |r| {
        (!reflection::REGISTRY.has_class(r.name)).then(|| r.name.to_owned())
    });
    report.add(
        "component_methods",
        before,
        live::<ComponentMethodRegistration>(),
        |r| {
            let known = reflection::REGISTRY.get_methods(r.class_name);
            (r.methods)()
                .iter()
                .any(|method| {
                    !known
                        .as_ref()
                        .is_some_and(|known| known.iter().any(|k| k.name == method.name))
                })
                .then(|| r.class_name.to_owned())
        },
    );
    report.add(
        "type_methods",
        before,
        live::<TypeMethodRegistration>(),
        |r| {
            r.methods
                .iter()
                .any(|method| {
                    reflection::METHOD_REGISTRY
                        .find(r.ty.type_id(), method.name())
                        .is_none()
                })
                .then(|| r.ty.type_name().to_owned())
        },
    );
    report.add(
        "conversion",
        before,
        live::<ConversionRegistration>(),
        |r| {
            reflection::CONVERSION_REGISTRY
                .get(r.id)
                .is_none()
                .then(|| r.id.to_owned())
        },
    );
    report.add(
        "runtime_type",
        before,
        live::<RuntimeTypeRegistration>(),
        |r| {
            let info = (r.type_info)();
            (!reflection::RUNTIME_TYPE_REGISTRY.has_type_id(info.type_id))
                .then(|| info.type_name.to_owned())
        },
    );
    report.add(
        "dyn_methods",
        before,
        live::<DynMethodRegistration>(),
        |r| {
            (!reflection::DYN_METHOD_REGISTRY
                .receiver_names()
                .contains(&r.receiver_name))
            .then(|| r.receiver_name.to_owned())
        },
    );
    report.add(
        "type_renderer",
        before,
        live::<TypeRendererRegistration>(),
        |r| {
            let renderers = reflection::TYPE_RENDERER_REGISTRY
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (!renderers.has_renderer(r.type_id)).then(|| format!("{:?}", r.type_id))
        },
    );
    report.add("editor_hint", before, live::<UiPropertyEditorHint>(), |r| {
        (!reflection::runtime::editor_hints()
            .iter()
            .any(|known| known.type_id == r.type_id))
        .then(|| format!("{:?}", r.type_id))
    });
    report.add("enum_docs", before, live::<EnumVariantDocs>(), |r| {
        reflection::enum_variant_docs(r.type_id)
            .is_none()
            .then(|| r.docs.join("|").chars().take(40).collect())
    });
    report.add(
        "scene_props",
        before,
        live::<ScenePropsApplierRegistration>(),
        |r| {
            (!reflection::registered_scene_props_classes().contains(&r.class_name))
                .then(|| r.class_name.to_owned())
        },
    );
    report.add("asset_ref_kind", before, live::<AssetRefKindHint>(), |r| {
        let id = (r.type_id)();
        // Asked as a host does: through a reflected type.
        let info = live::<RuntimeTypeRegistration>()
            .map(|registration| (registration.type_info)())
            .find(|info| info.type_id == id)?;
        (reflection::asset_refs::asset_kind_of(info) != Some(r.kind)).then(|| r.kind.to_owned())
    });
    report.add(
        "events_opt_out",
        before,
        live::<PropertyEventsOptOut>(),
        |r| {
            reflection::asset_refs::property_declares_events(r.class_name, r.property)
                .then(|| format!("{}.{}", r.class_name, r.property))
        },
    );
    report.add(
        "world_methods",
        before,
        live::<WorldMethodRegistration>(),
        |r| {
            let known =
                scenedb::component_methods::component_methods_of_type(r.component.type_id());
            r.methods
                .iter()
                .any(|method| !known.iter().any(|k| k.name() == method.info.name))
                .then(|| r.component.type_name().to_owned())
        },
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_survives_a_line() {
        let mut report = Report::default();
        report.added.insert("class".into(), 2);
        report.missing.insert("class".into(), 1);
        let parsed = Report::parse(&report.line()).expect("parses");
        assert_eq!((parsed.added_total(), parsed.missing_total()), (2, 1));
        assert!(Report::parse("LOAD_TESTER {}").is_none());
    }
}
