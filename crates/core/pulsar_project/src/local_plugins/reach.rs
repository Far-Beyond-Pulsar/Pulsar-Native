//! What a game build uses of a project plugin's crates. A game is built with a
//! plugin's default features at most, so an engine crate that only the
//! plugin's `editor` or `dll` feature turns on is never compiled for it.
//!
//! Follows Cargo's feature rules over the plugin's own manifests, and where it
//! cannot tell (a dependency for one platform, a build script's) counts the
//! dependency as used.

use std::collections::{BTreeMap, BTreeSet};

use crate::sdk::index::DEFAULT_FEATURES;

/// An engine crate that a plugin's crate names (`{ workspace = true }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineDependency {
    pub name: String,
    /// Whether a game build compiles it.
    pub in_game: bool,
    /// The features the crate names of it, turned on or not.
    pub features: BTreeSet<String>,
}

/// A crate's dependencies and features, as its manifest has them.
#[derive(Clone, Debug, Default)]
pub(super) struct Manifest {
    pub dependencies: Vec<Dependency>,
    pub features: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug)]
pub(super) struct Dependency {
    /// Its name in the manifest, which features use.
    pub key: String,
    pub source: Source,
    pub optional: bool,
    pub default_features: bool,
    pub features: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Engine,
    /// Another crate of the plugin, by package name.
    Local(String),
    /// A registry's or a repository's, which Cargo fetches as it is.
    Elsewhere,
}

/// One value of a feature's list.
enum Item<'a> {
    /// `name`: a feature, or an optional dependency's implicit one.
    Feature(&'a str),
    /// `dep:name`.
    Dependency(&'a str),
    /// `name/feature`, or `name?/feature`, which does not turn `name` on.
    Of {
        dependency: &'a str,
        feature: &'a str,
        weak: bool,
    },
}

fn item(text: &str) -> Item<'_> {
    if let Some(dependency) = text.strip_prefix("dep:") {
        return Item::Dependency(dependency);
    }
    match text.split_once('/') {
        None => Item::Feature(text),
        Some((dependency, feature)) => Item::Of {
            dependency: dependency.strip_suffix('?').unwrap_or(dependency),
            feature,
            weak: dependency.ends_with('?'),
        },
    }
}

/// What is on in a game build. Only ever grows.
#[derive(Default, PartialEq, Clone)]
struct Active {
    crates: BTreeSet<String>,
    /// (crate, its feature)
    features: BTreeSet<(String, String)>,
    /// (crate, its dependency's key)
    dependencies: BTreeSet<(String, String)>,
}

/// Which of `crates` compile when all of the game's workspace does: those the
/// game has, unless their own default features, which `root` may leave off,
/// use an engine crate that the game does not.
pub(super) fn built_with_the_workspace(
    root: &str,
    crates: &BTreeMap<String, Manifest>,
) -> BTreeSet<String> {
    let engine = |active: &Active| -> BTreeSet<String> {
        crates
            .iter()
            .filter(|(name, _)| active.crates.contains(*name))
            .flat_map(|(name, manifest)| of_crate(name, manifest, active))
            .filter(|dependency| dependency.in_game)
            .map(|dependency| dependency.name)
            .collect()
    };
    let game = in_game(root, crates);
    let of_game = engine(&game);
    let mut built = game.crates;
    built.retain(|name| engine(&in_game(name, crates)).is_subset(&of_game));
    built
}

/// The engine crates that each of `crates` names, by package name. `root` is
/// the crate a game links.
pub(super) fn engine_dependencies(
    root: &str,
    crates: &BTreeMap<String, Manifest>,
) -> BTreeMap<String, Vec<EngineDependency>> {
    let active = in_game(root, crates);
    crates
        .iter()
        .map(|(name, manifest)| (name.clone(), of_crate(name, manifest, &active)))
        .collect()
}

fn of_crate(name: &str, manifest: &Manifest, active: &Active) -> Vec<EngineDependency> {
    let mut found: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for dependency in &manifest.dependencies {
        if dependency.source == Source::Engine {
            found
                .entry(&dependency.key)
                .or_default()
                .extend(dependency.features.iter().cloned());
        }
    }
    for text in manifest.features.values().flatten() {
        if let Item::Of {
            dependency,
            feature,
            ..
        } = item(text)
        {
            if let Some(features) = found.get_mut(dependency) {
                features.insert(feature.to_owned());
            }
        }
    }
    found
        .into_iter()
        .map(|(key, features)| EngineDependency {
            name: key.to_owned(),
            in_game: active
                .dependencies
                .contains(&(name.to_owned(), key.to_owned())),
            features,
        })
        .collect()
}

fn in_game(root: &str, crates: &BTreeMap<String, Manifest>) -> Active {
    let mut active = Active::default();
    active.crates.insert(root.to_owned());
    active
        .features
        .insert((root.to_owned(), DEFAULT_FEATURES.to_owned()));
    // What one step turns on can turn on more: again until nothing does.
    loop {
        let before = active.clone();
        for name in &before.crates {
            if let Some(manifest) = crates.get(name) {
                step(name, manifest, &before, &mut active);
            }
        }
        if active == before {
            return active;
        }
    }
}

