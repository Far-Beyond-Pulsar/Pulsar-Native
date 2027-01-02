//! Which plugins to suggest for the files and projects people open, and what
//! they answered. Matching happens here, on this computer, from what plugins
//! register: nothing about a file or a project is sent anywhere, and no plugin
//! or language is named.
//!
//! Nothing is turned on without a click. The window's part is [`notice`].

mod answers;
mod notice;
mod section;

pub use answers::{Answered, Answers};
pub use notice::{file_opened, project_opened};
pub(crate) use section::Section;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, PoisonError};

use package_manager::Listing;
use plugin_manager::PluginEditorProvider;
use pulsar_language::Language;
use pulsar_plugins::{Owner, PluginDescriptor, ProjectPlugins, Resolution, PROJECT_FILE};

/// A file extension a plugin handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handles {
    pub plugin: String,
    /// Without a dot; may have one inside (`trait.json`).
    pub extension: String,
    /// It brings an editor for such files.
    pub opens: bool,
    /// It brings a language server for them.
    pub serves: bool,
}

/// What the plugins that are off would handle, by what they register.
fn handled_by_plugins_that_are_off() -> Vec<Handles> {
    let mut found = Vec::new();
    let off = |origin: &'static str| match pulsar_plugins::owner_of(origin) {
        Owner::Plugin(plugin) if !pulsar_plugins::origin_enabled(origin) => Some(plugin.id.clone()),
        _ => None,
    };
    let mut add = |plugin: &str, extension: &str, opens, serves| {
        found.push(Handles {
            plugin: plugin.to_owned(),
            extension: extension.to_owned(),
            opens,
            serves,
        });
    };
    for language in pulsar_plugins::all_registered::<Language>() {
        if let (Some(plugin), Some(_)) = (off(language.origin), language.server) {
            for extension in language.file_extensions {
                add(&plugin, extension, false, true);
            }
        }
    }
    for provider in pulsar_plugins::all_registered::<PluginEditorProvider>() {
        if let Some(plugin) = off(provider.origin) {
            for file_type in (provider.create)().file_types() {
                add(&plugin, &file_type.extension, true, false);
            }
        }
    }
    if let Some(running) = pulsar_plugins::active_resolution() {
        for plugin in pulsar_plugins::installed() {
            if !running.is_enabled(&plugin.id) {
                for extension in &plugin.contributes.extensions {
                    add(&plugin.id, extension, true, true);
                }
            }
        }
    }
    found
}

/// The plugins of `handlers` that bring what the file `name` is missing.
pub fn wanted(
    name: &str,
    handlers: &[Handles],
    has_editor: bool,
    has_server: bool,
) -> BTreeSet<String> {
    let name = name.to_lowercase();
    handlers
        .iter()
        .filter(|handles| (handles.opens && !has_editor) || (handles.serves && !has_server))
        .filter(|handles| name.ends_with(&format!(".{}", handles.extension.to_lowercase())))
        .map(|handles| handles.plugin.clone())
        .collect()
}

/// Those of `wanted` there is a point in offering: not turned on already (it
/// only waits for the project to be opened again), not refused for good, and
/// able to be on.
pub fn to_offer(
    wanted: BTreeSet<String>,
    listed: &ProjectPlugins,
    never: &BTreeSet<String>,
    resolve: impl Fn(ProjectPlugins) -> Resolution,
) -> Vec<String> {
    wanted
        .into_iter()
        .filter(|id| listed.says(id) != Some(true) && !never.contains(id))
        .filter(|id| resolve(listed.clone().with(&[id], true)).is_enabled(id))
        .collect()
}

/// The plugins already asked about while the project is open.
static ASKED: Mutex<(Option<PathBuf>, BTreeSet<String>)> = Mutex::new((None, BTreeSet::new()));

/// Those of `ids` not asked about yet since `project` was opened, which now
/// are.
fn first_time(
    asked: &mut (Option<PathBuf>, BTreeSet<String>),
    project: &Path,
    ids: Vec<String>,
) -> Vec<String> {
    if asked.0.as_deref() != Some(project) {
        *asked = (Some(project.to_owned()), BTreeSet::new());
    }
    ids.into_iter()
        .filter(|id| asked.1.insert(id.clone()))
        .collect()
}

