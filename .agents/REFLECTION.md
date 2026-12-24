# Reflection system

Pulsar has a two-tier type system: compile-time types (known at link time via
`inventory`) and dynamic types (composed at runtime).

## Compile-time types

Types implement `Reflectable` (via `#[derive(Reflectable)]` or manual impl):

```rust
pub trait Reflectable: Any + Send + Sync {
    fn type_info() -> &'static RuntimeTypeInfo where Self: Sized;
    fn serialize(&self, serializer: &mut dyn TypeSerializer) -> ReflectResult<()>;
    fn deserialize(deserializer: &mut dyn TypeDeserializer) -> ReflectResult<Self>
        where Self: Sized;
    fn clone_any(&self) -> Box<dyn Any>;
}
```

Deriving generates an `inventory::submit!(RuntimeTypeRegistration { ... })`
call that auto-populates the global `RUNTIME_TYPE_REGISTRY` at link time.

## RuntimeTypeInfo

Every reflected type has a static descriptor:

```rust
pub struct RuntimeTypeInfo {
    pub type_id: TypeId,
    pub type_name: &'static str,       // e.g. "f64", "MyStruct"
    pub size: usize,
    pub align: usize,
    pub structure: TypeStructure,       // Primitive | String | Wrapper | Struct | Enum | Wildcard
    pub color: Option<&'static str>,   // Optional display color
}
```

`TypeStructure` variants:
- `Primitive` — plain data (f64, i32, bool, etc.)
- `String` — string types
- `Wrapper { wrapper_kind: WrapperType, inner: &'static RuntimeTypeInfo }`
- `Struct { fields: &'static [FieldInfo] }`
- `Enum { variants: &'static [&'static str] }`. `#[derive(Reflectable)]` also
  registers each variant's `///` doc as `EnumVariantDocs` (look up with
  `enum_variant_docs(type_id)`); the enum dropdown shows the selected
  variant's doc as its tooltip. The derive registers no editor: the editor's
  `ui_common::PROPERTY_EDITOR_REGISTRY` gives every enum with listed variants
  the dropdown (and every `ui_types_common::TextEditedType` its line editor)
  when no `#[pulsar_type(editor = ...)]` hint names one, so a data type's
  crate links no GPUI.
- `Wildcard` — type-erased placeholder

`FieldInfo`: `{ name: &'static str, type_info: &'static RuntimeTypeInfo, offset: usize }`

`WrapperType`: `Vec | Box | Arc | Rc | Option | Result | HashMap | HashSet | Custom(&'static str)`

## Registry access

```rust
// By Rust type:
let info = RuntimeTypeInfo::of::<MyType>();

// By name (thread-safe lookup):
let info = RUNTIME_TYPE_REGISTRY.get_by_name("MyType");

// By TypeId:
let info = RUNTIME_TYPE_REGISTRY.get_by_id(&TypeId::of::<MyType>());

// Serialize any reflectable type to JSON:
let json = RUNTIME_TYPE_REGISTRY.serialize_json_for_any(&value)?;

// Deserialize:
let value = RUNTIME_TYPE_REGISTRY.deserialize_json_for_type::<MyType>(json)?;
```

The JSON codecs are for boundaries (saving, loading, tool and network
edges). Live values are cloned and written typed, never round-tripped
through JSON.

## EngineClass

Engine components implement the `EngineClass` trait (derived via
`#[derive(EngineClass)]`):

```rust
pub trait EngineClass: Any + Send + Sync {
    fn class_name() -> &'static str where Self: Sized;
    fn get_properties(&self) -> Vec<PropertyMetadata>;      // Reflected properties
    fn get_methods() -> Vec<MethodMetadata> where Self: Sized; // Blueprint-callable methods
    fn create_default() -> Box<dyn EngineClass> where Self: Sized;
    fn clone_boxed(&self) -> Box<dyn EngineClass>;
}
```

