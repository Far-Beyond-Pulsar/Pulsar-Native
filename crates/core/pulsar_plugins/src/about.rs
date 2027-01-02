//! Who made a plugin, its version and license, and where its web pages are.
//!
//! A plugin is a Rust crate, so most of this is read from the `Cargo.toml` of
//! its root crate ([`Package`]). `pulsar-plugin.toml` says what Cargo cannot,
//! or what should differ. [`Facts`] joins the two.

use crate::{is_web_address, Contribution, Link, Owner, PluginDescriptor};

/// The `[package]` values of a plugin's root crate. Empty when the manifest
/// has none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub version: String,
    /// As Cargo writes them (`Name <email>`).
    pub authors: Vec<String>,
    pub license: String,
    pub homepage: String,
    pub repository: String,
}

impl Package {
    /// The values a `Cargo.toml` states itself, for a plugin that is not
    /// built. One inherited from a workspace is left empty.
    pub fn of_manifest(manifest: &toml::Table) -> Self {
        let package = manifest.get("package").and_then(toml::Value::as_table);
        let value = |key: &str| package.and_then(|package| package.get(key));
        let text = |key: &str| {
            value(key)
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Self {
            version: text("version"),
            authors: value("authors")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(toml::Value::as_str)
                .map(str::to_owned)
                .collect(),
            license: text("license"),
            homepage: text("homepage"),
            repository: text("repository"),
        }
    }
}

/// The [`Package`] of a plugin built into a program or a library:
/// [`installed!`](crate::installed) registers it from what Cargo tells the
/// crate while it builds.
pub struct PluginPackage {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    pub version: &'static str,
    /// `CARGO_PKG_AUTHORS`: separated by `:`.
    pub authors: &'static str,
    pub license: &'static str,
    pub homepage: &'static str,
    pub repository: &'static str,
}

impl Contribution for PluginPackage {
    const CATEGORY: &'static str = "plugin.package";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        "package".to_string()
    }
}

crate::registration!(PluginPackage);

/// The package values plugin `plugin_id` registered, whether or not the plugin
/// is enabled.
pub fn package_of(plugin_id: &str) -> Option<Package> {
    let found = crate::all_registered::<PluginPackage>().find(|package| {
        matches!(crate::owner_of(package.origin), Owner::Plugin(plugin) if plugin.id == plugin_id)
    })?;
    Some(Package {
        version: found.version.to_owned(),
        authors: found
            .authors
            .split(':')
            .filter(|author| !author.is_empty())
            .map(str::to_owned)
            .collect(),
        license: found.license.to_owned(),
        homepage: found.homepage.to_owned(),
        repository: found.repository.to_owned(),
    })
}

/// The largest text of a plugin a program carries: its README or changelog.
pub const DOCUMENT_LIMIT: usize = 64 * 1024;

/// A text of a plugin, shown on its page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// Where it is, relative to the plugin's folder: what its relative links
    /// start from.
    pub path: String,
    pub text: String,
}

/// A plugin's [`Document`] built into a program or a library:
/// [`installed!`](crate::installed) compiles it in.
pub struct PluginDocument {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Which document: [`PluginDocument::README`] or
    /// [`PluginDocument::CHANGELOG`].
    pub kind: &'static str,
    pub path: &'static str,
    pub text: &'static str,
}

impl PluginDocument {
    pub const README: &'static str = "readme";
    pub const CHANGELOG: &'static str = "changelog";
}

impl Contribution for PluginDocument {
    const CATEGORY: &'static str = "plugin.document";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.kind.to_string()
    }
}

crate::registration!(PluginDocument);

/// The document `kind` that plugin `plugin_id` registered, whether or not the
/// plugin is enabled.
pub fn document_of(plugin_id: &str, kind: &str) -> Option<Document> {
    let found = crate::all_registered::<PluginDocument>().find(|document| {
        document.kind == kind
            && matches!(crate::owner_of(document.origin), Owner::Plugin(plugin) if plugin.id == plugin_id)
    })?;
    Some(Document {
        path: found.path.to_owned(),
        text: found.text.to_owned(),
    })
}

