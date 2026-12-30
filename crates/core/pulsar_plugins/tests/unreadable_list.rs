//! A project whose `Pulsar.toml` has a typing error, activated.

use std::path::Path;

use pulsar_plugins::{ProjectPlugins, UnreadableList};

#[test]
fn an_unreadable_list_is_told_of_until_a_project_with_a_list_is_activated() {
    let root = Path::new("project");
    let list: Result<ProjectPlugins, UnreadableList> =
        ProjectPlugins::parse("[plugins]\n\"a\" = flase\n")
            .map_err(|error| error.in_file(root.join("Pulsar.toml")));
    pulsar_plugins::activate_project(root, list);
    let told = pulsar_plugins::unreadable_list().unwrap();
    assert_eq!(
        (told.line, told.file),
        (Some(2), Some(root.join("Pulsar.toml")))
    );

    pulsar_plugins::activate_project(root, ProjectPlugins::parse("[plugins]\n\"a\" = false\n"));
    assert_eq!(pulsar_plugins::unreadable_list(), None);
}
