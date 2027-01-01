use crate::{Result, TraitAsset, TypeIndex, TypeKind, TypeRef, TypeSystemError, PRIMITIVES};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

static NAME_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("the regex literal is valid")
});

/// Validates a type name
pub fn validate_name(name: &str) -> Result<()> {
    if !NAME_REGEX.is_match(name) {
        return Err(TypeSystemError::InvalidName(name.to_string()));
    }
    Ok(())
}

/// Validates that a name doesn't collide with existing types
pub fn validate_no_collision(index: &TypeIndex, name: &str, kind: Option<TypeKind>) -> Result<()> {
    if let Some(existing_kind) = index.has_collision(name) {
        // Allow if it's the same type kind (updating existing type)
        if let Some(k) = kind {
            if k == existing_kind {
                return Ok(());
            }
        }
        return Err(TypeSystemError::NameCollision(
            name.to_string(),
            existing_kind.plural().to_string(),
        ));
    }
    Ok(())
}

/// Validates a type reference
pub fn validate_type_ref(type_ref: &TypeRef, index: &TypeIndex) -> Result<()> {
    match type_ref {
        TypeRef::Primitive { name } => {
            if !PRIMITIVES.contains(&name.as_str()) {
                return Err(TypeSystemError::InvalidTypeReference(format!(
                    "{} is not a valid primitive type",
                    name
                )));
            }
        }
        TypeRef::Path { .. } => {
            // Path types are assumed valid - they reference external types
        }
        TypeRef::AliasRef { alias } => {
            if !index.exists(TypeKind::Alias, alias) {
                return Err(TypeSystemError::AliasNotFound(alias.clone()));
            }
        }
    }
    Ok(())
}

/// The `*.trait.json` `schemaVersion` this engine reads and writes.
pub const TRAIT_SCHEMA_VERSION: u32 = 1;

/// Validates a trait asset
pub fn validate_trait(asset: &TraitAsset, index: &TypeIndex) -> Result<()> {
    // Saving one a newer engine wrote would lose what only that engine knows.
    if asset.schema_version > TRAIT_SCHEMA_VERSION {
        return Err(TypeSystemError::Validation(format!(
            "it was saved by a newer Pulsar (trait schema {}; this one reads up to {TRAIT_SCHEMA_VERSION})",
            asset.schema_version
        )));
    }
    validate_name(&asset.name)?;
    validate_no_collision(index, &asset.name, Some(TypeKind::Trait))?;

    if asset.id.as_deref().is_some_and(|id| id.trim().is_empty()) {
        return Err(TypeSystemError::Validation(
            "a trait id must not be blank".to_owned(),
        ));
    }
    let mut supertraits = HashSet::new();
    for supertrait in &asset.supertraits {
        let reference = supertrait.trim();
        if reference.is_empty() {
            return Err(TypeSystemError::Validation(
                "a supertrait reference must not be blank".to_owned(),
            ));
        }
        if asset.id.as_deref() == Some(reference) {
            return Err(TypeSystemError::CircularDependency(format!(
                "trait {} extends itself",
                asset.name
            )));
        }
        if !supertraits.insert(reference) {
            return Err(TypeSystemError::Validation(format!(
                "supertrait {reference} is listed more than once"
            )));
        }
    }

    for method in &asset.methods {
        validate_name(&method.name)?;

        for param in &method.signature.params {
            validate_name(&param.name)?;
            validate_type_ref(&param.type_ref, index)?;
        }

        validate_type_ref(&method.signature.return_type, index)?;
    }

    Ok(())
}

#[cfg(test)]
mod trait_tests {
    use super::*;
    use crate::TraitAsset;

    fn asset() -> TraitAsset {
        TraitAsset {
            schema_version: 1,
            type_kind: TypeKind::Trait,
            id: Some("t-1".into()),
            name: "Movable".into(),
            display_name: "Movable".into(),
            description: None,
            supertraits: Vec::new(),
            methods: Vec::new(),
            meta: serde_json::Value::Null,
        }
    }

    #[test]
    fn id_and_supertraits_round_trip_and_stay_optional() {
        let mut with = asset();
        with.supertraits = vec!["pulsar.GameMode".into()];
        let json = serde_json::to_value(&with).unwrap();
        assert_eq!(json["id"], "t-1");
        assert_eq!(serde_json::from_value::<TraitAsset>(json).unwrap(), with);

        let legacy = serde_json::json!({
            "schemaVersion": 1, "typeKind": "trait", "name": "Old",
            "displayName": "Old", "methods": [], "meta": {}
        });
        let parsed: TraitAsset = serde_json::from_value(legacy).unwrap();
        assert!(parsed.id.is_none() && parsed.supertraits.is_empty());
        let out = serde_json::to_value(&parsed).unwrap();
        assert!(out.get("id").is_none() && out.get("supertraits").is_none());
    }

    #[test]
    fn rejects_blank_ids_blank_duplicate_and_self_supertraits() {
        let index = TypeIndex::default();
        assert!(validate_trait(&asset(), &index).is_ok());

        let mut blank_id = asset();
        blank_id.id = Some("  ".into());
        assert!(validate_trait(&blank_id, &index).is_err());

        for bad in [
            vec!["".to_string()],
            vec!["a".into(), "a".into()],
            vec!["t-1".into()],
        ] {
            let mut candidate = asset();
            candidate.supertraits = bad;
            assert!(validate_trait(&candidate, &index).is_err());
        }
    }
}