/// What a plugin's page says about it. What neither file states is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub version: Option<String>,
    /// Their names, without email addresses.
    pub authors: Vec<String>,
    pub license: Option<String>,
    /// Documentation, Homepage, Repository and Report a problem, in this order.
    pub links: Vec<Link>,
}

impl Facts {
    /// The label of the link to the code.
    pub const REPOSITORY: &'static str = "Repository";

    /// The facts of what is not built, read from the text of its files: the
    /// `pulsar-plugin.toml` and root `Cargo.toml` of a plugin, where it has
    /// one. `repository` is where it was found, for what they do not say
    /// (empty: nowhere).
    pub fn of_files(descriptor: Option<&str>, manifest: Option<&str>, repository: &str) -> Self {
        let mut package = manifest
            .and_then(|manifest| toml::from_str::<toml::Table>(manifest).ok())
            .map(|manifest| Package::of_manifest(&manifest))
            .unwrap_or_default();
        if package.repository.is_empty() {
            repository.clone_into(&mut package.repository);
        }
        match descriptor.and_then(|source| PluginDescriptor::parse(source).ok()) {
            Some(descriptor) => Self::new(&descriptor, Some(&package)),
            None => Self::build([&None, &None, &None, &None], &package),
        }
    }

    /// The facts of the plugin `descriptor` describes, whose root crate's
    /// manifest says `package` (`None`: not known).
    pub fn new(descriptor: &PluginDescriptor, package: Option<&Package>) -> Self {
        let none = Package::default();
        Self::build(
            [
                &descriptor.homepage,
                &descriptor.repository,
                &descriptor.documentation,
                &descriptor.issues,
            ],
            package.unwrap_or(&none),
        )
    }

    /// `own`: the descriptor's homepage, repository, documentation and issues.
    fn build(own: [&Option<String>; 4], package: &Package) -> Self {
        let [own_homepage, own_repository, documentation, own_issues] = own;
        let stated = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        // A descriptor's addresses are checked when it is parsed; Cargo's are
        // checked here.
        let address = |own: &Option<String>, cargo: &str| {
            own.clone()
                .or_else(|| is_web_address(cargo).then(|| cargo.to_owned()))
        };
        let repository = address(own_repository, &package.repository);
        // As for Cargo, `homepage` is only for a site of its own.
        let homepage = address(own_homepage, &package.homepage).filter(|homepage| {
            repository
                .as_deref()
                .is_none_or(|repository| bare(homepage) != bare(repository))
        });
        let issues = own_issues
            .clone()
            .or_else(|| repository.as_deref().and_then(github_issues));
        let links = [
            ("Documentation", documentation.clone()),
            ("Homepage", homepage),
            (Self::REPOSITORY, repository),
            ("Report a problem", issues),
        ]
        .into_iter()
        .filter_map(|(label, url)| url.map(|url| Link { label, url }))
        .collect();
        Self {
            version: stated(&package.version),
            authors: package
                .authors
                .iter()
                .filter_map(|author| name_of(author))
                .collect(),
            license: stated(&package.license),
            links,
        }
    }
}

/// `url` without what does not change where it leads.
fn bare(url: &str) -> &str {
    let url = url.trim_end_matches('/');
    url.strip_suffix(".git").unwrap_or(url)
}

/// `owner` and `name` of a repository on GitHub.
pub fn github_repository(url: &str) -> Option<(&str, &str)> {
    let path = bare(url).strip_prefix("https://github.com/")?;
    let mut parts = path.split(['/', '?', '#']);
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    (!owner.is_empty() && !name.is_empty()).then_some((owner, name))
}

fn github_issues(repository: &str) -> Option<String> {
    let (owner, name) = github_repository(repository)?;
    Some(format!("https://github.com/{owner}/{name}/issues"))
}

