use crate::{Result, TraitAsset, TypeRef};
use std::fmt::Write as _;

/// Renders a type reference to Rust code
pub fn render_type_ref(type_ref: &TypeRef) -> String {
    match type_ref {
        TypeRef::Primitive { name } => name.clone(),
        TypeRef::Path { path } => path.clone(),
        TypeRef::AliasRef { alias } => {
            // Convert snake_case to PascalCase for type name
            to_pascal_case(alias)
        }
    }
}

/// Converts snake_case to PascalCase
pub fn to_pascal_case(s: &str) -> String {
    s.split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect()
}

/// Generates Rust code for a trait
pub fn generate_trait(asset: &TraitAsset) -> Result<String> {
    let mut code = String::new();

    // Header
    code.push_str("// AUTO-GENERATED. DO NOT EDIT MANUALLY.\n");
    code.push_str("#![allow(dead_code)]\n\n");

    // Documentation
    if let Some(desc) = &asset.description {
        let _ = writeln!(code, "/// {}", desc);
    }

    // Trait definition
    let _ = writeln!(code, "pub trait {} {{", to_pascal_case(&asset.name));

    // Methods
    for method in &asset.methods {
        if let Some(doc) = &method.doc {
            let _ = writeln!(code, "    /// {}", doc);
        }

        // Method signature
        code.push_str("    fn ");
        code.push_str(&method.name);
        code.push('(');

        // Parameters
        let params: Vec<String> = method
            .signature
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, render_type_ref(&p.type_ref)))
            .collect();
        code.push_str(&params.join(", "));

        code.push(')');

        // Return type
        let return_type = render_type_ref(&method.signature.return_type);
        if return_type != "()" {
            code.push_str(" -> ");
            code.push_str(&return_type);
        }

        // Body
        if let Some(body) = &method.default_body {
            code.push_str(" {\n");
            // Indent body
            for line in body.lines() {
                code.push_str("        ");
                code.push_str(line);
                code.push('\n');
            }
            code.push_str("    }\n");
        } else {
            code.push_str(";\n");
        }

        code.push('\n');
    }

    code.push_str("}\n");

    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_pascal_case() {
        assert_eq!(to_pascal_case("hello_world"), "HelloWorld");
        assert_eq!(to_pascal_case("foo"), "Foo");
        assert_eq!(to_pascal_case("boxed_item"), "BoxedItem");
    }

    #[test]
    fn test_render_type_ref() {
        assert_eq!(render_type_ref(&TypeRef::primitive("i32")), "i32");
        assert_eq!(
            render_type_ref(&TypeRef::path("std::time::Duration")),
            "std::time::Duration"
        );
        assert_eq!(render_type_ref(&TypeRef::alias("boxed_item")), "BoxedItem");
    }
}
