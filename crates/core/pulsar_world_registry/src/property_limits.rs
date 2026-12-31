//! The limits that component classes declare for their properties
//! (`#[property(min = .., max = ..)]`), as the engine keeps them.
//!
//! What a script or a tool writes is brought within them ([`keep`]), as the
//! panels do with what a person types. What a level or a save holds is loaded as
//! it is, for a level may be older than a limit, or somebody may have wanted it
//! so; [`outside`] and [`outside_in_data`] say which values those are.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use pulsar_reflection::{EngineClass, PropertyLimits, PropertyMetadata, RuntimeTypeInfo};

/// Bring `value` within the limits of `property`, and say so in the log the
/// first time it was not: a script may write it each frame.
pub(crate) fn keep(class: &str, property: &PropertyMetadata, value: &mut dyn Any) {
    if !property.limits.clamp(value) {
        return;
    }
    type Told = HashMap<String, HashSet<&'static str>>;
    static TOLD: LazyLock<Mutex<Told>> = LazyLock::new(Mutex::default);
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    let is_told = told
        .get(class)
        .is_some_and(|properties| properties.contains(property.name));
    if !is_told {
        told.entry(class.to_owned())
            .or_default()
            .insert(property.name);
        tracing::warn!(
            "{class}.{} takes a number {}: another one was written, and the nearest is used",
            property.name,
            property.limits,
        );
    }
}

/// The properties of a class.
struct Properties {
    limited: Vec<PropertyMetadata>,
    /// Those that take any value.
    others: HashMap<&'static str, &'static RuntimeTypeInfo>,
}

fn properties_of(class: &str) -> Arc<Properties> {
    type Known = HashMap<String, Arc<Properties>>;
    static CACHE: LazyLock<RwLock<Known>> = LazyLock::new(RwLock::default);
    let known = CACHE.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = known.get(class) {
        return Arc::clone(known);
    }
    drop(known);
    let instance = pulsar_reflection::REGISTRY.create_instance(class);
    let properties = instance.map_or_else(Vec::new, |instance| instance.get_properties());
    let (limited, others): (Vec<_>, Vec<_>) = properties
        .into_iter()
        .partition(|property| property.limits.is_limiting());
    let properties = Arc::new(Properties {
        limited,
        others: others.iter().map(|it| (it.name, it.type_info)).collect(),
    });
    CACHE
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(class.to_owned(), Arc::clone(&properties));
    properties
}

/// A property whose value its class does not allow.
#[derive(Clone, Debug, PartialEq)]
pub struct OutsideLimits {
    /// As the panel names it.
    pub display_name: String,
    /// The value as text.
    pub value: String,
    pub limits: PropertyLimits,
}

/// "Mass is 1500 and takes a number from 0 to 1000".
impl std::fmt::Display for OutsideLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            display_name,
            value,
            limits,
        } = self;
        write!(f, "{display_name} is {value} and takes a number {limits}")
    }
}

impl OutsideLimits {
    fn check(property: &PropertyMetadata, value: &dyn Any) -> Option<Self> {
        (!property.limits.allows(value)).then(|| Self {
            display_name: property.display_name.clone(),
            value: crate::marshal::any_to_json(property.name, value)
                .map_or_else(|_| "no number".to_owned(), |value| value.to_string()),
            limits: property.limits,
        })
    }
}

/// The properties of `value`, a `class`, that are outside their limits.
pub fn outside(class: &str, value: &dyn EngineClass) -> Vec<OutsideLimits> {
    let properties = properties_of(class);
    let limited = properties.limited.iter();
    limited
        .filter_map(|property| OutsideLimits::check(property, &*(property.getter)(value)))
        .collect()
}

/// [`outside`] for what a file holds of a `class`: nothing is made of it, so it
/// is cheap enough for all of a level.
pub fn outside_in_data(class: &str, data: &serde_json::Value) -> Vec<OutsideLimits> {
    let mut found = Vec::new();
    let properties = properties_of(class);
    if !properties.limited.is_empty() {
        look_in(&properties, data, &mut found);
    }
    found
}

fn look_in(properties: &Properties, data: &serde_json::Value, found: &mut Vec<OutsideLimits>) {
    let Some(fields) = data.as_object() else {
        return;
    };
    for (name, value) in fields {
        let typed = |info| crate::marshal::json_to_any(name, info, value.clone()).ok();
        let limited = properties.limited.iter().find(|it| it.name == name);
        if let Some((property, value)) = limited.and_then(|it| Some((it, typed(it.type_info)?))) {
            found.extend(OutsideLimits::check(property, &*value));
        } else if value.is_object() {
            // A group of properties (`#[sub_props]`), which may have the name of
            // one: a light's `color` is a group with a `color` in it.
            let other = properties.others.get(name.as_str());
            if other.and_then(|info| typed(info)).is_none() {
                look_in(properties, value, found);
            }
        }
    }
}
