//! Whom the programs a plugin is part of credit, and with which logo: the
//! editor's About window, its loading screen and a game's credits. A vendor
//! may ask for it (an SDK's terms); anyone may use it.
//!
//! ```toml
//! [[credits]]
//! name = "Example SDK"
//! text = "Example is a trademark of Example Corporation."
//! logo = "credits/example.png"
//! ```
//!
//! The descriptor says it all but the image's bytes, which a program that
//! links the plugin has compiled in ([`CreditLogo`], from its root `build`):
//!
//! ```ignore
//! p.add(pulsar_plugins::CreditLogo {
//!     origin: p.origin(),
//!     path: "credits/example.png",
//!     bytes: include_bytes!("../credits/example.png"),
//! });
//! ```

use crate::{Contribution, IconFormat, Owner};

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Credit {
    /// Who is credited.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub name: String,
    /// What is said about them.
    #[serde(default)]
    pub text: String,
    /// An image in the plugin's folder (PNG, JPEG, WebP or SVG), shown on
    /// light and on dark: it brings its own background if it needs one.
    #[serde(default)]
    pub logo: Option<String>,
}

impl Credit {
    /// The encoding of its logo, by the file's extension.
    pub fn format(&self) -> Option<IconFormat> {
        let (_, extension) = self.logo.as_deref()?.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "png" => Some(IconFormat::Png),
            "jpg" | "jpeg" => Some(IconFormat::Jpeg),
            "webp" => Some(IconFormat::Webp),
            "svg" => Some(IconFormat::Svg),
            _ => None,
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let fail = |why: &str| Err(format!("credit `{}`: {why}", self.name));
        if self.name.trim().is_empty() {
            return fail("it has no `name`");
        }
        let Some(logo) = &self.logo else {
            return Ok(());
        };
        if !crate::external::is_path(logo) {
            return fail("`logo` is not a path in the plugin's folder");
        }
        if self.format().is_none() {
            return fail("`logo` is not a PNG, JPEG, WebP or SVG image");
        }
        Ok(())
    }
}

/// The image of a [`Credit::logo`], compiled in.
pub struct CreditLogo {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// As the descriptor names it.
    pub path: &'static str,
    /// The encoded image (`include_bytes!`).
    pub bytes: &'static [u8],
}

impl Contribution for CreditLogo {
    const CATEGORY: &'static str = "plugin.credit_logo";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.path.to_string()
    }
}

crate::registration!(CreditLogo);

/// The compiled-in image `path` of plugin `plugin_id`.
pub fn credit_logo(plugin_id: &str, path: &str) -> Option<&'static [u8]> {
    crate::all_registered::<CreditLogo>()
        .find(|logo| {
            logo.path == path
                && matches!(crate::owner_of(logo.origin), Owner::Plugin(p) if p.id == plugin_id)
        })
        .map(|logo| logo.bytes)
}

#[cfg(test)]
mod tests {
    use crate::{IconFormat, PluginDescriptor};

    fn parse(logo: &str) -> Result<PluginDescriptor, String> {
        PluginDescriptor::parse(&format!(
            "id = \"x.sdk\"\nname = \"X\"\nroot = \"x_plugin\"\n\
             [[credits]]\nname = \"Example\"\nlogo = \"{logo}\"\n"
        ))
    }

    #[test]
    fn a_logo_is_an_image_in_the_plugins_folder() {
        let plugin = parse("credits/Example.PNG").unwrap();
        assert_eq!(plugin.credits[0].format(), Some(IconFormat::Png));
        for logo in ["../x.png", "/x.png", "C:/x.png", "x.exe", "x"] {
            assert!(parse(logo).is_err(), "{logo}");
        }
    }
}
