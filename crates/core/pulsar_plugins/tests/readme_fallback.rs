//! A descriptor without `readme` uses the file `CARGO_PKG_README` names.

mod plugin {
    pub fn build(_: &mut pulsar_plugins::PluginBuilder) {}

    pulsar_plugins::installed!("tests/fixtures/no-readme/pulsar-plugin.toml", build);
}

#[test]
fn cargos_readme_is_used_when_the_descriptor_names_none() {
    let descriptor = plugin::plugin_descriptor();
    assert_eq!(descriptor.readme.as_deref(), Some("README.md"));
    let readme = pulsar_plugins::readme_of(&descriptor.id).expect("Cargo's README");
    assert_eq!(readme.text, include_str!("../README.md"));
    assert!(readme.images.is_empty());
}
