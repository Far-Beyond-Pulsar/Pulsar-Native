//! Files of someone else's that a plugin needs and does not carry, because
//! their license is between their owner and whoever uses them (a vendor's
//! SDK). The descriptor pins them; the user reads the license and accepts it,
//! and only then are they downloaded, from the owner's own address
//! (`pulsar_project::external`).
//!
//! ```toml
//! [[external]]
//! id = "sdk"
//! name = "Example SDK"
//! vendor = "Example Corporation"
//! version = "1.2.3"
//! url = "https://example.com/sdk/1.2.3"
//! license = { path = "LICENSE.txt", size = 1200, sha256 = "..." }
//! files = [
//!     { path = "include/example.h", size = 900, sha256 = "..." },
//!     { path = "bin/example.dll", size = 5000, sha256 = "...", os = "windows", ship = true },
//! ]
//! notices = "NOTICES.txt"
//! ```

/// One set of files under one license.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct External {
    /// Unique in the plugin; the name of the files' folder.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[A-Za-z0-9._+-]*[A-Za-z0-9_+-]$"))
    )]
    pub id: String,
    /// What they are, as shown.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub name: String,
    /// Who owns them, and whose license it is.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub vendor: String,
    /// Their version.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[A-Za-z0-9._+-]*[A-Za-z0-9_+-]$"))
    )]
    pub version: String,
    /// What every path is under: the vendor's own `https` address, of this
    /// version and no other.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^https://[A-Za-z0-9.:-]+(/.*)?$"))
    )]
    pub url: String,
    /// The license the user reads and accepts.
    pub license: ExternalFile,
    /// The files under that license.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub files: Vec<ExternalFile>,
    /// A text in the plugin's own folder: what the vendor has a program say
    /// that is shipped with the files. It goes with them, as the license does.
    #[serde(default)]
    pub notices: Option<String>,
}

/// One file, exactly.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ExternalFile {
    /// Under [`External::url`], and where it goes in the files' folder.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(
            pattern = r"^[A-Za-z0-9._+-]*[A-Za-z0-9_+-](/[A-Za-z0-9._+-]*[A-Za-z0-9_+-])*$"
        ))
    )]
    pub path: String,
    /// In bytes.
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = MAX_FILE)))]
    pub size: u64,
    /// Lowercase hexadecimal.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[0-9a-f]{64}$")))]
    pub sha256: String,
    /// The system that needs it (`std::env::consts::OS`); every one without.
    #[serde(default)]
    pub os: Option<String>,
    /// A game that uses the plugin is shipped with it, beside its program.
    #[serde(default)]
    pub ship: bool,
}

/// The largest file taken: it is held in memory to be checked.
pub const MAX_FILE: u64 = 1 << 30;

impl External {
    pub fn url_of(&self, file: &ExternalFile) -> String {
        format!("{}/{}", self.url.trim_end_matches('/'), file.path)
    }

    /// The site the files come from.
    pub fn host(&self) -> &str {
        let rest = self.url.trim_start_matches("https://");
        rest.split('/').next().unwrap_or(rest)
    }

