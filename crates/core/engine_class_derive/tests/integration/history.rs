//! The schema `#[derive(EngineClass)]` writes from a class's marked history,
//! and what a registered class does with versioned data.

use engine_class_derive::{engine_class, register_world_component};
use pulsar_world_registry::{Schema, Versioned, WorldComponentRegistration};
use serde_json::{Map, Value, json};

#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
#[serde(default)]
pub struct Grain {
    #[property]
    pub size: f32,
}

/// In version 1: `power` in watts. 2: it became `brightness`. 3: `glow` was
/// added, `sun` removed and `brightness` became kilowatts.
#[engine_class(
    version = 3,
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
#[removed("sun", in = 3)]
#[upgrade(from = 2, with = to_kilowatts)]
#[serde(default)]
pub struct VersionedLamp {
    #[property]
    #[was("power", until = 1)]
    pub brightness: f32,
    #[property]
    #[added(in = 3)]
    pub glow: f32,
    #[sub_props]
    pub grain: Grain,
    #[serde(skip)]
    pub cache: u32,
}

#[register_world_component]
impl VersionedLamp {}

fn to_kilowatts(data: &mut Map<String, Value>) {
    if let Some(watts) = data.get("brightness").and_then(Value::as_f64) {
        data.insert("brightness".into(), (watts / 1000.0).into());
    }
}

fn registration() -> WorldComponentRegistration {
    VersionedLamp::PULSAR_WORLD_COMPONENT
}

#[test]
fn the_schema_lists_the_saved_fields() {
    let schema: &Schema = registration().schema;
    assert_eq!(schema.version, 3);
    let names: Vec<&str> = schema.fields.iter().map(|field| field.name).collect();
    assert_eq!(names, ["brightness", "glow", "grain"]);
    assert_eq!(schema.fields[2].nested[0].name, "size");
    assert_eq!(<Grain as Versioned>::SCHEMA.version, 1);
}

#[test]
fn old_data_is_upgraded_through_the_marked_history() {
    let mut data = json!({ "power": 2000.0, "sun": [0.0, 1.0, 0.0] });
    assert_eq!(registration().schema.upgrade(&mut data), Ok(Some(1)));
    assert_eq!(data, json!({ "brightness": 2.0, "__version": 3 }));
    let value = registration()
        .decode_data(&data)
        .expect("upgraded data decodes");
    let lamp = value.downcast_ref::<VersionedLamp>().expect("its class");
    assert_eq!(lamp.brightness, 2.0);
}

#[test]
fn newer_data_does_not_decode() {
    let error = registration()
        .decode_data(&json!({ "brightness": 1.0, "__version": 4 }))
        .expect_err("a later version");
    assert!(error.contains("newer version"), "{error}");
}