/// Turn on what follows for the crate `name` from what is on `before`.
fn step(name: &str, manifest: &Manifest, before: &Active, active: &mut Active) {
    let mut turn_on = |key: &str| {
        active
            .dependencies
            .insert((name.to_owned(), key.to_owned()));
    };
    for dependency in manifest.dependencies.iter().filter(|d| !d.optional) {
        turn_on(&dependency.key);
    }
    // (dependency, its feature)
    let mut asked: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut features: Vec<&str> = Vec::new();
    for (feature, list) in &manifest.features {
        if !before
            .features
            .contains(&(name.to_owned(), feature.clone()))
        {
            continue;
        }
        for text in list {
            match item(text) {
                Item::Feature(other) => features.push(other),
                Item::Dependency(key) => turn_on(key),
                Item::Of {
                    dependency,
                    feature,
                    weak,
                } => {
                    asked.insert((dependency, feature));
                    if !weak {
                        turn_on(dependency);
                        // Also the feature of that name, if there is one.
                        features.push(dependency);
                    }
                }
            }
        }
    }
    // A feature without a list is an optional dependency's own.
    let own = before.features.iter().filter(|(krate, _)| krate == name);
    for (_, feature) in own {
        if !manifest.features.contains_key(feature) {
            turn_on(feature);
        }
    }
    active.features.extend(
        features
            .into_iter()
            .map(|feature| (name.to_owned(), feature.to_owned())),
    );

    for dependency in &manifest.dependencies {
        let Source::Local(package) = &dependency.source else {
            continue;
        };
        let key = &dependency.key;
        if !before
            .dependencies
            .contains(&(name.to_owned(), key.clone()))
        {
            continue;
        }
        active.crates.insert(package.clone());
        let default = dependency.default_features.then_some(DEFAULT_FEATURES);
        let named = dependency.features.iter().map(String::as_str);
        let by_features = asked.iter().filter(|(of, _)| of == key).map(|(_, f)| *f);
        active.features.extend(
            default
                .into_iter()
                .chain(named)
                .chain(by_features)
                .map(|feature| (package.clone(), feature.to_owned())),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(key: &str, optional: bool) -> Dependency {
        Dependency {
            key: key.into(),
            source: Source::Engine,
            optional,
            default_features: true,
            features: Vec::new(),
        }
    }

    fn local(package: &str, optional: bool) -> Dependency {
        Dependency {
            source: Source::Local(package.into()),
            ..engine(package, optional)
        }
    }

    fn manifest(dependencies: Vec<Dependency>, features: &[(&str, &[&str])]) -> Manifest {
        let list = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect();
        Manifest {
            dependencies,
            features: features
                .iter()
                .map(|(name, items)| ((*name).to_owned(), list(items)))
                .collect(),
        }
    }

    /// `crate/dependency` of everything a game compiles.
    fn in_games(crates: &[(&str, Manifest)]) -> Vec<String> {
        let by_name = crates
            .iter()
            .map(|(name, manifest)| ((*name).to_owned(), manifest.clone()))
            .collect();
        engine_dependencies(crates[0].0, &by_name)
            .into_iter()
            .flat_map(|(krate, found)| {
                found
                    .into_iter()
                    .filter(|dependency| dependency.in_game)
                    .map(move |dependency| format!("{krate}/{}", dependency.name))
            })
            .collect()
    }

    #[test]
    fn a_game_uses_what_the_default_features_turn_on() {
        let root = manifest(
            vec![
                engine("always", false),
                engine("draws", true),
                engine("panels", true),
                engine("implicit", true),
            ],
            &[
                ("default", &["gpu", "implicit"]),
                ("gpu", &["dep:draws"]),
                ("editor", &["gpu", "dep:panels"]),
            ],
        );
        assert_eq!(
            in_games(&[("root", root)]),
            ["root/always", "root/draws", "root/implicit"]
        );
    }

    #[test]
    fn a_crate_only_the_editor_feature_turns_on_is_not_in_a_game() {
        let root = manifest(
            vec![local("shared", false), local("tools", true)],
            &[("editor", &["dep:tools"])],
        );
        let shared = manifest(vec![engine("runtime", false)], &[]);
        let tools = manifest(vec![engine("panels", false)], &[]);
        assert_eq!(
            in_games(&[("root", root), ("shared", shared), ("tools", tools)]),
            ["shared/runtime"]
        );
    }

    #[test]
    fn features_reach_through_the_plugin_s_own_crates() {
        let parts = |default: &'static [&'static str], optional| {
            [
                (
                    "root",
                    manifest(vec![local("part", optional)], &[("default", default)]),
                ),
                (
                    "part",
                    manifest(vec![engine("panels", true)], &[("ui", &["dep:panels"])]),
                ),
            ]
        };
        assert!(in_games(&parts(&[], false)).is_empty());
        assert_eq!(in_games(&parts(&["part/ui"], true)), ["part/panels"]);
        // A weak one asks nothing of a dependency that is off.
        assert!(in_games(&parts(&["part?/ui"], true)).is_empty());
        assert_eq!(in_games(&parts(&["part?/ui"], false)), ["part/panels"]);
    }

    #[test]
    fn the_features_named_of_an_engine_crate_are_known() {
        let mut dependency = engine("panels", true);
        dependency.features = vec!["icons".into()];
        let root = manifest(
            vec![dependency],
            &[
                ("dll", &["panels/shared", "panels?/more"]),
                ("editor", &["dep:panels"]),
            ],
        );
        let crates = BTreeMap::from([("root".to_owned(), root)]);
        let found = engine_dependencies("root", &crates);
        assert!(!found["root"][0].in_game);
        let features: Vec<&str> = found["root"][0]
            .features
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(features, ["icons", "more", "shared"]);
    }
}