fn ask_about(project: &Path, ids: Vec<String>) -> Vec<String> {
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    first_time(&mut asked, project, ids)
}

/// A project was opened: everything may be asked about once more.
pub fn forget_asked() {
    TO_ADD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = (None, BTreeSet::new());
}

/// Turn `ids` on in the `[plugins]` of `project`'s `Pulsar.toml`, as the
/// Extensions window does. It applies when the project is opened again.
pub fn turn_on(project: &Path, ids: &[String]) -> Result<(), String> {
    let file = project.join(PROJECT_FILE);
    package_manager::while_packages_rest(project, || {
        let source = match engine_fs::virtual_fs::exists(&file) {
            Ok(false) => String::new(),
            _ => engine_fs::virtual_fs::read_to_string(&file)
                .map_err(|error| format!("{PROJECT_FILE} cannot be read: {error:#}"))?,
        };
        let text = package_manager::switch_plugins(&source, ids, true)
            .map_err(|error| error.to_string())?;
        engine_fs::virtual_fs::save_file(&file, text.as_bytes())
            .map_err(|error| format!("{PROJECT_FILE} could not be written: {error:#}"))
    })
    .map_err(|error| error.to_string())?
}

/// Those of the project's `recommended` plugins to offer when it opens: the
/// installed ones that are off and can be on, but for those this user left
/// unchecked before.
pub fn recommended_and_off(
    recommended: Vec<String>,
    listed: &ProjectPlugins,
    unchecked: &BTreeSet<String>,
    resolve: impl Fn(ProjectPlugins) -> Resolution,
) -> Vec<String> {
    let running = resolve(listed.clone());
    recommended
        .into_iter()
        .filter(|id| !unchecked.contains(id) && !running.is_enabled(id))
        .filter(|id| resolve(listed.clone().with(&[id], true)).is_enabled(id))
        .collect()
}

/// Apply the answer to the project's recommendations: turn the `checked` on,
/// and remember the `unchecked`, so that they are not offered again here.
/// Blocks.
pub fn apply(
    project: &Path,
    answers: &Answers,
    checked: &[String],
    unchecked: &[String],
) -> Result<(), String> {
    if !checked.is_empty() {
        turn_on(project, checked)?;
    }
    answers.change(project, |answered| {
        answered.unchecked.retain(|id| !checked.contains(id));
        answered.unchecked.extend(unchecked.iter().cloned());
    })
}

/// The registry as this computer last read it. Never asks GitHub: suggesting
/// a plugin sends nothing.
fn listed_already() -> Vec<Listing> {
    let cancel = AtomicBool::new(false);
    let context = package_manager::Context {
        remotes: package_manager::Remotes::offline(package_manager::user_cache_dir()),
        engine: package_manager::engine_version(),
        limits: package_manager::Limits::default(),
        cancel: &cancel,
        progress: &|_| {},
    };
    package_manager::registry(&context, false)
        .map(|registry| registry.packages)
        .unwrap_or_default()
}

/// The ids that are here already: installed plugins and the project's
/// packages.
fn here(project: &Path) -> BTreeSet<String> {
    let packages = package_manager::overview(&package_manager::user_cache_dir(), project)
        .map(|overview| overview.packages)
        .unwrap_or_default();
    pulsar_plugins::installed()
        .iter()
        .map(|plugin| plugin.id.clone())
        .chain(packages.into_iter().map(|package| package.id))
        .collect()
}

/// The listed packages that are not `here` and handle the file `name`, for a
/// file that is missing an editor or a language server.
pub fn listed_for_file(
    name: &str,
    listed: Vec<Listing>,
    here: &BTreeSet<String>,
    never: &BTreeSet<String>,
) -> Vec<Listing> {
    let name = name.to_lowercase();
    listed
        .into_iter()
        .filter(|listing| !here.contains(&listing.id) && !never.contains(&listing.id))
        .filter(|listing| listing.replaced_by.is_none())
        .filter(|listing| {
            listing
                .extensions
                .iter()
                .any(|extension| name.ends_with(&format!(".{extension}")))
        })
        .collect()
}

