use super::*;

fn plugin(directory: &str, descriptor: &str) -> Plugin {
    Plugin {
        directory: Path::new("repo").join(directory),
        descriptor: toml::from_str(descriptor).expect("valid"),
    }
}

/// A plugin that others use, and one that uses it as `requires` says.
fn two(requires: &str) -> Vec<Plugin> {
    let bodies = plugin(
        "bodies",
        r#"
        id = "bodies"
        provides = [
            { id = "bodies.classes", kind = "class", members = ["BodyComponent"] },
            { id = "bodies.api", kind = "api", members = ["bodies_api"] },
        ]"#,
    );
    let user = plugin("user", &format!("id = \"user\"\nrequires = [{requires}]"));
    vec![bodies, user]
}

fn package(name: &str, directory: &str, dependencies: &[&str]) -> metadata::Package {
    metadata::Package {
        name: name.into(),
        manifest_path: Path::new("repo").join(directory).join("Cargo.toml"),
        dependencies: dependencies
            .iter()
            .map(|name| metadata::Dependency {
                name: (*name).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn linked(requires: &str, dependency: &str) -> Vec<String> {
    let packages = [
        package("bodies_plugin", "bodies", &["bodies_api"]),
        package("bodies_api", "bodies/api", &[]),
        package("user_plugin", "user", &[dependency]),
        package("user_demo", "user/examples", &["bodies_plugin"]),
    ];
    let mut found = Findings::new();
    links(&two(requires), &packages, &mut found);
    found.into_values().collect()
}

#[test]
fn a_plugin_links_only_the_api_it_requires() {
    let api = r#"{ id = "bodies.api" }"#;
    assert!(linked(api, "bodies_api").is_empty());
    assert_eq!(
        linked("", "bodies_api"),
        ["user does not require bodies.api"]
    );
    assert_eq!(
        linked(api, "bodies_plugin"),
        ["bodies_plugin is in no `api` contract of bodies"]
    );
}

fn named(requires: &str, class: &str, text: &str) -> Vec<String> {
    let plugins = two(requires);
    let classes = BTreeMap::from([(class.to_owned(), 0)]);
    let patterns = Patterns::new().expect("valid");
    let mut found = Findings::new();
    let source = Source::of("user/src/lib.rs".into(), text).expect("valid");
    names(
        &plugins,
        &plugins[1],
        &source,
        &patterns,
        &classes,
        &mut found,
    );
    found
        .into_iter()
        .map(|(what, why)| format!("{what}: {why}"))
        .collect()
}

#[test]
fn a_plugin_names_only_the_classes_it_requires() {
    let text = r#"const BODY: &str = "BodyComponent";"#;
    assert!(named(r#"{ id = "bodies.classes" }"#, "BodyComponent", text).is_empty());
    assert_eq!(
        named("", "BodyComponent", text),
        ["class | user -> BodyComponent: user does not require bodies.classes"]
    );
    assert_eq!(
        named("", "SecretComponent", r#"place("SecretComponent")"#),
        ["class | user -> SecretComponent: SecretComponent is in no `class` contract of bodies"]
    );
    let aside = r#"
        // Not "BodyComponent".
        #[cfg(test)]
        mod tests { const BODY: &str = "BodyComponent"; }
    "#;
    assert!(named("", "BodyComponent", aside).is_empty());
}

#[test]
fn an_api_is_declared_by_the_plugin_of_the_class() {
    let text = r#"component_api! { pub struct Body for "BodyComponent" { mass: f32, } }"#;
    let found = named(r#"{ id = "bodies.classes" }"#, "BodyComponent", text);
    assert!(found[0].starts_with("api | user/src/lib.rs"), "{found:?}");
}

#[test]
fn calls_by_name_are_seen_whatever_they_are_called_through() {
    let by_name = Patterns::new().expect("valid").by_name;
    for call in [
        "get_component_property(world, object, CLASS, 0, name)",
        "pulsar_world_registry::set_component_property_boxed(",
        "game.world.call_component_method(instance, id, method, &mut args)",
        "instance_engine_class (world, instance)",
    ] {
        assert!(by_name.is_match(call), "{call}");
    }
    assert!(!by_name.is_match("controllers.grounded.get(world, controller)"));
}

#[test]
fn the_list_only_shrinks_and_gives_reasons() {
    let found = Findings::from([("by-name | a.rs".to_owned(), "line 3".to_owned())]);
    assert!(judge(&found, "# why\nby-name | a.rs | once, when it loads\n").is_empty());
    assert_eq!(judge(&found, ""), ["by-name | a.rs: line 3"]);
    let judged = |allowed| judge(&found, allowed).join("\n");
    assert!(judged("by-name | a.rs |\n").contains("no reason"));
    assert!(judged("by-name | a.rs | x\nby-name | b.rs | x\n").contains("`by-name | b.rs` is gone"));
}
