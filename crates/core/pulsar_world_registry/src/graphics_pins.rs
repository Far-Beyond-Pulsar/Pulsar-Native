//! [`WindowModeName`] and [`GraphicsSettingName`]: the reflected types of
//! pins of the `graphics::` natives.
//!
//! Scripts pass a plain string; these types exist so a node editor offers the
//! choices for the pin's literal (the natives name them in their `pin_type`
//! attributes, `ui_common` registers the editors).

/// `Windowed`, `Borderless` or `Exclusive`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct WindowModeName(pub String);

impl WindowModeName {
    /// The choices, as written into a pin.
    pub const CHOICES: [&'static str; 3] = ["Windowed", "Borderless", "Exclusive"];
}

impl Default for WindowModeName {
    fn default() -> Self {
        Self(Self::CHOICES[0].to_owned())
    }
}

/// A renderer setting, `group.key`. Empty until one is picked.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct GraphicsSettingName(pub String);

macro_rules! text_type {
    ($($name:ident),*) => {$(
        impl std::ops::Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(text: String) -> Self {
                Self(text)
            }
        }
    )*};
}

text_type!(WindowModeName, GraphicsSettingName);

const _: () = {
    #[pulsar_reflection::pulsar_type(
        serialize_json_with = crate::asset_path::to_json::<WindowModeName>,
        deserialize_json_with = crate::asset_path::from_json::<WindowModeName>
    )]
    type Registered = WindowModeName;
};

const _: () = {
    #[pulsar_reflection::pulsar_type(
        serialize_json_with = crate::asset_path::to_json::<GraphicsSettingName>,
        deserialize_json_with = crate::asset_path::from_json::<GraphicsSettingName>
    )]
    type Registered = GraphicsSettingName;
};