/// The project's `recommended` packages that are not `here`, but for those
/// this user left unchecked before.
pub fn listed_recommended(
    recommended: &[String],
    listed: Vec<Listing>,
    here: &BTreeSet<String>,
    unchecked: &BTreeSet<String>,
) -> Vec<Listing> {
    listed
        .into_iter()
        .filter(|listing| recommended.contains(&listing.id))
        .filter(|listing| !here.contains(&listing.id) && !unchecked.contains(&listing.id))
        .collect()
}

/// The packages the person chose to add, which the Extensions window shows one
/// after another, each with its review.
static TO_ADD: Mutex<Vec<Listing>> = Mutex::new(Vec::new());

fn add_later(listings: Vec<Listing>) {
    TO_ADD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .extend(listings);
}

pub(crate) fn next_to_add() -> Option<Listing> {
    let mut waiting = TO_ADD.lock().unwrap_or_else(PoisonError::into_inner);
    (!waiting.is_empty()).then(|| waiting.remove(0))
}

/// A plugin to suggest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    pub name: String,
    /// It is part of Pulsar, not a project's or a package's.
    pub comes_with_pulsar: bool,
    /// Where it is listed, when it is not installed.
    pub listing: Option<Listing>,
}

impl Offer {
    fn installed(plugin: &PluginDescriptor) -> Self {
        Self {
            id: plugin.id.clone(),
            name: pulsar_plugins::translated(&plugin.name),
            comes_with_pulsar: !pulsar_plugins::belongs_to_a_project(&plugin.id),
            listing: None,
        }
    }

    fn listed(listing: Listing) -> Self {
        Self {
            id: listing.id.clone(),
            name: listing.name.clone(),
            comes_with_pulsar: false,
            listing: Some(listing),
        }
    }
}

