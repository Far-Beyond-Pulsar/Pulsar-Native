//! # Blueprint Node Registry
//!
//! Automatic registration system for blueprint nodes using compile-time collection.
//! `#[blueprint]` and `#[type_constructor]` submit to `inventory`, as the nodes'
//! script natives do, on every target (`linkme` has no wasm32 support).
//! Without the `native` feature (a cdylib build) nothing registers —
//! __bp_dispatch_* symbols are the interface.

use std::sync::OnceLock;

use crate::NodeTypes;

/// Parameter metadata — sizes baked in at compile time by the `#[blueprint]` macro.
#[derive(Debug, Clone)]
pub struct NodeParameter {
    pub name: &'static str,
    pub ty: &'static str,
    /// `std::mem::size_of::<T>()` for this parameter's type, set by the macro.
    pub size: usize,
    /// `std::mem::align_of::<T>()` for this parameter's type, set by the macro.
    pub align: usize,
    /// Direct runtime type info accessor (populated by macro for Reflectable types)
    pub type_info_fn: Option<fn() -> Option<&'static pulsar_reflection::RuntimeTypeInfo>>,
}

impl NodeParameter {
    /// Get runtime type information by looking up the type name in the registry.
    ///
    /// First tries the direct type_info_fn accessor (for Reflectable types),
    /// then falls back to string-based lookup for compatibility.
    pub fn get_type_info(&self) -> Option<&'static pulsar_reflection::RuntimeTypeInfo> {
        // Try direct accessor first (faster, O(1))
        if let Some(type_info_fn) = self.type_info_fn {
            if let Some(info) = type_info_fn() {
                return Some(info);
            }
        }

        // Fallback to string-based lookup for non-Reflectable types
        pulsar_reflection::RUNTIME_TYPE_REGISTRY.get_by_name(self.ty)
    }
}

/// Import statement metadata for a blueprint node
#[derive(Debug, Clone)]
pub struct NodeImport {
    pub crate_name: &'static str,
    pub items: &'static [&'static str],
}

/// Conversion metadata — declares that this node converts one type to another.
#[derive(Debug, Clone)]
pub struct ConversionMetadata {
    pub from_type: &'static str,
    pub to_type: &'static str,
    pub lossless: bool,
}

/// Complete metadata about a blueprint node
#[derive(Debug, Clone)]
pub struct NodeMetadata {
    pub name: &'static str,
    pub node_type: NodeTypes,
    pub params: &'static [NodeParameter],
    /// Output data pins (mirrors `params` for inputs).
    /// Set via `outputs: "name: Type, ..."` in the `#[blueprint]` attribute.
    pub output_params: &'static [NodeParameter],
    pub return_type: Option<&'static str>,
    /// `std::mem::size_of::<ReturnType>()`, set by the `#[blueprint]` macro. 0 for void.
    pub return_size: usize,
    /// `std::mem::align_of::<ReturnType>()`, set by the `#[blueprint]` macro. 1 for void.
    pub return_align: usize,
    /// Direct runtime type info accessor for return type (populated by macro for Reflectable types)
    pub return_type_info_fn: Option<fn() -> Option<&'static pulsar_reflection::RuntimeTypeInfo>>,
    pub exec_inputs: &'static [&'static str],
    pub exec_outputs: &'static [&'static str],
    pub function_source: &'static str,
    pub documentation: &'static [&'static str],
    pub category: &'static str,
    pub color: Option<&'static str>,
    pub imports: &'static [NodeImport],
    /// Optional conversion metadata, carried into the Blueprint editor's node
    /// catalogue.
    /// Set via `conversion: "from_type -> to_type"` in the `#[blueprint]` attribute.
    pub conversion: Option<ConversionMetadata>,
}

impl NodeMetadata {
    /// Get runtime type information for the return type by looking up in the registry.
    ///
    /// First tries the direct return_type_info_fn accessor (for Reflectable types),
    /// then falls back to string-based lookup. Returns None if the function returns void.
    pub fn get_return_type_info(&self) -> Option<&'static pulsar_reflection::RuntimeTypeInfo> {
        // Try direct accessor first (faster, O(1))
        if let Some(type_info_fn) = self.return_type_info_fn {
            if let Some(info) = type_info_fn() {
                return Some(info);
            }
        }

        // Fallback to string-based lookup for non-Reflectable types
        self.return_type
            .and_then(|type_name| pulsar_reflection::RUNTIME_TYPE_REGISTRY.get_by_name(type_name))
    }
}

