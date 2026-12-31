//! What a server runs, for another one to compare when they meet
//! ([`super::links`]): what crosses a border was written by one and is read by
//! the other, so both have to know the same classes and levels.
//!
//! A server of another operating system says the same: nothing of a program
//! file or of cooked media counts, only what the servers read of each other.

use bincode::{Decode, Encode};
use pulsar_class::ClassRegistry;
use pulsar_content::ContentRoot;
use pulsar_reflection::REGISTRY;

/// The build and the content of a server that has a zone.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Runs {
    /// The engine's version, for whoever reads the message.
    version: String,
    /// The component classes of the program, with the names of their
    /// properties.
    build: u128,
    /// The classes of the project, and the levels of a packaged game.
    content: u128,
}

impl Runs {
    /// What this program runs, with the classes of `classes`. Reads their
    /// definitions, so call it once.
    pub fn of(classes: &ClassRegistry, content: Option<&ContentRoot>) -> Self {
        profiling::profile_scope!("zones::Runs::of");
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            build: hash_of(components()),
            content: hash_of(class_texts(classes).chain(levels(content))),
        }
    }

    #[cfg(test)]
    pub fn made_up(version: &str, content: u128) -> Self {
        let (version, build) = (version.to_owned(), 0);
        Self {
            version,
            build,
            content,
        }
    }

    /// Why what crosses the border from a server that runs `theirs` could not
    /// be read here, if so.
    pub fn refuses(&self, theirs: &Self) -> Result<(), String> {
        let Self {
            version,
            build,
            content,
        } = self;
        if (version, build) != (&theirs.version, &theirs.build) {
            return Err(format!(
                "it runs another build of the game (engine {} there, {version} here): start both servers with the same one",
                theirs.version
            ));
        }
        if *content != theirs.content {
            return Err(
                "it has other content, with other classes or levels: start both servers with the same content".into(),
            );
        }
        Ok(())
    }
}

/// The same for the same texts, in whatever order they come.
fn hash_of(texts: impl Iterator<Item = String>) -> u128 {
    let mut texts: Vec<String> = texts.collect();
    texts.sort();
    pulsar_content::pak::content_hash(texts.join("\0").as_bytes())
}

fn components() -> impl Iterator<Item = String> {
    pulsar_world_registry::registered_world_component_classes().map(|class| {
        let instance = REGISTRY.create_instance(class);
        let properties = instance.map(|instance| instance.get_properties());
        let names = properties.into_iter().flatten().map(|it| it.name);
        let names: Vec<&str> = names.collect();
        format!("{class}: {}", names.join(" "))
    })
}

fn class_texts(classes: &ClassRegistry) -> impl Iterator<Item = String> + '_ {
    classes.entries().iter().map(|entry| {
        let definition = entry.load_definition();
        // As a value, whose keys are in order.
        let prefab = definition.map_or_else(serde_json::Value::String, |definition| {
            serde_json::to_value(&definition.prefab).unwrap_or_default()
        });
        format!("{} {}: {prefab}", entry.id, entry.name)
    })
}

/// The files of the levels (`level_files`) with their hashes, which only
/// packaged content has at hand.
fn levels(content: Option<&ContentRoot>) -> impl Iterator<Item = String> {
    let pak = content.and_then(ContentRoot::pak).cloned();
    let files = pak.into_iter().flat_map(|pak| {
        let entries = pak.entries().into_iter();
        let levels = entries.filter(|(path, _)| {
            path.ends_with(".level") || (path.contains(".objects/") && path.ends_with(".object"))
        });
        let texts = levels.map(|(path, entry)| format!("{path} {:032x}", entry.hash));
        texts.collect::<Vec<_>>()
    });
    files.collect::<Vec<_>>().into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(name: &str, prefab: &str) -> Runs {
        let project = tempfile::tempdir().unwrap();
        let class = project.path().join(format!("classes/{name}.class"));
        std::fs::create_dir_all(&class).unwrap();
        let id = r#"{ "class_id": "6e8bc430-9c3a-41d9-a669-0800200c9a66" }"#;
        std::fs::write(class.join("class.json"), id).unwrap();
        std::fs::write(class.join("prefab.json"), prefab).unwrap();
        Runs::of(&ClassRegistry::scan(project.path()), None)
    }

    #[test]
    fn the_same_classes_agree_and_others_do_not() {
        let prefab = |health: u32| {
            format!(
                r#"{{ "prefab_version": 1, "name": "Guard", "components": [{{
                    "slot_id": "7e8bc430-9c3a-41d9-a669-0800200c9a66",
                    "class_name": "Health", "data": {{ "a": 1, "most": {health} }} }}] }}"#
            )
        };
        let here = runs("Guard", &prefab(100));
        assert_eq!(here.refuses(&runs("Guard", &prefab(100))), Ok(()));
        for there in [runs("Guard", &prefab(50)), runs("Sentry", &prefab(100))] {
            let why = here.refuses(&there).unwrap_err();
            assert!(why.contains("other content"), "{why}");
        }
        let there = Runs {
            version: "9.9".into(),
            ..here.clone()
        };
        let why = here.refuses(&there).unwrap_err();
        assert!(why.contains("engine 9.9 there"), "{why}");
    }
}