`PropertyMetadata` carries:
- The property name and `RuntimeTypeInfo`
- Getter/setter closures for reading/writing the field on any `Box<dyn EngineClass>`
- Default value and category for the editor UI
- `replicated` (`#[property(replicated)]`): in a multiplayer game the server's value reaches the players who have
  the object ([MULTIPLAYER_GAME_PLAN.md](MULTIPLAYER_GAME_PLAN.md), section 16)

### Property defaults

`PropertyDefaults` (`pulsar_reflection`), the supertrait of `EngineClass`, answers per property what it goes back
to when a person resets it. `Default` cannot: it answers for the whole value, and a field cannot say that it has no
default. The derive implements it from the fields:

| Field | Its default |
|---|---|
| `#[property]` | its value in the component's `Default` |
| `#[property(default = expr)]` | `expr` |
| `#[property(no_default)]` | none: an id or a seed made for each instance. No revert button |
| a property of a `#[sub_props]` group | what the group names; else its value in the containing component's `Default` |

Ask it of a default instance: `REGISTRY.create_instance(class)?.property_default(name)`. With the `default` flag of
`#[engine_class]`, `Default` is built from the named defaults; beside an `impl Default` of its own, a component gives
the same value in both (`property_defaults_tests` in `ui_level_editor` checks every installed component). What the
panels do with it: `INSPECTOR.md`, "Changed values".

`MethodMetadata` carries:
- The method name, parameter types, return type
- A caller closure that invokes the method on any `Box<dyn EngineClass>`
- Input/output descriptions for the blueprint editor

The `EngineClassRegistry` (global, inventory-populated) provides lookup by name
and class name-to-factory mapping.

## Dynamic types

Types composed at runtime via `DynamicTypeBuilder`:

```rust
let mut builder = DynamicTypeBuilder::new("MyDynamicType");
builder.add_field("position", RuntimeTypeInfo::of::<Vec3>());
builder.add_field("health", RuntimeTypeInfo::of::<f32>());
let type_info = builder.build();

// Create instances:
let mut value = DynamicValue::new(&type_info);
value.set_field("position", Vec3::new(1.0, 2.0, 3.0));
let pos: Vec3 = value.get_field_typed("position").unwrap();
```

Dynamic types are registered in `DYNAMIC_TYPE_REGISTRY` (global `LazyLock`,
auto-assigns UUIDs). (The old `engine_fs::UserTypeRegistry`, which scanned
`.alias.json` files into it, had no live caller and was deleted in p21; the
type debugger lists what it is given.)

## Components in the World

Engine components are typed values in SceneDB's `World`, registered with
`#[register_world_component]` on an inherent `impl Type {}`
(`pulsar_world_registry`; the class name is the type name). Reflection
supplies their properties and methods: the properties panel, scripts and
history read and write the live value through `get_dyn` / `get_dyn_mut` and
the reflected getters and setters. See
[SCENEDB_MIGRATION.md](SCENEDB_MIGRATION.md).

Component lifecycles (`begin_play`, `tick`, events, `end_play`) are
lifecycle tables (`ActorTable`) generated for the component by
`#[register_component_runtime]` and run on the live value; see [`COMPONENT_RUNTIME_GAPS.md`](COMPONENT_RUNTIME_GAPS.md).

`pulsar_reflection` still defines `ComponentRuntimeBehavior`,
`RuntimeBehaviorRegistration` and `apply_runtime_behavior_for_class` (the
old JSON `sync_component` dispatch). Pulsar registers no behavior and calls
no dispatch (Pulsar-Native#1035, Phase 4); the
`scene_inventory` architecture check fails if a call returns. They remain
only because `pulsar_reflection` is a separate repository.

## TypeRenderer

Custom property editors can be registered via the `TypeRenderer` trait:

```rust
pub trait TypeRenderer: Send + Sync {
    fn can_render(&self, type_info: &RuntimeTypeInfo) -> bool;
    fn render(&self, ui_context: &mut dyn Any, value: &mut dyn Any,
              type_info: &RuntimeTypeInfo) -> RenderResult;
}
```

Registered with `inventory::submit!(TypeRendererRegistration::new(...))`.
The editor's property panel uses these to draw type-specific UI widgets
(e.g., a color picker for color types, a slider for float ranges).
