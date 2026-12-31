//! What `#[derive(EngineClass)]` says each property goes back to
//! (`pulsar_reflection::PropertyDefaults`).

use engine_class_derive::engine_class;
use pulsar_reflection::EngineClass;

#[engine_class(category = "Test", default, clone, debug, no_register)]
pub struct Quality {
    #[property(default = 4)]
    pub samples: i32,
    #[property]
    pub bias: f32,
}

#[engine_class(category = "Test", clone, debug, no_register)]
pub struct Lamp {
    #[property]
    pub intensity: f32,
    #[property(default = String::from("warm"))]
    pub tint: String,
    #[property(no_default)]
    pub seed: i32,
    #[sub_props]
    pub quality: Quality,
}

impl Default for Lamp {
    fn default() -> Self {
        Self {
            intensity: 3.0,
            tint: "warm".into(),
            seed: 7,
            quality: Quality {
                bias: 0.5,
                ..Default::default()
            },
        }
    }
}

fn default_of<T: Clone + 'static>(class: &dyn EngineClass, property: &str) -> Option<T> {
    class.property_default(property).map(|value| {
        value
            .downcast_ref::<T>()
            .expect("the property's type")
            .clone()
    })
}

#[test]
fn each_property_has_its_own_default() {
    let class = Lamp::create_default();
    assert_eq!(default_of(class.as_ref(), "intensity"), Some(3.0f32));
    assert_eq!(default_of(class.as_ref(), "tint"), Some("warm".to_string()));
    assert_eq!(default_of::<i32>(class.as_ref(), "seed"), None);
    assert_eq!(default_of::<i32>(class.as_ref(), "nothing"), None);
}

#[test]
fn a_named_default_does_not_follow_the_value_asked() {
    let lamp = Lamp {
        tint: "cold".into(),
        ..Default::default()
    };
    assert_eq!(default_of(&lamp, "tint"), Some("warm".to_string()));
}

#[test]
fn a_group_answers_with_the_containing_class_unless_it_names_a_default() {
    let class = Lamp::create_default();
    assert_eq!(default_of(class.as_ref(), "bias"), Some(0.5f32));
    assert_eq!(default_of(class.as_ref(), "samples"), Some(4));
}

#[test]
fn the_default_flag_builds_default_from_the_named_ones() {
    let quality = Quality::default();
    assert_eq!((quality.samples, quality.bias), (4, 0.0));
}

/// The setter takes what the default gives: a reset writes through it.
#[test]
fn a_reset_through_the_setter_puts_the_default_back() {
    let class = Lamp::create_default();
    let mut lamp = Lamp {
        intensity: 9.0,
        tint: "cold".into(),
        seed: 1,
        quality: Quality {
            samples: 64,
            bias: 2.0,
        },
    };
    for property in class.get_properties() {
        if let Some(default) = class.property_default(property.name) {
            (property.setter)(&mut lamp, default);
        }
    }
    assert_eq!((lamp.intensity, lamp.tint.as_str()), (3.0, "warm"));
    assert_eq!((lamp.quality.samples, lamp.quality.bias), (4, 0.5));
    assert_eq!(lamp.seed, 1, "has no default, so it is left alone");
}

#[engine_class(category = "Test", default, clone, debug, no_register)]
pub struct Dial {
    #[property(min = -1.5, max = 10, step = 0.5)]
    pub angle: f32,
    #[property(max = 3)]
    pub notches: u32,
    #[property]
    pub free: f32,
}

#[test]
fn a_property_says_its_limits() {
    let limits: Vec<_> = Dial::default()
        .get_properties()
        .into_iter()
        .map(|property| {
            let limits = property.limits;
            (property.name, limits.min, limits.max, limits.step)
        })
        .collect();
    let expected = [
        ("angle", Some(-1.5), Some(10.0), Some(0.5)),
        ("notches", None, Some(3.0), None),
        ("free", None, None, None),
    ];
    assert_eq!(limits, expected);
}

/// The generated setter is a method scripts call. The property's own setter
/// takes any value, for a saved one has to come back.
#[test]
fn the_setter_method_keeps_the_limits() {
    let mut dial = Dial::default();
    let methods = Dial::get_methods();
    let set = methods.iter().find(|it| it.name == "set_angle").unwrap();
    (set.caller)(&mut dial, vec![Box::new(99.0_f32)]);
    assert_eq!(dial.angle, 10.0);
    let properties = dial.get_properties();
    (properties[0].setter)(&mut dial, Box::new(99.0_f32));
    assert_eq!(dial.angle, 99.0);
}
