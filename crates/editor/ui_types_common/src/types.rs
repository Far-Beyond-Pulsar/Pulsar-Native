use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Primitive Rust types supported by the type system
pub const PRIMITIVES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64", "bool", "char", "str", "String", "()", // unit type
];

/// Type constructors for building complex types in aliases
pub const CONSTRUCTORS: &[&str] = &[
    "Box",
    "Arc",
    "Rc",
    "Option",
    "Result",
    "Vec",
    "HashMap",
    "HashSet",
    "Cow",
    "Pin",
    "PhantomData",
    "Mutex",
    "RwLock",
    "RefCell",
    "Cell",
];

/// Kind of type definition
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TypeKind {
    Struct,
    Enum,
    Trait,
    Alias,
}

impl TypeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TypeKind::Struct => "struct",
            TypeKind::Enum => "enum",
            TypeKind::Trait => "trait",
            TypeKind::Alias => "alias",
        }
    }

    pub fn plural(&self) -> &'static str {
        match self {
            TypeKind::Struct => "structs",
            TypeKind::Enum => "enums",
            TypeKind::Trait => "traits",
            TypeKind::Alias => "aliases",
        }
    }
}

/// Type reference that can be used in fields, parameters, etc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind")]
pub enum TypeRef {
    /// Primitive type like i32, String, etc.
    Primitive { name: String },

    /// Path to a type, e.g., std::time::Duration
    Path { path: String },

    /// Reference to a type alias
    AliasRef { alias: String },
}

impl TypeRef {
    pub fn primitive(name: impl Into<String>) -> Self {
        TypeRef::Primitive { name: name.into() }
    }

    pub fn path(path: impl Into<String>) -> Self {
        TypeRef::Path { path: path.into() }
    }

    pub fn alias(alias: impl Into<String>) -> Self {
        TypeRef::AliasRef {
            alias: alias.into(),
        }
    }
}

/// AST node for type alias definitions (supports complex nested types)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "nodeKind")]
pub enum TypeAstNode {
    /// Explicitly empty slot (for UI mapping)
    None,
    /// Primitive type
    Primitive { name: String },

    /// Path type
    Path { path: String },

    /// Reference to another alias
    AliasRef { alias: String },

    /// Constructor like Box<T>, Arc<T>, Result<T, E>, etc.
    Constructor {
        name: String,
        params: Vec<TypeAstNode>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lifetimes: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        const_generics: Vec<String>,
    },

    /// Tuple type (T1, T2, ...)
    Tuple { elements: Vec<TypeAstNode> },

    /// Function pointer type
    FnPointer {
        params: Vec<TypeAstNode>,
        return_type: Box<TypeAstNode>,
    },
}

/// Visibility modifier for types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Public,
    Private,
    Crate,
    Super,
}

/// Field in a struct
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StructField {
    pub name: String,
    #[serde(rename = "type")]
    pub type_ref: TypeRef,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// The value a script's new struct has here; without one, the type's own
    /// zero, or for another struct or enum, its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    /// The field's place in a script value. Kept when fields are reordered or
    /// renamed, so that saved values stay with their field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
}

/// Struct type definition
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StructAsset {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(rename = "typeKind")]
    pub type_kind: TypeKind,
    pub name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub fields: Vec<StructField>,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// Enum variant payload
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(untagged)]
pub enum VariantPayload {
    /// No payload (unit variant)
    #[default]
    Unit,

    /// Single type payload (tuple variant with one field)
    Single(TypeRef),

    /// Multiple fields (struct variant)
    Struct(Vec<StructField>),
}

/// Enum variant
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnumVariant {
    pub name: String,
    /// The number a script holds for this variant. Kept when variants are
    /// reordered or renamed; without one, the variant's position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<i64>,
    #[serde(default)]
    pub payload: VariantPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// Enum type definition
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnumAsset {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(rename = "typeKind")]
    pub type_kind: TypeKind,
    pub name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub variants: Vec<EnumVariant>,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// Method parameter
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MethodParam {
    /// The parameter's name.
    pub name: String,
    /// Its type.
    #[serde(rename = "type")]
    pub type_ref: TypeRef,
}

/// Method signature
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MethodSignature {
    /// What the method is called with.
    pub params: Vec<MethodParam>,
    /// What it returns; `()` for nothing.
    #[serde(rename = "return")]
    pub return_type: TypeRef,
}

/// Trait method
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TraitMethod {
    /// The method's name.
    pub name: String,
    /// Its parameters and return type.
    pub signature: MethodSignature,
    /// A body an implementer that omits the method gets.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "defaultBody"
    )]
    pub default_body: Option<String>,
    /// What the method does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// Trait type definition
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TraitAsset {
    /// The version of this format.
    #[serde(rename = "schemaVersion")]
    #[schemars(extend("const" = 1))]
    pub schema_version: u32,
    /// Always `trait`.
    #[serde(rename = "typeKind")]
    #[schemars(extend("const" = "trait"))]
    pub type_kind: TypeKind,
    /// Stable identity. Blueprints reference a trait by this, so the asset
    /// can be renamed or moved. `engine_fs` assigns one to an asset that has
    /// none; editors must preserve it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The trait's name in code.
    pub name: String,
    /// The name the editor shows.
    #[serde(rename = "displayName")]
    pub display_name: String,
    /// What the trait is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Traits this one extends: ids (preferred) or project-relative paths.
    /// An implementer must provide the methods of every supertrait too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supertraits: Vec<String>,
    /// What an implementer provides.
    pub methods: Vec<TraitMethod>,
    /// Engine data, such as `builtin` and `contractVersion`.
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// Type alias definition
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AliasAsset {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(rename = "typeKind")]
    pub type_kind: TypeKind,
    pub name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub ast: TypeAstNode,
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// Generic asset wrapper
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "typeKind")]
pub enum TypeAsset {
    #[serde(rename = "struct")]
    Struct(StructAsset),
    #[serde(rename = "enum")]
    Enum(EnumAsset),
    #[serde(rename = "trait")]
    Trait(TraitAsset),
    #[serde(rename = "alias")]
    Alias(AliasAsset),
}

impl TypeAsset {
    pub fn name(&self) -> &str {
        match self {
            TypeAsset::Struct(s) => &s.name,
            TypeAsset::Enum(e) => &e.name,
            TypeAsset::Trait(t) => &t.name,
            TypeAsset::Alias(a) => &a.name,
        }
    }

    pub fn kind(&self) -> TypeKind {
        match self {
            TypeAsset::Struct(_) => TypeKind::Struct,
            TypeAsset::Enum(_) => TypeKind::Enum,
            TypeAsset::Trait(_) => TypeKind::Trait,
            TypeAsset::Alias(_) => TypeKind::Alias,
        }
    }
}