    /// The files a machine or a game on `os` needs.
    pub fn files_for<'a>(&'a self, os: &'a str) -> impl Iterator<Item = &'a ExternalFile> {
        self.files
            .iter()
            .filter(move |file| file.os.as_deref().is_none_or(|only| only == os))
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let fail = |why: String| Err(format!("external `{}`: {why}", self.id));
        for (field, value) in [("id", &self.id), ("version", &self.version)] {
            if !is_name(value) {
                return fail(format!("`{field}` is not usable as a folder's name"));
            }
        }
        for (field, value) in [("name", &self.name), ("vendor", &self.vendor)] {
            if value.trim().is_empty() {
                return fail(format!("it has no `{field}`"));
            }
        }
        if !self.url.starts_with("https://") {
            return fail("`url` is not an https address".into());
        }
        // The person is told the host, so nothing may stand before it (`a@b` is
        // the host `b`).
        let host = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
        if self.host().is_empty() || !self.host().chars().all(host) {
            return fail("`url` has no plain host name".into());
        }
        if self.files.is_empty() {
            return fail("it lists no files".into());
        }
        if let Some(notices) = self.notices.as_deref().filter(|path| !is_path(path)) {
            return fail(format!("`{notices}` is not a relative path"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for file in std::iter::once(&self.license).chain(&self.files) {
            if !is_path(&file.path) {
                return fail(format!("`{}` is not a relative path", file.path));
            }
            if !seen.insert(file.path.to_ascii_lowercase()) {
                return fail(format!("`{}` is listed twice", file.path));
            }
            let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
            if file.sha256.len() != 64 || !file.sha256.chars().all(hex) {
                return fail(format!("`{}` has no SHA-256", file.path));
            }
            if file.size == 0 || file.size > MAX_FILE {
                return fail(format!("`{}` has no usable `size`", file.path));
            }
        }
        Ok(())
    }
}

/// A path that stays in the folder it is joined to.
pub(crate) fn is_path(path: &str) -> bool {
    path.split('/').all(is_name)
}

/// Safe as one component of a path and of an address.
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with('.')
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

#[cfg(test)]
mod tests {
    use crate::PluginDescriptor;

    const SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn parse(url: &str, path: &str, sha: &str) -> Result<PluginDescriptor, String> {
        PluginDescriptor::parse(&format!(
            r#"
            id = "x.sdk"
            name = "X"
            root = "x_plugin"
            [[external]]
            id = "sdk"
            name = "Example SDK"
            vendor = "Example"
            version = "1.2.3"
            url = "{url}"
            license = {{ path = "LICENSE.txt", size = 3, sha256 = "{SHA}" }}
            files = [
                {{ path = "{path}", size = 4, sha256 = "{sha}", os = "windows", ship = true }},
                {{ path = "include/x.h", size = 4, sha256 = "{SHA}" }},
            ]
            "#
        ))
    }

    #[test]
    fn a_descriptor_pins_the_files_each_system_needs() {
        let plugin = parse("https://x.test/1.2.3/", "bin/x.dll", SHA).unwrap();
        let external = &plugin.external[0];
        let on = |os| -> Vec<&str> { external.files_for(os).map(|f| f.path.as_str()).collect() };
        assert_eq!(on("windows"), ["bin/x.dll", "include/x.h"]);
        assert_eq!(on("linux"), ["include/x.h"]);
        assert_eq!(
            external.url_of(&external.files[0]),
            "https://x.test/1.2.3/bin/x.dll"
        );
        assert_eq!(external.host(), "x.test");
    }

    #[test]
    fn an_address_says_plainly_whose_it_is() {
        for url in [
            "https://x.test@elsewhere.invalid/1",
            "https:///1",
            "https://x.test?/1",
            "https://x.test\\\\1",
        ] {
            assert!(parse(url, "bin/x.dll", SHA).is_err(), "{url}");
        }
        assert!(parse("https://x.test:8443/1", "bin/x.dll", SHA).is_ok());
    }

    #[test]
    fn a_plugin_whose_id_would_leave_the_folder_cannot_list_externals() {
        let parse = |id: &str| {
            PluginDescriptor::parse(&format!(
                r#"
                id = "{id}"
                name = "X"
                root = "x"
                [[external]]
                id = "sdk"
                name = "S"
                vendor = "V"
                version = "1"
                url = "https://x.test"
                license = {{ path = "L", size = 1, sha256 = "{SHA}" }}
                files = [{{ path = "f", size = 1, sha256 = "{SHA}" }}]
                "#
            ))
        };
        assert!(parse("x.sdk").is_ok());
        for id in ["..", "../x", "x/y", "C:x"] {
            assert!(parse(id).is_err(), "{id}");
        }
    }

    #[test]
    fn files_that_could_leave_their_folder_or_change_are_refused() {
        for (url, path, sha) in [
            ("http://x.test", "x.dll", SHA),
            ("https://x.test", "../x.dll", SHA),
            ("https://x.test", "/x.dll", SHA),
            ("https://x.test", "C:/x.dll", SHA),
            ("https://x.test", "bin//x.dll", SHA),
            ("https://x.test", "x.dll?y", SHA),
            ("https://x.test", "Include/X.h", SHA),
            ("https://x.test", "x.dll", "abc"),
        ] {
            assert!(parse(url, path, sha).is_err(), "{url} {path} {sha}");
        }
    }
}