// ── Node registry ────────────────────────────────────────────────────────────

/// What `#[blueprint]` and `#[type_constructor]` submit through.
#[doc(hidden)]
pub use pulsar_reflection::inventory;

inventory::collect!(NodeMetadata);

/// Every registered node, by name.
pub fn get_all_nodes() -> &'static [NodeMetadata] {
    static NODES: OnceLock<Vec<NodeMetadata>> = OnceLock::new();
    NODES.get_or_init(|| {
        let mut nodes: Vec<NodeMetadata> = inventory::iter::<NodeMetadata>().cloned().collect();
        // Constructors run in no particular order.
        nodes.sort_unstable_by_key(|node| node.name);
        nodes
    })
}

pub fn get_nodes_by_category(category: &str) -> Vec<&'static NodeMetadata> {
    get_all_nodes()
        .iter()
        .filter(|n| n.category == category)
        .collect()
}

pub fn get_node_by_name(name: &str) -> Option<&'static NodeMetadata> {
    get_all_nodes().iter().find(|n| n.name == name)
}

pub fn get_all_categories() -> Vec<&'static str> {
    let mut cats: Vec<_> = get_all_nodes().iter().map(|n| n.category).collect();
    cats.sort_unstable();
    cats.dedup();
    cats
}

// ── Type constructor registry ────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct TypeConstructorMetadata {
    pub name: &'static str,
    pub params_count: usize,
    pub category: &'static str,
    pub description: &'static str,
    pub example: &'static str,
}

inventory::collect!(TypeConstructorMetadata);

/// Every registered type constructor, by name.
pub fn get_all_type_constructors() -> &'static [TypeConstructorMetadata] {
    static TYPES: OnceLock<Vec<TypeConstructorMetadata>> = OnceLock::new();
    TYPES.get_or_init(|| {
        let mut types: Vec<TypeConstructorMetadata> = inventory::iter::<TypeConstructorMetadata>()
            .cloned()
            .collect();
        types.sort_unstable_by_key(|constructor| constructor.name);
        types
    })
}

// ── RuntimeTypeInfo Integration ──────────────────────────────────────────────

impl NodeMetadata {
    /// Validate that all parameter and return types are registered in RuntimeTypeRegistry
    ///
    /// Returns a list of unregistered type names. Empty list means all types are registered.
    pub fn validate_type_registration(&self) -> Vec<&'static str> {
        let mut unregistered = Vec::new();

        // Check parameters
        for param in self.params {
            if param.get_type_info().is_none() {
                unregistered.push(param.ty);
            }
        }

        // Check return type
        if self.return_type.is_some() && self.get_return_type_info().is_none() {
            if let Some(ty) = self.return_type {
                unregistered.push(ty);
            }
        }

        unregistered
    }

    /// Check if all types used by this node are properly registered
    pub fn has_all_types_registered(&self) -> bool {
        self.validate_type_registration().is_empty()
    }

    /// Get all parameter type info as a Vec
    ///
    /// Skips parameters that don't have runtime type info available.
    pub fn get_param_type_infos(&self) -> Vec<&'static pulsar_reflection::RuntimeTypeInfo> {
        self.params
            .iter()
            .filter_map(|p| p.get_type_info())
            .collect()
    }
}

/// Validate all blueprint nodes have their types registered
///
/// Returns a report of nodes with unregistered types. Call this during
/// engine initialization to catch missing Reflectable implementations.
pub fn validate_all_node_types() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut issues = Vec::new();

    for node in get_all_nodes() {
        let unregistered = node.validate_type_registration();
        if !unregistered.is_empty() {
            issues.push((node.name, unregistered));
        }
    }

    if !issues.is_empty() {
        tracing::warn!(
            "Blueprint type validation: {} nodes have unregistered types",
            issues.len()
        );
        for (node_name, types) in &issues {
            tracing::warn!("  Node '{}': {:?}", node_name, types);
        }
    }

    issues
}

pub fn get_type_constructors_by_category(category: &str) -> Vec<&'static TypeConstructorMetadata> {
    get_all_type_constructors()
        .iter()
        .filter(|tc| tc.category == category)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_not_empty() {
        let nodes = get_all_nodes();
        assert!(!nodes.is_empty(), "Blueprint registry should contain nodes");
    }

    #[test]
    fn test_get_categories() {
        let categories = get_all_categories();
        assert!(!categories.is_empty(), "Should have at least one category");
    }
}
