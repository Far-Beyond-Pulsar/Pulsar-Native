//! Web pages of a plugin (`[[links]]` in its descriptor), offered on its page
//! in the Extensions window.

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub label: String,
    /// An `https://` address. Nothing else is opened: a project's own plugin
    /// must not start a program or open a local file through it.
    pub url: String,
}

impl Link {
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.label.trim().is_empty() {
            return Err(format!("link `{}` has no `label`", self.url));
        }
        let rest = self.url.strip_prefix("https://").unwrap_or_default();
        if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
            return Err(format!(
                "link `{}`: `url` is not an https:// address",
                self.label
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::PluginDescriptor;

    fn parse(label: &str, url: &str) -> Result<PluginDescriptor, String> {
        PluginDescriptor::parse(&format!(
            "id = \"p.a\"\nname = \"A\"\nroot = \"a\"\n\
             [[links]]\nlabel = \"{label}\"\nurl = \"{url}\"\n"
        ))
    }

    #[test]
    fn a_link_is_a_labelled_https_address() {
        let plugin = parse("GitHub", "https://github.com/x/y#readme").unwrap();
        assert_eq!(plugin.links[0].label, "GitHub");
        assert_eq!(plugin.links[0].url, "https://github.com/x/y#readme");
        assert!(parse(" ", "https://example.com").is_err());
        for url in [
            "",
            "https://",
            "https:///etc/passwd",
            "http://example.com",
            "file:///etc/passwd",
            "example.com",
        ] {
            assert!(parse("Docs", url).is_err(), "{url}");
        }
    }
}