/// The name in Cargo's `Name <email>`. An address alone is no name.
fn name_of(author: &str) -> Option<String> {
    let name = author.split('<').next().unwrap_or_default().trim();
    (!name.is_empty() && !name.contains('@')).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(more: &str) -> Result<PluginDescriptor, String> {
        PluginDescriptor::parse(&format!("id = \"p.a\"\nname = \"A\"\nroot = \"a\"\n{more}"))
    }

    fn links(facts: &Facts) -> Vec<(&str, &str)> {
        facts
            .links
            .iter()
            .map(|link| (link.label, link.url.as_str()))
            .collect()
    }

    #[test]
    fn a_repository_alone_gives_a_place_to_report_a_problem() {
        let manifest: toml::Table = toml::from_str(
            "[package]\nversion = \"0.1.0\"\nlicense = \"MIT\"\n\
             authors = [\"Ada <ada@example.com>\", \"<b@example.com>\", \"c@example.com\"]\n\
             repository = \"https://github.com/x/y.git\"\nhomepage = \"https://github.com/x/y/\"\n",
        )
        .unwrap();
        let facts = Facts::new(&plugin("").unwrap(), Some(&Package::of_manifest(&manifest)));
        assert_eq!(facts.version.as_deref(), Some("0.1.0"));
        assert_eq!(facts.license.as_deref(), Some("MIT"));
        assert_eq!(facts.authors, ["Ada"]);
        // The homepage is the repository, so it is not shown twice.
        assert_eq!(
            links(&facts),
            [
                ("Repository", "https://github.com/x/y.git"),
                ("Report a problem", "https://github.com/x/y/issues"),
            ]
        );
    }

    #[test]
    fn the_descriptor_adds_to_cargo_and_overrides_it_in_a_fixed_order() {
        let descriptor = plugin(
            "issues = \"https://example.com/bugs\"\n\
             documentation = \"https://example.com/docs#a\"\n\
             repository = \"https://example.com/code\"\n",
        )
        .unwrap();
        let package = Package {
            repository: "https://github.com/x/y".into(),
            homepage: "https://example.com".into(),
            ..Package::default()
        };
        assert_eq!(
            links(&Facts::new(&descriptor, Some(&package))),
            [
                ("Documentation", "https://example.com/docs#a"),
                ("Homepage", "https://example.com"),
                ("Repository", "https://example.com/code"),
                ("Report a problem", "https://example.com/bugs"),
            ]
        );
        // No issue page is guessed for a repository elsewhere.
        let elsewhere = Package {
            repository: "https://gitlab.com/x/y".into(),
            homepage: "file:///etc/passwd".into(),
            ..Package::default()
        };
        assert_eq!(
            links(&Facts::new(&plugin("").unwrap(), Some(&elsewhere))),
            [("Repository", "https://gitlab.com/x/y")]
        );
    }

    #[test]
    fn a_package_that_is_not_built_has_the_links_of_its_files() {
        let repository = "https://github.com/x/y";
        assert_eq!(
            links(&Facts::of_files(None, None, repository)),
            [
                ("Repository", repository),
                ("Report a problem", "https://github.com/x/y/issues"),
            ]
        );
        let facts = Facts::of_files(
            Some("id = \"p.a\"\nname = \"A\"\nroot = \"a\"\ndocumentation = \"https://example.com/d\"\n"),
            Some("[package]\nauthors = [\"Ada\"]\n"),
            repository,
        );
        assert_eq!(facts.authors, ["Ada"]);
        assert_eq!(facts.links[0].label, "Documentation");
        assert!(links(&Facts::of_files(None, None, "")).is_empty());
    }

    #[test]
    fn a_descriptor_address_is_https() {
        for key in ["homepage", "repository", "documentation", "issues"] {
            for url in [
                "",
                "https://",
                "https:///etc/passwd",
                "http://example.com",
                "file:///etc/passwd",
                "mailto:a@example.com",
                "example.com",
            ] {
                assert!(
                    plugin(&format!("{key} = \"{url}\"\n")).is_err(),
                    "{key} {url}"
                );
            }
        }
    }
}
