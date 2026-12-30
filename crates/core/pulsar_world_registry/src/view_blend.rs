//! [`BlendCurveName`]: the reflected type of the curve pin of
//! `world::blend_view_target`.
//!
//! Scripts pass a plain string; this type exists so a node editor offers the
//! choices for the pin's literal (the native names it in its `pin_type.curve`
//! attribute, `ui_common` registers the editor).

/// How a view moves along while it blends from one camera to the next.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct BlendCurveName(pub String);

impl BlendCurveName {
    /// The choices, as written into a pin.
    pub const CHOICES: [&'static str; 4] = ["Ease In Out", "Linear", "Ease In", "Ease Out"];
}

impl Default for BlendCurveName {
    fn default() -> Self {
        Self(Self::CHOICES[0].to_owned())
    }
}

impl std::ops::Deref for BlendCurveName {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<String> for BlendCurveName {
    fn from(curve: String) -> Self {
        Self(curve)
    }
}

const _: () = {
    #[pulsar_reflection::pulsar_type(
        serialize_json_with = crate::asset_path::to_json::<BlendCurveName>,
        deserialize_json_with = crate::asset_path::from_json::<BlendCurveName>
    )]
    type Registered = BlendCurveName;
};
