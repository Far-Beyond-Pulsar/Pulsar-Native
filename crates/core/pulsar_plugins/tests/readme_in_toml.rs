//! A plugin descriptor's `readme` gives the plugin its README and images.

mod plugin {
    pub fn build(_: &mut pulsar_plugins::PluginBuilder) {}

    pulsar_plugins::installed!("tests/fixtures/readme/pulsar-plugin.toml", build);
}

#[test]
fn a_descriptor_with_readme_gives_its_text_and_images() {
    let descriptor = plugin::plugin_descriptor();
    assert_eq!(descriptor.readme.as_deref(), Some("README.md"));
    let readme = pulsar_plugins::readme_of(&descriptor.id).expect("the README is registered");
    assert_eq!(readme.text, include_str!("fixtures/readme/README.md"));
    assert_eq!(readme.images.len(), 1);
    assert_eq!(readme.images[0].path, "shot.png");
    assert_eq!(readme.images[0].format, pulsar_plugins::IconFormat::Png);
    assert_eq!(
        readme.images[0].bytes,
        include_bytes!("fixtures/readme/shot.png")
    );
    assert!(pulsar_plugins::readme_of("p.not.installed").is_none());
}
