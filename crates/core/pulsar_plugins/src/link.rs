//! Web links shown on a plugin's page: their address check and the fixed list.

/// One link on a plugin's page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLink {
    pub label: String,
    pub url: String,
}

/// Check an `https://` address: no empty host, no spaces, no local path.
pub(crate) fn check_address(field: &str, url: &str) -> Result<(), String> {
    let rest = url.strip_prefix("https://").unwrap_or_default();
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if rest.is_empty() || host.is_empty() || rest.contains(char::is_whitespace) {
        return Err(format!("`{field}` is not an https:// address: `{url}`"));
    }
    Ok(())
}

/// The base of a repository URL, without a trailing slash or `.git`.
pub(crate) fn repository_base(url: &str) -> &str {
    let url = url.trim_end_matches('/');
    url.strip_suffix(".git").unwrap_or(url)
}

/// `owner` and `name` of a repository on GitHub.
pub fn github_repository(url: &str) -> Option<(&str, &str)> {
    let path = repository_base(url).strip_prefix("https://github.com/")?;
    let mut parts = path.split(['/', '?', '#']);
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    (!owner.is_empty() && !name.is_empty()).then_some((owner, name))
}

/// Whether two addresses name the same page, ignoring a trailing slash or `.git`.
pub(crate) fn same_address(a: &str, b: &str) -> bool {
    repository_base(a).trim_end_matches('/') == repository_base(b).trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use crate::PluginDescriptor;

    fn parse(field: &str, url: &str) -> Result<PluginDescriptor, String> {
        PluginDescriptor::parse(&format!(
            "id = \"p.a\"\nname = \"A\"\nroot = \"a\"\n{field} = \"{url}\"\n"
        ))
    }

    #[test]
    fn each_link_field_is_an_https_address_named_in_its_error() {
        for field in ["homepage", "documentation", "repository", "issues"] {
            let plugin = parse(field, "https://example.com/page").unwrap();
            let value = match field {
                "homepage" => plugin.homepage,
                "documentation" => plugin.documentation,
                "repository" => plugin.repository,
                _ => plugin.issues,
            };
            assert_eq!(
                value.as_deref(),
                Some("https://example.com/page"),
                "{field}"
            );
            for url in [
                "",
                "https://",
                "https:///etc/passwd",
                "https://?query",
                "http://example.com",
                "file:///etc/passwd",
                "example.com",
                "https://example.com/a b",
            ] {
                let error = parse(field, url).unwrap_err();
                assert!(error.contains("p.a"), "{field} `{url}`: {error}");
                assert!(error.contains(field), "{field} `{url}`: {error}");
            }
        }
    }

    fn with_cargo(source: &str, cargo: &crate::InstalledCargo) -> PluginDescriptor {
        PluginDescriptor::parse_with_cargo(source, cargo).unwrap()
    }

    const BASE: &str = "id = \"p.a\"\nname = \"A\"\nroot = \"a\"\n";

    #[test]
    fn cargo_fills_missing_fields_and_the_descriptor_wins() {
        let cargo = crate::InstalledCargo {
            version: "1.2.3",
            authors: "Alice <alice@example.com>:Bob <bob@example.com>",
            license: "MIT",
            homepage: "https://example.com",
            repository: "https://github.com/acme/a",
        };
        let filled = with_cargo(BASE, &cargo);
        assert_eq!(filled.version.as_deref(), Some("1.2.3"));
        assert_eq!(filled.authors.as_deref(), Some("Alice, Bob"));
        assert_eq!(filled.license.as_deref(), Some("MIT"));
        assert_eq!(filled.homepage.as_deref(), Some("https://example.com"));
        assert_eq!(
            filled.repository.as_deref(),
            Some("https://github.com/acme/a")
        );
        assert!(!filled.authors.unwrap().contains('@'));

        let own = with_cargo(
            &format!(
                "{BASE}version = \"9.9.9\"\nauthors = \"Carol\"\nlicense = \"BSD\"\n\
                 homepage = \"https://own.example\"\n\
                 repository = \"https://gitlab.com/c/d\"\n"
            ),
            &cargo,
        );
        assert_eq!(own.version.as_deref(), Some("9.9.9"));
        assert_eq!(own.authors.as_deref(), Some("Carol"));
        assert_eq!(own.license.as_deref(), Some("BSD"));
        assert_eq!(own.homepage.as_deref(), Some("https://own.example"));
        assert_eq!(own.repository.as_deref(), Some("https://gitlab.com/c/d"));

        let empty = crate::InstalledCargo::EMPTY;
        let missing = with_cargo(BASE, &empty);
        assert_eq!(missing.version, None);
        assert_eq!(missing.authors, None);
        assert_eq!(missing.license, None);
        assert_eq!(missing.homepage, None);
        assert_eq!(missing.repository, None);
    }

    #[test]
    fn bad_cargo_addresses_are_not_shown() {
        let cargo = crate::InstalledCargo {
            homepage: "http://example.com",
            repository: "https:///etc/passwd",
            ..crate::InstalledCargo::EMPTY
        };
        let plugin = with_cargo(BASE, &cargo);
        assert_eq!(plugin.homepage, None);
        assert_eq!(plugin.repository, None);
    }

    #[test]
    fn a_manifest_read_as_a_file_fills_the_same_fields() {
        let manifest: toml::Table = toml::from_str(
            "[package]\nversion = \"0.1.0\"\nauthors = [\"Ada <ada@example.com>\", \"Bob\"]\n\
             license.workspace = true\nrepository = \"https://github.com/x/y\"\n",
        )
        .unwrap();
        let mut plugin = PluginDescriptor::parse(BASE).unwrap();
        plugin.apply_manifest(&manifest);
        assert_eq!(plugin.version.as_deref(), Some("0.1.0"));
        assert_eq!(plugin.authors.as_deref(), Some("Ada, Bob"));
        assert_eq!(plugin.license, None);
        assert_eq!(
            links(&plugin),
            [pair("Repository", "https://github.com/x/y")]
        );
    }

    fn links(plugin: &PluginDescriptor) -> Vec<(String, String)> {
        plugin
            .links()
            .into_iter()
            .map(|link| (link.label, link.url))
            .collect()
    }

    fn pair(label: &str, url: &str) -> (String, String) {
        (label.to_owned(), url.to_owned())
    }

    #[test]
    fn links_keep_their_fixed_order_and_names() {
        let plugin = PluginDescriptor::parse(&format!(
            "{BASE}documentation = \"https://docs.example/a\"\n\
             homepage = \"https://home.example/a\"\n\
             repository = \"https://github.com/acme/a\"\n\
             issues = \"https://issues.example/a\"\n"
        ))
        .unwrap();
        assert_eq!(
            links(&plugin),
            [
                pair("Documentation", "https://docs.example/a"),
                pair("Homepage", "https://home.example/a"),
                pair("Repository", "https://github.com/acme/a"),
                pair("Report a problem", "https://issues.example/a"),
            ]
        );
    }

    #[test]
    fn a_repository_without_issues_gives_only_the_repository() {
        for repository in [
            "https://github.com/acme/a",
            "https://github.com/acme/a/",
            "https://github.com/acme/a.git",
        ] {
            let plugin =
                PluginDescriptor::parse(&format!("{BASE}repository = \"{repository}\"\n")).unwrap();
            assert_eq!(
                links(&plugin),
                [pair("Repository", repository)],
                "{repository}"
            );
        }
    }

    #[test]
    fn exported_descriptor_source_carries_cargo_fields() {
        let cargo = crate::InstalledCargo {
            version: "0.4.0",
            authors: "Alice <alice@example.com>",
            license: "MIT",
            homepage: "https://example.com/home",
            repository: "https://github.com/acme/a",
        };
        let source = PluginDescriptor::source_with_cargo(BASE, &cargo);
        let parsed = PluginDescriptor::parse(&source).unwrap();
        assert_eq!(parsed.version.as_deref(), Some("0.4.0"));
        assert_eq!(parsed.authors.as_deref(), Some("Alice"));
        assert_eq!(parsed.license.as_deref(), Some("MIT"));
        assert_eq!(parsed.homepage.as_deref(), Some("https://example.com/home"));
        assert_eq!(
            parsed.repository.as_deref(),
            Some("https://github.com/acme/a")
        );
        assert!(!source.contains("alice@example.com"));
    }

    #[test]
    fn a_homepage_equal_to_the_repository_is_left_out() {
        let plugin = PluginDescriptor::parse(&format!(
            "{BASE}homepage = \"https://github.com/acme/a/\"\n\
             repository = \"https://github.com/acme/a.git\"\n"
        ))
        .unwrap();
        assert_eq!(
            links(&plugin),
            [pair("Repository", "https://github.com/acme/a.git")]
        );
    }
}