/// The installed plugins of `ids`, then the packages of `listed`.
fn offers(ids: &[String], listed: Vec<Listing>) -> Vec<Offer> {
    pulsar_plugins::installed()
        .iter()
        .filter(|plugin| ids.contains(&plugin.id))
        .map(Offer::installed)
        .chain(listed.into_iter().map(Offer::listed))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handles(plugin: &str, extension: &str, opens: bool, serves: bool) -> Handles {
        Handles {
            plugin: plugin.into(),
            extension: extension.into(),
            opens,
            serves,
        }
    }

    #[test]
    fn a_plugin_is_wanted_for_what_the_file_is_missing() {
        let handlers = [
            handles("p.lint", "json", false, true),
            handles("p.view", "rock.json", true, false),
        ];
        let names = |name: &str, editor, server| -> Vec<String> {
            wanted(name, &handlers, editor, server)
                .into_iter()
                .collect()
        };
        assert_eq!(names("A.JSON", true, false), ["p.lint"]);
        assert_eq!(names("a.rock.json", false, true), ["p.view"]);
        assert_eq!(names("a.rock.json", false, false), ["p.lint", "p.view"]);
        assert!(names("a.json", true, true).is_empty());
        assert!(names("json", false, false).is_empty());
    }

    #[test]
    fn what_is_on_in_the_file_or_refused_or_cannot_be_on_is_not_offered() {
        let installed = [
            "id = \"p.a\"\nname = \"A\"\nroot = \"a\"\nenabled_by_default = false",
            "id = \"p.b\"\nname = \"B\"\nroot = \"b\"\nenabled_by_default = false",
            "id = \"p.c\"\nname = \"C\"\nroot = \"c\"\nenabled_by_default = false",
            "id = \"p.d\"\nname = \"D\"\nroot = \"d\"\nenabled_by_default = false\n\
             requires = [{ id = \"p.gone.rows\" }]",
        ]
        .map(|source| PluginDescriptor::parse(source).unwrap());
        let offered = to_offer(
            ["p.a", "p.b", "p.c", "p.d"].map(str::to_owned).into(),
            &ProjectPlugins::default().with(&["p.a"], true),
            &BTreeSet::from(["p.b".to_owned()]),
            |list| pulsar_plugins::resolve(&installed, &list),
        );
        assert_eq!(offered, ["p.c"]);
    }

    #[test]
    fn each_plugin_is_asked_about_once_while_a_project_is_open() {
        let mut asked = (None, BTreeSet::new());
        let one = Path::new("/one");
        let ids = || vec!["p.a".to_owned()];
        assert_eq!(first_time(&mut asked, one, ids()), ids());
        assert!(first_time(&mut asked, one, ids()).is_empty());
        assert_eq!(first_time(&mut asked, Path::new("/two"), ids()), ids());
    }

    #[test]
    fn what_a_project_recommends_is_offered_until_it_is_on_or_left_unchecked() {
        let installed = [
            "id = \"p.a\"\nname = \"A\"\nroot = \"a\"\nenabled_by_default = false",
            "id = \"p.b\"\nname = \"B\"\nroot = \"b\"\nenabled_by_default = false",
            "id = \"p.on\"\nname = \"On\"\nroot = \"on\"",
        ]
        .map(|source| PluginDescriptor::parse(source).unwrap());
        let resolve = |list| pulsar_plugins::resolve(&installed, &list);
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join(PROJECT_FILE);
        let text = "[recommended]\nplugins = [\"p.a\", \"p.b\", \"p.on\", \"p.none\", \"p.a\"]\n";
        engine_fs::virtual_fs::write_file(&file, text.as_bytes()).unwrap();
        let answers = Answers::at(project.path().join("answers.json"));
        let offered = || {
            let text = engine_fs::virtual_fs::read_to_string(&file).unwrap();
            recommended_and_off(
                pulsar_plugins::recommended_plugins(&text),
                &ProjectPlugins::parse(&text).unwrap(),
                &answers.of(project.path()).unchecked,
                resolve,
            )
        };
        assert_eq!(offered(), ["p.a", "p.b"]);
        apply(
            project.path(),
            &answers,
            &["p.a".to_owned()],
            &["p.b".to_owned()],
        )
        .unwrap();
        assert!(offered().is_empty());
        // One added to the list later is offered, and only that one.
        let text = engine_fs::virtual_fs::read_to_string(&file).unwrap();
        answers
            .change(project.path(), |answered| {
                answered.unchecked.remove("p.b");
            })
            .unwrap();
        assert!(text.contains("\"p.a\" = true"), "{text}");
        assert_eq!(offered(), ["p.b"]);
    }

    #[test]
    fn a_listed_package_that_is_not_here_is_offered_for_its_file_types() {
        let listing = |id: &str, extension: &str| Listing {
            id: id.into(),
            extensions: vec![extension.into()],
            ..Listing::default()
        };
        let listed = || {
            vec![
                listing("p.here", "rock"),
                listing("p.never", "rock"),
                listing("p.new", "rock"),
                listing("p.other", "json"),
            ]
        };
        let ids = |found: Vec<Listing>| -> Vec<String> {
            found.into_iter().map(|listing| listing.id).collect()
        };
        let here = BTreeSet::from(["p.here".to_owned()]);
        let refused = BTreeSet::from(["p.never".to_owned()]);
        let found = listed_for_file("A.ROCK", listed(), &here, &refused);
        assert_eq!(ids(found), ["p.new"]);
        let recommended = ["p.here", "p.never", "p.other"].map(str::to_owned);
        let found = listed_recommended(&recommended, listed(), &here, &refused);
        assert_eq!(ids(found), ["p.other"]);
    }

    #[test]
    fn turning_on_writes_the_project_s_list_and_keeps_the_rest() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join(PROJECT_FILE);
        engine_fs::virtual_fs::write_file(&file, b"# mine\n[project]\nname = \"A\"\n").unwrap();
        turn_on(project.path(), &["p.a".to_owned()]).unwrap();
        let text = engine_fs::virtual_fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine\n"), "{text}");
        assert!(text.contains("\"p.a\" = true"), "{text}");
    }
}
