//! A plugin descriptor's `icon` gives the plugin its icon.

mod plugin {
    pub fn build(_: &mut pulsar_plugins::PluginBuilder) {}

    pulsar_plugins::installed!("tests/fixtures/icon/pulsar-plugin.toml", build);
}

#[test]
fn a_descriptor_with_icon_gives_the_plugin_its_icon() {
    let descriptor = plugin::plugin_descriptor();
    assert_eq!(descriptor.icon.as_deref(), Some("icon.svg"));
    let icon = pulsar_plugins::icon_of(&descriptor.id).unwrap();
    assert_eq!(icon.format, pulsar_plugins::IconFormat::Svg);
    assert_eq!(icon.bytes, include_bytes!("fixtures/icon/icon.svg"));
}

#[test]
fn installed_carries_what_cargo_says_about_the_crate() {
    let id = plugin::plugin_descriptor().id;
    let package = pulsar_plugins::package_of(&id).unwrap();
    assert_eq!(package.version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn a_descriptor_with_readme_carries_its_text() {
    let id = plugin::plugin_descriptor().id;
    let readme = pulsar_plugins::document_of(&id, pulsar_plugins::PluginDocument::README).unwrap();
    assert_eq!(readme.path, "page.md");
    assert_eq!(readme.text, include_str!("fixtures/icon/page.md"));
}
